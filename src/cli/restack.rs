//! CLI arguments, help and handlers for restack.
use super::*;

#[derive(Subcommand)]
pub(super) enum RestackCommand {
    /// Which level of the stack rebases cleanly onto the new base, where a conflict arises (files) and which level only inherits it
    #[command(after_help = RESTACK_PLAN_HELP)]
    Plan(RestackPlanArgs),
    /// Replay one local branch onto --onto and write --out. The branch is not moved
    #[command(after_help = RESTACK_PREPARE_HELP)]
    Prepare(RestackPrepareArgs),
    /// Move the branch recorded in a plan file, after a backup ref
    #[command(after_help = RESTACK_APPLY_HELP)]
    Apply(RestackApplyArgs),
    /// Move the branch back, using the apply receipt and its backup ref
    #[command(after_help = RESTACK_UNDO_HELP)]
    Undo(RestackUndoArgs),
    /// Persist a conflicting plan and its available blob versions as versioned JSON
    ConflictReport {
        /// Repository or worktree path
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Existing report directory outside the repository
        #[arg(long)]
        store: PathBuf,
        /// Target revision
        #[arg(long)]
        onto: String,
        /// Ordered stack of local branches
        #[arg(required = true)]
        branches: Vec<String>,
    },
    /// Reopen a stored conflict report and check its input revisions
    ShowConflict {
        /// Repository or worktree path
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Existing report directory outside the repository
        #[arg(long)]
        store: PathBuf,
        /// Report ID returned by conflict-report
        id: String,
    },
}

pub(super) const RESTACK_PLAN_HELP: &str = "\
Port of the single-branch prediction of the Go `restack plan` (BRANCH --old-parent REV --onto BASIS) plus a whole-stack
preview that is new in stw. BRANCH... are local branches, bottom to top; each sits on the one before. Without any branch
the chain is derived from the local branches: it starts at the checked-out branch and goes down to the base, each branch
the nearest one below the previous; anything ambiguous (two candidates, two branches at one commit, a detached head) is
refused and the explicit spelling is suggested. --onto is the new base [default: the default branch of the repository
(origin/HEAD), else a usage error]. Each level is replayed in memory onto the new tip of the level below (gix merge); a
level above a conflict only inherits it and is not computed. The first line is the verdict: `plan: clean` or `plan:
conflicts at A (files ...)` (also `refused`, `unknown`). The replay approximates `git rebase`: directory renames, rename
detection, binary files, submodules and merge drivers are covered in README.md; a case the replay cannot judge is
`unknown` with the reason, never `clean`; rerere is not considered. Nothing is written (no ref, file or object), no
network, no `git` process.

Exit codes:
  0  plan: clean
  1  conflicts or unknown (the plan is printed)
  2  refused or usage error (also: no --onto and no default branch, a branch that does not exist)";

#[derive(Args)]
pub(super) struct RestackPlanArgs {
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
    /// The new base: a revision [default: the default branch of the repository (origin/HEAD)]
    #[arg(long, value_name = "BASIS")]
    pub(super) onto: Option<String>,
    /// Old parent of the bottom branch, an ancestor of it (one branch only) [default: the merge base of the bottom branch and the base]
    #[arg(long, value_name = "REV")]
    pub(super) old_parent: Option<String>,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    pub(super) root: Option<PathBuf>,
    /// Repository of the workspace (name as printed by stw) [default: the repository of the current directory]
    #[arg(long = "repo", value_name = "NAME")]
    pub(super) repo: Option<String>,
    /// Local branches, bottom to top [default: derived from the local branches]
    #[arg(value_name = "BRANCH")]
    pub(super) branches: Vec<String>,
}

pub(super) fn run_restack_plan(a: RestackPlanArgs) -> Result<u8> {
    let req = restack_plan::parse_request(&a.branches, a.onto.as_deref(), a.old_parent.as_deref())
        .map_err(|e| Error::usage(e.to_string()))?;
    let r = selected_repo(a.root.as_deref(), a.repo.as_deref())?;
    let dir = std::fs::canonicalize(&r.path).unwrap_or(r.path);
    let plan = restack_plan::plan(&dir, &req)?;
    if a.json {
        print_json(&plan.to_json());
    } else {
        print!("{}", plan.render_human());
    }
    Ok(match plan.verdict() {
        "clean" => exit::OK,
        "refused" => exit::USAGE,
        _ => exit::FAILED,
    })
}

pub(super) const RESTACK_PREPARE_HELP: &str = "\
Replay BRANCH onto --onto ONTO and write --out PLAN. PLAN is created only when it does not exist and contains the plan id.
The branch must be a direct local branch and must not be checked out. ONTO is a direct local branch. A merge
commit or a conflict refuses the command and writes nothing. The replayed commits keep their author; the
committer is user.name and user.email from the Git configuration. author.* and committer.* overrides are
refused. Nothing is pushed. Apply runs no hooks, and neither does this command: the replay is in process and
does not call git commit, git rebase or git update-ref. The replay does not use diff, rebase, hooks, gpg,
rerere or whitespace settings. The objects are kept by refs/stw/restack-prepared/<id>. A range-diff failure
writes no plan file.
Demonstration with the values of one run: docs/restack-apply.md.

