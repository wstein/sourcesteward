//! Run Git's rerere in a disposable repository. The active conflict records
//! supply the examples: undo removes authority to teach a solution, including
//! after a crash. Neither a real index nor a user's rr-cache is an input.
use super::*;
use crate::conflicts::record::State;
use std::fs;

fn reuse(ctx: &Ctx, file: &File, markers: &[u8], answer: &[u8]) -> Option<Vec<u8>> {
    let dir = tempfile::tempdir().ok()?;
    let root = dir.path().canonicalize().ok()?;
    let admin = root.join(".git");
    fs::create_dir_all(admin.join("objects")).ok()?;
    fs::create_dir_all(admin.join("refs/heads")).ok()?;
    fs::write(admin.join("HEAD"), "ref: refs/heads/scratch\n").ok()?;
    let scratch = crate::repo::open_isolated(&root).ok()?;
    let mut stages = String::new();
    for (i, term) in file.record.terms.terms().iter().enumerate() {
        let side = term.side?;
        let data = ctx.repo.find_blob(side.oid).ok()?;
        let blob = scratch.write_blob(&data.data).ok()?;
        let stage = *[2, 1, 3].get(i)?;
        writeln!(stages, "100644 {blob} {stage}\tfile").ok()?;
    }
    let path = root.join("file");
    let run = |op, input| {
        git_runner::shared()
            .run_with_stdin(&root, Op::Worktree(op), input)
            .ok()
    };
    let conflict = || {
        fs::write(&path, markers).ok()?;
        run(WorktreeOp::ResolutionStages, Some(stages.as_bytes()))?;
        run(WorktreeOp::ReuseResolution, None)
    };
    conflict()?;
    fs::write(&path, answer).ok()?;
    run(WorktreeOp::ReuseResolution, None)?;
    conflict()?;
    let result = fs::read(&path).ok()?;
    (result == answer).then_some(result)
}

// Only replay a whole, unambiguous text conflict. Different bases, swapped
// sides or two different answers for the same input require a human.
pub(super) fn replay(ctx: &Ctx, files: &[File]) -> Option<BTreeMap<String, (u16, ObjectId)>> {
    let records = conflict_records::all(ctx).ok()?;
    let mut solved = BTreeMap::new();
    for file in files {
        let document = file.view.as_ref()?;
        let markers = document.for_rerere()?;
        let terms = file.record.terms.terms();
        if terms.len() != 3 || !file.also.is_empty() {
            return None;
        }
        let sides: Vec<_> = terms.iter().map(|one| one.side).collect();
        if sides
            .iter()
            .any(|side| side.is_none_or(|s| s.mode != 0o100644))
        {
            return None;
        }
        let mut answer = None;
        for record in &records {
            if record.state != State::Resolved
                || !record.paths.iter().any(|p| {
                    p.path == file.record.path
                        && p.terms
                            .terms()
                            .iter()
                            .map(|s| s.side)
                            .eq(sides.iter().copied())
                })
            {
                continue;
            }
            let change = ctx.load(&record.change).ok()?;
            let commit = record.resolved_by?;
            if !crate::repo::is_ancestor(&ctx.repo, commit, change.head).ok()? {
                continue;
            }
            let tree = tree_of(&ctx.repo, commit).ok()?;
            let solution = entry(&ctx.repo, tree, &file.path).ok()??;
            if solution.0 != 0o100644 || answer.is_some_and(|prior| prior != solution) {
                return None;
            }
            answer = Some(solution);
        }
        let solution = answer?;
        let blob = ctx.repo.find_blob(solution.1).ok()?;
        let edited = reuse(ctx, file, &markers, &blob.data)?;
        document.read_back(&edited).ok()?;
        solved.insert(file.path.clone(), solution);
    }
    Some(solved)
}
