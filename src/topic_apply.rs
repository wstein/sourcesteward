//! `stw topic apply FILE`: carry out a plan of `stw topic plan`.
//!
//! The state is read again and compared field by field with the plan; any deviation refuses the run with no push and no
//! delete (the fetch may update remote-tracking refs). When the state is equal: push `topic:main` (fast-forward only,
//! never forced, no tags), then delete the topic branch on the remote and locally. Only the owner runs it: a set
//! `STW_ACTOR` refuses.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::error::exit;
use crate::git_runner::{self, BranchRef, Hex40, Op, RemoteName};
use crate::github::Client;
use crate::topic::{self, Query, Stop, MAX_PLAN_BYTES, TARGET_REF};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Compare, then take the steps.
    Run,
    /// Compare, then list the steps and take none.
    DryRun,
    /// A run stopped after the push: take the steps that follow it.
    Resume,
    /// `--resume --dry-run`: check what a resume needs and list the steps; take none.
    ResumeDryRun,
}

/// What a run did.
pub struct Done {
    pub plan: Value,
    pub steps: Vec<Value>,
    pub writes: Vec<&'static str>,
    pub dry_run: bool,
}

/// Seconds `apply` waits for GitHub to report the pull request as merged after the push (`STW_TOPIC_PR_WAIT`, a whole
/// number from 0 to 600, default 30). Any other value refuses the run before anything is written.
fn pr_wait() -> Result<Duration, Stop> {
    let refused = |value: &str| {
        Stop::refused(
            "wait-invalid",
            format!("STW_TOPIC_PR_WAIT={value} is not a whole number of seconds from 0 to 600"),
            "unset STW_TOPIC_PR_WAIT or set it to seconds, then run stw topic apply FILE again",
        )
    };
    match std::env::var("STW_TOPIC_PR_WAIT") {
        Err(std::env::VarError::NotPresent) => Ok(Duration::from_secs(30)),
        Ok(v) => v
            .parse::<u64>()
            .ok()
            .filter(|n| *n <= 600)
            .map(Duration::from_secs)
            .ok_or_else(|| refused(&v)),
        Err(_) => Err(refused("(not UTF-8)")),
    }
}

/// Read a plan file and check its hash. Everything wrong with it refuses with `plan-unreadable`.
pub fn load_plan(file: &Path) -> Result<Value, Stop> {
    let bad = |message: String| {
        Stop::refused(
            "plan-unreadable",
            message,
            "stw topic plan BRANCH --pr N --out FILE",
        )
    };
    let io_error = |e: std::io::Error| {
        let message = format!("cannot read the plan {}: {e}", file.display());
        if e.kind() == std::io::ErrorKind::NotFound {
            bad(message)
        } else {
            Stop::new(
                "plan-unreadable",
                message,
                "stw topic plan BRANCH --pr N --out FILE",
                crate::error::exit::FAILED,
            )
        }
    };
    let meta = std::fs::metadata(file).map_err(&io_error)?;
    if !meta.is_file() || meta.len() > MAX_PLAN_BYTES {
        return Err(bad(format!("{} is not a plan file", file.display())));
    }
    let raw = std::fs::read(file).map_err(io_error)?;
    let plan: Value =
        serde_json::from_slice(&raw).map_err(|e| bad(format!("the plan is not JSON: {e}")))?;
    if plan["plan_sha256"].as_str() != Some(topic::plan_hash(&plan).as_str()) {
        return Err(Stop::refused(
            "plan-tampered",
            "plan hash mismatch: the file changed after the plan was made",
            "stw topic plan BRANCH --pr N --out FILE",
        ));
    }
    if plan["version"] != topic::VERSION {
        return Err(bad(format!(
            "plan version {} is not {}",
            plan["version"],
            topic::VERSION
        )));
    }
    Ok(plan)
}

/// The fields of a plan that `apply` acts on, checked for their shape.
struct Target {
    dir: PathBuf,
    topic: String,
    github: String,
    pr: u64,
    head: String,
    wait: Duration,
}

