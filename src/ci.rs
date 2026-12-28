//! `stw ci`: the tested commits of the default branch of a repository with a GitHub origin, newest first. A commit is
//! tested when it has an Actions run on that branch (pull request events are left out). The class of a commit is read
//! as `stw status` reads `ci_main` (`status_ci::read_class`) and made stricter by the listed runs
//! (`status_ci::with_runs`); the workflows and jobs explain it. Read-only (GET). What was not read is `unknown` or an
//! error with its cause, never green.
//!
//! Requests of a run: the repository, at most `BRANCH_RUN_PAGES` pages of 100 runs, per commit the check runs and
//! statuses (and the Actions runs of the commit when check runs are refused), at most `MAX_JOB_READS` job
//! lists and at most `MAX_ANNOTATION_READS` annotation lists.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{json, Value};

use crate::error::{Class, Error};
use crate::github::reads::{Budget, Job, Read, WorkflowRun, BRANCH_RUN_PAGES};
use crate::github::{parse_utc, Client};
use crate::status_ci::{counts, current_runs, read_class, with_runs};

/// The most job lists of one run of the command.
pub const MAX_JOB_READS: usize = 40;

/// The most annotation lists of one run of the command.
pub const MAX_ANNOTATION_READS: usize = 10;

/// What GitHub writes on a job it cancelled because no runner took it.
const NOT_ACQUIRED: &str = "was not acquired by Runner";

/// A job that waited shorter for a runner is not asked about: it was cancelled, not lost.
const NO_RUNNER_AFTER: i64 = 600;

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

