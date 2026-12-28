//! CLI arguments, help and handlers for oplog.
use super::*;

#[derive(Subcommand)]
pub(super) enum OplogCommand {
    /// Ref changes from the reflogs and the hook log `refs.log`, newest last, with what the logs do not cover
    #[command(after_help = OPLOG_HELP)]
    Timeline(OplogTimelineArgs),
    /// The recorded rewrites (amend, rebase) of a commit, from the hook log `rewrites.log`
    #[command(after_help = OPLOG_HELP)]
    Evolog(OplogEvologArgs),
    /// What undoing one local branch to an older reflog value would check; changes nothing
    #[command(after_help = OPLOG_HELP)]
    UndoPlan(OplogUndoPlanArgs),
    /// Move one local branch back to an older reflog value: backup ref, compare-and-swap update; writes
    #[command(after_help = OPLOG_HELP)]
    Undo(OplogUndoArgs),
    /// The journal of operations that `stw undo` takes back, newest last; read-only
    ///
    /// Readers accept 4- and 12-digit ID suffixes. Before using 12-digit IDs in a shared journal,
    /// upgrade all readers to 0.7.0 or later. A 0.7.0-dev reader must include f020b2b or later.
    Operations(OplogOperationsArgs),
    /// Install, check or remove the two git hooks that write the op log (post-rewrite, reference-transaction); opt-in per repository
    #[command(subcommand_required = true, arg_required_else_help = true, after_help = OPLOG_HOOKS_HELP)]
    Hooks {
        #[command(subcommand)]
        command: OplogHooksCommand,
    },
}

#[derive(Subcommand)]
pub(super) enum OplogHooksCommand {
    /// Where the hooks are, whether they are ours, `core.hooksPath`, worktrees, submodules, logs (read-only)
    #[command(after_help = OPLOG_HOOKS_HELP)]
    Status(OplogHooksArgs),
    /// Write both hooks into this repository's hooks directory; without --yes only the plan
    #[command(after_help = OPLOG_HOOKS_HELP)]
    Install(OplogHooksWriteArgs),
    /// Remove our two hook files (only files that carry our header); the logs stay; without --yes only the plan
    #[command(after_help = OPLOG_HOOKS_HELP)]
    Uninstall(OplogHooksWriteArgs),
    /// Print the text of one hook (post-rewrite or reference-transaction); writes nothing
    #[command(after_help = OPLOG_HOOKS_HELP)]
    Print {
        /// post-rewrite or reference-transaction
        #[arg(value_name = "NAME")]
        name: String,
    },
}

pub(super) const OPLOG_HELP: &str = "\
New in stw (no Go counterpart); format and rules: docs/oplog-format.md. timeline, evolog and undo-plan are read-only:
nothing is written. `undo` and `hooks install|uninstall` write (see below; `hooks` has its own help). Nothing here installs a hook except `hooks install --yes`. No git program runs, except `git --version` of `undo-plan --keep` and `undo --keep` and the `git reset --keep` of `undo --keep`. The logs are `<git-common-dir>/stw/oplog/refs.log`, `rewrites.log` (written by
the hooks of the spikes `stw-oplog-refhook` and `stw-oplog-hook`) and the reflogs of the repository. A log that is a
symbolic link or not a regular file is not read. Reflogs are read for the files ref backend only.
timeline  A reflog row and the log line of the same change are one entry (flag `covered`); a log line without a reflog
          row (a deleted branch, a tag) is its own entry (`hook-only`). Groups are suspected only. The gaps list says what
          the logs do not show (never a proof of completeness). --ref GLOB filters by ref name (`*` matches any run);
          refs/remotes only with --remotes, other refs than refs/heads, refs/stash, refs/stw only with --all.
evolog    REV is a branch, a revision or a 40-digit commit id; the chain follows the recorded pairs back (--limit N commits).
undo-plan REF is a branch name, a full ref name or HEAD. --to OLD (lower-case hex prefix of an old reflog value) or
          --steps N (default 1) picks the target; --keep plans the undo of the checked-out branch (see undo). Exit 1 when a
          check is refused. It prints the `undo` command to apply.
