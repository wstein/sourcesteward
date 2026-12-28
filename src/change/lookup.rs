//! `stw change show` with a commit hash (D-20261215-01): the change that a commit belongs to, read-only.
//!
//! A record lists a commit when the commit lies on the first-parent line from the head of the change or
//! from one of its predecessors down to the base (at most [`WALK_LIMIT`] commits from each). That is
//! the proof. Below the head, what a default branch holds is listed that way only when its message names
//! the change (or it is work of a landed change, from its head down to its last base): a walk from a kept or
//! replaced head runs on into the history of that branch. A trailer `Stw-Id: ID` in
//! the last paragraph of the message is otherwise a claim that anyone can write: it names a change only
//! for a commit that no record lists, and it is shown beside the record in every case.
use std::collections::{BTreeMap, HashMap, HashSet};

use gix::bstr::ByteSlice;
use gix::ObjectId;

use super::membership::{Membership, Source};
use super::store::{Change, Ctx, CLOSED, LIVE};
use super::{defaults, id, printable, Refusal, Result};
use crate::output::short;
use crate::repo::shallow_boundary;

/// Commits that the walk from one tip of a change looks at.
const WALK_LIMIT: usize = 200;
/// Characters of a subject that are shown.
const SUBJECT_LIMIT: usize = 120;
/// The key of the trailer.
pub(super) const TRAILER: &[u8] = b"Stw-Id: ";

pub(super) enum Query {
    Id,
    Hash(String),
}

/// An id or a commit hash? The first character of an id is `G` to `Z` (never a hex digit), so the two
/// never overlap: text that starts with such a letter is read as an id, hex digits are a hash.
pub(super) fn classify(typed: &str) -> Result<Query> {
    let text = typed.trim();
    if id::normalize(text).is_some_and(|n| id::leads(&n)) {
        return Ok(Query::Id);
    }
    let hash =
        (id::PREFIX_MIN..=64).contains(&text.len()) && text.bytes().all(|c| c.is_ascii_hexdigit());
    if hash {
        return Ok(Query::Hash(text.to_ascii_lowercase()));
    }
    Err(Refusal::usage(
        "bad-id",
        format!(
            "{typed:?} is neither a change id nor a commit hash: an id looks like K7M39QW2X4TB (a prefix needs {min} characters), \
             a hash has at least {min} hex digits",
            min = id::PREFIX_MIN
        ),
        "stw change --all",
    ))
}

pub(super) struct Commit {
    pub id: ObjectId,
    pub subject: String,
    pub trailer_ids: Vec<String>,
}

fn read_commit(ctx: &Ctx, oid: ObjectId) -> Result<Option<Commit>> {
    let Ok(commit) = ctx.repo.find_commit(oid) else {
        return Ok(None);
    };
    let message = commit.message_raw()?;
    let subject: String = message
        .lines()
        .next()
        .map(|l| String::from_utf8_lossy(l).trim().to_string())
        .unwrap_or_default()
        .chars()
        .take(SUBJECT_LIMIT)
        .collect();
    Ok(Some(Commit {
        id: oid,
        subject: printable(&subject),
        trailer_ids: trailer_ids(message),
    }))
}

/// The ids that `Stw-Id` lines of the last paragraph name, in the order of the lines, each once. The
/// subject is no trailer, the value is a canonical id (nothing after it but blanks), the key is exact.
pub(super) fn trailer_ids(message: &[u8]) -> Vec<String> {
    let lines: Vec<&[u8]> = message
        .split(|c| *c == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l))
        .collect();
    let end = lines
        .iter()
        .rposition(|l| !l.trim_ascii().is_empty())
        .map_or(0, |i| i + 1);
    let lines = &lines[..end];
    let start = lines
        .iter()
        .rposition(|l| l.trim_ascii().is_empty())
        .map_or(0, |i| i + 1);
    // a message of one paragraph has a subject and no trailers
    if start == 0 {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    for line in &lines[start..] {
        let Some(value) = line.strip_prefix(TRAILER) else {
            continue;
        };
        let value = value.trim_end_with(|c| c == ' ' || c == '\t');
        let Ok(value) = std::str::from_utf8(value) else {
            continue;
        };
        if id::is_canonical(value) && !out.iter().any(|seen| seen == value) {
            out.push(value.to_string());
        }
    }
    out
}

