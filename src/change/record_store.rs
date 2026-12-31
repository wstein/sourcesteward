//! The one V1 dependency of the file commands. `stw change commit` publishes the index after it
//! moved HEAD; a run killed in between is repaired here before anything reads or writes the index.
//! Delete this file when `record commit` owns that step.
use std::path::{Path, PathBuf};

use super::store::Ctx;
use super::trailer::index;

/// The root and the Git directory of the worktree at `cwd`, with an interrupted commit repaired.
pub(crate) fn repaired_worktree(cwd: &Path) -> Result<(PathBuf, PathBuf), [String; 3]> {
    let parts = |r: super::report::Refusal| [r.code.to_string(), r.message, r.next];
    let ctx = Ctx::open(cwd).map_err(parts)?;
    let admin = ctx.repo.git_dir().to_path_buf();
    let admin = admin.canonicalize().unwrap_or(admin);
    index::recover(&ctx, &ctx.top, &admin).map_err(parts)?;
    Ok((ctx.top, admin))
}
