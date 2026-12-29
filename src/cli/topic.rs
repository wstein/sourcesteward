//! CLI arguments, help and handlers for topic.
use super::*;
use crate::topic::{self, Query, Stop};
use crate::topic_apply::{self, Mode};
use std::fmt::Write as _;

pub(super) const TOPIC_HELP: &str = "\
`plan` reads (git, the GitHub API and the local reviews) and writes one plan file: the state of the world and the steps
`apply` would take. The read starts with `git fetch origin`, which writes the remote-tracking refs; nothing else is
written. `apply` is for the owner and refuses when STW_ACTOR is set (also when it is empty). It reads the whole state
again and compares it field by field with the plan; any deviation refuses with exit 2, with no push and no delete (the fetch has updated remote-tracking refs). Only when
everything is equal it pushes the topic to main (fast-forward only, no force, no tags), waits for GitHub to report the
pull request as merged, then deletes the topic branch on the remote (only while it is still at the planned head) and
locally. A plan has no expiry; a plan that is blocked is never applied.

Exit codes:
  0  plan written and not blocked; apply took every step (or --dry-run listed them)
  1  plan blocked, a read failed, or apply stopped after fetching or another step; `apply FILE --resume` takes the steps after the push
  2  usage error or apply refused before fetching";

#[derive(Subcommand)]
pub(super) enum TopicCommand {
    /// Read a topic branch (after `git fetch origin`) and write the plan of its landing on main; the plan file is the only other write
    Plan(TopicPlanArgs),
    /// Carry out a plan: push topic to main (fast-forward only), then delete the topic branch; owner only
    Apply(TopicApplyArgs),
}

#[derive(Args)]
pub(super) struct TopicPlanArgs {
    /// Local and remote topic branch (short name)
    pub(super) branch: String,
    /// Pull request number of the topic
    #[arg(long, value_name = "N")]
    pub(super) pr: u64,
    /// Plan file to write (outside the repository)
    #[arg(long, value_name = "FILE")]
    pub(super) out: PathBuf,
    /// Repository OWNER/NAME on GitHub [default: the GitHub origin of the repository]
    #[arg(long, value_name = "OWNER/NAME")]
    pub(super) github: Option<String>,
    /// Run as if stw had been started in PATH
    #[arg(short = 'C', value_name = "PATH", default_value = ".")]
    pub(super) dir: PathBuf,
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
}

#[derive(Args)]
pub(super) struct TopicApplyArgs {
    /// Plan file written by `stw topic plan`
    pub(super) file: PathBuf,
    /// Compare and list the steps; take none (with --resume: check what a resume needs)
    #[arg(long)]
    pub(super) dry_run: bool,
    /// Take the steps after the push, when an earlier run stopped there
    #[arg(long)]
    pub(super) resume: bool,
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
}

fn github_state() -> std::result::Result<GithubState, Stop> {
    let gh = GithubState::discover(false);
    if gh.client().is_some() {
        return Ok(gh);
    }
    Err(Stop::refused(
        "hosting-api-unavailable",
        gh.note.clone().unwrap_or_default(),
        "set GH_TOKEN to a token that can read the repository",
    ))
}

fn doc(command: &str, outcome: &str, writes: &[&str], next: &[(String, String)]) -> Value {
    json!({
        "schema_version": 3,
        "command": command,
        "outcome": outcome,
        "writes": writes,
        "operation": null,
        "undo": null,
        "next": next.iter().map(|(c, w)| json!({"command": c, "why": w})).collect::<Vec<_>>(),
    })
}

fn render_stop(command: &str, as_json: bool, stop: Stop) -> u8 {
    if as_json {
        let outcome = if stop.exit == exit::USAGE {
            "refused"
        } else {
            "failed"
        };
        let next = [(stop.next.clone(), "see the error".to_string())];
        let mut d = doc(command, outcome, &stop.writes, &next);
        d["error"] = json!({"code": stop.code, "message": stop.message, "next": stop.next});
        d["steps"] = json!(stop.steps);
        print_json(&d);
    } else {
        for s in &stop.steps {
            println!("{}", step_line(s));
        }
        eprintln!(
            "error: {}: {}\nnext:  {}",
            stop.code, stop.message, stop.next
        );
    }
    stop.exit
}