/// The commit that a hash or an abbreviation of at least four digits names. Only commits count: a
/// tree or blob that shares the digits does not make the abbreviation ambiguous.
fn find_commit(ctx: &Ctx, hex: &str) -> Result<Commit> {
    let unknown = || Refusal::new("not-found", format!("no commit {hex}"), "stw change --all");
    let Ok(prefix) = gix::hash::Prefix::from_hex(hex) else {
        return Err(unknown());
    };
    let mut candidates: HashSet<ObjectId> = HashSet::new();
    let found = ctx
        .repo
        .objects
        .lookup_prefix(prefix, Some(&mut candidates))
        .map_err(|e| Refusal::failed(e.to_string()))?;
    let oid = match found {
        None => return Err(unknown()),
        Some(Ok(oid)) => oid,
        Some(Err(())) => {
            let mut commits = Vec::new();
            for oid in candidates {
                if let Some(commit) = read_commit(ctx, oid)? {
                    commits.push(commit);
                }
            }
            commits.sort_by_key(|c| c.id.to_string());
            match commits.len() {
                0 => return Err(unknown()),
                1 => return Ok(commits.remove(0)),
                _ => {
                    let list: Vec<String> = commits
                        .iter()
                        .take(8)
                        .map(|c| format!("{} {}", short(&c.id.to_string()), c.subject))
                        .collect();
                    return Err(Refusal::new(
                        "ambiguous-commit",
                        format!(
                            "{hex} matches {} commits: {}",
                            commits.len(),
                            list.join("; ")
                        ),
                        "stw change show LONGER-HASH",
                    ));
                }
            }
        }
    };
    read_commit(ctx, oid)?.ok_or_else(|| {
        Refusal::new(
            "not-found",
            format!("{hex} is no commit"),
            "stw change --all",
        )
    })
}

/// What one run has already read for the walks: the predecessor tips of a record and the first parent of a
/// commit. The overview asks every record about every commit of every open change, so without it the same
/// refs and objects are read again and again. It lives as long as the run and is never stored.
#[derive(Default)]
pub(super) struct WalkMemo {
    tips: HashMap<String, Vec<ObjectId>>,
    parents: HashMap<ObjectId, Option<ObjectId>>,
    /// What the default branches hold, local and remote-tracking; read when a walk first needs it.
    on_default: Option<HashSet<ObjectId>>,
}

/// May a walk of the record list `commit`? The head of the change is the record's own word, and so is what a landed
/// change holds from its head down to its last base. Any other commit of a default branch needs a `Stw-Id` line that
/// names the change. `deadline` bounds the first read of the default branches.
fn may_list(
    ctx: &Ctx,
    change: &Change,
    commit: ObjectId,
    deadline: Option<std::time::Instant>,
    memo: &mut WalkMemo,
) -> Result<bool> {
    if commit == change.head {
        return Ok(true);
    }
    let found = ctx.repo.find_commit(commit)?;
    if trailer_ids(found.message_raw()?).contains(&change.id) {
        return Ok(true);
    }
    let held = match &mut memo.on_default {
        Some(held) => held,
        unread => unread.insert(on_default_branches(ctx, deadline)?),
    };
    Ok(!held.contains(&commit) || landed_work(ctx, change, commit, memo)?)
}

/// Is `commit` work of a landed change: on the first-parent line from its head down to its last base? A head whose
/// line does not reach that base holds none.
fn landed_work(ctx: &Ctx, change: &Change, commit: ObjectId, memo: &mut WalkMemo) -> Result<bool> {
    if change.status() != "landed" {
        return Ok(false);
    }
    let Ok(last) = change.base() else {
        return Ok(false);
    };
    let mut current = change.head;
    let mut found = false;
    for _ in 0..WALK_LIMIT {
        if current == last {
            return Ok(found);
        }
        found |= current == commit;
        match first_parent(ctx, current, memo) {
            Some(Some(parent)) => current = parent,
            _ => break,
        }
    }
    Ok(false)
}

/// Every commit that a default branch reaches; a shallow clone ends where git ends it.
fn on_default_branches(
    ctx: &Ctx,
    deadline: Option<std::time::Instant>,
) -> Result<HashSet<ObjectId>> {
    let names = defaults::default_names(ctx)?;
    let mut next = defaults::default_tips(ctx, &names)?;
    next.extend(defaults::remote_default_tips(ctx, &names)?);
    let shallow = shallow_boundary(&ctx.repo)?;
    let mut held = HashSet::new();
    while let Some(id) = next.pop() {
        if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
            return Err(Refusal::failed("recorded ownership walk is incomplete"));
        }
        if !held.insert(id) || shallow.contains(&id) {
            continue;
        }
        next.extend(ctx.repo.find_commit(id)?.parent_ids().map(|p| p.detach()));
    }
    Ok(held)
}