undo      REF --to OLD --expect NEW [--keep] --yes: the same checks as undo-plan, then a backup ref refs/stw/backup/<run>/1
          on the current value, then the branch is set to OLD only if it still holds NEW (compare-and-swap). Local branches
          only; a branch that is checked out in a worktree is refused unless --keep is given. The newest 10 runs of backup
          refs are kept. Reflog entries (message `stw oplog undo`; with --keep git writes its own) and refs.log lines are written. Without --keep only the
          ref moves: index, working tree, other worktrees and pushes are not covered. The result names the backup ref and
          the way back.
          --keep: the branch must be the one this worktree has checked out (not another worktree's, not a detached HEAD);
          the index and the work tree must be clean (untracked files do not count, but one that the target would overwrite
          refuses, ignored ones too), no merge or other operation may run, no intent-to-add, assume-unchanged or
          skip-worktree entry may exist and no gitlink may differ between the two values. stw then runs `git reset --keep OLD` (the installed git, no hook,
          no --hard); branch, index and work tree move together. A refusal writes nothing.

Exit codes:
  0  done (undo-plan: no check refused)
  1  undo-plan or undo: a check is refused; the update failed; the repository could not be read
  2  usage error";

pub(super) const OPLOG_HOOKS_HELP: &str = "\
New in stw (no Go counterpart); rules: docs/oplog-format.md, 11. The hooks `post-rewrite` (-> rewrites.log) and
`reference-transaction` (-> refs.log) are the scripts of the spikes; they never make git fail. Opt-in: only this command
installs them, `stw add`, `tidy` and `status` never do. No git program runs, no git config is written.
install    Both hooks into <git-common-dir>/hooks (shared by all linked worktrees), mode 755, plus one `install` line
           in events.log / events-refhook.log. Refused, with nothing written, when core.hooksPath is set (any source,
           also empty), when the hooks directory is a symbolic link, or when a hook of that name exists that is not ours
           (never overwritten or chained; the output gives a chain proposal). Without --yes: the plan, exit 1.
uninstall  Removes a hook file only if it is a regular file whose line 2 is our header; other files are not touched.
           Without --yes: the plan, exit 1. Logs are not deleted.
status     Read-only. A submodule has its own hooks directory: use `--repo NAME`.

Exit codes:
  0  done, already installed, nothing to remove, or status
  1  refused, or the plan without --yes, or a write failed
  2  usage error";

#[derive(Args)]
pub(super) struct OplogHooksArgs {
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    pub(super) root: Option<PathBuf>,
    /// Repository of the workspace (name as printed by stw) [default: the repository of the current directory]
    #[arg(long = "repo", value_name = "NAME")]
    pub(super) repo: Option<String>,
}

#[derive(Args)]
pub(super) struct OplogHooksWriteArgs {
    #[command(flatten)]
    pub(super) common: OplogHooksArgs,
    /// Do it (without it only the plan is printed and nothing is written)
    #[arg(long)]
    pub(super) yes: bool,
}

#[derive(Args)]
pub(super) struct OplogTimelineArgs {
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
    /// Only refs whose name matches GLOB (`*` matches any run of characters)
    #[arg(long = "ref", value_name = "GLOB")]
    pub(super) ref_glob: Option<String>,
    /// Also refs/remotes
    #[arg(long)]
    pub(super) remotes: bool,
    /// Also refs/remotes and every other ref with a reflog
    #[arg(long)]
    pub(super) all: bool,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    pub(super) root: Option<PathBuf>,
    /// Repository of the workspace (name as printed by stw) [default: the repository of the current directory]
    #[arg(long = "repo", value_name = "NAME")]
    pub(super) repo: Option<String>,
}

#[derive(Args)]
pub(super) struct OplogEvologArgs {
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
    /// Commits of the chain shown at most [default: 200]
    #[arg(long, value_name = "N")]
    pub(super) limit: Option<usize>,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    pub(super) root: Option<PathBuf>,
    /// Repository of the workspace (name as printed by stw) [default: the repository of the current directory]
    #[arg(long = "repo", value_name = "NAME")]
    pub(super) repo: Option<String>,
    /// A branch, a revision or a commit id
    #[arg(value_name = "REV")]
    pub(super) rev: String,
}

#[derive(Args)]
pub(super) struct OplogUndoPlanArgs {
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
    /// Plan the undo of the branch this worktree has checked out (`git reset --keep`, clean index and work tree only)
    #[arg(long)]
    pub(super) keep: bool,
    /// The old value to go back to: a lower-case hex prefix of an old value of the reflog
    #[arg(long, value_name = "OLD", conflicts_with = "steps")]
    pub(super) to: Option<String>,
    /// Go back this many reflog entries [default: 1]
    #[arg(long, value_name = "N")]
    pub(super) steps: Option<u64>,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    pub(super) root: Option<PathBuf>,
    /// Repository of the workspace (name as printed by stw) [default: the repository of the current directory]
    #[arg(long = "repo", value_name = "NAME")]
    pub(super) repo: Option<String>,
    /// A branch name, a full ref name or HEAD
    #[arg(value_name = "REF")]
    pub(super) reference: String,
}

#[derive(Args)]
pub(super) struct OplogOperationsArgs {
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
    /// Show at most this many operations (the newest)
    #[arg(long, value_name = "N", default_value_t = 20)]
    pub(super) limit: usize,
    /// Run as if stw had been started in PATH
    #[arg(short = 'C', value_name = "PATH")]
    pub(super) directory: Option<PathBuf>,
}

#[derive(Args)]
pub(super) struct OplogUndoArgs {
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
    /// The old value to go back to: a lower-case hex prefix of an old value of the reflog
    #[arg(long, value_name = "OLD")]
    pub(super) to: String,
    /// The full current value of the ref; the update happens only if the ref still holds it
    #[arg(long, value_name = "NEW")]
    pub(super) expect: String,
    /// Undo the branch this worktree has checked out: stw runs `git reset --keep OLD` (clean index and clean work tree
    /// only, untracked files stay); without it a checked-out branch is refused
    #[arg(long)]
    pub(super) keep: bool,
    /// Do it (without it nothing is written; `undo-plan` shows the checks)
    #[arg(long)]
    pub(super) yes: bool,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    pub(super) root: Option<PathBuf>,
    /// Repository of the workspace (name as printed by stw) [default: the repository of the current directory]
    #[arg(long = "repo", value_name = "NAME")]
    pub(super) repo: Option<String>,
    /// A branch name or a full ref name
    #[arg(value_name = "REF")]
    pub(super) reference: String,
}

pub(super) fn oplog_ctx(root: Option<&Path>, name: Option<&str>) -> Result<oplog::Ctx> {
    let r = selected_repo(root, name)?;
    let dir = std::fs::canonicalize(&r.path).unwrap_or(r.path);
    oplog::Ctx::open(&dir)
}

/// Keep setup errors on the same JSON channel as a successful read.
pub(super) fn history_result(command: &str, json: bool, result: Result<u8>) -> Result<u8> {
    let Err(err) = result else {
        return result;
    };
    if !json {
        return Err(err);
    }
    let usage = err.kind() == Kind::Usage;
    let code = if usage { exit::USAGE } else { exit::FAILED };
    let report = stw_model::Envelope::<Value> {
        schema_version: 5,
        command: command.into(),
        outcome: stw_model::Outcome::Refused,
        data: None,
        writes: vec![],
        operation: None,
        next: vec![],
        notices: vec![],
        error: Some(stw_model::Error {
            code: if usage { "usage" } else { "repository" }.into(),
            message: err.to_string(),
            repo: None,
            next: vec![],
        }),
    };
    crate::output::print_report(&report);
    Ok(code)
}

pub(super) fn run_oplog_timeline(a: OplogTimelineArgs) -> Result<u8> {
    history_result(
        "oplog timeline",
        a.json,
        (|| {
            let ctx = oplog_ctx(a.root.as_deref(), a.repo.as_deref())?;
            let opts = oplog::timeline::Options {
                remotes: a.remotes || a.all,
                all: a.all,
                pattern: a.ref_glob,
            };
            let t = oplog::timeline::build(&ctx, &opts);
            if a.json {
                print_json(&serde_json::to_value(oplog::history::timeline(
                    &ctx, &t, &opts,
                )?)?);
            } else {
                print!("{}", t.render_human());
            }
            Ok(exit::OK)
        })(),
    )
}

pub(super) fn run_oplog_evolog(a: OplogEvologArgs) -> Result<u8> {
    history_result(
        "oplog evolog",
        a.json,
        (|| {
            let limit = a.limit.unwrap_or(oplog::evolog::DEFAULT_LIMIT);
            if limit == 0 {
                return Err(Error::usage("--limit must be at least 1"));
            }
            let ctx = oplog_ctx(a.root.as_deref(), a.repo.as_deref())?;
            let e = oplog::evolog::evolog(&ctx, &a.rev, limit)?;
            if a.json {
                print_json(&serde_json::to_value(oplog::history::evolog(&ctx, &e)?)?);
            } else {
                print!("{}", e.render_human());
            }
            Ok(exit::OK)
        })(),
    )
}

pub(super) fn run_oplog_undo_plan(a: OplogUndoPlanArgs) -> Result<u8> {
    if a.steps == Some(0) {
        return Err(Error::usage("--steps must be at least 1"));
    }
    if let Some(to) = &a.to {
        if to.is_empty() || !to.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(Error::usage("--to must be lower-case hex"));
        }
    }
    let ctx = oplog_ctx(a.root.as_deref(), a.repo.as_deref())?;
    let plan = oplog::undo_plan::plan(
        &ctx,
        &oplog::undo_plan::Request {
            reference: a.reference,
            to: a.to,
            steps: a.steps,
            keep: a.keep,
        },
    )?;
    if a.json {
        print_json(&plan.to_json());
    } else {
        print!("{}", plan.render_human());
    }
    Ok(if plan.refused == 0 {
        exit::OK
    } else {
        exit::FAILED
    })
}