fn target(plan: &Value) -> Result<Target, Stop> {
    let s = &plan["state"];
    let field = |k: &str| s[k].as_str().filter(|v| !v.is_empty()).map(str::to_string);
    let t = (|| {
        Some(Target {
            dir: PathBuf::from(field("repo")?),
            topic: field("topic")?,
            github: field("github")?,
            pr: s["pr"]["number"].as_u64()?,
            head: field("topic_head_local")?,
            wait: Duration::ZERO,
        })
    })();
    let steps_ok = plan["steps"]
        .as_array()
        .is_some_and(|a| a.iter().all(Value::is_string));
    t.filter(|_| steps_ok)
        .filter(|t| {
            Hex40::parse(&t.head).is_some()
                && BranchRef::parse(&format!("refs/heads/{}", t.topic)).is_some()
                && s["target_ref"] == TARGET_REF
                && t.dir.is_absolute()
        })
        .ok_or_else(|| {
            Stop::refused(
                "plan-unreadable",
                "the plan lacks a field apply needs, or the field is not usable",
                "stw topic plan BRANCH --pr N --out FILE",
            )
        })
}

fn step(n: u8, status: &str, text: impl Into<String>) -> Value {
    json!({"step": n, "status": status, "text": text.into()})
}

/// Apply the plan in `file`. `client` reads GitHub; the caller has checked `STW_ACTOR`.
pub fn apply(
    client: &Client,
    plan: Value,
    file: &Path,
    mode: Mode,
    announce: bool,
) -> Result<Done, Stop> {
    if plan["blocked"] != false {
        let reasons: Vec<String> = plan["blocked_reasons"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|r| r.as_str().map(|r| format!("  - {r}")))
                    .collect()
            })
            .unwrap_or_default();
        return Err(Stop::refused(
            "plan-blocked",
            format!("the plan is blocked:\n{}", reasons.join("\n")),
            "stw topic plan BRANCH --pr N --out FILE",
        ));
    }
    let mut t = target(&plan)?;
    t.wait = pr_wait()?;
    let summary = format!(
        "landing {} ({}) on {} of {} (repository {}, plan {})",
        t.topic,
        t.head,
        topic::TARGET_BRANCH,
        t.github,
        t.dir.display(),
        plan["plan_sha256"].as_str().unwrap_or_default()
    );
    let again = format!(
        "stw topic plan {} --pr {} --out {}",
        crate::oplog::undo_plan::shell_word(&t.topic),
        t.pr,
        crate::topic::plan_path_word(file)
    );
    if mode == Mode::Run || mode == Mode::DryRun {
        let op = Op::PushFastForward {
            remote: RemoteName::parse("origin").expect("valid remote"),
            branch: BranchRef::parse(TARGET_REF).expect("valid target"),
            new: Hex40::parse(&t.head).expect("checked in target"),
        };
        git_runner::check_private_review_transfer(&t.dir, &op, None).map_err(
            |error| match error {
                git_runner::GitError::PrivateReview => Stop::refused(
                    "refused",
                    "private review data would be transmitted",
                    again.clone(),
                ),
                _ => Stop::new(
                    "read-failed",
                    "cannot verify private review isolation",
                    again.clone(),
                    exit::FAILED,
                ),
            },
        )?;
    }
    if mode == Mode::Resume || mode == Mode::ResumeDryRun {
        return resume(
            client,
            plan,
            &t,
            file,
            mode == Mode::ResumeDryRun,
            announce.then_some(summary.as_str()),
        );
    }
    let q = Query {
        dir: &t.dir,
        branch: &t.topic,
        github: &t.github,
        pr: t.pr,
    };
    let mut fetched = false;
    let (now, blockers) =
        topic::read_state_tracking_fetch(client, &q, &mut fetched).map_err(|e| {
            let mut stop = Stop::new(
                "read-failed",
                format!("cannot read the state: {e}"),
                again.clone(),
                exit::FAILED,
            );
            if fetched {
                stop.writes.push("local-ref");
            }
            stop
        })?;
    let mut found: Vec<String> = topic::deviations(&plan["state"], &now)
        .into_iter()
        .map(|(path, was, is)| format!("  {path}: plan={was} now={is}"))
        .collect();
    found.extend(blockers.iter().map(|b| format!("  blocker: {b}")));
    if !found.is_empty() {
        let fetch_note = if fetched {
            "; the fetch updated local refs"
        } else {
            ""
        };
        let mut stop = Stop::new(
            "state-deviates",
            format!(
                "the state deviates from the plan; nothing was pushed or deleted{fetch_note}:\n{}",
                found.join("\n")
            ),
            again,
            exit::FAILED,
        );
        if fetched {
            stop.writes.push("local-ref");
        }
        return Err(stop);
    }
    let equal = step(1, "ok", "state equals the plan");
    if mode == Mode::DryRun {
        let steps = plan["steps"].as_array().cloned().unwrap_or_default();
        let mut all = vec![equal];
        all.extend(
            steps
                .iter()
                .skip(1)
                .enumerate()
                .map(|(i, s)| step(i as u8 + 2, "planned", s.as_str().unwrap_or_default())),
        );
        return Ok(Done {
            plan,
            steps: all,
            writes: if fetched {
                vec!["local-ref"]
            } else {
                Vec::new()
            },
            dry_run: true,
        });
    }
    let resume_cmd = format!(
        "stw topic apply {} --resume",
        crate::topic::plan_path_word(file)
    );
    if announce {
        println!("{summary}");
    }
    let head = Hex40::parse(&t.head).expect("checked in target()");
    let push = Op::PushFastForward {
        remote: RemoteName::parse("origin").expect("a plain name"),
        branch: BranchRef::parse(TARGET_REF).expect("a branch ref"),
        new: head,
    };
    let ref_snapshot = || {
        crate::repo::open(&t.dir)
            .map_err(|e| e.to_string())
            .and_then(|repo| topic::ref_tips(&repo))
    };
    let before_push = ref_snapshot().map_err(|e| {
        let mut stop = Stop::new("read-failed", e, again.clone(), exit::FAILED);
        if fetched {
            stop.writes.push("local-ref");
        }
        stop
    })?;
    let pushed = git_runner::shared().run(&t.dir, push);
    let after_push = ref_snapshot().map_err(|e| {
        let next = if pushed.is_ok() {
            resume_cmd.clone()
        } else {
            again.clone()
        };
        let mut stop = Stop::new("read-failed", e, next, exit::FAILED);
        if fetched {
            stop.writes.push("local-ref");
        }
        if pushed.is_ok() {
            stop.writes.push("remote");
        }
        stop
    })?;
    let fetched = fetched || before_push != after_push;
    if let Err(e) = pushed {
        let mut stop = Stop::new(
            "push-failed",
            format!("step 2: the push was refused or failed; nothing was deleted: {e}"),
            again,
            exit::FAILED,
        );
        if fetched {
            stop.writes.push("local-ref");
        }
        return Err(stop);
    }
    let mut steps = vec![equal, step(2, "ok", format!("origin main = {}", t.head))];
    finish(client, plan, &t, &mut steps, &resume_cmd, fetched, true)
}