fn step_line(s: &Value) -> String {
    format!(
        "step {} {}: {}",
        s["step"],
        s["status"].as_str().unwrap_or_default(),
        s["text"].as_str().unwrap_or_default()
    )
}

fn plan_text(plan: &Value, file: &Path) -> String {
    let s = &plan["state"];
    let g = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let blocked = plan["blocked"] == true;
    let ok = s["changes"]
        .as_object()
        .map_or(0, |m| m.values().filter(|c| c["state"] == "ok").count());
    let mut t = format!(
        "Plan: land {} on main{}\n",
        g(&s["topic"]),
        if blocked { "  [BLOCKED]" } else { "" }
    );
    let _ = writeln!(
        t,
        "  topic head   {} (local = remote: {})",
        g(&s["topic_head_local"]),
        s["topic_head_local"] == s["topic_head_remote"]
    );
    let _ = writeln!(
        t,
        "  origin/main  {} (remote: {})",
        g(&s["origin_main_local"]),
        g(&s["origin_main_remote"])
    );
    let _ = writeln!(
        t,
        "  fast-forward {}, {} commit(s), merge commits: {}",
        s["fast_forward"],
        s["commit_count"],
        s["merge_commits"].as_array().map_or(0, Vec::len)
    );
    let _ = writeln!(
        t,
        "  changes      {}, CLEAR ok: {ok}",
        s["changes"].as_object().map_or(0, |m| m.len())
    );
    let _ = writeln!(
        t,
        "  PR #{}       {}, draft={}, base {}, head {}",
        s["pr"]["number"],
        g(&s["pr"]["state"]),
        s["pr"]["draft"],
        g(&s["pr"]["base"]),
        g(&s["pr"]["head"])
    );
    let ci: Vec<String> = s["ci"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|c| format!("{}={}", g(&c["name"]), g(&c["conclusion"])))
                .collect()
        })
        .unwrap_or_default();
    let _ = writeln!(t, "  CI           {}", ci.join(", "));
    if blocked {
        t.push_str("Blocked:\n");
        let reasons = plan["blocked_reasons"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        for r in reasons.iter().take(8) {
            let _ = writeln!(t, "  - {}", g(r));
        }
        if reasons.len() > 8 {
            let _ = writeln!(t, "  ... {} more in the file", reasons.len() - 8);
        }
    }
    t.push_str("Steps:\n");
    for st in plan["steps"].as_array().into_iter().flatten() {
        let _ = writeln!(t, "  {}", g(st));
    }
    let _ = writeln!(
        t,
        "File: {}\nplan_sha256: {}",
        file.display(),
        g(&plan["plan_sha256"])
    );
    t
}

pub(super) fn run_topic(command: TopicCommand) -> Result<u8> {
    Ok(match command {
        TopicCommand::Plan(a) => run_plan(a),
        TopicCommand::Apply(a) => run_apply_topic(a),
    })
}