/// The tested commits, the one tested last first, each with the run of every workflow and event whose current attempt
/// started last, and every other run of the commit that is not completed.
fn tested<'a>(
    runs: &'a [WorkflowRun],
    branch: &str,
    cut: bool,
) -> Vec<(String, Vec<&'a WorkflowRun>)> {
    let mut commits: BTreeMap<&str, Vec<&WorkflowRun>> = BTreeMap::new();
    for r in runs.iter().filter(|r| counts(r, branch)) {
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
        .map(|(sha, of)| (sha.to_string(), current_runs(&of)))
        .collect()
}

/// A job with its wait: from its creation to its start, or to now while it is queued for a runner. A completed job
/// without a runner and a step never started. It is `no_runner` only when it was cancelled after a long such wait and
/// `lost` finds GitHub's own word for it: a job cancelled by a person, also while it waited for an approval, is not.
/// What the answer does not show is null.
fn job_json(j: &Job, now: i64, lost: impl FnOnce() -> Option<bool>) -> Value {
    let done = j.status == "completed";
    let ended_badly = done && !matches!(j.conclusion.as_deref(), Some("success" | "skipped"));
    let never_started = match j.ran {
        Some(ran) => Some(ended_badly && !ran),
        None => (!ended_badly).then_some(false),
    };
    let ran = j.ran == Some(true);
    let started = j.started_at.as_deref().filter(|_| ran);
    let until = if ran {
        started.and_then(parse_utc)
    } else if never_started == Some(true) {
        j.completed_at.as_deref().and_then(parse_utc)
    } else {
        (j.status == "queued").then_some(now)
    };
    let waited = parse_utc(&j.created_at)
        .zip(until)
        .map(|(from, to)| to - from)
        .filter(|s| *s >= 0);
    let no_runner = never_started.and_then(|never| {
        let asked = never
            && j.conclusion.as_deref() == Some("cancelled")
            && waited.is_some_and(|s| s >= NO_RUNNER_AFTER);
        if asked {
            lost()
        } else {
            Some(false)
        }
    });
    json!({
        "name": j.name, "status": j.status, "conclusion": j.conclusion, "created_at": j.created_at,
        "started_at": started, "completed_at": j.completed_at, "waited_seconds": waited,
        "never_started": never_started, "no_runner": no_runner,
    })
}

/// What a run of the command asks for.
pub struct Ask {
    /// The most tested commits.
    pub limit: usize,
    /// Read the job lists of green runs too.
    pub all_jobs: bool,
}

struct Listed {
    branch: String,
    commits: Vec<Value>,
    truncated: Option<String>,
}

fn read_reason(class: Class) -> stw_model::Reason {
    use stw_model::Reason;
    match class {
        Class::Timeout => Reason::TimeBudget,
        Class::Unauthorized => Reason::Unauthorized,
        Class::Forbidden => Reason::Forbidden,
        Class::RateLimited => Reason::RateLimited,
        Class::Unreadable => Reason::Unreadable,
        _ => Reason::Failed,
    }
}

fn commits(c: &Client, slug: &str, dir: &Path, ask: &Ask, now: i64) -> Result<Listed, Error> {
    let branch = c.default_branch(slug)?;
    let read = c.branch_runs(slug, &branch, |runs| {
        tested(runs, &branch, true).len() >= ask.limit
    })?;
    let mut tested = tested(&read.runs, &branch, read.more);
    let bound = (read.more && tested.len() < ask.limit).then(|| {
        format!(
            "only the newest {} runs of the branch were read",
            BRANCH_RUN_PAGES * 100
        )
    });
    let short = read
        .short_of
        .map(|total| format!("total_count is {total}, {} runs were read", read.runs.len()));
    let truncated = bound.or(short);
    if let (true, Some(why)) = (tested.is_empty(), &truncated) {
        return Err(Error::github(format!("no commit is complete: {why}")));
    }
    tested.truncate(ask.limit);
    let ids: BTreeSet<gix::ObjectId> = tested
        .iter()
        .filter_map(|(sha, _)| gix::ObjectId::from_hex(sha.as_bytes()).ok())
        .collect();
    let changes = crate::change::ending_at(dir, &ids);
    let mut job_reads = 0;
    let mut annotation_reads = 0;
    // whether GitHub says that no runner took the job; `None` when that was not read
    let mut lost = |job: u64| {
        if job == 0 || c.rate_limited() || annotation_reads >= MAX_ANNOTATION_READS {
            return None;
        }
        annotation_reads += 1;
        let messages = whole("annotations", c.annotations(slug, job)).ok()?;
        Some(messages.iter().any(|m| m.contains(NOT_ACQUIRED)))
    };
    let out = tested
        .into_iter()
        .map(|(sha, runs)| {
            let limited = || "not read: the rate limit is reached".to_string();
            let class = if c.rate_limited() {
                Err(Error::github_class(Class::RateLimited, limited()))
            } else {
                read_class(c, slug, &sha)
                    .and_then(|(class, source, _)| {
                        with_runs(class, &runs).map(|value| (value,source)).map_err(Error::github)
                    })
            };
            let failure = class.as_ref().err().map(|e| read_reason(e.class()));
            let (class, source, reason) = match class {
                Ok((class, source)) => (class, Some(source), None),
                Err(why) => ("unknown", None, Some(why.to_string().chars().take(200).collect::<String>())),
            };
            let workflows: Vec<Value> = runs
                .iter()
                .map(|r| {
                    // the jobs of a green run explain nothing about the class
                    let needed = ask.all_jobs
                        || r.status != "completed"
                        || !matches!(r.conclusion.as_deref(), Some("success" | "skipped" | "neutral"));
                    let jobs = if !needed {
                        None
                    } else if c.rate_limited() {
                        Some(Err(limited()))
                    } else if job_reads >= MAX_JOB_READS {
                        Some(Err(format!("not read: more than {MAX_JOB_READS} job lists")))
                    } else {
                        job_reads += 1;
                        Some(whole("jobs", c.run_jobs(slug, r.id, &Budget::default())))
                    };
                    let (jobs, jobs_error) = match jobs {
                        Some(Ok(jobs)) => (Some(jobs.iter().map(|j| job_json(j, now, || lost(j.id))).collect::<Vec<_>>()), None),
                        Some(Err(why)) => (None, Some(why.to_string().chars().take(200).collect::<String>())),
                        None => (None, None),
                    };
                    // only an https page of GitHub is passed on: a viewer links it
                    let url = Some(r.html_url.as_str()).filter(|u| u.starts_with("https://github.com/"));
                    json!({
                        "name": r.name, "event": r.event, "status": r.status, "conclusion": r.conclusion,
                        "attempt": r.run_attempt, "url": url, "created_at": r.created_at,
                        "updated_at": r.updated_at, "jobs": jobs, "jobs_error": jobs_error,
                        "jobs_not_read": !needed,
                    })
                })
                .collect();
            let change = gix::ObjectId::from_hex(sha.as_bytes())
                .ok()
                .and_then(|id| changes.get(&id));
            json!({
                "sha": sha, "class": class, "source": source, "reason": reason, "failure": failure, "change": change,
                "workflows": workflows,
            })
        })
        .collect();
    Ok(Listed {
        branch,
        commits: out,
        truncated,
    })
}

/// The document of `stw ci`. `slug` is `None` for a repository without a GitHub origin (nothing to read);
/// `client` is the cause when GitHub cannot be asked.
pub fn document(
    dir: &Path,
    slug: Option<&str>,
    client: Result<&Client, String>,
    ask: &Ask,
    now: i64,
) -> Value {
    let mut failure = None;
    let (listed, error, requests) = match (slug, client) {
        (None, _) => (None, None, 0),
        (Some(_), Err(why)) => (None, Some(why), 0),
        (Some(slug), Ok(c)) => match commits(c, slug, dir, ask, now) {
            Ok(listed) => (Some(listed), None, c.stats().requests),
            Err(why) => {
                failure = Some(read_reason(why.class()));
                let why = why.to_string().chars().take(300).collect::<String>();
                (None, Some(why), c.stats().requests)
            }
        },
    };
    let (branch, list, truncated) = match listed {
        Some(l) => (Some(l.branch), l.commits, l.truncated),
        None => (None, Vec::new(), None),
    };
    json!({
        "schema_version": 1, "command": "ci", "repository": slug, "branch": branch, "read": error.is_none(),
        "error": error, "failure": failure, "truncated": truncated, "read_at": now, "requests": requests, "commits": list,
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
    if let Some(why) = doc["truncated"].as_str() {
        out.push_str(&format!("list cut: {why}\n"));
    }
    let list = doc["commits"].as_array().map_or(&[][..], Vec::as_slice);
    if list.is_empty() {
        out.push_str("no tested commit\n");
        return out;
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
            if w["jobs_not_read"] == true {
                out.push_str("    jobs not read (--jobs all)\n");
            } else if let Some(why) = w["jobs_error"].as_str() {
                let why = crate::github::reads::escape_untrusted(why, 200).0;
                out.push_str(&format!("    jobs not read: {why}\n"));
            }
            for j in w["jobs"].as_array().into_iter().flatten() {
                let state = j["conclusion"]
                    .as_str()
                    .or(j["status"].as_str())
                    .unwrap_or("");
                out.push_str(&format!("    {}: {state}", text(&j["name"])));
                if j["no_runner"] == true {
                    out.push_str(", no runner");
                } else if j["never_started"] == true {
                    out.push_str(", never started");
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

/// Translate the read shared with the text renderer at the version boundary.
pub fn report(
    doc: &Value,
    repo: stw_model::Repo,
    note: Option<&str>,
) -> crate::error::Result<stw_model::Envelope<stw_model::Ci>> {
    use stw_model::{Ci, Envelope, Known, Outcome, Reason, Time};
    let mut error = None;
    let mut notices = Vec::new();
    let commits = if let Some(message) = doc["error"].as_str() {
        let why = match note {
            Some("offline") => Reason::NotRead,
            Some("no-token") => Reason::GithubNoToken,
            Some(_) => Reason::Failed,
            None => serde_json::from_value(doc["failure"].clone())?,
        };
        if note == Some("offline") {
            notices.push(stw_model::Notice {
                code: "offline".into(),
                message: message.into(),
                source: "github".into(),
                repos: vec![repo.clone()],
                changes: vec![],
                count: None,
            });
        } else {
            error = Some(stw_model::Error {
                code: "github-read".into(),
                message: message.into(),
                next: vec![],
                repo: Some(repo.clone()),
            });
        }
        Known::Unknown { reason: why }
    } else {
        let mut commits = Vec::new();
        for mut entry in doc["commits"]
            .as_array()
            .expect("commit list")
            .iter()
            .cloned()
        {
            entry["commit"] = entry.as_object_mut().unwrap().remove("sha").unwrap();
            let class = entry["class"].take();
            let known = if let Some(reason) = entry
                .as_object_mut()
                .unwrap()
                .remove("failure")
                .filter(|r| !r.is_null())
            {
                Known::Unknown {
                    reason: serde_json::from_value(reason)?,
                }
            } else {
                Known::Ok { value: class }
            };
            entry["class"] = serde_json::to_value(known)?;
            commits.push(serde_json::from_value(entry)?);
        }
        Known::Ok { value: commits }
    };
    let data = Ci {
        repo,
        github: serde_json::from_value(doc["repository"].clone())?,
        branch: serde_json::from_value(doc["branch"].clone())?,
        truncated: serde_json::from_value(doc["truncated"].clone())?,
        read_at: Time::from_seconds(doc["read_at"].as_i64().expect("read time"))?,
        requests: serde_json::from_value(doc["requests"].clone())?,
        commits,
    };
    Ok(Envelope {
        schema_version: 5,
        command: "ci".into(),
        outcome: if error.is_some() {
            Outcome::Failed
        } else {
            Outcome::Listed
        },
        data: Some(data),
        writes: vec![],
        operation: None,
        next: vec![],
        notices,
        error,
    })
}