/// Steps 3 to 6: shared by a run and by `--resume`.
fn finish(
    client: &Client,
    plan: Value,
    t: &Target,
    steps: &mut Vec<Value>,
    resume_cmd: &str,
    refs_changed: bool,
    pushed_here: bool,
) -> Result<Done, Stop> {
    let mut writes = if pushed_here {
        vec!["remote"]
    } else {
        Vec::new()
    };
    if refs_changed {
        writes.push("local-ref");
    }
    let mut holds = vec![format!("origin/main on the remote is {}", t.head)];
    let stop = |code: &'static str,
                message: String,
                holds: &[String],
                steps: &[Value],
                writes: &[&'static str]| {
        let mut s = Stop::new(
            code,
            format!("{message}\nwhat already holds: {}", holds.join("; ")),
            resume_cmd,
            exit::FAILED,
        );
        s.steps = steps.to_vec();
        s.writes = writes.to_vec();
        s
    };
    let fetched = (|| {
        let repo = crate::repo::open(&t.dir).map_err(|e| e.to_string())?;
        let before = topic::ref_tips(&repo)?;
        let fetched = crate::sync::fetch::fetch_origin(&repo, Some(client));
        let after = crate::repo::open(&t.dir).map_err(|e| e.to_string())?;
        if topic::ref_tips(&after)? != before && !writes.contains(&"local-ref") {
            writes.push("local-ref");
        }
        Ok::<_, String>(fetched)
    })();
    match fetched {
        Ok(f) if matches!(f.fetch, crate::sync::fetch::Fetch::Done) => {}
        Ok(f) => {
            let why = f.message().unwrap_or_else(|| f.label()).to_string();
            return Err(stop(
                "step-failed",
                format!("step 3: git fetch origin failed: {why}"),
                &holds,
                steps,
                &writes,
            ));
        }
        Err(e) => {
            return Err(stop(
                "step-failed",
                format!("step 3: {e}"),
                &holds,
                steps,
                &writes,
            ))
        }
    }
    let local = crate::repo::open(&t.dir)
        .ok()
        .and_then(|r| crate::repo::resolve(&r, "refs/remotes/origin/main"))
        .map(|id| id.to_string())
        .unwrap_or_default();
    if local != t.head {
        return Err(stop(
            "step-failed",
            "step 3: origin/main is not the plan head after the fetch".into(),
            &holds,
            steps,
            &writes,
        ));
    }
    holds.push("local origin/main = head".into());
    steps.push(step(3, "ok", "origin/main = head"));
    let deadline = Instant::now() + t.wait;
    let merged = loop {
        let state = client
            .lint_pull(&t.github, t.pr)
            .map_err(|e| e.to_string())
            .and_then(|p| crate::ready_check::decode_pull(&p.body))
            .map_err(|e| {
                stop(
                    "step-failed",
                    format!("step 4: {e}"),
                    &holds,
                    steps,
                    &writes,
                )
            })?
            .state;
        if state == "merged" || Instant::now() >= deadline {
            break state;
        }
        std::thread::sleep(Duration::from_secs(2).min(deadline - Instant::now()));
    };
    if merged != "merged" {
        steps.push(step(
            4,
            "failed",
            format!(
                "PR #{} is {}, not MERGED; steps 5 and 6 are skipped, the topic branch stays",
                t.pr,
                merged.to_uppercase()
            ),
        ));
        holds.push(format!("PR #{} is {}", t.pr, merged.to_uppercase()));
        let mut s = stop(
            "pr-not-merged",
            format!(
                "step 4: PR #{} is {}, not MERGED; steps 5 and 6 are skipped, the topic branch stays",
                t.pr,
                merged.to_uppercase()
            ),
            &holds,
            steps,
            &writes,
        );
        s.next = resume_cmd.to_string();
        return Err(s);
    }
    holds.push("PR is MERGED".into());
    steps.push(step(4, "ok", format!("PR #{} MERGED", t.pr)));
    let remote_topic = client.remote_branch_sha(&t.github, &t.topic).map_err(|e| {
        stop(
            "step-failed",
            format!("step 5: {e}"),
            &holds,
            steps,
            &writes,
        )
    })?;
    match remote_topic {
        None => steps.push(step(5, "ok", "remote topic branch already gone")),
        Some(sha) if sha != t.head => {
            return Err(stop(
                "step-failed",
                format!(
                    "step 5: remote topic head {} is not the plan head; not deleted",
                    &sha[..sha.len().min(12)]
                ),
                &holds,
                steps,
                &writes,
            ))
        }
        Some(_) => {
            let op = Op::DeleteRemoteBranch {
                remote: RemoteName::parse("origin").expect("a plain name"),
                branch: BranchRef::parse(&format!("refs/heads/{}", t.topic))
                    .expect("checked in target()"),
                expected: Hex40::parse(&t.head).expect("checked in target()"),
            };
            let snapshot = || {
                crate::repo::open(&t.dir)
                    .map_err(|e| e.to_string())
                    .and_then(|repo| topic::ref_tips(&repo))
            };
            let before = snapshot().map_err(|e| {
                stop(
                    "step-failed",
                    format!("step 5: {e}"),
                    &holds,
                    steps,
                    &writes,
                )
            })?;
            let result = git_runner::shared().run(&t.dir, op);
            if result.is_ok() && !writes.contains(&"remote") {
                writes.push("remote");
            }
            let after = snapshot().map_err(|e| {
                stop(
                    "step-failed",
                    format!("step 5: {e}"),
                    &holds,
                    steps,
                    &writes,
                )
            })?;
            if before != after && !writes.contains(&"local-ref") {
                writes.push("local-ref");
            }
            if let Err(e) = result {
                return Err(stop(
                    "step-failed",
                    format!("step 5: remote delete failed: {e}"),
                    &holds,
                    steps,
                    &writes,
                ));
            }
            steps.push(step(5, "ok", format!("remote {} deleted", t.topic)));
        }
    }
    holds.push("remote topic branch gone".into());
    let deleted = local_delete(t, steps, |m, st| {
        stop("step-failed", m, &holds, st, &writes)
    })?;
    if deleted && !writes.contains(&"local-ref") {
        writes.push("local-ref");
    }
    Ok(Done {
        plan,
        steps: steps.clone(),
        writes,
        dry_run: false,
    })
}