/// Where the walks of a record start (head, predecessors, replaced heads, kept commits) and where they end (every
/// base the record ever had).
pub(super) fn tips_and_bases(
    ctx: &Ctx,
    change: &Change,
    memo: &mut WalkMemo,
) -> Result<(Vec<ObjectId>, HashSet<ObjectId>)> {
    let bases: HashSet<ObjectId> = change
        .facts("base")
        .filter_map(|f| f["v"].as_str())
        .filter_map(|v| ObjectId::from_hex(v.as_bytes()).ok())
        .collect();
    let namespace = if change.closed { CLOSED } else { LIVE };
    let mut tips = vec![change.head];
    let prefix = format!("{namespace}{}/pred/", change.id);
    if !memo.tips.contains_key(&prefix) {
        let read = ctx.refs_below(&prefix)?;
        memo.tips.insert(
            prefix.clone(),
            read.into_iter().map(|(_, tip)| tip).collect(),
        );
    }
    tips.extend(memo.tips.get(&prefix).into_iter().flatten().copied());
    for fact in change.facts("edge").filter(|e| e["kind"] != "commit") {
        tips.extend(
            fact["old"]
                .as_str()
                .and_then(|s| ObjectId::from_hex(s.as_bytes()).ok()),
        );
    }
    for fact in change.facts("kept") {
        tips.extend(
            fact["v"]
                .as_str()
                .and_then(|s| ObjectId::from_hex(s.as_bytes()).ok()),
        );
    }
    Ok((tips, bases))
}

/// The commits that one walk of a record lists, from each tip down to a base along first parents (see [`may_list`]).
pub(super) fn walked(ctx: &Ctx, change: &Change, memo: &mut WalkMemo) -> Result<Vec<ObjectId>> {
    change.base()?;
    let (tips, bases) = tips_and_bases(ctx, change, memo)?;
    let mut out = Vec::new();
    for tip in tips {
        let mut current = tip;
        for _ in 0..WALK_LIMIT {
            if bases.contains(&current) {
                break;
            }
            let Some(parent) = first_parent(ctx, current, memo) else {
                break;
            };
            if may_list(ctx, change, current, None, memo)? {
                out.push(current);
            }
            match parent {
                Some(parent) => current = parent,
                None => break,
            }
        }
    }
    Ok(out)
}

/// The first parent of a commit, remembered; `None`: the commit cannot be read (not remembered).
fn first_parent(ctx: &Ctx, commit: ObjectId, memo: &mut WalkMemo) -> Option<Option<ObjectId>> {
    if let Some(parent) = memo.parents.get(&commit) {
        return Some(*parent);
    }
    let parent = ctx
        .repo
        .find_commit(commit)
        .ok()?
        .parent_ids()
        .next()
        .map(|p| p.detach());
    memo.parents.insert(commit, parent);
    Some(parent)
}

/// Where a change lists a commit: its head and predecessors down to a base, along first parents. Every base the
/// record ever had ends a walk: after a rebase the old line runs into the old base, and what lies below it belongs to
/// the target.
/// The overview must distinguish absence from an incomplete competing walk.
pub(super) fn lists_before(
    ctx: &Ctx,
    change: &Change,
    wanted: ObjectId,
    deadline: Option<std::time::Instant>,
    memo: &mut WalkMemo,
) -> Result<bool> {
    // Even an unreadable predecessor cannot claim work on a default branch
    // without the trailer or landed range that may_list requires.
    let incomplete = |memo: &mut WalkMemo| {
        if may_list(ctx, change, wanted, deadline, memo)? {
            Err(Refusal::failed("recorded ownership walk is incomplete"))
        } else {
            Ok(false)
        }
    };
    let valid_base = if deadline.is_some() {
        change.base().is_ok()
    } else {
        change.base()?;
        true
    };
    let (tips, bases) = tips_and_bases(ctx, change, memo)?;
    for tip in tips {
        let mut current = tip;
        // Status may prove an unrelated tip absent even when its recorded
        // base is stale. Beyond the ownership limit we only prove absence;
        // a possible competing claim beyond that limit remains unknown.
        let limit = if deadline.is_some() {
            10_000
        } else {
            WALK_LIMIT
        };
        for step in 0..limit {
            if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
                return incomplete(memo);
            }
            if bases.contains(&current) {
                break;
            }
            if current == wanted {
                if deadline.is_some() && (step >= WALK_LIMIT || !valid_base) {
                    return incomplete(memo);
                }
                return may_list(ctx, change, wanted, deadline, memo);
            }
            let Some(parent) = first_parent(ctx, current, memo) else {
                if deadline.is_some() {
                    return incomplete(memo);
                }
                break;
            };
            match parent {
                Some(parent) => current = parent,
                None => {
                    current = ObjectId::null(current.kind());
                    break;
                }
            }
        }
        if deadline.is_some() && !current.is_null() && !bases.contains(&current) {
            return incomplete(memo);
        }
    }
    Ok(false)
}

