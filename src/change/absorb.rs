//! `stw change absorb`: fold the staged changes into the own commits of a change or of a branch without one.
//!
//! In the worktree of a change the stack is the base of the change up to the HEAD of its detached worktree, whatever a
//! remote-tracking branch or another local branch contains; there is no `--base` and no `--max-stack`. A hunk whose
//! lines come from a commit outside the change is skipped as `outside-change`, and so is a landed commit (of a
//! reopened change). The fold moves the detached HEAD of the
//! worktree and leaves the record of the change alone: `stw change save` is a separate step.
//!
//! On a branch without a change the stack is the commits of the user that no remote-tracking branch and no other
//! local branch contains (`absorb`). A default branch and a branch that Changes land in are never written, and nothing
//! they reach, nor a landed commit of the records, is a target.
use serde_json::Value;

use super::defaults::{default_names, default_tips, named, Landed};
use super::trailer::no_git_operation;
use super::{id, trailer, Ctx, Refusal, Report, Result};
use crate::absorb::{self, Fail, Options, Plan};
use crate::git_runner;

/// The arguments of the command.
pub(super) struct Request {
    pub apply: bool,
    pub plan_sum: Option<String>,
    pub ambiguous_newest: bool,
    pub base: Option<String>,
    pub max_stack: Option<u32>,
}

/// A refusal of the planner or of the fold, with the code it names.
fn refused(fail: Fail, next: &str) -> Refusal {
    let failed = fail.started
        || matches!(
            fail.code,
            "git-failed"
                | "apply-failed"
                | "signing-failed"
                | "index-lock"
                | "index-unreadable"
                | "worktree-unreadable"
        );
    let mut refusal = Refusal::new(fail.code, fail.message, next);
    if failed {
        refusal.failed = true;
        refusal.exit = crate::error::exit::FAILED;
    }
    refusal
}

/// The id in the marker of the worktree this runs in; a checkout without one is no change.
fn current(ctx: &Ctx) -> Option<String> {
    let lines = ctx
        .admin_dir(&ctx.top)
        .map(|admin| Ctx::marker(&admin))
        .unwrap_or_default();
    match lines.as_slice() {
        [kind, cid, ..] if kind == "stw-change" && id::is_canonical(cid) => Some(cid.clone()),
        _ => None,
    }
}

fn cwd() -> std::path::PathBuf {
    let cwd = std::env::current_dir().unwrap_or_default();
    std::fs::canonicalize(&cwd).unwrap_or(cwd)
}

pub(super) fn run(ctx: &Ctx, request: Request) -> Result<Report> {
    if let Some(fail) = absorb::environment_override() {
        return Err(refused(fail, "stw change absorb"));
    }
    match current(ctx) {
        Some(cid) => in_change(ctx, &cid, &request),
        None => on_topic(ctx, &request),
    }
}

fn in_change(ctx: &Ctx, cid: &str, request: &Request) -> Result<Report> {
    if request.base.is_some() || request.max_stack.is_some() {
        return Err(Refusal::usage(
            "usage",
            "--base and --max-stack belong to a branch without a change; the stack of a change is its base up to HEAD",
            "stw change absorb",
        ));
    }
    let _lock = request.apply.then(|| ctx.lock(cid)).transpose()?;
    // the same checks as `change commit`: an open change, its recorded worktree, a detached HEAD, no Git operation
    let admin = trailer::worktree(ctx, cid)?;
    let tip = trailer::detached_head(ctx, &admin)?;
    let change = ctx.load(cid)?;
    super::resolve::require_closed(ctx, &change)?;
    if request.apply {
        super::meta::require_not_postponed(&change)?;
    }
    let base = change.base()?;
    let mut warnings = Vec::new();
    let opts = Options {
        base: Some(base.to_string()),
        max_stack: absorb::DEFAULT_MAX_STACK as usize,
        ambiguous_newest: request.ambiguous_newest,
        change: Some(cid.to_string()),
        // a reopened change keeps the commits that have landed
        protected: Landed::read_for_stack(ctx, Some((cid, base, tip)), &mut warnings)?.tips,
    };
    let mut report = fold_or_plan(ctx, request, &opts, &["local-ref", "worktree-head"])?;
    if !warnings.is_empty() {
        for warning in &warnings {
            report.text.push_str(&format!("warning: {warning}\n"));
        }
        report.field("warnings", serde_json::json!(warnings));
    }
    if request.apply {
        report.next(
            format!("stw change save {cid}"),
            "record the new worktree head",
        );
    }
    Ok(report)
}