/// Step 6: delete the local topic branch when it is the plan head and checked out nowhere.
fn local_delete(
    t: &Target,
    steps: &mut Vec<Value>,
    fail: impl Fn(String, &[Value]) -> Stop,
) -> Result<bool, Stop> {
    let repo = crate::repo::open(&t.dir).map_err(|e| fail(format!("step 6: {e}"), steps))?;
    let full = format!("refs/heads/{}", t.topic);
    let Some(local) = crate::repo::resolve(&repo, &full) else {
        steps.push(step(6, "ok", "local branch already gone"));
        return Ok(false);
    };
    let local = local.to_string();
    if local != t.head {
        return Err(fail(
            format!(
                "step 6: local topic head {} is not the plan head; not deleted",
                &local[..12]
            ),
            steps,
        ));
    }
    // an unreadable worktree list stops the run: the branch may be checked out, and no delete is tried
    let checked_out = crate::repo::worktrees::scan(&repo)
        .map(|w| w.branch_dir(&t.topic).is_some())
        .map_err(|e| {
            fail(
                format!("step 6: the worktree list cannot be read: {e}; the local branch is kept"),
                steps,
            )
        })?;
    if checked_out {
        steps.push(step(
            6,
            "skipped",
            format!(
                "{} is checked out in a worktree; the local branch is kept",
                t.topic
            ),
        ));
        return Ok(false);
    }
    let op = Op::DeleteBranchCas {
        branch: BranchRef::parse(&full).expect("checked in target()"),
        expected: Hex40::parse(&t.head).expect("checked in target()"),
    };
    git_runner::shared()
        .run(&t.dir, op)
        .map_err(|e| fail(format!("step 6: local delete failed: {e}"), steps))?;
    steps.push(step(6, "ok", format!("local {} deleted", t.topic)));
    Ok(true)
}