pub(super) struct Found {
    pub change: String,
    /// `record`: a record lists the commit; `trailer`: the message names the change.
    pub via: Vec<&'static str>,
    pub commit: Commit,
    /// Records that could not be read: one of them may list the commit.
    pub unreadable: Vec<String>,
    /// Ids of the trailer that are not the change: with a record, or without.
    pub other_trailers: Vec<(String, bool)>,
}

/// The change of a commit, or a refusal that says why there is none.
pub(super) fn locate(ctx: &Ctx, hex: &str) -> Result<Found> {
    let commit = find_commit(ctx, hex)?;
    let membership = Membership::read(ctx)?;
    let owner = membership.of(ctx, commit.id)?;
    let readable = membership.readable();
    let unreadable: Vec<String> = membership.unreadable().to_vec();
    let mut via: BTreeMap<String, Vec<&'static str>> = BTreeMap::new();
    match owner.source {
        Source::Unknown => {}
        Source::Trailer => {
            for cid in owner.ids.iter().filter(|c| readable.contains(*c)) {
                via.insert(cid.clone(), vec!["trailer"]);
            }
        }
        Source::Landed | Source::Saved | Source::Derived => {
            for cid in owner.ids {
                let also = commit.trailer_ids.contains(&cid);
                via.insert(
                    cid,
                    if also {
                        vec!["record", "trailer"]
                    } else {
                        vec!["record"]
                    },
                );
            }
        }
    }
    let label = short(&commit.id.to_string()).to_string();
    let named: Vec<String> = via.keys().cloned().collect();
    let other_trailers: Vec<(String, bool)> = commit
        .trailer_ids
        .iter()
        .filter(|c| !named.contains(c))
        .map(|c| (c.clone(), readable.contains(c)))
        .collect();
    let mut notes = String::new();
    for (cid, has_record) in &other_trailers {
        notes.push_str(&if *has_record {
            format!("; its trailer names {cid}, which does not list it")
        } else {
            format!("; its trailer names {cid}, for which no record can be read")
        });
    }
    if !unreadable.is_empty() {
        notes.push_str(&format!("; unreadable records: {}", unreadable.join(", ")));
    }
    match via.len() {
        0 => Err(Refusal::new(
            "no-change",
            format!("commit {label} is in no change{notes}"),
            "stw change --all",
        )),
        1 => {
            let (change, via) = via.into_iter().next().expect("one change");
            Ok(Found {
                change,
                via,
                commit,
                unreadable,
                other_trailers,
            })
        }
        _ => {
            let list: Vec<String> = via
                .iter()
                .map(|(cid, v)| format!("{cid} ({})", v.join(", ")))
                .collect();
            Err(Refusal::new(
                "ambiguous-change",
                format!(
                    "commit {label} belongs to {} changes: {}{notes}",
                    via.len(),
                    list.join(", ")
                ),
                format!("stw change show {}", via.keys().next().expect("a change")),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "K7M39QW2X4TB";

    #[test]
    fn the_read_of_the_default_branches_stops_at_the_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let repo = gix::init(dir.path()).unwrap();
        let author = gix::actor::SignatureRef {
            name: "T".into(),
            email: "t@example.com".into(),
            time: "0 +0000",
        };
        let tree = repo.empty_tree().id().detach();
        let tip = repo
            .commit_as(
                author,
                author,
                "refs/heads/main",
                "one",
                tree,
                None::<ObjectId>,
            )
            .unwrap()
            .detach();
        let Ok(ctx) = Ctx::open(dir.path()) else {
            panic!("the new repository opens");
        };
        let other = repo
            .commit_as(author, author, "refs/heads/side", "other", tree, [tip])
            .unwrap()
            .detach();
        let change = Change {
            id: ID.into(),
            meta: serde_json::json!({"facts": [{"k": "base", "v": tip.to_string()}]}),
            meta_oid: None,
            head: tip,
            closed: false,
            local: Default::default(),
        };
        let mut memo = WalkMemo::default();
        assert!(matches!(
            lists_before(&ctx, &change, other, None, &mut memo),
            Ok(false)
        ));
        assert!(memo.on_default.is_none());
        let past = std::time::Instant::now();
        assert!(on_default_branches(&ctx, Some(past)).is_err());
        assert!(on_default_branches(&ctx, None).is_ok_and(|held| held.contains(&tip)));
    }

    #[test]
    fn a_trailer_value_of_12_to_64_characters_is_an_id() {
        let ids = |m: &str| trailer_ids(m.as_bytes());
        let (long, too_long) = (
            format!("K{}", "7".repeat(63)),
            format!("K{}", "7".repeat(64)),
        );
        assert_eq!(ids("s\n\nStw-Id: K7M39QW2X4TB"), ["K7M39QW2X4TB"]);
        assert_eq!(ids("s\n\nStw-Id: K7M39QW2X4TB0"), ["K7M39QW2X4TB0"]);
        assert_eq!(ids(&format!("s\n\nStw-Id: {long}")), [long.as_str()]);
        for bad in ["K7M39QW2X4T".to_string(), too_long] {
            assert!(ids(&format!("s\n\nStw-Id: {bad}")).is_empty(), "{bad}");
        }
    }

    #[test]
    fn only_canonical_lines_of_the_last_paragraph_count() {
        let ok = |m: &str| trailer_ids(m.as_bytes());
        assert_eq!(ok(&format!("s\n\nb\n\nStw-Id: {ID}")), [ID]);
        assert_eq!(ok(&format!("s\n\nStw-Id: {ID}\n")), [ID]);
        assert_eq!(ok(&format!("s\r\n\r\nStw-Id: {ID} \t\r\n")), [ID]);
        assert_eq!(
            ok(&format!(
                "s\n\nA: b\nStw-Id: {ID}\nStw-Id: {ID}\nStw-Id: P2WQ8F1C0D9E"
            )),
            [ID, "P2WQ8F1C0D9E"]
        );
        for bad in [
            format!("Stw-Id: {ID}"),
            format!("s\n\nStw-Id: {ID}\n\ntail"),
            format!("s\n\nStw-Id: {}", ID.to_lowercase()),
            format!("s\n\nStw-Id: {ID}U"),
            format!("s\n\nStw-Id:  {ID}"),
            format!("s\n\nStw-Id: {ID} x"),
            format!("s\n\nstw-id: {ID}"),
            format!("s\n\nStw-Id: {}\u{0}", ID),
            String::new(),
            "\n\n".to_string(),
        ] {
            assert!(ok(&bad).is_empty(), "{bad:?}");
        }
        assert!(trailer_ids(b"s\n\nStw-Id: \xff\xfe").is_empty());
    }

    #[test]
    fn ids_and_hashes_are_told_apart_by_the_first_character() {
        let kind = |t: &str| match classify(t) {
            Ok(Query::Id) => "id",
            Ok(Query::Hash(_)) => "hash",
            Err(_) => "bad",
        };
        for (typed, expected) in [
            ("K7M3", "id"),
            ("k7m39qw2x4tb", "id"),
            ("zzzz", "id"),
            ("dead", "hash"),
            ("DEADBEEF", "hash"),
            ("0123", "hash"),
            ("abc", "bad"),
            ("K7M", "bad"),
            ("lolo", "bad"),
            ("K7MU", "bad"),
            ("dea d", "bad"),
        ] {
            assert_eq!(kind(typed), expected, "{typed}");
        }
        assert!(matches!(classify(" DEAD "), Ok(Query::Hash(h)) if h == "dead"));
        assert_eq!(kind(&"a".repeat(64)), "hash");
        assert_eq!(kind(&"a".repeat(65)), "bad");
    }
}