pub(super) fn print_hooks_outcome(o: oplog::hooks::Outcome, json: bool) -> u8 {
    if json {
        print_json(&o.json);
    } else {
        print!("{}", o.text);
    }
    o.exit
}

pub(super) fn run_oplog_hooks(command: OplogHooksCommand) -> Result<u8> {
    match command {
        OplogHooksCommand::Status(a) => history_result(
            "oplog hooks status",
            a.json,
            (|| {
                let ctx = oplog_ctx(a.root.as_deref(), a.repo.as_deref())?;
                Ok(print_hooks_outcome(oplog::hooks::status(&ctx)?, a.json))
            })(),
        ),
        OplogHooksCommand::Install(a) => history_result(
            "oplog hooks install",
            a.common.json,
            (|| {
                let ctx = oplog_ctx(a.common.root.as_deref(), a.common.repo.as_deref())?;
                Ok(print_hooks_outcome(
                    oplog::hooks::install(&ctx, a.yes)?,
                    a.common.json,
                ))
            })(),
        ),
        OplogHooksCommand::Uninstall(a) => history_result(
            "oplog hooks uninstall",
            a.common.json,
            (|| {
                let ctx = oplog_ctx(a.common.root.as_deref(), a.common.repo.as_deref())?;
                Ok(print_hooks_outcome(
                    oplog::hooks::uninstall(&ctx, a.yes)?,
                    a.common.json,
                ))
            })(),
        ),
        OplogHooksCommand::Print { name } => {
            print!("{}", oplog::hooks::print(&name)?);
            Ok(exit::OK)
        }
    }
}

pub(super) fn run_oplog_undo(a: OplogUndoArgs) -> Result<u8> {
    if !a.yes {
        return Err(Error::usage(
            "undo writes: add --yes (`stw oplog undo-plan` shows the checks without writing)",
        ));
    }
    if a.to.is_empty() || !a.to.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(Error::usage("--to must be lower-case hex"));
    }
    let ctx = oplog_ctx(a.root.as_deref(), a.repo.as_deref())?;
    let out = oplog::undo::undo(
        &ctx,
        &oplog::undo::Request {
            reference: a.reference,
            to: a.to,
            expect: a.expect,
            keep: a.keep,
        },
    )?;
    match out {
        oplog::undo::Outcome::Done(d) => {
            if a.json {
                print_json(&d.to_json());
            } else {
                print!("{}", d.render_human());
            }
            Ok(exit::OK)
        }
        oplog::undo::Outcome::Refused(plan) => {
            if a.json {
                let mut v = plan.to_json_as("oplog undo");
                v["executed"] = false.into();
                print_json(&v);
            } else {
                print!(
                    "{}",
                    plan.render_human_as("undo", "refused, nothing was written")
                );
            }
            Ok(exit::FAILED)
        }
    }
}
