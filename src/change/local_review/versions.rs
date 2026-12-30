use std::collections::BTreeSet;

use gix::ObjectId;

use super::{
    store::{oid, text},
    Issue, Result,
};
use crate::change::shortid::Access;
use crate::change::{
    id,
    store::{Change, Ctx, CLOSED, LIVE},
};

#[derive(Clone, Copy)]
pub(super) struct PatchSet {
    pub head: ObjectId,
    pub base: Option<ObjectId>,
    pub number: usize,
    pub position: usize,
    pub discarded: bool,
}

pub(super) struct Subject {
    pub change: Change,
    pub versions: Vec<PatchSet>,
}

impl Subject {
    pub fn load(ctx: &Ctx, change: Change) -> Result<Self> {
        if change.moved_outside() {
            return Err(Issue::new(1, "moved-since", format!("the head ref of {} moved outside stw; check it, then run stw change save {} --expect-head {}", change.id, change.id, change.head)));
        }
        Self::load_recovery(ctx, change)
    }

    /// The caller checks whether an externally moved ref is allowed.
    pub(super) fn load_recovery(ctx: &Ctx, change: Change) -> Result<Self> {
        let prefix = format!(
            "{}{}/pred/",
            if change.closed { CLOSED } else { LIVE },
            change.id
        );
        Self::from_record(change, || {
            ctx.refs_below(&prefix)?
                .into_iter()
                .map(|(name, head)| {
                    let seq = name[prefix.len()..]
                        .parse::<usize>()
                        .map_err(|_| Issue::incomplete("invalid predecessor ref"))?;
                    Ok((seq, head))
                })
                .collect()
        })
    }

