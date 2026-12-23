//! Which change ends at a commit: the one whose record has it as head and has commits of its own.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use gix::ObjectId;

use super::store::{Ctx, CLOSED, LIVE};
use super::trailer::{canonical_line, key_lines};

/// For every commit of `shas` that is the last commit of a change: the id of that change. A change without a commit of
/// its own (head is its base) and an abandoned one do not count. A commit with a `Stw-Id` line is given only to the
/// change the line names, and to none when it has lines of two changes. Without a line the single change counts,
/// none among several. A record that cannot be read is left out.
pub(crate) fn ending_at(dir: &Path, shas: &BTreeSet<ObjectId>) -> BTreeMap<ObjectId, String> {
    let Ok(ctx) = Ctx::open(dir) else {
        return BTreeMap::new();
    };
    let mut found: BTreeMap<ObjectId, Vec<String>> = BTreeMap::new();
    for namespace in [LIVE, CLOSED] {
        let Ok(platform) = ctx.repo.references() else {
            continue;
        };
        let Ok(refs) = platform.prefixed(namespace) else {
            continue;
        };
        for reference in refs.flatten() {
            let name = reference.name().as_bstr().to_string();
            let Some(cid) = name
                .strip_prefix(namespace)
                .and_then(|rest| rest.strip_suffix("/head"))
            else {
                continue;
            };
            let Some(head) = reference.target().try_id().map(ToOwned::to_owned) else {
                continue;
            };
            if !shas.contains(&head) {
                continue;
            }
            let Ok(change) = ctx.load(cid) else { continue };
            if change.status() == "abandoned" || change.base().is_ok_and(|base| base == head) {
                continue;
            }
            found.entry(head).or_default().push(change.id);
        }
    }
    found
        .into_iter()
        .filter_map(|(sha, ids)| {
            let commit = ctx.repo.find_commit(sha).ok()?;
            let lines = key_lines(commit.message_raw().ok()?);
            let mut named = ids.iter().filter(|id| match lines.first() {
                Some(line) => lines.len() == 1 && *line == canonical_line(id),
                None => ids.len() == 1,
            });
            Some((sha, named.next()?.clone()))
        })
        .collect()
}
