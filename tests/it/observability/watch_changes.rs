//! `stw watch --changes`: the local events of the Changes (spec 9c). Every test runs the real binary against a throwaway
//! repository and a state directory outside of it. No GitHub, no network: a `gh` stub that records its calls proves it.
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

use serde_json::{json, Value};

use crate::changes::change::{commit, fixture, git, json as change, start, state};
use crate::common::Fx;

/// Reap a watcher even if an assertion fails before its normal wait.
struct WatchChild<'a>(&'a mut Child);

impl Drop for WatchChild<'_> {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
fn a_watcher_guard_reaps_a_child_before_its_timeout() {
    let (fx, id, _, _) = saved();
    let dir = state_dir("guard", &fx);
    let mut child = stw(&fx.path)
        .args([
            "watch",
            "--changes",
            "--until-event",
            &format!("clear:{id}"),
            "--timeout",
            "600s",
            "--state-dir",
        ])
        .arg(&dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    {
        let guard = WatchChild(&mut child);
        let mut output = BufReader::new(guard.0.stdout.take().unwrap());
        let mut first = String::new();
        output.read_line(&mut first).unwrap();
        assert!(first.contains("snapshot"), "{first:?}");
        assert!(guard.0.try_wait().unwrap().is_none());
    }
    let status = child.try_wait().unwrap();
    // Also reap the process on a failed assertion (e.g. if the cleanup is removed).
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert!(status.is_some(), "watcher still running after guard drop");
}

fn stw(repo: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
    command
        .current_dir(repo)
        .env_remove("STW_AGENT")
        .env_remove("STW_MODEL")
        .stdin(Stdio::null());
    command
}

fn state_dir(name: &str, fx: &Fx) -> PathBuf {
    fx.path
        .parent()
        .unwrap()
        .join(format!("watch-state-{name}"))
}

/// `stw watch --changes --once` with the given extra arguments: (exit code, the event lines, stderr).
fn once(repo: &Path, dir: &Path, extra: &[&str]) -> (i32, Vec<Value>, String) {
    let output = stw(repo)
        .args(["watch", "--changes", "--once", "--state-dir"])
        .arg(dir)
        .args(extra)
        .output()
        .unwrap();
    parse(output)
}

fn parse(output: Output) -> (i32, Vec<Value>, String) {
    let lines = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| {
            let mut report: Value =
                serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"));
            assert_eq!(report["schema_version"], 5, "{line}");
            assert_eq!(report["command"], "watch", "{line}");
            assert_eq!(report["outcome"], "listed", "{line}");
            let event = report["data"].take();
            if event.is_null() {
                panic!("unexpected watch refusal: {report}");
            }
            assert!(event["seq"].is_u64(), "{line}");
            assert!(event["details"].get("agent").is_none(), "{line}");
            assert!(event["details"]["detail"].get("agent").is_none(), "{line}");
            event
        })
        .collect();
    (
        output.status.code().unwrap(),
        lines,
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn kinds(events: &[Value]) -> Vec<&str> {
    events.iter().map(|e| e["kind"].as_str().unwrap()).collect()
}

fn of_kind<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
    events.iter().filter(|e| e["kind"] == kind).collect()
}

fn review(repo: &Path, agent: &str, args: &[&str], exit: i32) -> Value {
    let output = stw(repo)
        .arg("review")
        .args(args)
        .args(["--as", agent, "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(exit), "{args:?} {output:?}");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"))
}

fn claim(repo: &Path, agent: &str, id: &str, extra: &[&str]) {
    let output = stw(repo)
        .args(["claim", id, "--as", agent, "--json"])
        .args(extra)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// A repository with one saved Change owned by `author-1`: (fixture, id, worktree, head).
fn saved() -> (Fx, String, PathBuf, String) {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let head = commit(&ws, "notes.txt", "first\nsecond\n", "Work one");
    change(&ws, &["save", &id], 0);
    claim(&fx.path, "author-1", &id, &[]);
    (fx, id, ws, head)
}

/// A +2 with the reason the review needs for a CLEAR.
fn clear(repo: &Path, agent: &str, head: &str) {
    let body = repo.parent().unwrap().join("clear-reason.txt");
    fs::write(&body, "checked the range\n").unwrap();
    review(
        repo,
        agent,
        &[
            "post",
            "--head",
            head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            body.to_str().unwrap(),
        ],
        0,
    );
}

fn phase_of(repo: &Path, id: &str) -> String {
    review(repo, "author-1", &["status", id], 0)["data"]["items"][0]["phase"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn request(repo: &Path, id: &str, reviewers: &[&str]) {
    let mut args = vec!["start", id];
    for reviewer in reviewers {
        args.extend(["--reviewer", reviewer]);
    }
    review(repo, "author-1", &args, 0);
}

// (2) The first run prints the snapshot and nothing else.
#[test]
fn the_first_run_prints_one_snapshot_and_no_flood() {
    let (fx, id, _, _) = saved();
    request(&fx.path, &id, &["rev-1"]);
    let dir = state_dir("first", &fx);
    let (code, events, _) = once(&fx.path, &dir, &[]);
    assert_eq!(code, 0);
    assert_eq!(kinds(&events), ["snapshot"], "{events:?}");
    assert_eq!(events[0]["repo"], ".", "{events:?}");
    let listed = &events[0]["details"]["detail"]["changes"];
    assert_eq!(listed[0]["id"], id.as_str());
    assert_eq!(events[0]["details"]["detail"]["count"], 1);
    // The second run has nothing new: the snapshot moved the cursor past the existing chain.
    let (_, events, _) = once(&fx.path, &dir, &[]);
    assert_eq!(events, Vec::<Value>::new());
}

// (1) A new review action is one event, and the next cycle does not print it again.
#[test]
fn a_new_review_entry_is_one_event_and_not_repeated() {
    let (fx, id, _, head) = saved();
    let dir = state_dir("one", &fx);
    once(&fx.path, &dir, &[]);
    request(&fx.path, &id, &["rev-1"]);
    let (_, events, _) = once(&fx.path, &dir, &[]);
    let requested = of_kind(&events, "review-requested");
    assert_eq!(requested.len(), 1, "{events:?}");
    let details = &requested[0]["details"];
    assert_eq!(details["change"], id.as_str());
    assert_eq!(details["head"], head.as_str());
    assert_eq!(details["actor"], "author-1");
    assert_eq!(details["detail"]["reviewers"], json!(["rev-1"]));
    let (_, again, _) = once(&fx.path, &dir, &[]);
    assert_eq!(again, Vec::<Value>::new(), "the cursor must move on");
    // A vote and a finding are one event each.
    review(
        &fx.path,
        "rev-1",
        &[
            "comment",
            "--head",
            &head,
            "--file",
            "notes.txt",
            "--line",
            "2",
            "--severity",
            "blocking",
            "--text",
            "off by one",
        ],
        0,
    );
    review(
        &fx.path,
        "rev-1",
        &["post", "--head", &head, "--vote", "Code-Review=-1"],
        0,
    );
    let (_, events, _) = once(&fx.path, &dir, &[]);
    assert_eq!(of_kind(&events, "finding-opened").len(), 1, "{events:?}");
    assert_eq!(of_kind(&events, "vote-posted").len(), 1, "{events:?}");
    let finding = of_kind(&events, "finding-opened")[0];
    assert_eq!(finding["details"]["detail"]["text"], "off by one");
    assert_eq!(finding["details"]["detail"]["severity"], "blocking");
    assert_eq!(
        of_kind(&events, "vote-posted")[0]["details"]["detail"]["votes"]["Code-Review"],
        -1
    );
}

// (9) The phase of a phase-changed event is the phase of `stw review status`.
#[test]
fn the_phase_comes_from_the_review_status_projection() {
    let (fx, id, _, head) = saved();
    let dir = state_dir("phase", &fx);
    once(&fx.path, &dir, &[]);
    let mut seen = Vec::new();
    for step in 0..3 {
        match step {
            0 => request(&fx.path, &id, &["rev-1"]),
            1 => {
                review(
                    &fx.path,
                    "rev-1",
                    &["post", "--head", &head, "--vote", "Code-Review=-1"],
                    0,
                );
            }
            _ => clear(&fx.path, "rev-1", &head),
        }
        let (_, events, _) = once(&fx.path, &dir, &[]);
        let changed = of_kind(&events, "phase-changed");
        assert_eq!(changed.len(), 1, "step {step}: {events:?}");
        let projected = phase_of(&fx.path, &id);
        assert_eq!(
            changed[0]["details"]["phase"],
            projected.as_str(),
            "step {step}"
        );
        assert_eq!(changed[0]["details"]["detail"]["new"], projected.as_str());
        seen.push(projected);
    }
    assert_eq!(
        seen,
        ["awaiting-review", "changes-requested", "ready-to-land"]
    );
    // The old phase is the one of the step before.
    let (_, events, _) = once(&fx.path, &dir, &[]);
    assert!(events.is_empty());
}

// (3) --for: an agent sees what needs it, others do not, and the owner's own vote makes no ready-to-land.
#[test]
fn for_shows_the_attention_of_one_agent() {
    let (fx, id, _, head) = saved();
    let dirs: Vec<(&str, PathBuf)> = ["author-1", "rev-1", "rev-2"]
        .into_iter()
        .map(|agent| (agent, state_dir(agent, &fx)))
        .collect();
    let run = |agent: &str| {
        let dir = &dirs.iter().find(|(name, _)| *name == agent).unwrap().1;
        once(&fx.path, dir, &["--for", agent])
    };
    for (agent, _) in &dirs {
        assert_eq!(kinds(&run(agent).1), ["snapshot"]);
    }
    request(&fx.path, &id, &["rev-1"]);
    let shown = run("rev-1").1;
    assert!(!shown.is_empty(), "rev-1 is asked for a review");
    assert!(
        shown
            .iter()
            .all(|e| e["details"]["detail"]["attention"] == "review-requested"),
        "{shown:?}"
    );
    assert_eq!(run("rev-2").1, Vec::<Value>::new(), "rev-2 is not asked");
    assert_eq!(run("author-1").1, Vec::<Value>::new(), "the owner waits");
    // The owner votes +2 on the own work: that is no judgement, so nothing is ready to land.
    clear(&fx.path, "author-1", &head);
    assert_eq!(run("author-1").1, Vec::<Value>::new());
    assert_eq!(run("rev-2").1, Vec::<Value>::new());
    // An independent +2: the owner may land, the reviewer is done.
    clear(&fx.path, "rev-1", &head);
    let owner = run("author-1").1;
    let (messages, changes): (Vec<_>, Vec<_>) =
        owner.iter().partition(|e| e["kind"] == "message-posted");
    assert_eq!(messages.len(), 1, "{owner:?}");
    let notice = &messages[0]["details"];
    assert_eq!(notice["actor"], "rev-1");
    assert_eq!(notice["change"], id.as_str());
    assert_eq!(notice["detail"]["attention"], "message");
    assert_eq!(notice["detail"]["to"], "author-1");
    assert!(
        notice["detail"]["text"]
            .as_str()
            .unwrap()
            .contains("Code-Review=+2"),
        "{notice}"
    );
    assert_eq!(of_kind(&owner, "vote-posted").len(), 1, "{owner:?}");
    assert!(
        changes
            .iter()
            .all(|e| e["details"]["detail"]["attention"] == "ready-to-land"),
        "{owner:?}"
    );
    assert_eq!(run("author-1").1, Vec::<Value>::new(), "both cursors moved");
    assert_eq!(run("rev-1").1, Vec::<Value>::new());
    assert_eq!(run("rev-2").1, Vec::<Value>::new());
}

fn watch_until(repo: &Path, dir: &Path, entry: &str, timeout: &str) -> (i32, Vec<Value>, String) {
    let output = stw(repo)
        .args([
            "watch",
            "--changes",
            "--until-event",
            entry,
            "--interval",
            "1s",
            "--timeout",
            timeout,
            "--state-dir",
        ])
        .arg(dir)
        .output()
        .unwrap();
    parse(output)
}

// (4) --until-event clear:ID meets a state that already holds, and one that comes later; the timeout is exit 4.
#[test]
fn until_clear_meets_the_present_state_a_later_event_and_times_out() {
    let (fx, id, _, head) = saved();
    request(&fx.path, &id, &["rev-1"]);
    let (code, _, _) = watch_until(
        &fx.path,
        &state_dir("timeout", &fx),
        &format!("clear:{id}"),
        "2s",
    );
    assert_eq!(code, 4, "no CLEAR yet: the timeout");
    // A later event: the watcher runs while the vote is posted. Its first line says that it has read the state
    // without the vote; it ends itself (exit 4) if it never sees the vote.
    let dir = state_dir("later", &fx);
    let mut child = stw(&fx.path)
        .args([
            "watch",
            "--changes",
            "--until-event",
            &format!("clear:{id}"),
            "--interval",
            "1s",
            "--timeout",
            "600s",
            "--state-dir",
        ])
        .arg(&dir)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let guard = WatchChild(&mut child);
    let mut output = BufReader::new(guard.0.stdout.take().unwrap());
    let mut first = String::new();
    output.read_line(&mut first).unwrap();
    assert!(first.contains("snapshot"), "{first:?}");
    clear(&fx.path, "rev-1", &head);
    output.read_to_end(&mut Vec::new()).unwrap();
    assert_eq!(guard.0.wait().unwrap().code(), Some(0));
    // The present state: a new watcher with a new state directory ends in its first cycle. The interval is the
    // whole timeout, so a second cycle would end with exit 4.
    let output = stw(&fx.path)
        .args([
            "watch",
            "--changes",
            "--until-event",
            &format!("clear:{id}"),
            "--interval",
            "600s",
            "--timeout",
            "600s",
            "--state-dir",
        ])
        .arg(state_dir("present", &fx))
        .output()
        .unwrap();
    let (code, events, _) = parse(output);
    assert_eq!(code, 0);
    assert_eq!(kinds(&events), ["snapshot"]);
    // landed:ID and phase:ID=NAME are states too.
    let (code, _, _) = watch_until(
        &fx.path,
        &state_dir("phase", &fx),
        &format!("phase:{id}=ready-to-land"),
        "60s",
    );
    assert_eq!(code, 0);
    let (code, _, _) = watch_until(
        &fx.path,
        &state_dir("notyet", &fx),
        &format!("landed:{id}"),
        "2s",
    );
    assert_eq!(code, 4);
}

// (5) A cursor that is no longer on the chain is told, never silence.
#[test]
fn a_cursor_missing_from_the_chain_is_unreadable_not_silent() {
    let (fx, id, _, _) = saved();
    request(&fx.path, &id, &["rev-1"]);
    let dir = state_dir("prune", &fx);
    once(&fx.path, &dir, &[]);
    // Replace the chain by another one (a repair or a prune): the cursor commit is gone from it.
    let meta = format!("refs/stw/review/{id}/meta");
    git(&fx.path, &["update-ref", "-d", &meta]);
    std::thread::sleep(Duration::from_millis(1100));
    request(&fx.path, &id, &["rev-2"]);
    let (code, events, _) = once(&fx.path, &dir, &[]);
    assert_eq!(code, 0);
    let unreadable = of_kind(&events, "unreadable");
    assert_eq!(unreadable.len(), 1, "{events:?}");
    assert_eq!(
        unreadable[0]["details"]["detail"]["reason"],
        "cursor-not-in-chain"
    );
    assert_eq!(unreadable[0]["details"]["change"], id.as_str());
    // A new start: the cursor is the new tip, the next run is quiet.
    assert_eq!(once(&fx.path, &dir, &[]).1, Vec::<Value>::new());
}

// (6) Hostile texts are escaped, cut and JSON encoded.
#[test]
fn hostile_texts_are_escaped_cut_and_encoded() {
    let (fx, id, _, head) = saved();
    let dir = state_dir("hostile", &fx);
    once(&fx.path, &dir, &[]);
    request(&fx.path, &id, &[]);
    let hostile = format!(
        "\u{1b}[31mred\u{1b}]0;title\u{7}\u{202e}evil\u{2066}{}",
        "x".repeat(400)
    );
    review(
        &fx.path,
        "rev-1",
        &[
            "comment",
            "--head",
            &head,
            "--file",
            "notes.txt",
            "--line",
            "1",
            "--severity",
            "nit",
            "--text",
            &hostile,
        ],
        0,
    );
    let output = stw(&fx.path)
        .args(["watch", "--changes", "--once", "--state-dir"])
        .arg(&dir)
        .output()
        .unwrap();
    let raw = String::from_utf8(output.stdout.clone()).unwrap();
    for bad in ['\u{1b}', '\u{7}', '\u{202e}', '\u{2066}'] {
        assert!(!raw.contains(bad), "{bad:?} in {raw}");
    }
    let (_, events, _) = parse(output);
    let text = of_kind(&events, "finding-opened")[0]["details"]["detail"]["text"]
        .as_str()
        .unwrap();
    assert!(
        text.starts_with('\u{fffd}') || text.starts_with("\\u{1b}"),
        "{text}"
    );
    assert!(text.contains("red") && text.contains("evil"), "{text}");
    assert!(text.ends_with('\u{2026}'), "cut with an ellipsis: {text}");
    assert!(text.chars().count() <= 201, "{}", text.chars().count());
    // --human escapes as well.
    review(
        &fx.path,
        "rev-1",
        &[
            "comment",
            "--head",
            &head,
            "--file",
            "notes.txt",
            "--line",
            "1",
            "--severity",
            "nit",
            "--text",
            &hostile,
        ],
        0,
    );
    let human = stw(&fx.path)
        .args(["watch", "--changes", "--once", "--human", "--state-dir"])
        .arg(&dir)
        .output()
        .unwrap();
    let human = String::from_utf8(human.stdout).unwrap();
    assert!(human.contains("finding-opened"), "{human}");
    assert!(
        !human.contains('\u{1b}') && !human.contains('\u{202e}'),
        "{human}"
    );
}

// (7) No gh and no network: a gh stub that records its calls is never called, and no token is needed.
#[test]
fn it_runs_without_gh_and_without_network() {
    let (fx, id, _, _) = saved();
    request(&fx.path, &id, &[]);
    let bin = fx.path.parent().unwrap().join("stub-bin");
    fs::create_dir_all(&bin).unwrap();
    let marker = bin.join("called");
    for tool in ["gh", "curl", "ssh"] {
        let file = bin.join(tool);
        fs::write(
            &file,
            format!("#!/bin/sh\necho {tool} >> '{}'\nexit 9\n", marker.display()),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let run = |args: &[&str]| {
        stw(&fx.path)
            .env("PATH", &path)
            .env_remove("GH_TOKEN")
            .env_remove("GITHUB_TOKEN")
            .env("HOME", fx.path.parent().unwrap())
            .env("STW_GITHUB_API_URL", "http://127.0.0.1:9")
            .args(["watch", "--changes", "--state-dir"])
            .arg(state_dir("offline", &fx))
            .args(args)
            .output()
            .unwrap()
    };
    assert_eq!(run(&["--once"]).status.code(), Some(0));
    review(
        &fx.path,
        "rev-1",
        &[
            "post",
            "--head",
            &git(
                &fx.path,
                &["rev-parse", &format!("refs/stw/changes/{id}/head")],
            ),
            "--vote",
            "Code-Review=+1",
        ],
        0,
    );
    assert_eq!(run(&["--once"]).status.code(), Some(0));
    assert!(
        !marker.exists(),
        "{}",
        fs::read_to_string(&marker).unwrap_or_default()
    );
}

// (8) It changes nothing: refs, review data, claims and worktrees are the same after a run.
#[test]
fn it_changes_nothing_in_the_repository() {
    let (fx, id, _, _) = saved();
    request(&fx.path, &id, &["rev-1"]);
    let dir = state_dir("readonly", &fx);
    let before = state(&fx);
    for _ in 0..3 {
        once(&fx.path, &dir, &[]);
    }
    assert_eq!(state(&fx), before);
    assert!(
        dir.join("journal.jsonl").exists(),
        "only the own state directory is written"
    );
}

// A: the events of a topic and of a work item, with the old and the new value.
#[test]
fn topic_and_work_item_changes_are_events_with_old_and_new_value() {
    let (fx, id, ws, _) = saved();
    let dir = state_dir("meta", &fx);
    once(&ws, &dir, &[]);
    change(
        &fx.path,
        &["set", &id, "--topic", "stack-1", "--wi", "WI-7"],
        0,
    );
    let (_, events, _) = once(&fx.path, &dir, &[]);
    let topic = of_kind(&events, "topic-changed");
    let item = of_kind(&events, "work-item-changed");
    assert_eq!((topic.len(), item.len()), (1, 1), "{events:?}");
    assert_eq!(
        topic[0]["details"]["detail"],
        json!({"old": "", "new": "stack-1"})
    );
    assert_eq!(
        item[0]["details"]["detail"],
        json!({"old": "", "new": "WI-7"})
    );
    assert_eq!(topic[0]["details"]["change"], id.as_str());
    change(&fx.path, &["set", &id, "--topic", "stack-2", "--wi="], 0);
    let (_, events, _) = once(&fx.path, &dir, &[]);
    assert_eq!(
        of_kind(&events, "topic-changed")[0]["details"]["detail"],
        json!({"old": "stack-1", "new": "stack-2"})
    );
    assert_eq!(
        of_kind(&events, "work-item-changed")[0]["details"]["detail"],
        json!({"old": "WI-7", "new": ""})
    );
    assert_eq!(once(&fx.path, &dir, &[]).1, Vec::<Value>::new());
    // A Change that starts with a topic reports it in change-started and not as a change.
    let started = change(
        &fx.path,
        &["start", "--name", "second", "--topic", "t2", "--wi", "WI-9"],
        0,
    );
    let second = started["change"]["id"].as_str().unwrap().to_owned();
    let (_, events, _) = once(&fx.path, &dir, &[]);
    assert_eq!(kinds(&events), ["change-started"], "{events:?}");
    assert_eq!(events[0]["details"]["change"], second.as_str());
    assert_eq!(events[0]["details"]["detail"]["topic"], "t2");
    assert_eq!(events[0]["details"]["detail"]["work_item"], "WI-9");
}

// C: --topic, --wi and --change select Changes like the filters of `stw change list`; the same validation.
#[test]
fn the_filters_select_changes_and_validate_like_the_list() {
    let fx = fixture();
    let a = change(
        &fx.path,
        &["start", "--name", "a", "--topic", "alpha", "--wi", "WI-1"],
        0,
    )["change"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let b = change(
        &fx.path,
        &["start", "--name", "b", "--topic", "beta", "--wi", "WI-2"],
        0,
    )["change"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let all = state_dir("all", &fx);
    let by_topic = state_dir("topic", &fx);
    let by_wi = state_dir("wi", &fx);
    let by_id = state_dir("id", &fx);
    let snapshot = |dir: &Path, extra: &[&str]| -> Vec<String> {
        let (_, events, _) = once(&fx.path, dir, extra);
        events[0]["details"]["detail"]["changes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        snapshot(&all, &[]),
        [a.clone(), b.clone()]
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
    );
    assert_eq!(
        snapshot(&by_topic, &["--topic", "alpha"]),
        std::slice::from_ref(&a)
    );
    assert_eq!(
        snapshot(&by_wi, &["--wi", "WI-2"]),
        std::slice::from_ref(&b)
    );
    assert_eq!(
        snapshot(&by_id, &["--change", &b[..6]]),
        std::slice::from_ref(&b)
    );
    // Events of other Changes stay out; the selected one is reported.
    for id in [&a, &b] {
        let ws = fx.path.join(".worktrees").join(id);
        commit(&ws, "x.txt", "x\n", "Work");
        change(&ws, &["save", id], 0);
    }
    let (_, events, _) = once(&fx.path, &by_topic, &["--topic", "alpha"]);
    assert_eq!(kinds(&events), ["new-patch-set"]);
    assert_eq!(events[0]["details"]["change"], a.as_str());
    let (_, events, _) = once(&fx.path, &by_wi, &["--wi", "WI-2"]);
    assert_eq!(events[0]["details"]["change"], b.as_str());
    // A Change that leaves the filter is told once more.
    change(&fx.path, &["set", &a, "--topic", "beta"], 0);
    let (_, events, _) = once(&fx.path, &by_topic, &["--topic", "alpha"]);
    assert_eq!(kinds(&events), ["topic-changed"], "{events:?}");
    assert_eq!(
        once(&fx.path, &by_topic, &["--topic", "alpha"]).1,
        Vec::<Value>::new()
    );
    // The validation is the one of the list.
    for (args, code) in [
        (["--topic", "Bad Topic"], "bad-topic"),
        (["--wi", "nope"], "bad-work-item"),
    ] {
        let listed = change(&fx.path, &["list", args[0], args[1]], 2);
        assert_eq!(listed["error"]["code"], code);
        let output = stw(&fx.path)
            .args(["watch", "--changes", "--once", "--state-dir"])
            .arg(state_dir("bad", &fx))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["schema_version"], 5);
        assert_eq!(report["outcome"], "refused");
        assert_eq!(report["error"]["code"], "usage");
        let message = report["error"]["message"].as_str().unwrap();
        assert!(
            message.contains(if code == "bad-topic" {
                "topic"
            } else {
                "work item"
            }),
            "{message}"
        );
    }
}

// The remaining kinds: a new Change, a new patch set, claims, landing and its way back.
#[test]
fn changes_patch_sets_claims_and_closing_are_events() {
    let fx = fixture();
    let dir = state_dir("kinds", &fx);
    assert_eq!(kinds(&once(&fx.path, &dir, &[]).1), ["snapshot"]);
    let (id, ws) = start(&fx.path);
    let (_, events, _) = once(&fx.path, &dir, &[]);
    assert_eq!(kinds(&events), ["change-started"], "{events:?}");
    commit(&ws, "n.txt", "1\n", "One");
    change(&ws, &["save", &id], 0);
    let (_, events, _) = once(&fx.path, &dir, &[]);
    assert_eq!(of_kind(&events, "new-patch-set").len(), 1, "{events:?}");
    claim(&fx.path, "agent-1", &id, &[]);
    let (_, events, _) = once(&fx.path, &dir, &[]);
    assert_eq!(kinds(&events), ["claim-taken"], "{events:?}");
    assert_eq!(events[0]["details"]["detail"]["actor"], "agent-1");
    assert_eq!(events[0]["details"]["actor"], "agent-1");
    claim(&fx.path, "agent-1", &id, &["--release"]);
    let (_, events, _) = once(&fx.path, &dir, &[]);
    assert_eq!(kinds(&events), ["claim-released"], "{events:?}");
    assert_eq!(events[0]["details"]["detail"]["actor"], "agent-1");
    change(&fx.path, &["abandon", &id], 0);
    let (_, events, _) = once(&fx.path, &dir, &[]);
    assert_eq!(kinds(&events), ["abandoned"], "{events:?}");
    assert_eq!(events[0]["details"]["detail"]["scope"], "change");
    change(&fx.path, &["reopen", &id], 0);
    let (_, events, _) = once(&fx.path, &dir, &[]);
    assert_eq!(of_kind(&events, "reopened").len(), 1, "{events:?}");
    assert_eq!(once(&fx.path, &dir, &[]).1, Vec::<Value>::new());
}

// A claim older than seven days is told once, and with --for only to its own agent.
#[test]
fn a_stale_claim_is_told_once() {
    let (fx, id, _, _) = saved();
    let own = state_dir("stale-own", &fx);
    let other = state_dir("stale-other", &fx);
    let all = state_dir("stale-all", &fx);
    once(&fx.path, &own, &["--for", "author-1"]);
    once(&fx.path, &other, &["--for", "rev-2"]);
    once(&fx.path, &all, &[]);
    let name = format!("refs/stw/claim/changes/{id}");
    let mut record: Value =
        serde_json::from_str(&git(&fx.path, &["cat-file", "blob", &name])).unwrap();
    record["epoch"] = json!(1_000_000_000);
    let path = fx.path.parent().unwrap().join("claim.json");
    fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", path.to_str().unwrap()]);
    git(&fx.path, &["update-ref", &name, &blob]);
    let (_, events, _) = once(&fx.path, &all, &[]);
    assert!(of_kind(&events, "claim-stale").len() == 1, "{events:?}");
    let stale = of_kind(&events, "claim-stale");
    assert_eq!(stale[0]["details"]["detail"]["actor"], "author-1");
    assert_eq!(
        events.iter().filter(|e| e["kind"] == "claim-taken").count(),
        1
    );
    assert_eq!(
        kinds(&once(&fx.path, &own, &["--for", "author-1"]).1),
        ["claim-stale"]
    );
    assert_eq!(
        once(&fx.path, &other, &["--for", "rev-2"]).1,
        Vec::<Value>::new()
    );
    assert_eq!(once(&fx.path, &all, &[]).1, Vec::<Value>::new());
}

// The flags: --changes does not combine with the GitHub categories, --for and the filters need it.
#[test]
fn the_flags_of_the_local_mode_are_checked() {
    let fx = fixture();
    let run = |args: &[&str]| {
        stw(&fx.path)
            .arg("watch")
            .args(args)
            .arg("--state-dir")
            .arg(state_dir("flags", &fx))
            .output()
            .unwrap()
    };
    for args in [
        &["--changes", "--all", "--once"][..],
        &["--changes", "--prs", "--once"],
        &["--changes", "--repo", "a/b", "--once"],
        &["--for", "agent-1", "--once"],
        &["--topic", "x", "--once"],
        &["--changes"],
        &["--changes", "--once", "--stream"],
        &["--changes", "--once", "--for", "bad agent"],
        &["--changes", "--once", "--change", "!!"],
        &["--changes", "--until-event", "no-such-kind"],
        &["--changes", "--until-event", "phase:ABCD"],
        &["--changes", "--until-event", "new-pr"],
        &["--changes", "--stream", "--interval", "0s"],
        &["--prs", "--until-event", "vote-posted"],
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
    }
    assert_eq!(
        run(&["--changes", "--once", "--interval", "1s"])
            .status
            .code(),
        Some(2)
    );
}

// (6) A name from the record that the review layer does not clean: bidi characters and length.
#[test]
fn a_hostile_change_name_is_escaped_in_json_and_in_text() {
    let fx = fixture();
    let dir = state_dir("name", &fx);
    once(&fx.path, &dir, &[]);
    let name = format!("a\u{202e}b\u{2066}c\u{200b}{}", "n".repeat(110));
    change(&fx.path, &["start", "--name", &name], 0);
    let output = stw(&fx.path)
        .args(["watch", "--changes", "--once", "--state-dir"])
        .arg(&dir)
        .output()
        .unwrap();
    let raw = String::from_utf8(output.stdout.clone()).unwrap();
    for bad in ['\u{202e}', '\u{2066}', '\u{200b}'] {
        assert!(!raw.contains(bad), "{bad:?} in {raw}");
    }
    let (_, events, _) = parse(output);
    let shown = events[0]["details"]["detail"]["name"].as_str().unwrap();
    assert!(
        shown.starts_with("a\\u{202e}b\\u{2066}c\\u{200b}n"),
        "{shown}"
    );
    assert!(shown.chars().count() <= 201, "{}", shown.chars().count());
}

/// `stw change label ID add|rm LABEL` as `agent` (the owner of a `saved` Change is `author-1`).
fn label(repo: &Path, agent: &str, id: &str, verb: &str, name: &str) {
    let output = stw(repo)
        .env("STW_AGENT", agent)
        .args(["change", "label", id, verb, name])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

fn label_events(repo: &Path, dir: &Path) -> Vec<Value> {
    let (code, events, _) = once(repo, dir, &[]);
    assert_eq!(code, 0);
    events
}

// D-20261222-12: set, remove and swap are one event with old, new, added, removed and the author of the label facts.
#[test]
fn label_changes_are_events_with_old_new_added_and_removed() {
    let (fx, id, _, head) = saved();
    let dir = state_dir("labels", &fx);
    once(&fx.path, &dir, &[]);
    let one = |events: Vec<Value>| -> Value {
        assert_eq!(kinds(&events), ["labels-changed"], "{events:?}");
        events[0]["details"].clone()
    };
    // Set.
    label(&fx.path, "author-1", &id, "add", "spike");
    let details = one(label_events(&fx.path, &dir));
    assert_eq!(details["change"], id.as_str());
    assert_eq!(details["head"], head.as_str());
    assert_eq!(details["actor"], "author-1");
    assert_eq!(
        details["detail"],
        json!({"old": [], "new": ["spike"], "added": ["spike"], "removed": []})
    );
    assert_eq!(label_events(&fx.path, &dir), Vec::<Value>::new());
    // Swap: the two authors differ, so none is named.
    label(&fx.path, "author-1", &id, "rm", "spike");
    label(&fx.path, "human", &id, "add", "docs");
    let details = one(label_events(&fx.path, &dir));
    assert_eq!(details["actor"], "");
    assert_eq!(
        details["detail"],
        json!({"old": ["spike"], "new": ["docs"], "added": ["docs"], "removed": ["spike"]})
    );
    // Remove: the author is the one of the removal, not of the earlier add.
    label(&fx.path, "author-1", &id, "rm", "docs");
    let details = one(label_events(&fx.path, &dir));
    assert_eq!(details["actor"], "author-1");
    assert_eq!(
        details["detail"],
        json!({"old": ["docs"], "new": [], "added": [], "removed": ["docs"]})
    );
    assert_eq!(label_events(&fx.path, &dir), Vec::<Value>::new());
}

// The same set in another order of the facts is no change.
#[test]
fn the_order_of_the_label_facts_is_no_change() {
    let (fx, id, _, _) = saved();
    label(&fx.path, "human", &id, "add", "alpha");
    label(&fx.path, "human", &id, "add", "beta");
    let dir = state_dir("order", &fx);
    once(&fx.path, &dir, &[]);
    label(&fx.path, "human", &id, "rm", "alpha");
    label(&fx.path, "human", &id, "add", "alpha");
    assert_eq!(label_events(&fx.path, &dir), Vec::<Value>::new());
}

// A state written before labels were watched: no event for what is there, then the next change is one.
#[test]
fn a_state_without_labels_is_adopted_silently() {
    let (fx, id, _, _) = saved();
    label(&fx.path, "human", &id, "add", "spike");
    let dir = state_dir("old-state", &fx);
    once(&fx.path, &dir, &[]);
    let path = dir.join("state.json");
    let mut old: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let cursor = &mut old["changes"][id.as_str()];
    let fingerprint = cursor["fingerprint"].as_str().unwrap();
    let cut = fingerprint.split("|labels:").next().unwrap().to_owned();
    cursor["fingerprint"] = json!(cut);
    // No key is new: an older stw, which refuses unknown keys, still reads the state.
    let keys: Vec<&String> = cursor.as_object().unwrap().keys().collect();
    assert_eq!(keys.len(), 12, "{keys:?}");
    fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
    assert_eq!(label_events(&fx.path, &dir), Vec::<Value>::new());
    label(&fx.path, "human", &id, "add", "docs");
    let events = label_events(&fx.path, &dir);
    assert_eq!(kinds(&events), ["labels-changed"], "{events:?}");
    assert_eq!(events[0]["details"]["detail"]["old"], json!(["spike"]));
    assert_eq!(events[0]["details"]["detail"]["added"], json!(["docs"]));
}

// A closed Change reports its end only, as for topic and work item; two Changes report each their own labels.
#[test]
fn labels_of_closed_changes_and_of_two_changes() {
    let (fx, id, _, _) = saved();
    let second = change(&fx.path, &["start", "--name", "second"], 0)["change"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let dir = state_dir("two", &fx);
    once(&fx.path, &dir, &[]);
    label(&fx.path, "human", &id, "add", "one");
    label(&fx.path, "human", &second, "add", "two");
    let events = label_events(&fx.path, &dir);
    assert_eq!(kinds(&events), ["labels-changed", "labels-changed"]);
    let mut got: Vec<(&str, &Value)> = events
        .iter()
        .map(|e| {
            (
                e["details"]["change"].as_str().unwrap(),
                &e["details"]["detail"]["new"],
            )
        })
        .collect();
    got.sort_by_key(|(change, _)| *change);
    let (one, two) = (json!(["one"]), json!(["two"]));
    let mut want = vec![(id.as_str(), &one), (second.as_str(), &two)];
    want.sort_by_key(|(change, _)| *change);
    assert_eq!(got, want);
    label(&fx.path, "human", &second, "add", "late");
    change(&fx.path, &["abandon", &second], 0);
    let events = label_events(&fx.path, &dir);
    assert_eq!(kinds(&events), ["abandoned"], "{events:?}");
    assert_eq!(label_events(&fx.path, &dir), Vec::<Value>::new());
}

// --until-event, --for and --human.
#[test]
fn labels_changed_in_until_event_for_and_human() {
    let (fx, id, _, _) = saved();
    let dir = state_dir("until", &fx);
    let reviewer = state_dir("until-rev", &fx);
    let human = state_dir("until-human", &fx);
    once(&fx.path, &dir, &[]);
    once(&fx.path, &reviewer, &["--for", "rev-1"]);
    once(&fx.path, &human, &[]);
    label(&fx.path, "human", &id, "add", "spike");
    // A label alone puts nothing before an agent.
    assert_eq!(
        once(&fx.path, &reviewer, &["--for", "rev-1"]).1,
        Vec::<Value>::new()
    );
    let (code, events, stderr) =
        watch_until(&fx.path, &dir, &format!("labels-changed:{id}"), "30s");
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(kinds(&events), ["labels-changed"], "{events:?}");
    let text = stw(&fx.path)
        .args(["watch", "--changes", "--once", "--human", "--state-dir"])
        .arg(&human)
        .output()
        .unwrap();
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("labels-changed"), "{text}");
    assert!(
        text.contains("by human") && text.contains(r#"added=["spike"]"#),
        "{text}"
    );
    // Together with something that needs the agent, it is shown, as the neighbour events are.
    request(&fx.path, &id, &["rev-1"]);
    label(&fx.path, "human", &id, "add", "docs");
    let (_, events, _) = once(&fx.path, &reviewer, &["--for", "rev-1"]);
    let shown = of_kind(&events, "labels-changed");
    assert_eq!(shown.len(), 1, "{events:?}");
    assert_eq!(
        shown[0]["details"]["detail"]["attention"],
        "review-requested"
    );
    let (code, _, _) = watch_until(&fx.path, &dir, "labels-changed", "30s");
    assert_eq!(code, 0);
    let (code, _, _) = watch_until(&fx.path, &dir, "labels-changed", "2s");
    assert_eq!(code, 4);
}

#[test]
fn a_work_item_filter_with_leading_zeros_selects_the_change() {
    let (fx, id, _, _) = saved();
    let output = stw(&fx.path)
        .args(["change", "set", &id, "--wi", "WI-7"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let seen = |name: &str, wi: &str| {
        let (code, events, err) = once(&fx.path, &state_dir(name, &fx), &["--wi", wi]);
        assert_eq!(code, 0, "{err}");
        events.iter().any(|e| e.to_string().contains(&id))
    };
    assert!(seen("zeros", "WI-0007"));
    assert!(!seen("other", "WI-0008"));
}

#[test]
fn a_legacy_work_item_cursor_is_adopted_without_an_event() {
    let (fx, id, _, _) = saved();
    change(&fx.path, &["set", &id, "--wi", "WI-7"], 0);
    let dir = state_dir("old-work-item", &fx);
    once(&fx.path, &dir, &[]);
    let path = dir.join("state.json");
    let mut old: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(old["changes"][id.as_str()]["work_item"], "WI-7");
    old["changes"][id.as_str()]["work_item"] = json!("WI-0007");
    fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
    let (code, events, err) = once(&fx.path, &dir, &[]);
    assert_eq!(code, 0, "{err}");
    assert!(
        of_kind(&events, "work-item-changed").is_empty(),
        "{events:?}"
    );
    change(&fx.path, &["set", &id, "--wi", "WI-8"], 0);
    let (_, events, _) = once(&fx.path, &dir, &[]);
    let changed = of_kind(&events, "work-item-changed");
    assert_eq!(changed.len(), 1, "{events:?}");
    assert_eq!(
        changed[0]["details"]["detail"],
        json!({"old": "WI-7", "new": "WI-8"})
    );
}

#[test]
fn a_legacy_work_item_cursor_matches_previous_filter_after_change() {
    let (fx, id, _, _) = saved();
    change(&fx.path, &["set", &id, "--wi", "WI-7"], 0);
    let dir = state_dir("old-filtered-work-item", &fx);
    let filter = ["--wi", "WI-7"];
    let (code, _, err) = once(&fx.path, &dir, &filter);
    assert_eq!(code, 0, "{err}");
    let path = dir.join("state.json");
    let mut old: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(old["changes"][id.as_str()]["work_item"], "WI-7");
    old["changes"][id.as_str()]["work_item"] = json!("WI-0007");
    fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
    change(&fx.path, &["set", &id, "--wi", "WI-8"], 0);
    let (code, events, err) = once(&fx.path, &dir, &filter);
    assert_eq!(code, 0, "{err}");
    let changed = of_kind(&events, "work-item-changed");
    assert_eq!(changed.len(), 1, "{events:?}");
    assert_eq!(
        changed[0]["details"]["detail"],
        json!({"old": "WI-7", "new": "WI-8"})
    );
}

/// A running `stw watch --changes --stream` that has printed its snapshot.
fn streaming(repo: &Path, dir: &Path, extra: &[&str]) -> Child {
    let mut child = stw(repo)
        .args([
            "watch",
            "--changes",
            "--stream",
            "--interval",
            "1s",
            "--state-dir",
        ])
        .arg(dir)
        .args(extra)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut first = [0; 1];
    child
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut first)
        .unwrap();
    child
}

fn signal(child: &Child, name: &str) {
    let status = Command::new("kill")
        .args(["-s", name, &child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
}

/// The three lines on stderr; every line of stdout is an event.
fn stopped(output: &Output, reason: &str) -> String {
    let err = String::from_utf8_lossy(&output.stderr).into_owned();
    let lines: Vec<&str> = err.lines().collect();
    assert_eq!(lines.len(), 3, "{err}");
    assert!(
        lines[0].starts_with(&format!("stopped: {reason} after ")),
        "{err}"
    );
    assert!(lines[0].ends_with(", 1 event"), "{err}");
    assert!(
        lines[1].starts_with("missed:  the next run goes on from"),
        "{err}"
    );
    assert!(lines[2].starts_with("restart: "), "{err}");
    err
}

#[test]
fn a_stream_says_which_signal_stopped_it() {
    let (fx, _, _, _) = saved();
    for (name, reason) in [("INT", "Ctrl-C"), ("TERM", "SIGTERM")] {
        let dir = state_dir(&format!("signal {name}"), &fx);
        let child = streaming(&fx.path, &dir, &["--baseline"]);
        signal(&child, name);
        let mut output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let err = stopped(&output, reason);
        let restart = format!(
            "restart: {} watch --changes --stream --interval 1s --state-dir '{}'\n",
            env!("CARGO_BIN_EXE_stw"),
            dir.display()
        );
        assert!(err.ends_with(&restart), "{err}");
        // the first byte was read before: the rest of the one line
        output.stdout.insert(0, b'{');
        let (_, events, _) = parse(output);
        assert_eq!(kinds(&events), ["snapshot"]);
    }
}

#[test]
fn a_stream_says_that_a_limit_or_its_event_ended_it() {
    let (fx, id, _, _) = saved();
    let until = format!("phase:{id}=not-requested");
    let cases: [(&[&str], &str, i32); 3] = [
        (
            &["--stream", "--max-idle", "1s"],
            "--max-idle without an event",
            0,
        ),
        (
            &["--until-event", "vote-posted", "--timeout", "1s"],
            "--timeout reached",
            4,
        ),
        (&["--until-event", &until], "the event of --until-event", 0),
    ];
    for (number, (args, reason, code)) in cases.into_iter().enumerate() {
        let dir = state_dir(&format!("limit-{number}"), &fx);
        let output = stw(&fx.path)
            .args(["watch", "--changes", "--state-dir"])
            .arg(&dir)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
        stopped(&output, reason);
        assert_eq!(kinds(&parse(output).1), ["snapshot"], "{args:?}");
    }
    // one cycle is no stream
    let (_, _, err) = once(&fx.path, &state_dir("once", &fx), &[]);
    assert_eq!(err, "");
}

#[test]
fn a_reader_that_has_gone_ends_the_stream_without_a_word() {
    let (fx, _, _, _) = saved();
    let mut child = stw(&fx.path)
        .args(["watch", "--changes", "--stream", "--state-dir"])
        .arg(state_dir("gone", &fx))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn a_second_ctrl_c_ends_a_stream_that_cannot_write() {
    use std::os::unix::process::ExitStatusExt;
    let (fx, _, _, _) = saved();
    // more than a pipe holds, and nobody reads it
    let text = format!("snapshot={}", "x".repeat(100_000));
    let mut child = stw(&fx.path)
        .args([
            "watch",
            "--changes",
            "--stream",
            "--template-string",
            &text,
            "--state-dir",
        ])
        .arg(state_dir("full", &fx))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let guard = WatchChild(&mut child);
    let mut first = [0; 1];
    guard
        .0
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut first)
        .unwrap();
    signal(guard.0, "INT");
    std::thread::sleep(Duration::from_millis(300));
    assert!(guard.0.try_wait().unwrap().is_none(), "the first one waits");
    signal(guard.0, "INT");
    let end = std::time::Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = guard.0.try_wait().unwrap() {
            break status;
        }
        assert!(std::time::Instant::now() < end, "still running");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status.signal(), Some(2), "{status:?}");
}

#[test]
fn the_watch_event_names_the_saved_number_after_a_gap() {
    let fx = fixture();
    let dir = state_dir("gap", &fx);
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "one\n", "One");
    change(&ws, &["save", &id], 0);
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    let second = commit(&ws, "two", "two\n", "Two");
    change(&ws, &["save", &id], 0);
    change(&fx.path, &["repair", &id, "--discard-head", &second], 0);
    once(&fx.path, &dir, &[]);
    commit(&ws, "three", "three\n", "Three");
    change(&ws, &["save", &id], 0);
    let (_, events, _) = once(&fx.path, &dir, &[]);
    assert_eq!(
        of_kind(&events, "new-patch-set")[0]["details"]["detail"]["patch_set"],
        3,
        "{events:?}"
    );
}
#[test]
fn a_state_write_failure_after_start_is_failed_not_refused() {
    let (fx, _, _, _) = saved();
    let dir = state_dir("late-write-failure", &fx);
    let child = streaming(&fx.path, &dir, &[]);
    let state = dir.join("state.json");
    // The next cycle must fail when saving state, after the snapshot was emitted.
    if state.exists() {
        fs::remove_file(&state).unwrap();
    }
    fs::create_dir(&state).unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    let last: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(last["outcome"], "failed", "{text}");
    assert_eq!(last["error"]["code"], "io", "{text}");
}