/// The short name of the branch HEAD is on (an alias is followed to the branch it names); a detached HEAD is refused.
fn branch_name(ctx: &Ctx) -> Result<String> {
    let head = ctx
        .repo
        .head()
        .map_err(|e| Refusal::failed(e.to_string()))?;
    let full = head.referent_name().map(|name| name.as_bstr().to_string());
    match full.as_deref().and_then(|f| f.strip_prefix("refs/heads/")) {
        Some(short) => Ok(short.to_string()),
        None => Err(Refusal::new(
            "detached-head",
            "HEAD is not on a branch; stw change absorb works on your own branch or in the worktree of a change",
            "git switch -c NAME",
        )),
    }
}

fn on_topic(ctx: &Ctx, request: &Request) -> Result<Report> {
    // a jj or GitButler checkout is named as such, whatever its HEAD is
    absorb::open_repository(&ctx.top, &cwd()).map_err(|f| refused(f, "stw change absorb"))?;
    let name = branch_name(ctx)?;
    let names = default_names(ctx)?;
    let refuse = |code: &'static str, what: &str| {
        Refusal::new(
            code,
            format!(
                "{} {what}; stw change absorb never rewrites it",
                absorb::sanitize(&name)
            ),
            "git switch -c NAME",
        )
    };
    if named(&names, &name) {
        return Err(refuse("default-branch", "is a default branch"));
    }
    let landed = Landed::read(ctx)?;
    if landed.targets.contains(&format!("refs/heads/{name}")) {
        return Err(refuse("landing-target", "is a branch that changes land in"));
    }
    no_git_operation(ctx.repo.git_dir())?;
    let mut protected = default_tips(ctx, &names)?;
    protected.extend(landed.tips);
    let opts = Options {
        base: request.base.clone(),
        max_stack: request.max_stack.unwrap_or(absorb::DEFAULT_MAX_STACK) as usize,
        ambiguous_newest: request.ambiguous_newest,
        change: None,
        protected,
    };
    fold_or_plan(ctx, request, &opts, &["local-ref"])
}

/// `word` as one shell argument.
pub(crate) fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./~^@".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// The command that folds the plan with the options it was made with.
fn apply_command(request: &Request, plan: &Plan) -> String {
    let mut command = String::from("stw change absorb");
    if let Some(base) = &request.base {
        command += &format!(" --base {}", quoted(base));
    }
    if let Some(max) = request.max_stack {
        command += &format!(" --max-stack {max}");
    }
    if request.ambiguous_newest {
        command += " --ambiguous-newest";
    }
    let sum = plan.to_json()["plan_sum"].as_str().unwrap_or_default();
    format!("{command} --apply --plan-sum {sum}")
}

fn fold_or_plan(
    ctx: &Ctx,
    request: &Request,
    opts: &Options,
    writes: &[&'static str],
) -> Result<Report> {
    let next = "stw change absorb";
    if request.apply {
        let Some(sum) = request.plan_sum.as_deref() else {
            return Err(Refusal::new(
                "plan-sum-required",
                "--apply requires --plan-sum of the plan just printed; nothing was written",
                next,
            ));
        };
        let done = crate::absorb_apply::apply(&ctx.top, &cwd(), git_runner::shared(), opts, sum)
            .map_err(|f| refused(f, next))?;
        let mut report = Report::new("done");
        report.writes = writes.to_vec();
        merge(&mut report, done.to_json());
        report.text = done.render_human();
        return Ok(report);
    }
    let plan =
        absorb::plan(&ctx.top, &cwd(), git_runner::shared(), opts).map_err(|f| refused(f, next))?;
    let mut report = Report::new("planned");
    merge(&mut report, plan.to_json().clone());
    report.text = plan.render_human();
    if plan.to_json()["summary"]["absorbed"] != 0 {
        report.next(apply_command(request, &plan), "fold the plan");
    }
    Ok(report)
}

/// The fields of a planner or fold document, except those the change report writes itself.
fn merge(report: &mut Report, doc: Value) {
    if let Value::Object(map) = doc {
        for (key, value) in map {
            if key != "command" && key != "schema_version" {
                report.field(&key, value);
            }
        }
    }
}
