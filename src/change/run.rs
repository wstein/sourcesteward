//! A run that moves several refs at once: one journal record and one ref transaction (`journal.rs`). The worktrees
//! follow after it, one by one.
use std::collections::BTreeMap;
use std::path::Path;

use gix::ObjectId;

use super::stand::{failure, Failure};
use super::store::{Ctx, Lock, RefUpdate, CLOSED, LIVE};
use super::{id, Refusal, Result, StandReturn};
use crate::journal;

/// The change id of a journal entry that names the record of a change.
pub(crate) fn meta_change(name: &str) -> Option<&str> {
    name.strip_prefix(LIVE)
        .or_else(|| name.strip_prefix(CLOSED))?
        .strip_suffix("/meta")
        .filter(|cid| id::is_canonical(cid))
}

/// The writing lock of a change whose record a run moves back.
pub(crate) struct ChangeLock(#[allow(dead_code)] Lock);

pub(crate) fn lock_change(top: &Path, cid: &str) -> std::result::Result<ChangeLock, Failure> {
    room_for_locks();
    Ctx::open(top)
        .and_then(|ctx| ctx.lock(cid))
        .map(ChangeLock)
        .map_err(failure)
}

/// A run holds one lock per change, as many as its record can name, beside the files it reads.
pub(super) fn room_for_locks() {
    crate::signals::room_for_open_files(journal::MAX_REFS as u32 + 256);
}

/// A saved stand and the commit it goes to.
pub(crate) type StandMove<'a> = (&'a StandReturn, ObjectId);

/// Move the saved stands and the other refs in ONE transaction: every ref or none. Index and files stay.
pub(crate) fn apply_refs(
    top: &Path,
    stands: &[StandMove],
    mut refs: Vec<RefUpdate>,
    operation: &str,
) -> std::result::Result<(), Failure> {
    let mut write = || -> Result<()> {
        let ctx = Ctx::open(top)?;
        for (stand, to) in stands {
            stand.refresh(*to)?;
        }
        refs.extend(stand_updates(&ctx, stands)?);
        if refs.is_empty() {
            return Ok(());
        }
        ctx.update_refs_for(&refs, operation).map_err(|refusal| {
            stands
                .iter()
                .find_map(|(stand, _)| stand.left_lock(&refs))
                .unwrap_or(refusal)
        })
    };
    write().map_err(failure)
}

/// The refs of several stands: their heads, records and the targets that go back with them.
pub(super) fn stand_updates(ctx: &Ctx, stands: &[StandMove]) -> Result<Vec<RefUpdate>> {
    let mut targets = BTreeMap::new();
    for (stand, to) in stands {
        stand.targets(*to, &mut targets)?;
    }
    let mut refs = Vec::new();
    for (stand, to) in stands {
        refs.extend(stand.updates(*to, &mut targets)?);
    }
    refs.extend(super::retarget::restore_others(ctx, &targets)?);
    Ok(refs)
}

/// The record of one change that a run rewrites.
pub(super) struct MetaMove {
    pub cid: String,
    /// The record of a closed change.
    pub closed: bool,
    /// The blob that the plan was made from.
    pub before: ObjectId,
    /// The new blob, written already (`Ctx::write_record`).
    pub after: ObjectId,
}