    /// Validate the stored sequence without reading local state or enumerating refs again.
    pub(in crate::change) fn from_record(
        change: Change,
        predecessors: impl FnOnce() -> Result<Vec<(usize, ObjectId)>>,
    ) -> Result<Self> {
        let stored = crate::change::store::PatchNumbers::read(&change);
        let mut versions: Vec<PatchSet> = Vec::new();
        let mut base = None;
        let mut edge = None;
        let mut seen = BTreeSet::new();
        for fact in change.meta["facts"].as_array().into_iter().flatten() {
            match text(fact, "k") {
                "base" => {
                    base = Some(
                        oid(text(fact, "v"))
                            .ok_or_else(|| Issue::incomplete("invalid recorded Change base"))?,
                    );
                    if let Some(last) = versions.last_mut().filter(|last| Some(last.head) == edge) {
                        last.base = base;
                    }
                }
                // Move the kept head to the end of the review sequence. Stored numbers are
                // applied below, after replaying the order that older records displayed.
                "discarded" if edge.is_some() => {
                    let Some(to) = oid(text(fact, "to")) else {
                        continue;
                    };
                    edge = Some(to);
                    let stayed = match versions.iter().position(|version| version.head == to) {
                        Some(at) => versions.remove(at),
                        None => {
                            seen.insert(to);
                            PatchSet {
                                head: to,
                                base,
                                number: 0,
                                position: 0,
                                discarded: false,
                            }
                        }
                    };
                    base = stayed.base;
                    versions.push(stayed);
                    for (at, version) in versions.iter_mut().enumerate() {
                        version.number = at + 1;
                    }
                }
                "edge" => {
                    let old = oid(text(fact, "old"))
                        .ok_or_else(|| Issue::incomplete("invalid prior Change head"))?;
                    let head = oid(text(fact, "new"))
                        .ok_or_else(|| Issue::incomplete("invalid new Change head"))?;
                    if edge.is_some_and(|last| last != old) {
                        // A save after selecting an earlier patch set names that
                        // set as its predecessor. It starts a new line of work.
                        let prior = versions.iter().find(|p| p.head == old).filter(|p| {
                            let number = stored.numbers.get(p.head.to_string().as_str()).copied();
                            number.is_some_and(|n| {
                                fact["predecessor"] == format!("{}/{n}", change.id)
                            })
                        });
                        let Some(prior) = prior else {
                            return Err(Issue::incomplete(
                                "Change edges do not form a saved sequence",
                            ));
                        };
                        base = prior.base;
                    }
                    edge = Some(head);
                    if matches!(text(fact, "kind"), "move" | "rewrite" | "rebase") {
                        base = None;
                    }
                    if Some(head) != base {
                        if !seen.insert(head) {
                            return Err(Issue::incomplete(format!(
                                "Change {}: head {head} occurs at conflicting patch-set positions; \
                                 find the entry with `stw change show {0}` or in the facts of \
                                 refs/stw/changes/{0}/meta (closed: refs/stw/recovery/{0}/meta)",
                                change.id
                            )));
                        }
                        versions.push(PatchSet {
                            head,
                            base,
                            number: versions.len() + 1,
                            position: 0,
                            discarded: false,
                        });
                    }
                }
                _ => {}
            }
        }
        if let Some(last) = edge {
            if last != change.head && change.meta.get("current").is_none() {
                return Err(Issue::incomplete("Change head differs from its final edge"));
            }
        } else {
            let mut retained = predecessors()?;
            retained.sort_unstable_by_key(|row| row.0);
            let heads = retained
                .into_iter()
                .map(|(_, oid)| oid)
                .chain([change.head]);
            for head in heads {
                if Some(head) != base && seen.insert(head) {
                    versions.push(PatchSet {
                        head,
                        base,
                        number: versions.len() + 1,
                        position: 0,
                        discarded: false,
                    });
                }
            }
        }
        if versions.len() > 1000 {
            return Err(Issue::incomplete("too many Change patch sets"));
        }
        // A discard is part of the history even before a writer freezes its numbers.
        let discarded: BTreeSet<_> = change
            .facts("discarded")
            .map(|fact| text(fact, "v"))
            .collect();
        let mut used = BTreeSet::new();
        for (index, version) in versions.iter_mut().enumerate() {
            version.position = index;
            let key = version.head.to_string();
            version.discarded = discarded.contains(key.as_str());
            if stored.frozen {
                version.number = stored
                    .numbers
                    .get(key.as_str())
                    .copied()
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|n| *n != 0 && used.insert(*n))
                    .ok_or_else(|| Issue::incomplete("invalid or duplicate patch set number"))?;
            }
        }
        Ok(Self { change, versions })
    }

    /// The selected patch set can precede later saved or discarded ones.
    pub fn selected(&self) -> Option<&PatchSet> {
        self.versions
            .iter()
            .find(|ps| !ps.discarded && ps.head == self.change.head)
    }

    pub fn previous(&self, ps: PatchSet) -> Option<PatchSet> {
        let earlier = &self.versions[..ps.position];
        let head = ps.head.to_string();
        if let Some(old) = self
            .change
            .facts("edge")
            .find(|f| f["new"] == head && f["predecessor"].is_string())
            .and_then(|f| f["old"].as_str())
            .and_then(|s| ObjectId::from_hex(s.as_bytes()).ok())
        {
            if let Some(prior) = earlier.iter().find(|p| p.head == old && !p.discarded) {
                return Some(*prior);
            }
        }
        earlier.iter().rev().find(|v| !v.discarded).copied()
    }

    pub fn current(&self, n: Option<usize>) -> Result<PatchSet> {
        let version = match n {
            Some(n) => {
                let discarded = || Issue::new(1, "discarded", "this patch set was discarded");
                if let Some(version) = self.versions.iter().find(|ps| ps.number == n) {
                    if version.discarded {
                        return Err(discarded());
                    }
                    return Ok(*version);
                }
                let stored = crate::change::store::PatchNumbers::read(&self.change);
                if stored.frozen && n > 0 && n as u64 <= stored.high {
                    return Err(discarded());
                }
                None
            }
            None => self.selected(),
        };
        version.copied().ok_or_else(|| {
            Issue::new(
                1,
                "not-a-version",
                "no saved work at this patch-set position",
            )
        })
    }

    pub fn patch(&self, head: ObjectId) -> Result<PatchSet> {
        self.versions
            .iter()
            .find(|ps| ps.head == head)
            .copied()
            .ok_or_else(|| Issue::new(1, "not-a-version", "head is not a recorded patch set"))
    }
}

/// Every readable Change, and one warning line for each entry that cannot be read. One broken entry
/// blocks the operations on that Change only; the others stay usable.
pub(super) fn load_all(ctx: &Ctx, include_closed: bool) -> Result<(Vec<Subject>, Vec<String>)> {
    let (subjects, broken) = scan(ctx, include_closed)?;
    Ok((subjects, broken.into_iter().map(|(_, line)| line).collect()))
}

/// The readable Changes, and the ID with the warning line of each unreadable entry.
type Scanned = (Vec<Subject>, Vec<(String, String)>);

