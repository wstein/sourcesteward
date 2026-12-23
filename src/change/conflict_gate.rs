//! What a Change with a conflict may not do: land, be published or go to review while a conflict commit is in its
//! range, or while the range brings a left-over conflict marker; and no CLEAR moves over a conflict.
use std::collections::BTreeMap;

use gix::ObjectId;

use super::{conflict_records, proof, store::Ctx, Refusal, Result};
use crate::conflicts::record::{decode_path, State};
use crate::repo::is_ancestor;

/// Refuse when a conflict of `cid` is open in `base..tip`, or a marker line is new in that range.
pub(super) fn require_none(ctx: &Ctx, cid: &str, base: ObjectId, tip: ObjectId) -> Result<()> {
    let next = format!("stw change show {cid}");
    let mut open = Vec::new();
    for record in conflict_records::current(ctx, cid)? {
        if record.state == State::Open
            && is_ancestor(&ctx.repo, record.commit, tip)?
            && !is_ancestor(&ctx.repo, record.commit, base)?
        {
            let paths: Vec<String> = record
                .paths
                .iter()
                .filter_map(|p| decode_path(&p.path))
                .map(|p| String::from_utf8_lossy(&p).into_owned())
                .collect();
            open.push(format!(
                "{} in commit {}",
                paths.join(", "),
                &record.commit.to_string()[..12]
            ));
        }
    }
    if !open.is_empty() {
        return Err(Refusal::new(
            "conflicted",
            format!("{cid} has an open conflict: {}", open.join("; ")),
            next,
        ));
    }
    let files = new_markers(ctx, base, tip)?;
    if !files.is_empty() {
        return Err(Refusal::new(
            "conflict-markers",
            format!(
                "{cid} brings conflict marker lines of stw in {}; resolve them. An example of such a line passes when \
                 it is indented, or when anything else stands on the line",
                files.join(", ")
            ),
            next,
        ));
    }
    Ok(())
}

/// Whether a conflict arose or was resolved between the reviewed head `from` and `to`. A record of an undone rebase
/// counts too: the price is one more review.
pub(super) fn between(ctx: &Ctx, cid: &str, from: ObjectId, to: ObjectId) -> Result<bool> {
    for record in conflict_records::current(ctx, cid)? {
        if record.state == State::Dropped {
            continue;
        }
        let resolved_since = match record.resolved_by {
            Some(by) => is_ancestor(&ctx.repo, by, to)? && !is_ancestor(&ctx.repo, by, from)?,
            None => false,
        };
        let replayed = is_ancestor(&ctx.repo, record.source, from)?
            && !is_ancestor(&ctx.repo, record.source, to)?;
        if resolved_since || replayed {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A whole marker line: the first or last line of a block, with nothing after the numbers.
fn is_marker(line: &[u8]) -> bool {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let Some(&first) = line.first() else {
        return false;
    };
    let label: &[u8] = match first {
        b'<' => b" STW conflict ",
        b'>' => b" STW end ",
        _ => return false,
    };
    let run = line.iter().take_while(|byte| **byte == first).count();
    let Some(numbers) = line[run..].strip_prefix(label) else {
        return false;
    };
    let words: Vec<&[u8]> = numbers.split(|byte| *byte == b' ').collect();
    let number = |word: &[u8]| !word.is_empty() && word.iter().all(u8::is_ascii_digit);
    run >= 7
        && match words[..] {
            [n] => first == b'>' && number(n),
            [n, b"of", total] => number(n) && number(total),
            _ => false,
        }
}

/// The files of `base..tip` with a marker line that `base` did not have as often; a moved line is not new.
fn new_markers(ctx: &Ctx, base: ObjectId, tip: ObjectId) -> Result<Vec<String>> {
    let from = ctx
        .repo
        .merge_base(base, tip)?
        .map_or(base, |id| id.detach());
    let paths = proof::changed_paths(ctx, from, tip)?;
    let old = ctx.repo.find_commit(from)?.tree()?.id;
    let new = ctx.repo.find_commit(tip)?.tree()?.id;
    let mut seen: BTreeMap<Vec<u8>, i64> = BTreeMap::new();
    let mut found: Vec<(String, Vec<u8>)> = Vec::new();
    for path in &paths {
        for (tree, step) in [(old, -1), (new, 1)] {
            let tree = ctx.repo.find_tree(tree)?;
            let Some(entry) = tree.lookup_entry(path.split(|b| *b == b'/'))? else {
                continue;
            };
            if !entry.mode().is_blob() {
                continue;
            }
            let blob = entry.object()?;
            if crate::patch_id::is_binary(&blob.data) {
                continue;
            }
            for line in blob
                .data
                .split_inclusive(|b| *b == b'\n')
                .filter(|l| is_marker(l))
            {
                *seen.entry(line.to_vec()).or_default() += step;
                if step > 0 {
                    found.push((String::from_utf8_lossy(path).into_owned(), line.to_vec()));
                }
            }
        }
    }
    let mut files: Vec<String> = found
        .into_iter()
        .filter(|(_, line)| seen.get(line).is_some_and(|count| *count > 0))
        .map(|(path, _)| path)
        .collect();
    files.dedup();
    files.truncate(20);
    Ok(files)
}
