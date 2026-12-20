//! CLI arguments, help and handlers for prove.
use super::*;

pub(super) const PROVE_HELP: &str = "\
New in stw (no Go counterpart). ALT is the old branch or head, NEU the new one (one revision each, not a range).
Eight checks, all must hold: (1) `git range-diff` shows `=` for every commit at the same position; (2) the patch-id of
every commit is equal, old against new; (3) the patch-id of `BASE...HEAD` is equal; (4) no merge commit in the new range;
(5) the same set of changed paths; (6) author and committer of every new commit are user.name <user.email> of the Git
configuration (read only); (7) every Co-Authored-By line of an old commit is in the new commit at the same position;
(8) no session link in the new commit texts. The old base is the
merge base of ALT and NEU, or, with --old-parent REV, REV (the old parent of ALT, which must be an ancestor of it: a child
branch whose parent was rebased). The new base is the same commit (a rewrite on the same base) or, with --base BASIS, BASIS
(a rebase onto it; BASIS must be an ancestor of NEU). A step that could not run is `unknown` and the verdict is `not
proved`. Only for `proved` the last line is `Carried-over: from=<ALT> to=<NEU> patch-id=<hex> pr=<n|none>`. Nothing is
posted and nothing is written; `git` runs for `range-diff` only, everything else is read in process.
The repository is the one of the current directory (it must belong to the workspace), or --repo NAME.

Exit codes:
  0  proved
  1  not proved, or a step could not run (the result is still printed)
  2  usage error";

#[derive(Args)]
pub(super) struct ProveArgs {
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
    /// The base NEU was rebased onto (an ancestor of NEU) [default: the merge base of ALT and NEU, a rewrite on the same base]
    #[arg(long, value_name = "BASIS")]
    pub(super) base: Option<String>,
    /// The old parent of ALT, an ancestor of it: the old base when ALT was a child branch whose parent was rebased (`git rebase --onto NEWPARENT OLDPARENT ALT`) [default: the merge base of ALT and NEU]
    #[arg(long, value_name = "REV")]
    pub(super) old_parent: Option<String>,
    /// Pull request number written into the line, or `none` [default: none]
    #[arg(long, value_name = "NUMBER|none")]
    pub(super) pr: Option<String>,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    pub(super) root: Option<PathBuf>,
    /// Repository of the workspace (name as printed by stw) [default: the repository of the current directory]
    #[arg(long = "repo", value_name = "NAME")]
    pub(super) repo: Option<String>,
    /// ALT NEU
    #[arg(value_name = "REV", num_args = 0..)]
    pub(super) revs: Vec<String>,
}

pub(super) fn run_prove(a: ProveArgs) -> Result<u8> {
    let req = prove::parse_request(
        &a.revs,
        a.base.as_deref(),
        a.old_parent.as_deref(),
        a.pr.as_deref(),
    )
    .map_err(|e| Error::usage(e.to_string()))?;
    let r = selected_repo(a.root.as_deref(), a.repo.as_deref())?;
    let dir = std::fs::canonicalize(&r.path).unwrap_or(r.path);
    let proof = prove::prove(&dir, git_runner::shared(), &req);
    if a.json {
        print_json(&proof.to_json());
    } else {
        print!("{}", proof.render_human());
    }
    Ok(if proof.proved { exit::OK } else { exit::FAILED })
}
