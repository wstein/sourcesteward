//! `stw ci`: the tested commits of the default branch of a repository with a GitHub origin, newest first. A commit is
//! tested when it has an Actions run on that branch (pull request events are left out). The class of a commit is read
//! as `stw status` reads `ci_main` (`status_ci::read_class`); the workflows and jobs explain it. Read-only (GET).
//! What was not read is `unknown` or an error with its cause, never green.
//!
//! Requests of a run: the repository, one page of 100 runs, per commit the check runs and statuses (and the Actions
//! runs of the commit when check runs are refused), and the jobs of at most `MAX_JOB_READS` runs.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{json, Value};

use crate::github::reads::{Budget, Job, Read, WorkflowRun};
use crate::github::{parse_utc, Client};
use crate::status_ci::read_class;

/// The most job lists of one run of the command.
pub const MAX_JOB_READS: usize = 40;

fn whole<T>(what: &str, r: crate::error::Result<Read<T>>) -> Result<Vec<T>, String> {
    match r.map_err(|e| e.to_string())? {
        Read::Observed(o) => match o.incomplete {
            None => Ok(o.items),
            Some(why) => Err(format!("{what} read incompletely ({why})")),
        },
        Read::Denied { message, .. } => Err(message),
        Read::NotFound => Err(format!("{what}: not found")),
        Read::Failed(m) => Err(m),
    }
}

/// The runs of the branch and whether older ones were left out.
fn branch_runs(c: &Client, slug: &str, branch: &str) -> Result<(Vec<WorkflowRun>, bool), String> {
    match c.branch_runs(slug, branch).map_err(|e| e.to_string())? {
        Read::Observed(o) if o.items.len() >= 100 => Ok((o.items, true)),
        Read::Denied { message, .. } => Err(format!("{message}; it needs Actions: Read")),
        other => whole("Actions runs", Ok(other)).map(|runs| (runs, false)),
    }
}

/// The tested commits, the one tested last first, each with the newest run of every workflow and event.
fn tested(runs: &[WorkflowRun], cut: bool) -> Vec<(String, Vec<&WorkflowRun>)> {
    let mut commits: BTreeMap<&str, Vec<&WorkflowRun>> = BTreeMap::new();
    for r in runs.iter().filter(|r| !r.event.starts_with("pull_request")) {
        if let Some(sha) = r.head_sha.as_deref() {
            commits.entry(sha).or_default().push(r);
        }
    }
    let first = |of: &[&WorkflowRun]| of.iter().map(|r| r.created_at.clone()).min();
    let mut commits: Vec<_> = commits.into_iter().collect();
    commits.sort_by(|a, b| first(&b.1).cmp(&first(&a.1)).then(a.0.cmp(b.0)));
    // a full page may have cut the runs of the oldest commit
    if cut {
        commits.pop();
    }
    commits
        .into_iter()
        .map(|(sha, of)| {
            let mut newest: BTreeMap<(u64, &str), &WorkflowRun> = BTreeMap::new();
            for r in of {
                let rank = |r: &WorkflowRun| (r.created_at.clone(), r.run_attempt, r.id);
                let key = (r.workflow_id, r.event.as_str());
                if newest.get(&key).is_none_or(|old| rank(r) > rank(old)) {
                    newest.insert(key, r);
                }
            }
            let mut newest: Vec<_> = newest.into_values().collect();
            newest.sort_by(|a, b| (&a.name, &a.event).cmp(&(&b.name, &b.event)));
            (sha.to_string(), newest)
        })
        .collect()
}

/// A job with its wait: from its creation to its start, or to now while no runner took it. A job that completed
/// without ever getting a runner says so (`no_runner`): that is not a failed test.
fn job_json(j: &Job, now: i64) -> Value {
    let done = j.status == "completed";
    let no_runner =
        done && !j.ran && !matches!(j.conclusion.as_deref(), Some("success" | "skipped"));
    let started = j.started_at.as_deref().filter(|_| j.ran);
    let until = if j.ran {
        started.and_then(parse_utc)
    } else if done {
        j.completed_at
            .as_deref()
            .and_then(parse_utc)
            .filter(|_| no_runner)
    } else {
        Some(now)
    };
    let waited = parse_utc(&j.created_at)
        .zip(until)
        .map(|(from, to)| to - from)
        .filter(|s| *s >= 0);
    json!({
        "name": j.name, "status": j.status, "conclusion": j.conclusion, "created_at": j.created_at,
        "started_at": started, "completed_at": j.completed_at, "waited_seconds": waited, "no_runner": no_runner,
    })
}

