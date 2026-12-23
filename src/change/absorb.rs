//! `stw change absorb`: fold the staged changes into the own commits of a change or of a topic branch.
//!
//! In the worktree of a change the stack is the base of the change up to the HEAD of its detached worktree, whatever a
//! remote-tracking branch or another local branch contains; there is no `--base` and no `--max-stack`. A hunk whose
//! lines come from a commit outside the change is skipped as `outside-change`. The fold moves the detached HEAD of the
//! worktree and leaves the record of the change alone: `stw change save` is a separate step.
//!
//! On a topic branch without a change the stack is the commits of the user that no remote-tracking branch and no other
//! local branch contains (`absorb`). A default branch and a branch that Changes land in are never written, and nothing
//! they reach, nor a landed commit of the records, is a target.
use std::collections::BTreeSet;

use gix::ObjectId;
use serde_json::Value;

use super::store::{CLOSED, LIVE};
use super::trailer::no_git_operation;
use super::{id, publish, trailer, Ctx, Refusal, Report, Result};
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
    Refusal::new(fail.code, fail.message, next)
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
            "--base and --max-stack belong to a topic branch; the stack of a change is its base up to HEAD",
            "stw change absorb",
        ));
    }
    let _lock = request.apply.then(|| ctx.lock(cid)).transpose()?;
    // the same checks as `change commit`: an open change, its recorded worktree, a detached HEAD, no Git operation
    let admin = trailer::worktree(ctx, cid)?;
    trailer::detached_head(ctx, &admin)?;
    let change = ctx.load(cid)?;
    let opts = Options {
        base: Some(change.base()?.to_string()),
        max_stack: absorb::DEFAULT_MAX_STACK as usize,
        ambiguous_newest: request.ambiguous_newest,
        change: Some(cid.to_string()),
        protected: Vec::new(),
    };
    let mut report = fold_or_plan(ctx, request, &opts, &["local-ref", "worktree-head"])?;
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
            "HEAD is not on a branch; stw change absorb works on a topic branch or in the worktree of a change",
            "git switch -c NAME",
        )),
    }
}

/// The names no `absorb` writes: `main`, `master`, and for every remote the branch its HEAD names, or, while no HEAD
/// is set, its only tracked branch.
fn default_names(ctx: &Ctx) -> Result<Vec<String>> {
    let mut out = vec!["main".to_string(), "master".to_string()];
    for remote in ctx.repo.remote_names() {
        let remote = remote.to_string();
        if let Some(name) = publish::head_branch(ctx, &remote) {
            out.push(name);
            continue;
        }
        let prefix = format!("refs/remotes/{remote}/");
        let mut tracked = Vec::new();
        for found in ctx.repo.references()?.prefixed(prefix.as_str())? {
            let found = found.map_err(|e| Refusal::failed(e.to_string()))?;
            let full = found.name().as_bstr().to_string();
            tracked.extend(full.strip_prefix(&prefix).map(str::to_string));
        }
        if tracked.len() == 1 {
            out.extend(tracked);
        }
    }
    Ok(out)
}

/// Case is ignored, as a remote or a file system may ignore it.
fn named(names: &[String], branch: &str) -> bool {
    names.iter().any(|name| name.eq_ignore_ascii_case(branch))
}

/// The tips of the local default branches.
fn default_tips(ctx: &Ctx, names: &[String]) -> Result<Vec<ObjectId>> {
    let mut out = Vec::new();
    for found in ctx.repo.references()?.prefixed("refs/heads/")? {
        let mut found = found.map_err(|e| Refusal::failed(e.to_string()))?;
        let name = found.name().as_bstr().to_string();
        let short = name.strip_prefix("refs/heads/").unwrap_or_default();
        if named(names, short) {
            if let Ok(id) = found.peel_to_id() {
                out.push(id.detach());
            }
        }
    }
    Ok(out)
}

/// What the records of the Changes say has landed.
#[derive(Default)]
struct Landed {
    /// Landed heads, and the target commits that the landing proofs name. Nothing they reach is rewritten.
    tips: Vec<ObjectId>,
    /// The full names of the branches that a Change was landed into.
    targets: BTreeSet<String>,
}

impl Landed {
    /// From every record, open ones too: a reopened Change stays in its target. A record that cannot be read is an
    /// error, as it may name landed commits.
    fn read(ctx: &Ctx) -> Result<Landed> {
        let mut out = Landed::default();
        let mut ids = ctx.ids(LIVE)?;
        ids.extend(ctx.ids(CLOSED)?);
        for cid in ids {
            let change = ctx.load(&cid)?;
            if change.status() == "landed" {
                out.tips.push(change.head);
            }
            for fact in change.facts("closed").filter(|f| f["status"] == "landed") {
                let proof = &fact["proof"];
                let each = proof["proofs"].as_array().into_iter().flatten();
                for part in std::iter::once(proof).chain(each) {
                    for key in ["against", "target_tip"] {
                        let id = part[key].as_str();
                        out.tips
                            .extend(id.and_then(|id| ObjectId::from_hex(id.as_bytes()).ok()));
                    }
                }
                if let Some(target) = proof["target_ref"].as_str() {
                    out.targets.insert(target.to_string());
                }
            }
        }
        // what a later run has collected cannot be rewritten either
        out.tips.retain(|id| ctx.repo.find_commit(*id).is_ok());
        for target in &out.targets {
            if let Some(tip) = ctx.reference(target)? {
                out.tips.push(tip);
            }
        }
        Ok(out)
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
fn quoted(word: &str) -> String {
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