/// `load_all` with the ID of each unreadable entry next to its warning line.
pub(super) fn scan(ctx: &Ctx, include_closed: bool) -> Result<Scanned> {
    let mut ids = ctx.ids(LIVE)?;
    if ids.len() > 2000 {
        return Err(Issue::incomplete("too many Changes to read"));
    }
    // Closed Changes do not use the open Change budget, but a saved
    // head can still belong to one of them.
    if include_closed {
        ids.extend(ctx.ids(CLOSED)?);
    }
    let mut subjects = Vec::new();
    let mut warnings = Vec::new();
    for id in &ids {
        match ctx
            .load(id)
            .map_err(Issue::from)
            .and_then(|change| Subject::load(ctx, change))
        {
            Ok(subject) => subjects.push(subject),
            Err(issue) if issue.message.starts_with("Change ") => {
                warnings.push((id.clone(), issue.message))
            }
            Err(issue) => warnings.push((id.clone(), format!("Change {id}: {}", issue.message))),
        }
    }
    Ok((subjects, warnings))
}

/// A gate (a decision that others depend on) cannot skip an unreadable entry that may be the parent it looks for:
/// the warning line of the first open Change that records `head` as a head of its own (the head ref, a predecessor ref
/// or the new head of an edge; the base fact is not a head), or whose heads cannot be read at all.
pub(super) fn unreadable_holding(ctx: &Ctx, head: ObjectId) -> Result<Option<String>> {
    for (id, line) in scan(ctx, false)?.1 {
        let mut heads = BTreeSet::new();
        if let Some(tip) = ctx.reference(&format!("{LIVE}{id}/head"))? {
            heads.insert(tip);
        }
        for (_, pred) in ctx.refs_below(&format!("{LIVE}{id}/pred/"))? {
            heads.insert(pred);
        }
        if let Ok(change) = ctx.load_for_evidence(&id) {
            heads.insert(change.head);
            heads.extend(
                change
                    .facts("edge")
                    .filter_map(|edge| oid(text(edge, "new"))),
            );
        } else if heads.is_empty() {
            return Ok(Some(line));
        }
        if heads.contains(&head) {
            return Ok(Some(line));
        }
    }
    Ok(None)
}

pub(super) fn subjects(ctx: &Ctx, include_closed: bool) -> Result<Vec<Subject>> {
    Ok(load_all(ctx, include_closed)?.0)
}

pub(super) fn commit(ctx: &Ctx, rev: &str) -> Result<ObjectId> {
    if rev.is_empty() || rev.len() > 4096 {
        return Err(Issue::new(1, "not-a-change", "invalid revision"));
    }
    ctx.repo
        .rev_parse_single(rev.as_bytes())
        .ok()
        .and_then(|item| item.object().ok())
        .and_then(|item| item.peel_to_kind(gix::objs::Kind::Commit).ok())
        .map(|item| item.id)
        .ok_or_else(|| Issue::new(1, "not-a-change", "revision does not name a commit"))
}

pub(super) fn resolve(ctx: &Ctx, input: Option<&str>) -> Result<Subject> {
    resolve_for(ctx, input, Access::Read)
}

/// For a command that changes the review or the Change: see `Ctx::resolve_for_write`.
pub(super) fn resolve_for_write(ctx: &Ctx, input: Option<&str>) -> Result<Subject> {
    resolve_for(ctx, input, Access::Write)
}

fn resolve_for(ctx: &Ctx, input: Option<&str>, access: Access) -> Result<Subject> {
    let typed = input.unwrap_or("HEAD");
    let explicit = typed.strip_prefix("change:").or_else(|| {
        id::normalize(typed)
            .filter(|id| id::is_canonical(id))
            .map(|_| typed)
    });
    let cid = if let Some(id) = explicit {
        ctx.resolve_for(id, access)?
    } else {
        let object = commit(ctx, typed)?;
        let found = super::super::lookup::locate(ctx, &object.to_string())?;
        if !found.unreadable.is_empty() {
            return Err(Issue::incomplete("Change membership could not be verified"));
        }
        found.change
    };
    Subject::load(ctx, ctx.load(&cid)?)
}

pub(super) fn require_unique(ctx: &Ctx, cid: &str, head: ObjectId) -> Result<()> {
    for subject in subjects(ctx, true)? {
        if subject.change.id != cid && subject.versions.iter().any(|ps| ps.head == head) {
            return Err(Issue::new(
                1,
                "ambiguous",
                "head is a patch set of multiple Changes",
            ));
        }
    }
    Ok(())
}
