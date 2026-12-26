//! Run Git's rerere in a disposable repository. The active conflict records
//! supply the examples: undo removes authority to teach a solution, including
//! after a crash. Neither a real index nor a user's rr-cache is an input.
use super::*;
use crate::conflicts::record::State;
use std::fs;

use crate::conflicts::text::Block;

fn markers(block: &Block) -> Option<Vec<u8>> {
    let [ours, _, theirs] = block.terms.terms() else {
        return None;
    };
    if [ours, theirs]
        .iter()
        .any(|side| !side.is_empty() && !side.ends_with(b"\n"))
    {
        return None;
    }
    Some(
        [
            b"<<<<<<< ours\n".as_slice(),
            ours,
            b"=======\n",
            theirs,
            b">>>>>>> theirs\n",
        ]
        .concat(),
    )
}

/// Teach the old conflict, then let Git identify and solve the new one.
/// A private index per gap avoids giving one file's answer to another.
fn reuse(old: &Block, answer: &[u8], current: &Block) -> Option<Vec<u8>> {
    let dir = tempfile::tempdir().ok()?;
    let root = dir.path().canonicalize().ok()?;
    let admin = root.join(".git");
    fs::create_dir_all(admin.join("objects")).ok()?;
    fs::create_dir_all(admin.join("refs/heads")).ok()?;
    fs::write(admin.join("HEAD"), "ref: refs/heads/scratch\n").ok()?;
    let scratch = crate::repo::open_isolated(&root).ok()?;
    let path = root.join("file");
    let run = |op, input: Option<&[u8]>| {
        git_runner::shared()
            .run_with_stdin(&root, Op::Worktree(op), input)
            .ok()
    };
    let conflict = |block: &Block| {
        let mut stages = String::new();
        for (stage, data) in [2, 1, 3].into_iter().zip(block.terms.terms()) {
            let blob = scratch.write_blob(data).ok()?;
            writeln!(stages, "100644 {blob} {stage}\tfile").ok()?;
        }
        fs::write(&path, markers(block)?).ok()?;
        run(WorktreeOp::ResolutionStages, Some(stages.as_bytes()))?;
        run(WorktreeOp::ReuseResolution, None)
    };
    conflict(old)?;
    fs::write(&path, answer).ok()?;
    run(WorktreeOp::ReuseResolution, None)?;
    conflict(current)?;
    let result = fs::read(&path).ok()?;
    (result == answer).then_some(result)
}

/// Only ordinary, non-executable files have a single safe replay mode here.
fn regular(path: &PathRecord) -> bool {
    let terms = path.terms.terms();
    terms.len() == 3
        && terms
            .iter()
            .all(|one| one.side.is_some_and(|s| s.mode == 0o100644))
}

fn answer_for(ctx: &Ctx, records: &[Record], file: &File, block: &Block) -> Option<Vec<u8>> {
    let mut answer = None;
    for record in records.iter().filter(|r| r.state == State::Resolved) {
        let Some(old) = record
            .paths
            .iter()
            .find(|p| p.path == file.record.path && regular(p))
        else {
            continue;
        };
        let original = view(&ctx.repo, &old.terms).ok()??;
        // Git normalizes the order of the sides and drops the base. SourceSteward
        // keeps all three, in order, so a change of meaning cannot silently match.
        if !original.blocks().any(|prior| prior.terms == block.terms) {
            continue;
        }
        let change = ctx.load(&record.change).ok()?;
        let commit = record.resolved_by?;
        let pairs = change
            .facts("edge")
            .filter_map(|edge| Some((oid(&edge["new"])?, oid(&edge["restores"])?)))
            .collect::<Vec<_>>();
        let mut active = false;
        for id in copies(&pairs, commit) {
            if ctx.repo.try_find_header(id).ok()?.is_some()
                && crate::repo::is_ancestor(&ctx.repo, id, change.head).ok()?
            {
                active = true;
                break;
            }
        }
        if !active {
            continue;
        }
        let tree = tree_of(&ctx.repo, commit).ok()?;
        let (mode, solution) = entry(&ctx.repo, tree, &file.path).ok()??;
        if mode != 0o100644 {
            return None;
        }
        let blob = ctx.repo.find_blob(solution).ok()?;
        let answers = original.answers(&blob.data)?;
        for (prior, edit) in original.blocks().zip(answers) {
            if prior.terms != block.terms {
                continue;
            }
            if answer.as_ref().is_some_and(|other| other != &edit) {
                return None;
            }
            if answer.is_none() {
                answer = Some(reuse(prior, &edit, block)?);
            }
        }
    }
    answer
}

pub(super) struct Replay {
    pub(super) changed: BTreeMap<String, (u16, ObjectId)>,
    pub(super) complete: bool,
}

pub(super) fn replay(ctx: &Ctx, pending: &Record, files: &[File]) -> Option<Replay> {
    // Undo restores this very conflict. Opening it must let the user
    // replace the answer, even if a different Change still teaches it.
    if pending.state == State::Resolved {
        return None;
    }
    let records = conflict_records::all(ctx).ok()?;
    let mut changed = BTreeMap::new();
    let mut complete = true;
    for file in files {
        let Some(document) = &file.view else {
            complete = false;
            continue;
        };
        if !regular(&file.record) || !file.also.is_empty() {
            complete = false;
            continue;
        }
        let answers = document
            .blocks()
            .map(|block| answer_for(ctx, &records, file, block))
            .collect::<Vec<_>>();
        complete &= answers.iter().all(Option::is_some);
        if answers.iter().all(Option::is_none) {
            continue;
        }
        let result = document.with_answers(&answers)?;
        let blob = ctx.repo.write_blob(result).ok()?.detach();
        changed.insert(file.path.clone(), (0o100644, blob));
    }
    (!changed.is_empty()).then_some(Replay { changed, complete })
}
