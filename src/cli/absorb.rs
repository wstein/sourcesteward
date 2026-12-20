//! CLI arguments, help and handlers for absorb.
use super::*;

pub(super) const ABSORB_HELP: &str = "\
New in stw (no Go counterpart); specification and limits: README.md, section `stw absorb plan`. Without --apply,
computes the PLAN of folding the staged changes into the unpushed commits that own the changed lines (the method of
git-absorb: the newest commit of the stack whose changes do not commute with the hunk) and writes nothing. --apply
folds that plan, and only when --plan-sum is the plan's checksum: an op log backup ref is written first, then the
fixup commits, then `git rebase --autosquash`. The way back is `stw undo ID` (named in the output; index and files are not touched by absorb). Git only: a jj
or GitButler checkout is refused. The stack: the first-parent commits of HEAD that no remote-tracking branch (and,
without --base, no other local branch) contains, by the author of `user.name` and `user.email`, up to a merge commit.
A hunk that cannot be placed is skipped with its reason (no-candidate, ambiguous, conflict, outside-range, published,
foreign). The plan's only git program is `git blame` for the removed lines (read-only, GIT_NO_LAZY_FETCH=1).

Exit codes:
  0  a plan was produced (also when every hunk is skipped), or --apply folded the plan
  1  refused with a typed error code (nothing-staged, plan-sum-mismatch, nothing-to-apply, not-owned, published,
     unmerged-index, environment-override, partial-clone-unsupported, blame-failed, unsupported-backend, ...);
     with --json the error is the document
  2  usage error";

#[derive(Args)]
pub(super) struct AbsorbArgs {
    /// Print one JSON object instead of text
    #[arg(long, conflicts_with = "human")]
    pub(super) json: bool,
    /// Print the human list (the default)
    #[arg(long)]
    pub(super) human: bool,
    /// The plan is the default; accepted so that `--apply --plan-sum SUM` reads the same way
    #[arg(long)]
    pub(super) plan: bool,
    /// Fold the staged changes of the plan. Requires `--plan-sum`. Writes a backup ref first.
    #[arg(long)]
    pub(super) apply: bool,
    /// SHA-256 `plan_sum` of the plan this fold must match
    #[arg(long, value_name = "SUM", requires = "apply")]
    pub(super) plan_sum: Option<String>,
    /// The stack is REV..HEAD (REV an ancestor of HEAD); the stack limit does not apply [default: the commits no remote-tracking branch contains]
    #[arg(long, value_name = "REV")]
    pub(super) base: Option<String>,
    /// At most N commits in the stack (without --base)
    #[arg(long, value_name = "N", default_value_t = absorb::DEFAULT_MAX_STACK,
          value_parser = clap::value_parser!(u32).range(1..=100_000))]
    pub(super) max_stack: u32,
    /// A hunk whose lines come from several commits goes to the newest of them instead of being skipped as ambiguous
    #[arg(long)]
    pub(super) ambiguous_newest: bool,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    pub(super) root: Option<PathBuf>,
    /// Repository of the workspace (name as printed by stw) [default: the repository of the current directory]
    #[arg(long = "repo", value_name = "NAME")]
    pub(super) repo: Option<String>,
}

pub(super) fn run_absorb(a: AbsorbArgs) -> Result<u8> {
    let opts = absorb::Options {
        base: a.base.clone(),
        max_stack: a.max_stack as usize,
        ambiguous_newest: a.ambiguous_newest,
        change: None,
    };
    let refused = |f: absorb::Fail| {
        eprintln!("stw absorb: {}: {}", f.code, f.message);
        if a.json {
            print_json(&f.to_json());
        }
        Ok(exit::FAILED)
    };
    if let Some(f) = absorb::environment_override() {
        return refused(f);
    }
    let r = selected_repo(a.root.as_deref(), a.repo.as_deref())?;
    let dir = std::fs::canonicalize(&r.path).unwrap_or(r.path);
    let cwd = std::env::current_dir().unwrap_or_default();
    let cwd = std::fs::canonicalize(&cwd).unwrap_or(cwd);
    if a.apply {
        let Some(sum) = a.plan_sum.as_deref() else {
            return refused(absorb::Fail {
                code: "plan-sum-required",
                message:
                    "--apply requires --plan-sum of the plan just printed; nothing was written"
                        .into(),
            });
        };
        return match crate::absorb_apply::apply(&dir, &cwd, git_runner::shared(), &opts, sum) {
            Ok(done) => {
                if a.json {
                    print_json(&done.to_json());
                } else {
                    print!("{}", done.render_human());
                }
                Ok(exit::OK)
            }
            Err(f) => refused(f),
        };
    }
    match absorb::plan(&dir, &cwd, git_runner::shared(), &opts) {
        Ok(plan) => {
            if a.json {
                print_json(plan.to_json());
            } else {
                print!("{}", plan.render_human());
            }
            Ok(exit::OK)
        }
        Err(f) => refused(f),
    }
}