fn commits(
    c: &Client,
    slug: &str,
    dir: &Path,
    limit: usize,
    now: i64,
) -> Result<(String, Vec<Value>), String> {
    let branch = c.default_branch(slug).map_err(|e| e.to_string())?;
    let (runs, cut) = branch_runs(c, slug, &branch)?;
    let mut tested = tested(&runs, cut);
    tested.truncate(limit);
    let ids: BTreeSet<gix::ObjectId> = tested
        .iter()
        .filter_map(|(sha, _)| gix::ObjectId::from_hex(sha.as_bytes()).ok())
        .collect();
    let changes = crate::change::ending_at(dir, &ids);
    let mut job_reads = 0;
    let out = tested
        .into_iter()
        .map(|(sha, runs)| {
            let limited = || "not read: the rate limit is reached".to_string();
            let class = if c.rate_limited() {
                Err(limited())
            } else {
                read_class(c, slug, &sha)
            };
            let (class, source, reason) = match class {
                Ok((class, source)) => (class, Some(source), None),
                Err(why) => ("unknown", None, Some(why.chars().take(200).collect::<String>())),
            };
            let workflows: Vec<Value> = runs
                .iter()
                .map(|r| {
                    let jobs = if c.rate_limited() {
                        Err(limited())
                    } else if job_reads >= MAX_JOB_READS {
                        Err(format!("not read: more than {MAX_JOB_READS} runs"))
                    } else {
                        job_reads += 1;
                        whole("jobs", c.run_jobs(slug, r.id, &Budget::default()))
                    };
                    let (jobs, jobs_error) = match jobs {
                        Ok(jobs) => (Some(jobs.iter().map(|j| job_json(j, now)).collect::<Vec<_>>()), None),
                        Err(why) => (None, Some(why.chars().take(200).collect::<String>())),
                    };
                    json!({
                        "name": r.name, "event": r.event, "status": r.status, "conclusion": r.conclusion,
                        "attempt": r.run_attempt, "url": r.html_url, "created_at": r.created_at,
                        "updated_at": r.updated_at, "jobs": jobs, "jobs_error": jobs_error,
                    })
                })
                .collect();
            let change = gix::ObjectId::from_hex(sha.as_bytes())
                .ok()
                .and_then(|id| changes.get(&id));
            json!({
                "sha": sha, "class": class, "source": source, "reason": reason, "change": change,
                "workflows": workflows,
            })
        })
        .collect();
    Ok((branch, out))
}

/// The document of `stw ci`. `slug` is `None` for a repository without a GitHub origin (nothing to read);
/// `client` is the cause when GitHub cannot be asked.
pub fn document(
    dir: &Path,
    slug: Option<&str>,
    client: Result<&Client, String>,
    limit: usize,
    now: i64,
) -> Value {
    let (branch, list, error, requests) = match (slug, client) {
        (None, _) => (None, Vec::new(), None, 0),
        (Some(_), Err(why)) => (None, Vec::new(), Some(why), 0),
        (Some(slug), Ok(c)) => match commits(c, slug, dir, limit, now) {
            Ok((branch, list)) => (Some(branch), list, None, c.stats().requests),
            Err(why) => {
                let why = why.chars().take(300).collect::<String>();
                (None, Vec::new(), Some(why), c.stats().requests)
            }
        },
    };
    json!({
        "schema_version": 1, "command": "ci", "repository": slug, "branch": branch, "read": error.is_none(),
        "error": error, "read_at": now, "requests": requests, "commits": list,
    })
}

fn wait_text(seconds: i64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m", seconds / 60)
    }
}

/// The text of a document. Text from GitHub was escaped when it was read.
pub fn render(doc: &Value) -> String {
    let text = |v: &Value| v.as_str().unwrap_or("").to_string();
    let mut out = String::new();
    if let Some(why) = doc["error"].as_str() {
        let why = crate::github::reads::escape_untrusted(why, 300).0;
        return format!("CI unknown: {why}\n");
    }
    let list = doc["commits"].as_array().map_or(&[][..], Vec::as_slice);
    if list.is_empty() {
        return "no tested commit\n".into();
    }
    for c in list {
        let short: String = text(&c["sha"]).chars().take(10).collect();
        out.push_str(&format!("{short}  {}", text(&c["class"])));
        if let Some(id) = c["change"].as_str() {
            out.push_str(&format!("  change {id}"));
        }
        if let Some(why) = c["reason"].as_str() {
            let why = crate::github::reads::escape_untrusted(why, 200).0;
            out.push_str(&format!("  ({why})"));
        }
        out.push('\n');
        for w in c["workflows"].as_array().into_iter().flatten() {
            let state = w["conclusion"]
                .as_str()
                .or(w["status"].as_str())
                .unwrap_or("");
            out.push_str(&format!(
                "  {} ({}), attempt {}: {state}  {}\n",
                text(&w["name"]),
                text(&w["event"]),
                w["attempt"],
                text(&w["url"])
            ));
            if w["jobs"].is_null() {
                out.push_str("    jobs not read\n");
            }
            for j in w["jobs"].as_array().into_iter().flatten() {
                let state = j["conclusion"]
                    .as_str()
                    .or(j["status"].as_str())
                    .unwrap_or("");
                out.push_str(&format!("    {}: {state}", text(&j["name"])));
                if j["no_runner"] == true {
                    out.push_str(", no runner");
                }
                if let Some(s) = j["waited_seconds"].as_i64() {
                    out.push_str(&format!(", waited {}", wait_text(s)));
                }
                out.push('\n');
            }
        }
    }
    out
}
