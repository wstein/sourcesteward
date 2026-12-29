//! `stw topic plan`: read the state of a topic branch and write the plan of its fast-forward landing on `main`.
//!
//! The plan is one JSON file: the state of the world (branch heads, commits, reviews, pull request, checks) and the
//! steps that `stw topic apply` would take. `plan` fetches the remote state and writes the plan file. The state is
//! read by one function that `apply` calls again, so that both see the same fields (`topic_apply`).
use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::change::local_review::{topic_review, TopicReview};
use crate::error::exit;
use crate::git_runner::BranchRef;
use crate::github::reads::{Budget, CheckRun, CommitStatus, Read};
use crate::github::Client;
use crate::sync::fetch::Fetch;

pub const VERSION: u64 = 1;
/// The branch the topic lands on. Fixed: no option can name another one.
pub const TARGET_BRANCH: &str = "main";
pub const TARGET_REF: &str = "refs/heads/main";
/// A plan file larger than this is not read.
pub const MAX_PLAN_BYTES: u64 = 8 << 20;

/// Spell a plan path as one shell word that cannot be mistaken for an option.
pub(crate) fn plan_path_word(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let path = if raw.starts_with('-') {
        format!("./{raw}")
    } else {
        raw.into_owned()
    };
    crate::oplog::undo_plan::shell_word(&path)
}

/// Why a command did not do it, or stopped halfway: code, message, next command, exit code.
#[derive(Debug)]
pub struct Stop {
    pub code: &'static str,
    pub message: String,
    pub next: String,
    pub exit: u8,
    /// What was written before the stop.
    pub writes: Vec<&'static str>,
    /// The steps taken before the stop (`apply`).
    pub steps: Vec<Value>,
}

impl Stop {
    pub fn new(
        code: &'static str,
        message: impl Into<String>,
        next: impl Into<String>,
        exit: u8,
    ) -> Stop {
        Stop {
            code,
            message: message.into(),
            next: next.into(),
            exit,
            writes: Vec::new(),
            steps: Vec::new(),
        }
    }
    /// Refused before the planned operation (exit 2); a preceding fetch may have updated local refs.
    pub fn refused(
        code: &'static str,
        message: impl Into<String>,
        next: impl Into<String>,
    ) -> Stop {
        Stop::new(code, message, next, exit::USAGE)
    }
}

/// The inputs of one reading of the world.
pub struct Query<'a> {
    pub dir: &'a Path,
    pub branch: &'a str,
    pub github: &'a str,
    pub pr: u64,
}