/// Rewrite the records of several changes: one journal record and one ref transaction, so `stw undo` takes back all
/// or nothing. Returns the operation id; `None` for an empty list. The caller holds `Ctx::lock` of every change,
/// taken in the order of their ids.
pub(super) fn journaled_meta(
    ctx: &Ctx,
    command: &str,
    worktree: &Path,
    moves: &[MetaMove],
) -> Result<Option<String>> {
    if moves.is_empty() {
        return Ok(None);
    }
    let name = |one: &MetaMove| {
        let namespace = if one.closed { CLOSED } else { LIVE };
        format!("{namespace}{}/meta", one.cid)
    };
    let mut seen = std::collections::BTreeSet::new();
    if !moves.iter().all(|one| seen.insert(&one.cid)) {
        return Err(Refusal::failed("a run names a change twice"));
    }
    let entries: Vec<journal::Planned> = moves
        .iter()
        .map(|one| journal::Planned {
            name: name(one),
            before: Some(one.before),
            after: Some(one.after),
            moved: false,
            worktree: String::new(),
            kind: Some(journal::RefKind::Meta),
        })
        .collect();
    if !journal::run_fits(&entries) {
        return Err(Refusal::new(
            "too-many-refs",
            format!(
                "{} records are more than one operation holds; nothing was written",
                moves.len()
            ),
            "stw change --all",
        ));
    }
    // until the journal record is closed, no signal stops the run: a transaction ended half way leaves some records
    // moved and lock files that refuse every later run
    let _held = crate::signals::hold();
    let operation = journal::new_id(command);
    let mut record = journal::Journal::begin(&ctx.repo, operation.clone(), command, worktree, "");
    record
        .prepare_refs(&ctx.repo, &entries)
        .map_err(|e| Refusal::failed(format!("journal: {e}; nothing was written")))?;
    journal::kill_point("run-after-journal");
    let updates: Vec<RefUpdate> = moves
        .iter()
        .map(|one| (name(one), Some(one.before), Some(one.after)))
        .collect();
    let written = ctx.update_refs_for(&updates, command);
    journal::kill_point("run-after-refs");
    let closed = match &written {
        Ok(()) => record.complete(&ctx.repo),
        Err(_) => record.fail(),
    };
    if let Err(e) = closed {
        eprintln!("warning: the journal record of this run stays unfinished: {e}");
    }
    journal::retain(&ctx.repo, journal::now_secs());
    written.map(|()| Some(operation))
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDS: [&str; 2] = ["GAAAAAAAAAAA", "HBBBBBBBBBBB"];

    fn metas(repo: &gix::Repository) -> Vec<ObjectId> {
        IDS.map(|id| {
            let found = repo.find_reference(&format!("{LIVE}{id}/meta"));
            found.unwrap().id().detach()
        })
        .into()
    }

    #[test]
    fn a_run_that_one_record_cannot_hold_is_refused_before_anything_is_written() {
        let dir = tempfile::tempdir().unwrap();
        gix::init(dir.path()).unwrap();
        let ctx = Ctx::open(dir.path()).ok().unwrap();
        let none = ObjectId::null(gix::hash::Kind::Sha1);
        // by number, and by the size of the record below the number
        for count in [journal::MAX_REFS + 1, 2500] {
            let moves: Vec<MetaMove> = (0..count)
                .map(|n| MetaMove {
                    cid: format!("G{n:011}"),
                    closed: false,
                    before: none,
                    after: none,
                })
                .collect();
            let Err(refusal) = journaled_meta(&ctx, "backfill-records", &ctx.top, &moves) else {
                panic!("{count} records were taken");
            };
            assert_eq!(failure(refusal).0, "too-many-refs");
        }
        assert!(!dir.path().join(".git/stw/journal").exists());
    }

    #[test]
    fn the_records_of_a_run_move_together_or_not_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        gix::init(path).unwrap();
        let config = path.join(".git/config");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text.push_str("[user]\n\tname = t\n\temail = t@example.invalid\n");
        std::fs::write(&config, text).unwrap();
        let repo = crate::repo::open(path).unwrap();
        let blob = |text: String| repo.write_blob(text.as_bytes()).unwrap().detach();
        let moves = IDS.map(|cid| {
            let before = blob(format!("old {cid}"));
            repo.reference(
                format!("{LIVE}{cid}/meta"),
                before,
                gix::refs::transaction::PreviousValue::MustNotExist,
                "test",
            )
            .unwrap();
            MetaMove {
                cid: cid.into(),
                closed: false,
                before,
                after: blob(format!("new {cid}")),
            }
        });
        let ctx = Ctx::open(path).ok().unwrap();
        let none = journaled_meta(&ctx, "backfill-records", &ctx.top, &[]);
        assert!(none.ok().unwrap().is_none());
        let id = journaled_meta(&ctx, "backfill-records", &ctx.top, &moves)
            .ok()
            .unwrap()
            .unwrap();
        let after: Vec<ObjectId> = moves.iter().map(|m| m.after).collect();
        assert_eq!(metas(&ctx.repo), after);
        let record = journal::load(&ctx.repo, &id).unwrap().unwrap();
        assert!(record.is_run() && record.state == journal::STATE_COMPLETED);
        let file = format!(".git/stw/journal/{id}.refs.json");
        assert!(path.join(file).exists());
        let holds = ctx.repo.references().unwrap();
        let holds = holds.prefixed("refs/stw/op/").unwrap().count();
        assert_eq!(holds, 4);

        // the second run finds the records moved: nothing is written
        let Err(refusal) = journaled_meta(&ctx, "backfill-records", &ctx.top, &moves) else {
            panic!("a run over moved records was not refused");
        };
        assert_eq!(failure(refusal).0, "moved-since");
        assert_eq!(metas(&ctx.repo), after);
        let failed = journal::list(&ctx.repo)
            .unwrap()
            .into_iter()
            .filter(|r| r.state == journal::STATE_FAILED)
            .count();
        assert_eq!(failed, 1);
    }
}
