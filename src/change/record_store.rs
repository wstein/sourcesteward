//! The one V1 dependency of the file commands. `stw change commit` publishes the index after it
//! moved HEAD; a run killed in between is repaired here before anything reads or writes the index.
//! Delete this file when `record commit` owns that step.
use std::path::{Path, PathBuf};

use super::store::Ctx;
use super::trailer::index;

/// The root and the Git directory of the worktree at `cwd`. With `repair` an interrupted commit is
/// repaired; without, which must write nothing, one refuses.
pub(crate) fn worktree(cwd: &Path, repair: bool) -> Result<(PathBuf, PathBuf), [String; 3]> {
    let parts = |r: super::report::Refusal| [r.code.to_string(), r.message, r.next];
    let ctx = Ctx::open(cwd).map_err(parts)?;
    let admin = ctx.repo.git_dir().to_path_buf();
    let admin = admin.canonicalize().unwrap_or(admin);
    if repair {
        index::recover(&ctx, &ctx.top, &admin).map_err(parts)?;
    } else if index::waiting(&admin) {
        return Err([
            "commit-interrupted".into(),
            "An interrupted commit waits to be repaired; run the command without --dry-run.".into(),
            "stw status".into(),
        ]);
    }
    Ok((ctx.top, admin))
}
