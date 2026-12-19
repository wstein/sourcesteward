//! `stw change absorb`: fold the staged changes into the commits of the current change only.
//!
//! The planner and the fold are those of `stw absorb` (`absorb`, `absorb_apply`). What differs is the stack: it is the
//! base of the change up to the HEAD of its detached worktree, whatever a remote-tracking branch or another local branch
//! contains; there is no `--base` and no `--max-stack`. A hunk whose lines come from a commit outside the change is
//! skipped as `outside-change`. The fold moves the detached HEAD of the worktree and leaves the record of the change
//! alone: `stw change save` is a separate step.
use serde_json::Value;

use super::{id, trailer, Ctx, Refusal, Report, Result};
use crate::absorb::{self, Fail, Options};
use crate::git_runner;

/// A refusal of the planner or of the fold, with the code it names.
fn refused(fail: Fail, next: &str) -> Refusal {
    Refusal::new(fail.code, fail.message, next)
}

/// The id in the marker of the worktree this runs in; a checkout without one is no change.
fn current(ctx: &Ctx) -> Result<String> {
    let lines = ctx
        .admin_dir(&ctx.top)
        .map(|admin| Ctx::marker(&admin))
        .unwrap_or_default();
    match lines.as_slice() {
        [kind, cid, ..] if kind == "stw-change" && id::is_canonical(cid) => Ok(cid.clone()),
        _ => Err(Refusal::new(
            "not-a-change",
            "stw change absorb works inside the detached worktree of a change; this is not one. For commits outside a change use `stw absorb`",
            "stw absorb",
        )),
    }
}

pub(super) fn run(
    ctx: &Ctx,
    apply: bool,
    plan_sum: Option<&str>,
    ambiguous_newest: bool,
) -> Result<Report> {
    let cid = current(ctx)?;
    let _lock = apply.then(|| ctx.lock(&cid)).transpose()?;
    // the same checks as `change commit`: an open change, its recorded worktree, a detached HEAD, no Git operation
    let admin = trailer::worktree(ctx, &cid)?;
    trailer::detached_head(ctx, &admin)?;
    let change = ctx.load(&cid)?;
    if let Some(fail) = absorb::environment_override() {
        return Err(refused(fail, "stw change absorb"));
    }
    let opts = Options {
        base: Some(change.base()?.to_string()),
        max_stack: absorb::DEFAULT_MAX_STACK as usize,
        ambiguous_newest,
        change: Some(cid.clone()),
    };
    let cwd = std::env::current_dir().unwrap_or_default();
    let cwd = std::fs::canonicalize(&cwd).unwrap_or(cwd);
    let next = "stw change absorb";
    if apply {
        let Some(sum) = plan_sum else {
            return Err(Refusal::new(
                "plan-sum-required",
                "--apply requires --plan-sum of the plan just printed; nothing was written",
                next,
            ));
        };
        let done = crate::absorb_apply::apply(&ctx.top, &cwd, git_runner::shared(), &opts, sum)
            .map_err(|f| refused(f, next))?;
        let mut report = Report::new("done");
        report.writes = vec!["local-ref", "worktree-head"];
        merge(&mut report, done.to_json());
        report.text = done.render_human();
        report.next(
            format!("stw change save {cid}"),
            "record the new worktree head",
        );
        return Ok(report);
    }
    let plan = absorb::plan(&ctx.top, &cwd, git_runner::shared(), &opts)
        .map_err(|f| refused(f, next))?;
    let mut report = Report::new("planned");
    merge(&mut report, plan.to_json().clone());
    report.text = plan.render_human();
    if plan.to_json()["summary"]["absorbed"] != 0 {
        report.next(
            format!(
                "stw change absorb --apply --plan-sum {}",
                plan.to_json()["plan_sum"].as_str().unwrap_or_default()
            ),
            "fold the plan",
        );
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