struct CommitRow {
    sha: String,
    parents: usize,
    author: (String, String),
    committer: (String, String),
    stw_id: String,
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// The values of every well-formed `Stw-Id:` line of a message.
fn stw_ids(message: &str) -> Vec<&str> {
    message
        .split('\n')
        .filter_map(|line| line.strip_prefix("Stw-Id:"))
        .map(|rest| rest.trim_matches([' ', '\t']))
        .filter(|v| !v.is_empty() && !v.contains(char::is_whitespace))
        .collect()
}

fn read_commits(
    dir: &Path,
    repo: &gix::Repository,
    head: gix::ObjectId,
    base: gix::ObjectId,
) -> Result<Vec<CommitRow>, String> {
    let mut ids = crate::repo::range_commits(repo, head, base)
        .map_err(|e| format!("reading the commits failed: {e}"))?;
    ids.reverse();
    let mut rows = Vec::new();
    for id in ids {
        let fail = |e: &dyn std::fmt::Display| format!("reading commit {id} failed: {e}");
        let c = repo.find_commit(id).map_err(|e| fail(&e))?;
        let a = c.author().map_err(|e| fail(&e))?;
        let m = c.committer().map_err(|e| fail(&e))?;
        let message = text(c.message_raw().map_err(|e| fail(&e))?);
        let ids = stw_ids(&message);
        rows.push(CommitRow {
            sha: id.to_string(),
            parents: c.parent_ids().count(),
            author: (text(a.name), text(a.email)),
            committer: (text(m.name), text(m.email)),
            stw_id: match ids.as_slice() {
                [one] => (*one).to_string(),
                [] => "missing".into(),
                _ => "multiple".into(),
            },
        });
    }
    let shas: Vec<gix::ObjectId> = rows
        .iter()
        .filter_map(|row| gix::ObjectId::from_hex(row.sha.as_bytes()).ok())
        .collect();
    for (row, recorded) in rows
        .iter_mut()
        .zip(crate::change::recorded_changes(dir, &shas))
    {
        if let Some(id) = recorded {
            row.stw_id = id;
        }
    }
    Ok(rows)
}

fn complete<T>(read: crate::error::Result<Read<T>>, what: &str) -> Result<Vec<T>, String> {
    match read.map_err(|e| format!("reading {what} failed: {e}"))? {
        Read::Observed(o) if o.incomplete.is_none() => Ok(o.items),
        Read::Observed(o) => Err(format!(
            "reading {what} is incomplete: {}",
            o.incomplete.unwrap_or_default()
        )),
        Read::Denied { message, .. } => Err(format!("reading {what} was denied: {message}")),
        Read::NotFound => Err(format!("{what} not found")),
        Read::Failed(e) => Err(format!("reading {what} failed: {e}")),
    }
}

/// The checks of one commit, one row per check run and per status context (the newest status of each), sorted.
fn read_ci(client: &Client, github: &str, head: &str) -> Result<Vec<Value>, String> {
    let runs: Vec<CheckRun> = complete(
        client.check_runs(github, head, &Budget::default()),
        "the check runs",
    )?;
    let statuses: Vec<CommitStatus> = complete(
        client.commit_statuses(github, head, &Budget::default()),
        "the commit statuses",
    )?;
    let mut rows: Vec<(String, String, String)> = runs
        .iter()
        .map(|r| {
            let result = match (r.status.as_str(), r.conclusion.as_deref()) {
                ("completed", Some(c)) => c,
                (s, _) => s,
            };
            (r.name.clone(), result.to_uppercase(), r.id.to_string())
        })
        .collect();
    let mut seen = BTreeSet::new();
    for s in &statuses {
        // newest first: the first row of a context is the one that counts
        if seen.insert(s.context.clone()) {
            rows.push((s.context.clone(), s.state.to_uppercase(), s.id.to_string()));
        }
    }
    rows.sort_by(|a, b| (&a.0, &a.2).cmp(&(&b.0, &b.2)));
    Ok(rows
        .into_iter()
        .map(|(name, conclusion, id)| json!({"name": name, "conclusion": conclusion, "id": id}))
        .collect())
}

fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

/// Read the whole state. Returns the state (a JSON object) and the blockers: what stops a landing. An `Err` is a
/// read that did not work (nothing is known), not a blocker.
pub fn read_state(client: &Client, q: &Query) -> Result<(Value, Vec<String>), String> {
    read_state_tracking_fetch(client, q, &mut false)
}

/// Direct and symbolic ref targets before and after a fetch; FETCH_HEAD is not a ref.
pub(crate) fn ref_tips(
    repo: &gix::Repository,
) -> Result<std::collections::BTreeMap<Vec<u8>, String>, String> {
    let mut tips = std::collections::BTreeMap::new();
    let platform = repo.references().map_err(|e| e.to_string())?;
    for found in platform.all().map_err(|e| e.to_string())? {
        let reference = found.map_err(|e| e.to_string())?;
        tips.insert(
            reference.name().as_bstr().to_vec(),
            format!("{:?}", reference.target()),
        );
    }
    Ok(tips)
}

pub(crate) fn read_state_tracking_fetch(
    client: &Client,
    q: &Query,
    fetch_done: &mut bool,
) -> Result<(Value, Vec<String>), String> {
    let full = format!("refs/heads/{}", q.branch);
    if BranchRef::parse(&full).is_none() {
        return Err(format!("{} is not a usable branch name", q.branch));
    }
    let open = || crate::repo::open(q.dir).map_err(|e| format!("cannot open the repository: {e}"));
    let repo = open()?;
    let before = ref_tips(&repo)?;
    let fetched = crate::sync::fetch::fetch_origin(&repo, Some(client));
    // Open again after fetch so packed and loose refs are read from disk.
    let repo = open()?;
    *fetch_done = ref_tips(&repo)? != before;
    if !matches!(fetched.fetch, Fetch::Done) {
        return Err(format!(
            "git fetch origin failed: {}",
            fetched.message().unwrap_or_else(|| fetched.label())
        ));
    }

    let mut blockers = Vec::new();
    let head = crate::repo::resolve(&repo, &full);
    let remote_sha = |branch: &str| -> Result<String, String> {
        client
            .remote_branch_sha(q.github, branch)
            .map(Option::unwrap_or_default)
            .map_err(|e| format!("reading the remote branch {branch} failed: {e}"))
    };
    let remote_topic = remote_sha(q.branch)?;
    let remote_main = remote_sha(TARGET_BRANCH)?;
    let local_main = crate::repo::resolve(&repo, "refs/remotes/origin/main");
    let head_text = head.map(|h| h.to_string()).unwrap_or_default();
    let main_text = local_main.map(|h| h.to_string()).unwrap_or_default();
    if head.is_none() {
        blockers.push(format!("local topic branch {} not found", q.branch));
    }
    if remote_topic.is_empty() {
        blockers.push(format!("remote topic branch {} not found", q.branch));
    } else if head.is_some() && remote_topic != head_text {
        blockers.push("local topic head differs from remote topic head".into());
    }
    if remote_main != main_text {
        blockers.push("origin/main differs from remote main after fetch".into());
    }
    let mut fast_forward = false;
    let mut commits = Vec::new();
    if let (Some(h), Some(m)) = (head, local_main) {
        fast_forward = crate::repo::is_ancestor(&repo, m, h)
            .map_err(|e| format!("reading the history failed: {e}"))?;
        commits = read_commits(q.dir, &repo, h, m)?;
    }
    if !fast_forward {
        blockers.push("topic is not a fast-forward of origin/main".into());
    }
    if let (Some(h), Some(m)) = (head, local_main) {
        blockers.extend(crate::change::conflict_blocker(q.dir, m, h));
    }
    if q.branch == TARGET_BRANCH {
        blockers.push("the topic branch is main".into());
    }
    if fast_forward && commits.is_empty() {
        blockers.push("the topic has no commit beyond origin/main".into());
    }
    let merges: Vec<String> = commits
        .iter()
        .filter(|c| c.parents != 1)
        .map(|c| c.sha.clone())
        .collect();
    if !merges.is_empty() {
        blockers.push(format!(
            "{} commit(s) without exactly one parent (merge commit)",
            merges.len()
        ));
    }
    let ident = crate::lint_pr_cmd::git_identity(q.dir);
    let (name, email) = ident.map(|i| (i.name, i.email)).unwrap_or_default();
    if name.is_empty() || email.is_empty() {
        blockers.push("git identity (user.name/user.email) missing".into());
    }
    for c in &commits {
        if c.author != (name.clone(), email.clone()) || c.committer != (name.clone(), email.clone())
        {
            blockers.push(format!(
                "identity of commit {} differs from git config",
                short(&c.sha)
            ));
        }
        if matches!(c.stw_id.as_str(), "missing" | "multiple") {
            blockers.push(format!("commit {}: Stw-Id {}", short(&c.sha), c.stw_id));
        }
    }
    let ids: BTreeSet<&str> = commits
        .iter()
        .map(|c| c.stw_id.as_str())
        .filter(|id| !matches!(*id, "missing" | "multiple"))
        .collect();
    let mut changes = Map::new();
    for id in ids {
        let row = match topic_review(q.dir, id) {
            TopicReview::Clear { verdict, head } => {
                let last = commits
                    .iter()
                    .rev()
                    .find(|c| c.stw_id == id)
                    .map(|c| c.sha.clone());
                if last.as_deref() != Some(head.as_str()) {
                    blockers.push(format!(
                        "review of change {id} covers head {}, not the last topic commit of the change",
                        short(&head)
                    ));
                }
                json!({"code": verdict, "state": "ok", "head": head})
            }
            TopicReview::Blocked { code } => {
                blockers.push(format!("review of change {id}: {code}, no CLEAR"));
                json!({"code": code, "state": "blocked", "head": ""})
            }
            TopicReview::Unknown { message } => {
                let cut: String = message.chars().take(80).collect();
                blockers.push(format!("review of change {id}: unknown ({cut})"));
                json!({"code": "", "state": "unknown", "head": ""})
            }
        };
        changes.insert(id.to_string(), row);
    }
    let pull = client
        .lint_pull(q.github, q.pr)
        .map_err(|e| format!("reading pull request #{} failed: {e}", q.pr))?;
    let facts = crate::ready_check::decode_pull(&pull.body)?;
    let pr = json!({"number": q.pr, "state": facts.state.to_uppercase(), "draft": facts.draft,
        "head": facts.head, "base": facts.base_ref});
    if !remote_topic.is_empty() && facts.head != remote_topic {
        blockers.push(format!(
            "PR head {} differs from remote topic head",
            short(&facts.head)
        ));
    }
    if facts.state != "open" {
        blockers.push(format!(
            "PR #{} is {}, not OPEN",
            q.pr,
            facts.state.to_uppercase()
        ));
    }
    if facts.base_ref != TARGET_BRANCH {
        blockers.push(format!(
            "PR #{} targets {}, not {TARGET_BRANCH}",
            q.pr, facts.base_ref
        ));
    }
    let ci = read_ci(client, q.github, &facts.head)?;
    if ci.is_empty() {
        blockers.push("no check runs on the PR head".into());
    }
    for c in &ci {
        if c["conclusion"] != "SUCCESS" {
            let was = c["conclusion"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("none");
            blockers.push(format!(
                "check {}: {was}",
                c["name"].as_str().unwrap_or_default()
            ));
        }
    }
    let state = json!({
        "topic": q.branch,
        "repo": q.dir.to_string_lossy(),
        "github": q.github,
        "topic_head_local": head_text,
        "topic_head_remote": remote_topic,
        "target_ref": TARGET_REF,
        "origin_main_local": main_text,
        "origin_main_remote": remote_main,
        "fast_forward": fast_forward,
        "commit_count": commits.len(),
        "merge_commits": merges,
        "identity": {"name": name, "email": email},
        "commits": commits.iter().map(|c| json!({
            "sha": c.sha,
            "author": {"name": c.author.0, "email": c.author.1},
            "committer": {"name": c.committer.0, "email": c.committer.1},
            "stw_id": c.stw_id,
        })).collect::<Vec<_>>(),
        "changes": changes,
        "pr": pr,
        "ci": ci,
    });
    Ok((state, blockers))
}

/// The steps `apply` takes, as the plan lists them.
pub fn steps(state: &Value) -> Vec<String> {
    let topic = state["topic"].as_str().unwrap_or_default();
    let head = state["topic_head_local"].as_str().unwrap_or_default();
    let pr = state["pr"]["number"].as_u64().unwrap_or(0);
    vec![
        "1. Re-read the state and compare it with this plan; any deviation aborts; only the fetch has written remote-tracking refs.".into(),
        format!("2. git push origin {head}:{TARGET_REF} (fast-forward only, no force, no tags)."),
        format!("3. git fetch origin; origin/main must equal {head}."),
        format!("4. Read PR #{pr}; expected MERGED. If not MERGED: exit 1, steps 5 and 6 are skipped."),
        format!("5. delete refs/heads/{topic} on origin, with a lease on the planned head (remote topic branch)."),
        format!("6. Delete the local branch {topic} (only at the planned head; skipped and reported if checked out in a worktree)."),
    ]
}

/// The canonical text of a JSON value: object keys sorted, no blanks. The input of the plan hash.
pub fn canonical(v: &Value, out: &mut String) {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(k.clone()).to_string());
                out.push(':');
                canonical(&m[k], out);
            }
            out.push('}');
        }
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical(x, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// SHA-256 of the plan without its `plan_sha256` field.
pub fn plan_hash(plan: &Value) -> String {
    let mut body = plan.clone();
    if let Value::Object(m) = &mut body {
        m.remove("plan_sha256");
    }
    let mut s = String::new();
    canonical(&body, &mut s);
    crate::sha256::hex(s.as_bytes())
}

/// The plan document with its hash.
pub fn build_plan(state: Value, blockers: Vec<String>) -> Value {
    let mut plan = json!({
        "version": VERSION,
        "state": state,
        "blocked": !blockers.is_empty(),
        "blocked_reasons": blockers,
        "steps": [],
    });
    plan["steps"] = json!(steps(&plan["state"]));
    let hash = plan_hash(&plan);
    plan["plan_sha256"] = json!(hash);
    plan
}

/// Field-by-field comparison: (path, plan value, current value) of every field that differs.
pub fn deviations(plan: &Value, now: &Value) -> Vec<(String, Value, Value)> {
    fn walk(path: &str, a: &Value, b: &Value, out: &mut Vec<(String, Value, Value)>) {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                let keys: BTreeSet<&String> = x.keys().chain(y.keys()).collect();
                for k in keys {
                    let p = if path.is_empty() {
                        k.to_string()
                    } else {
                        format!("{path}.{k}")
                    };
                    walk(
                        &p,
                        x.get(k).unwrap_or(&Value::Null),
                        y.get(k).unwrap_or(&Value::Null),
                        out,
                    );
                }
            }
            (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
                for (i, (u, v)) in x.iter().zip(y).enumerate() {
                    walk(&format!("{path}[{i}]"), u, v, out);
                }
            }
            _ if a != b => out.push((path.to_string(), a.clone(), b.clone())),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk("", plan, now, &mut out);
    out
}

/// True when `out` (which need not exist) lies inside the work tree `top`.
pub fn path_inside(out: &Path, top: &Path) -> bool {
    let parent = match out.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => std::path::PathBuf::from("."),
    };
    let (Ok(parent), Ok(top)) = (std::fs::canonicalize(parent), std::fs::canonicalize(top)) else {
        return false;
    };
    match out.file_name() {
        Some(name) => parent.join(name).starts_with(top),
        None => false,
    }
}