Exit codes:
  0  the plan file was written
  1  a started operation failed; a failed write of PLAN can leave the prepared ref
  2  a usage error or precondition was refused before writing";

pub(super) const RESTACK_APPLY_HELP: &str = "\
Move the branch in PLAN to the replayed tip. --yes is required. Both tips are checked again; a branch or onto
that moved since the plan is left at the newer value and nothing is written. The old tip is stored at
refs/stw/backup/<run>/1 in the same counter and retention as oplog undo, then one ref transaction checks the
onto tip and the prepared record and moves the branch. Apply runs no hooks. A failure after the backup says
that the counter, the backup refs and retention may remain, and that the transaction outcome is unknown.

Exit codes:
  0  the branch was moved
  1  a started operation failed or the transaction outcome is unknown
  2  a usage error or precondition was refused before writing (also: --yes missing)";

pub(super) const RESTACK_UNDO_HELP: &str = "\
Move the branch in PLAN back to the tip recorded at apply. --yes is required. The branch must still be at the
applied tip and the backup ref from that apply must still hold the old tip. Undo writes its own backup first,
including the old tip, and then moves the branch. A branch that moved since apply is left as it is.

Exit codes:
  0  the branch was moved back
  1  a started operation failed or the transaction outcome is unknown
  2  a usage error or precondition was refused before writing (also: --yes missing)";

#[derive(Args)]
pub(super) struct RestackPrepareArgs {
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    pub(super) root: Option<PathBuf>,
    /// Repository of the workspace (name as printed by stw) [default: the repository of the current directory]
    #[arg(long = "repo", value_name = "NAME")]
    pub(super) repo: Option<String>,
    /// Local branch to replay. It must not be checked out
    #[arg(value_name = "BRANCH")]
    pub(super) branch: String,
    /// Local branch to replay onto
    #[arg(long, value_name = "ONTO")]
    pub(super) onto: String,
    /// Plan file to create. It is never overwritten
    #[arg(long, value_name = "PLAN")]
    pub(super) out: PathBuf,
}

#[derive(Args)]
pub(super) struct RestackApplyArgs {
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
    /// Confirm the branch update
    #[arg(long, required = true)]
    pub(super) yes: bool,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    pub(super) root: Option<PathBuf>,
    /// Repository of the workspace (name as printed by stw) [default: the repository of the current directory]
    #[arg(long = "repo", value_name = "NAME")]
    pub(super) repo: Option<String>,
    /// Plan file written by prepare
    #[arg(value_name = "PLAN")]
    pub(super) plan: PathBuf,
}

#[derive(Args)]
pub(super) struct RestackUndoArgs {
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
    /// Confirm the branch update
    #[arg(long, required = true)]
    pub(super) yes: bool,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    pub(super) root: Option<PathBuf>,
    /// Repository of the workspace (name as printed by stw) [default: the repository of the current directory]
    #[arg(long = "repo", value_name = "NAME")]
    pub(super) repo: Option<String>,
    /// Plan file whose apply receipt is undone
    #[arg(value_name = "PLAN")]
    pub(super) plan: PathBuf,
}

pub(super) fn restack_finish(
    json: bool,
    command: &str,
    result: std::result::Result<restack_apply::Report, restack_apply::Fail>,
) -> Result<u8> {
    match result {
        Ok(report) => {
            if json {
                print_json(&report.value);
            } else {
                print!("{}", report.text);
            }
            Ok(exit::OK)
        }
        Err(f) => {
            eprintln!("refused: {}", f.message);
            if json {
                print_json(&f.to_json(command));
            }
            Ok(f.exit_code())
        }
    }
}

pub(super) fn restack_dir(root: Option<&Path>, repo_name: Option<&str>) -> Result<PathBuf> {
    let r = selected_repo(root, repo_name)?;
    Ok(std::fs::canonicalize(&r.path).unwrap_or(r.path))
}

pub(super) fn run_restack_prepare(a: RestackPrepareArgs) -> Result<u8> {
    let dir = restack_dir(a.root.as_deref(), a.repo.as_deref())?;
    restack_finish(
        a.json,
        "restack prepare",
        restack_apply::prepare(&dir, &a.branch, &a.onto, &a.out),
    )
}

pub(super) fn run_restack_apply(a: RestackApplyArgs) -> Result<u8> {
    if !a.yes {
        return Err(Error::usage("restack apply requires --yes"));
    }
    let dir = restack_dir(a.root.as_deref(), a.repo.as_deref())?;
    restack_finish(a.json, "restack apply", restack_apply::apply(&dir, &a.plan))
}

pub(super) fn run_restack_undo(a: RestackUndoArgs) -> Result<u8> {
    if !a.yes {
        return Err(Error::usage("restack undo requires --yes"));
    }
    let dir = restack_dir(a.root.as_deref(), a.repo.as_deref())?;
    restack_finish(a.json, "restack undo", restack_apply::undo(&dir, &a.plan))
}