fn run_plan(a: TopicPlanArgs) -> u8 {
    let result = (|| -> std::result::Result<(Value, PathBuf, bool), Stop> {
        let dir = std::fs::canonicalize(&a.dir).map_err(|e| {
            Stop::refused(
                "usage",
                format!("-C {}: {e}", a.dir.display()),
                "stw topic plan BRANCH --pr N --out FILE",
            )
        })?;
        let github = match a.github.clone() {
            Some(r) if lint_pr_cmd::valid_repo(&r) => r,
            Some(_) => {
                return Err(Stop::refused(
                    "usage",
                    "--github must be OWNER/NAME",
                    "stw topic plan BRANCH --pr N --github OWNER/NAME --out FILE",
                ))
            }
            None => repo::open_isolated(&dir)
                .ok()
                .and_then(|g| repo::slug(&g))
                .ok_or_else(|| {
                    Stop::refused(
                        "usage",
                        "origin is not a GitHub repository",
                        "stw topic plan BRANCH --pr N --github OWNER/NAME --out FILE",
                    )
                })?,
        };
        if a.pr == 0 {
            return Err(Stop::refused(
                "usage",
                "--pr must be a positive number",
                "stw topic plan BRANCH --pr N --out FILE",
            ));
        }
        if crate::git_runner::BranchRef::parse(&format!("refs/heads/{}", a.branch)).is_none() {
            return Err(Stop::refused(
                "usage",
                format!("{} is not a usable branch name", escape_name(&a.branch)),
                "stw topic plan BRANCH --pr N --out FILE",
            ));
        }
        let gh = github_state()?;
        let client = gh.client().expect("checked");
        let q = Query {
            dir: &dir,
            branch: &a.branch,
            github: &github,
            pr: a.pr,
        };
        let mut refs_changed = false;
        topic::plan_tracking_fetch(client, &q, &a.out, &mut refs_changed)
            .map(|p| (p, a.out.clone(), refs_changed))
    })();
    match result {
        Err(stop) => render_stop("topic plan", a.json, stop),
        Ok((plan, file, refs_changed)) => {
            let blocked = plan["blocked"] == true;
            let next = if blocked {
                (
                    format!(
                        "stw topic plan {} --pr {} --out {}",
                        crate::oplog::undo_plan::shell_word(&a.branch),
                        a.pr,
                        crate::topic::plan_path_word(&file)
                    ),
                    "after the blockers are gone".to_string(),
                )
            } else {
                (
                    format!("stw topic apply {}", crate::topic::plan_path_word(&file)),
                    "the owner takes the steps (refused when STW_ACTOR is set)".to_string(),
                )
            };
            if a.json {
                let writes: &[&str] = if refs_changed {
                    &["local-ref", "file"]
                } else {
                    &["file"]
                };
                let mut d = doc(
                    "topic plan",
                    if blocked { "blocked" } else { "planned" },
                    writes,
                    &[next],
                );
                d["plan_file"] = json!(file.display().to_string());
                d["plan_sha256"] = plan["plan_sha256"].clone();
                d["blocked"] = plan["blocked"].clone();
                d["blocked_reasons"] = plan["blocked_reasons"].clone();
                d["state"] = plan["state"].clone();
                d["steps"] = plan["steps"].clone();
                print_json(&d);
            } else {
                print!(
                    "{}\nnext\n  {:<34} {}\n",
                    plan_text(&plan, &file),
                    next.0,
                    next.1
                );
            }
            if blocked {
                exit::FAILED
            } else {
                exit::OK
            }
        }
    }
}

fn run_apply_topic(a: TopicApplyArgs) -> u8 {
    let result = (|| -> std::result::Result<topic_apply::Done, Stop> {
        // before anything is read: also an empty STW_ACTOR refuses, on every path
        if crate::change::claim::actor_env().is_some() {
            return Err(Stop::refused(
                "owner-only",
                "STW_ACTOR is set; only the owner runs apply",
                "ask the owner to run: stw topic apply FILE",
            ));
        }
        let plan = topic_apply::load_plan(&a.file)?;
        let gh = github_state()?;
        let client = gh.client().expect("checked");
        let mode = match (a.resume, a.dry_run) {
            (true, true) => Mode::ResumeDryRun,
            (true, false) => Mode::Resume,
            (false, true) => Mode::DryRun,
            (false, false) => Mode::Run,
        };
        topic_apply::apply(client, plan, &a.file, mode, !a.json)
    })();
    match result {
        Err(stop) => render_stop("topic apply", a.json, stop),
        Ok(done) => {
            let outcome = if done.dry_run { "planned" } else { "done" };
            if a.json {
                let mut d = doc("topic apply", outcome, &done.writes, &[]);
                d["steps"] = json!(done.steps);
                d["plan_sha256"] = done.plan["plan_sha256"].clone();
                print_json(&d);
            } else {
                for s in &done.steps {
                    println!("{}", step_line(s));
                }
            }
            exit::OK
        }
    }
}