/// `stw topic plan`: the plan document and whether it is blocked. Writes the plan file.
pub fn plan(client: &Client, q: &Query, out: &Path) -> Result<Value, Stop> {
    plan_tracking_fetch(client, q, out, &mut false)
}

pub(crate) fn plan_tracking_fetch(
    client: &Client,
    q: &Query,
    out: &Path,
    fetch_done: &mut bool,
) -> Result<Value, Stop> {
    if let Some(top) = crate::repo::top_level(q.dir) {
        if path_inside(out, &top) {
            return Err(Stop::refused(
                "out-inside-repo",
                "--out must not be inside the repository: the plan is not a work file",
                "stw topic plan BRANCH --pr N --out PATH-OUTSIDE-THE-REPOSITORY",
            ));
        }
    }
    let (state, blockers) = read_state_tracking_fetch(client, q, fetch_done).map_err(|e| {
        let mut stop = Stop::new(
            "read-failed",
            e,
            "stw topic plan BRANCH --pr N --out FILE",
            exit::FAILED,
        );
        if *fetch_done {
            stop.writes.push("local-ref");
        }
        stop
    })?;
    let plan = build_plan(state, blockers);
    let mut body = serde_json::to_string_pretty(&plan).expect("a JSON value serializes");
    body.push('\n');
    std::fs::write(out, body).map_err(|e| {
        let mut stop = Stop::new(
            "plan-not-written",
            format!("cannot write {}: {e}", out.display()),
            "stw topic plan BRANCH --pr N --out FILE",
            exit::FAILED,
        );
        if *fetch_done {
            stop.writes.push("local-ref");
        }
        stop
    })?;
    Ok(plan)
}