/// `--resume`: the push is done (remote `main` is the plan head); take steps 3 to 6.
fn resume(
    client: &Client,
    plan: Value,
    t: &Target,
    file: &Path,
    dry: bool,
    announce: Option<&str>,
) -> Result<Done, Stop> {
    let refuse = |m: String| {
        Stop::refused(
            "resume-refused",
            m,
            format!("stw topic apply {}", crate::topic::plan_path_word(file)),
        )
    };
    let read_failed = |m: String| {
        Stop::new(
            "resume-refused",
            m,
            format!("stw topic apply {}", crate::topic::plan_path_word(file)),
            exit::FAILED,
        )
    };
    let main = client
        .remote_branch_sha(&t.github, topic::TARGET_BRANCH)
        .map_err(|e| read_failed(format!("cannot read the remote main: {e}")))?
        .unwrap_or_default();
    if main != t.head {
        return Err(refuse(format!(
            "remote main is {}, the plan head is {}; nothing was done",
            if main.is_empty() { "missing" } else { &main },
            t.head
        )));
    }
    let pr = client
        .lint_pull(&t.github, t.pr)
        .map_err(|e| e.to_string())
        .and_then(|p| crate::ready_check::decode_pull(&p.body))
        .map_err(|e| read_failed(format!("cannot read PR #{}: {e}", t.pr)))?;
    if pr.head != t.head {
        return Err(refuse(format!(
            "pr.head: plan={} now={}; nothing was done",
            t.head, pr.head
        )));
    }
    if dry {
        let mut all = vec![step(
            2,
            "ok",
            format!("origin main = {} (pushed earlier)", t.head),
        )];
        let listed = plan["steps"].as_array().cloned().unwrap_or_default();
        all.extend(
            listed
                .iter()
                .skip(2)
                .enumerate()
                .map(|(i, s)| step(i as u8 + 3, "planned", s.as_str().unwrap_or_default())),
        );
        return Ok(Done {
            plan,
            steps: all,
            writes: Vec::new(),
            dry_run: true,
        });
    }
    if let Some(line) = announce {
        println!("{line}");
    }
    let mut steps = vec![step(
        2,
        "ok",
        format!("origin main = {} (pushed earlier)", t.head),
    )];
    let resume_cmd = format!(
        "stw topic apply {} --resume",
        crate::topic::plan_path_word(file)
    );
    finish(client, plan, t, &mut steps, &resume_cmd, false, false)
}
