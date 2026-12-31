//! `stw topic plan` and `stw topic apply`: a local bare repository as origin, a fake GitHub API (the state of the pull
//! request and its checks is set by the test; the branch heads come from the bare repository).
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::change::*;
use crate::common::{FakeRoutes, Fx};

struct Pr {
    head: String,
    state: &'static str,
    draft: bool,
    base: String,
    checks: Vec<(String, String, u64)>,
    /// commit statuses: (context, state, id)
    statuses: Vec<(String, String, u64)>,
    auto_merge: bool,
}

struct W {
    fx: Fx,
    dir: tempfile::TempDir,
    bare: PathBuf,
    ws: PathBuf,
    id: String,
    one: String,
    two: String,
    pr: Arc<Mutex<Pr>>,
    api: FakeRoutes,
}

fn review(fx: &Fx, agent: &str, args: &[&str]) {
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env_remove("STW_MODEL")
        .arg("review")
        .args(args)
        .args(["--as", agent, "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{args:?} {out:?}");
}

fn world(clear: bool) -> W {
    let fx = fixture();
    git(&fx.path, &["branch", "-M", "main"]);
    let dir = crate::common::tempdir();
    let bare = dir.path().join("remote.git");
    git(
        &fx.path,
        &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
    );
    fx.set_origin_url(bare.to_str().unwrap());
    git(&fx.path, &["push", "-q", "origin", "main"]);
    let doc = json_of(&fx.path, &["start", "--name", "topic work"]);
    let id = text(&doc["change"]["id"]);
    let ws = PathBuf::from(text(&doc["change"]["worktree"]));
    let one = commit(&ws, "one", "1\n", "feat: one");
    let two = commit(&ws, "two", "2\n", "feat: two");
    json(&ws, &["save", &id], 0);
    if clear {
        review(&fx, "author-1", &["start", &id]);
        let why = dir.path().join("why.txt");
        std::fs::write(&why, "Checked the head.").unwrap();
        review(
            &fx,
            "rev-1",
            &[
                "post",
                "--head",
                &two,
                "--vote",
                "Code-Review=+2",
                "--body-file",
                why.to_str().unwrap(),
            ],
        );
    }
    git(&fx.path, &["branch", "topic/x", &two]);
    git(&fx.path, &["push", "-q", "origin", "topic/x"]);
    let pr = Arc::new(Mutex::new(Pr {
        head: two.clone(),
        state: "open",
        draft: true,
        base: "main".into(),
        checks: vec![
            ("ubuntu".into(), "success".into(), 111),
            ("macos".into(), "success".into(), 222),
        ],
        statuses: vec![],
        auto_merge: true,
    }));
    let api = fake_api(pr.clone(), bare.clone());
    W {
        fx,
        dir,
        bare,
        ws,
        id,
        one,
        two,
        pr,
        api,
    }
}

fn json_of(dir: &Path, args: &[&str]) -> Value {
    json(dir, args, 0)
}

fn fake_api(pr: Arc<Mutex<Pr>>, bare: PathBuf) -> FakeRoutes {
    FakeRoutes::start(move |path, _| {
        let pr = pr.lock().unwrap();
        let ref_sha = |name: &str| {
            let out = Command::new("git")
                .args([
                    "--git-dir",
                    bare.to_str().unwrap(),
                    "rev-parse",
                    "--verify",
                    "-q",
                    name,
                ])
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        let body = if path == "/repos/o/n/pulls/7" {
            let merged = pr.auto_merge && ref_sha("refs/heads/main") == pr.head;
            json!({"state": if merged { "closed" } else { pr.state }, "merged": merged, "draft": pr.draft,
                "body": "", "head": {"sha": pr.head}, "base": {"ref": pr.base}})
        } else if path.ends_with("/check-runs") {
            let runs: Vec<Value> = pr
                .checks
                .iter()
                .map(|(n, c, id)| match c.as_str() {
                    "in_progress" | "queued" => {
                        json!({"id": id, "name": n, "status": c, "conclusion": null})
                    }
                    _ => json!({"id": id, "name": n, "status": "completed", "conclusion": c}),
                })
                .collect();
            json!({"total_count": runs.len(), "check_runs": runs})
        } else if path.ends_with("/statuses") {
            let rows: Vec<Value> = pr
                .statuses
                .iter()
                .map(|(c, st, id)| {
                    json!({"id": id, "state": st, "context": c, "description": "", "creator": null,
                        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"})
                })
                .collect();
            json!(rows)
        } else if let Some(branch) = path.strip_prefix("/repos/o/n/git/ref/heads/") {
            let branch = &percent_decode(branch);
            let sha = ref_sha(&format!("refs/heads/{branch}"));
            if sha.is_empty() {
                return (404, vec![], "{}".into());
            }
            json!({"ref": format!("refs/heads/{branch}"), "object": {"sha": sha}})
        } else {
            return (404, vec![], "{}".into());
        };
        (200, vec![], body.to_string())
    })
}

/// What a GitHub server does with a path: `%XX` become bytes. A `#` that is not encoded never arrives here.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && b.len() >= i + 3 {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

impl W {
    fn out(&self) -> PathBuf {
        self.dir.path().join("plan.json")
    }

    fn cmd(&self, args: &[&str], path: Option<&str>, envs: &[(&str, &str)]) -> Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_stw"));
        c.current_dir(&self.fx.path)
            .env_remove("STW_AGENT")
            .env_remove("STW_ACTOR")
            .env_remove("STW_MODEL")
            .env("GH_TOKEN", "TEST-TOKEN")
            .env("STW_GITHUB_API_URL", &self.api.url)
            .env("STW_TOPIC_PR_WAIT", "0")
            .arg("topic")
            .args(args);
        if let Some(p) = path {
            c.env("PATH", p);
        }
        for (k, v) in envs {
            c.env(k, v);
        }
        c.output().unwrap()
    }

    fn plan_args(&self, branch: &str) -> Vec<String> {
        let out = self.out();
        let repo = self.fx.path.display().to_string();
        [
            "plan",
            branch,
            "--pr",
            "7",
            "--github",
            "o/n",
            "--out",
            out.to_str().unwrap(),
            "-C",
            &repo,
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    }

    fn plan_for(&self, branch: &str, exit: i32) -> Output {
        let args = self.plan_args(branch);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let o = self.cmd(&refs, None, &[]);
        assert_eq!(o.status.code(), Some(exit), "{o:?}");
        o
    }

    fn plan(&self) -> Output {
        self.plan_for("topic/x", 0)
    }

    fn plan_doc(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.out()).unwrap()).unwrap()
    }

    fn blocked(&self, needle: &str) -> Value {
        self.plan_for("topic/x", 1);
        let p = self.plan_doc();
        assert_eq!(p["blocked"], true);
        let reasons = p["blocked_reasons"].to_string();
        assert!(reasons.contains(needle), "{needle} not in {reasons}");
        p
    }

    fn apply_with(&self, extra: &[&str], path: Option<&str>, envs: &[(&str, &str)]) -> Output {
        let out = self.out();
        let mut args = vec!["apply", out.to_str().unwrap()];
        args.extend_from_slice(extra);
        self.cmd(&args, path, envs)
    }

    fn apply(&self, extra: &[&str]) -> Output {
        self.apply_with(extra, None, &[])
    }

    fn remote_refs(&self) -> String {
        git(&self.bare, &["for-each-ref"])
    }

    fn remote(&self, r: &str) -> String {
        let o = Command::new("git")
            .args([
                "--git-dir",
                self.bare.to_str().unwrap(),
                "rev-parse",
                "--verify",
                "-q",
                r,
            ])
            .output()
            .unwrap();
        String::from_utf8(o.stdout).unwrap().trim().to_string()
    }

    fn local(&self, r: &str) -> String {
        let o = Command::new("git")
            .current_dir(&self.fx.path)
            .args(["rev-parse", "--verify", "-q", r])
            .output()
            .unwrap();
        String::from_utf8(o.stdout).unwrap().trim().to_string()
    }

    fn set_pr(&self, f: impl FnOnce(&mut Pr)) {
        f(&mut self.pr.lock().unwrap());
    }

    /// A commit on the topic made in the change worktree; the branch and the remote follow it.
    fn push_topic(&self, file: &str, message: &str, envs: &[(&str, &str)]) -> String {
        let p = self.ws.join(file);
        std::fs::write(&p, "x\n").unwrap();
        git(&self.ws, &["add", "-A"]);
        let mut c = Command::new("git");
        c.current_dir(&self.ws)
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@example.com");
        for (k, v) in envs {
            c.env(k, v);
        }
        let o = c.args(["commit", "-qm", message]).output().unwrap();
        assert!(o.status.success(), "{o:?}");
        let head = git(&self.ws, &["rev-parse", "HEAD"]);
        git(&self.fx.path, &["branch", "-f", "topic/x", &head]);
        git(&self.fx.path, &["push", "-q", "-f", "origin", "topic/x"]);
        self.set_pr(|p| p.head = head.clone());
        head
    }
}

fn s(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

// ---- plan ----

#[test]
fn plan_green_writes_the_file_and_the_hash() {
    let w = world(true);
    let before = w.remote_refs();
    let o = w.plan();
    let p = w.plan_doc();
    let st = &p["state"];
    assert_eq!(p["version"], 1);
    assert_eq!(p["blocked"], false, "{p}");
    assert_eq!(st["topic"], "topic/x");
    assert_eq!(st["topic_head_local"], w.two.as_str());
    assert_eq!(st["topic_head_remote"], w.two.as_str());
    assert_eq!(st["target_ref"], "refs/heads/main");
    assert_eq!(st["origin_main_local"], st["origin_main_remote"]);
    assert_eq!(st["fast_forward"], true);
    assert_eq!(st["commit_count"], 2);
    assert_eq!(st["merge_commits"], json!([]));
    assert_eq!(
        st["identity"],
        json!({"name": "T", "email": "t@example.com"})
    );
    assert_eq!(st["commits"][0]["sha"], w.one.as_str());
    assert_eq!(st["commits"][1]["stw_id"], w.id.as_str());
    assert_eq!(
        st["commits"][0]["author"],
        json!({"name": "T", "email": "t@example.com"})
    );
    assert_eq!(st["changes"][&w.id]["state"], "ok");
    assert_eq!(st["changes"][&w.id]["head"], w.two.as_str());
    assert_eq!(
        st["pr"],
        json!({"number": 7, "state": "OPEN", "draft": true, "head": w.two, "base": "main"})
    );
    assert_eq!(st["ci"][0]["name"], "macos");
    assert_eq!(st["ci"][0]["conclusion"], "SUCCESS");
    assert_eq!(p["steps"].as_array().unwrap().len(), 6);
    assert!(p["steps"][1].as_str().unwrap().contains("refs/heads/main"));
    assert!(!p["steps"].to_string().contains("--force"));
    let canon = stw::topic::plan_hash(&p);
    assert_eq!(p["plan_sha256"], canon.as_str());
    let text = s(&o);
    assert!(
        text.contains(w.out().to_str().unwrap()) && text.contains(&canon),
        "{text}"
    );
    assert!(text.lines().count() <= 25, "{text}");
    assert_eq!(before, w.remote_refs());
}

#[test]
fn plan_is_repeatable_and_writes_nothing_remote() {
    let w = world(true);
    w.plan();
    let a = std::fs::read(w.out()).unwrap();
    let refs = w.remote_refs();
    w.plan();
    assert_eq!(a, std::fs::read(w.out()).unwrap());
    assert_eq!(refs, w.remote_refs());
    assert!(w.remote("refs/tags/x").is_empty());
}

#[test]
fn plan_json_names_file_hash_and_next() {
    let w = world(true);
    // Newer Git creates this symbolic ref on fetch when it is absent. Start from
    // a stable tracking state so this test continues to prove an idle fetch.
    git(
        &w.fx.path,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    let before = git(&w.fx.path, &["for-each-ref"]);
    let mut args = w.plan_args("topic/x");
    args.push("--json".into());
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let o = w.cmd(&refs, None, &[]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    let d: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(d["command"], "topic plan");
    assert_eq!(d["outcome"], "planned");
    assert_eq!(git(&w.fx.path, &["for-each-ref"]), before);
    assert_eq!(d["writes"], json!(["file"]));
    assert_eq!(d["plan_sha256"], w.plan_doc()["plan_sha256"]);
    assert!(d["next"][0]["command"]
        .as_str()
        .unwrap()
        .starts_with("stw topic apply "));
}

#[test]
fn plan_reports_new_remote_head_created_by_fetch() {
    let w = world(true);
    let _ = Command::new("git")
        .current_dir(&w.fx.path)
        .args(["symbolic-ref", "--delete", "refs/remotes/origin/HEAD"])
        .output()
        .unwrap();
    let fake = crate::common::tempdir();
    let path = fake_git_wrapping(
        fake.path(),
        "fetch",
        "",
        &format!(
            "git -C '{}' symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/main",
            w.fx.path.display()
        ),
    );
    let before = git(&w.fx.path, &["for-each-ref"]);
    let mut args = w.plan_args("topic/x");
    args.push("--json".into());
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = w.cmd(&refs, Some(&path), &[]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let after = git(&w.fx.path, &["for-each-ref"]);
    let without_head = after
        .lines()
        .filter(|line| !line.ends_with("\trefs/remotes/origin/HEAD"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(without_head, before);
    assert_eq!(
        git(&w.fx.path, &["symbolic-ref", "refs/remotes/origin/HEAD"]),
        "refs/remotes/origin/main"
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["writes"], json!(["local-ref", "file"]), "{doc}");
}

#[test]
fn plan_json_reports_fetch_even_if_the_file_cannot_be_written() {
    let w = world(true);
    // Rewind only the fixture's remote-tracking ref; the bare origin is unchanged.
    let tracking = "refs/remotes/origin/topic/x";
    git(&w.fx.path, &["update-ref", tracking, &w.one]);
    let before = w.remote_refs();
    let mut args = w.plan_args("topic/x");
    args[3] = "0".into();
    args.push("--json".into());
    let command = |args: &[String]| {
        w.cmd(
            &args.iter().map(String::as_str).collect::<Vec<_>>(),
            None,
            &[],
        )
    };
    let refused = command(&args);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    let d: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(d["writes"], json!([]));
    assert_eq!(w.local(tracking), w.one);

    args[3] = "7".into();
    args[7] = w
        .dir
        .path()
        .join("missing-parent/plan.json")
        .display()
        .to_string();
    let failed = command(&args);
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let d: Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(d["error"]["code"], "plan-not-written");
    assert_eq!(w.local(tracking), w.two);
    assert_eq!(before, w.remote_refs());
    assert_eq!(d["writes"], json!(["local-ref"]));
}

#[test]
fn plan_json_reports_fetch_even_if_the_later_read_fails() {
    let w = world(true);
    let tracking = "refs/remotes/origin/topic/x";
    git(&w.fx.path, &["update-ref", tracking, &w.one]);
    let before = w.remote_refs();
    let api = FakeRoutes::start(|_, _| (500, vec![], "{}".into()));
    let mut args = w.plan_args("topic/x");
    args.push("--json".into());
    let output = w.cmd(
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        None,
        &[("STW_GITHUB_API_URL", &api.url)],
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let d: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(d["error"]["code"], "read-failed");
    assert_eq!(w.local(tracking), w.two);
    assert_eq!(before, w.remote_refs());
    assert!(!w.out().exists());
    assert_eq!(d["writes"], json!(["local-ref"]));
}

#[test]
fn plan_blocks_a_commit_without_stw_id() {
    let w = world(true);
    w.push_topic("c", "feat: plain", &[]);
    let p = w.blocked("Stw-Id missing");
    assert_eq!(p["state"]["commits"][2]["stw_id"], "missing");
}

fn set_fixture_head(w: &W, head: &str) {
    let meta_ref = format!("refs/stw/changes/{}/meta", w.id);
    let mut meta: Value =
        serde_json::from_str(&git(&w.fx.path, &["cat-file", "blob", &meta_ref])).unwrap();
    // The synthetic head has no numbered patch set; model a legacy unnumbered record.
    meta["current"] = Value::Null;
    let file = w.fx.path.join(".git/topic-fixture-meta.json");
    std::fs::write(&file, serde_json::to_vec(&meta).unwrap()).unwrap();
    let blob = git(&w.fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&w.fx.path, &["update-ref", &meta_ref, &blob]);
    git(
        &w.fx.path,
        &[
            "update-ref",
            &format!("refs/stw/changes/{}/head", w.id),
            head,
        ],
    );
}

#[test]
fn plan_takes_the_change_of_a_commit_without_a_line_from_its_record() {
    let w = world(true);
    let plain = w.push_topic("c", "feat: plain", &[]);
    set_fixture_head(&w, &plain);
    // blocked for the review of the new head only, not for a missing id
    let p = w.blocked("review of change");
    assert_eq!(p["state"]["commits"][2]["stw_id"], w.id.as_str(), "{p}");
}

#[test]
fn plan_keeps_the_line_of_a_saved_commit_that_names_another_change() {
    let w = world(true);
    let plain = w.push_topic("c", "feat: c\n\nStw-Id: ZZZZZZZZZZZZ", &[]);
    set_fixture_head(&w, &plain);
    let p = w.blocked("review of change");
    assert_eq!(p["state"]["commits"][2]["stw_id"], "ZZZZZZZZZZZZ", "{p}");
}

#[test]
fn plan_says_when_a_record_cannot_be_read() {
    let w = world(true);
    let blob = git(&w.fx.path, &["rev-parse", "HEAD"]);
    let meta = format!("refs/stw/changes/{}/meta", w.id);
    git(&w.fx.path, &["update-ref", &meta, &blob]);
    let out = w.plan_for("topic/x", 1);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains(&format!("note: the record of {} cannot be read", w.id)),
        "{out:?}"
    );
}

#[test]
fn plan_blocks_two_stw_ids() {
    let w = world(true);
    w.push_topic(
        "c",
        "feat: two ids\n\nStw-Id: AAAAAAAAAAAA\nStw-Id: BBBBBBBBBBBB\n",
        &[],
    );
    w.blocked("Stw-Id multiple");
}

#[test]
fn plan_blocks_a_merge_commit() {
    let w = world(true);
    git(&w.ws, &["checkout", "-q", "-b", "side", &w.one]);
    std::fs::write(w.ws.join("s"), "s\n").unwrap();
    git(&w.ws, &["add", "-A"]);
    git(&w.ws, &["commit", "-qm", "side\n\nStw-Id: AAAAAAAAAAAA"]);
    git(&w.ws, &["checkout", "-q", "--detach", &w.two]);
    git(
        &w.ws,
        &[
            "merge",
            "--no-ff",
            "-q",
            "-m",
            "merge\n\nStw-Id: AAAAAAAAAAAA",
            "side",
        ],
    );
    let head = git(&w.ws, &["rev-parse", "HEAD"]);
    git(&w.fx.path, &["branch", "-f", "topic/x", &head]);
    git(&w.fx.path, &["push", "-q", "-f", "origin", "topic/x"]);
    w.set_pr(|p| p.head = head.clone());
    let p = w.blocked("merge commit");
    assert_eq!(p["state"]["merge_commits"].as_array().unwrap().len(), 1);
}

#[test]
fn plan_blocks_a_topic_that_is_not_a_fast_forward() {
    let w = world(true);
    git(&w.fx.path, &["commit", "-q", "--allow-empty", "-m", "m"]);
    git(&w.fx.path, &["push", "-q", "origin", "main"]);
    let p = w.blocked("not a fast-forward");
    assert_eq!(p["state"]["fast_forward"], false);
}

#[test]
fn plan_blocks_red_missing_and_pending_checks() {
    let w = world(true);
    w.set_pr(|p| p.checks.push(("lint".into(), "failure".into(), 3)));
    w.blocked("check lint: FAILURE");
    w.set_pr(|p| p.checks.clear());
    w.blocked("no check runs");
}

#[test]
fn plan_counts_only_success_as_green() {
    let w = world(true);
    for (conclusion, shown) in [
        ("skipped", "SKIPPED"),
        ("neutral", "NEUTRAL"),
        ("in_progress", "IN_PROGRESS"),
        ("queued", "QUEUED"),
        ("cancelled", "CANCELLED"),
        ("timed_out", "TIMED_OUT"),
        ("action_required", "ACTION_REQUIRED"),
    ] {
        w.set_pr(|p| p.checks.push(("extra".into(), conclusion.into(), 9)));
        w.blocked(&format!("check extra: {shown}"));
        w.set_pr(|p| drop(p.checks.pop()));
    }
    for (state, shown) in [
        ("failure", "FAILURE"),
        ("error", "ERROR"),
        ("pending", "PENDING"),
    ] {
        w.set_pr(|p| p.statuses.push(("ci/status".into(), state.into(), 5)));
        w.blocked(&format!("check ci/status: {shown}"));
        w.set_pr(|p| p.statuses.clear());
    }
    // a green status next to green runs does not block
    w.set_pr(|p| p.statuses.push(("ci/status".into(), "success".into(), 5)));
    w.plan();
    // only the newest status of a context counts
    w.set_pr(|p| {
        p.statuses.clear();
        p.statuses.push(("ci/status".into(), "success".into(), 6));
        p.statuses.push(("ci/status".into(), "failure".into(), 5));
    });
    w.plan();
}

#[test]
fn plan_follows_a_branch_name_with_url_characters() {
    let w = world(true);
    let name = "fix#12%41&x+\u{e9}";
    git(&w.fx.path, &["branch", name, &w.two]);
    git(&w.fx.path, &["push", "-q", "origin", name]);
    w.plan_for(name, 0);
    let p = w.plan_doc();
    assert_eq!(p["blocked"], false, "{p}");
    assert_eq!(p["state"]["topic_head_remote"], w.two);
    assert_eq!(
        stw::github::encode_ref_path("a/b#c?d%e f&g+\u{e9}"),
        "a/b%23c%3Fd%25e%20f%26g%2B%C3%A9"
    );
}

#[test]
fn plan_blocks_a_change_without_clear() {
    let w = world(false);
    let p = w.blocked("no CLEAR");
    assert_eq!(p["state"]["changes"][&w.id]["state"], "blocked");
}

#[test]
fn plan_marks_a_change_it_cannot_judge_unknown() {
    let w = world(true);
    w.push_topic("c", "feat: other\n\nStw-Id: ZZZZZZZZZZZZ\n", &[]);
    let p = w.blocked("unknown");
    assert_eq!(p["state"]["changes"]["ZZZZZZZZZZZZ"]["state"], "unknown");
}

#[test]
fn plan_blocks_a_clear_that_covers_another_head() {
    let w = world(true);
    // the commit has the Stw-Id of the cleared change, but the CLEAR is for the head before it
    w.push_topic("c", &format!("feat: more\n\nStw-Id: {}\n", w.id), &[]);
    w.blocked("covers head");
}

#[test]
fn plan_blocks_pr_head_state_and_base() {
    let w = world(true);
    w.set_pr(|p| p.head = "1".repeat(40));
    w.blocked("PR head");
    w.set_pr(|p| p.head = w.two.clone());
    w.set_pr(|p| {
        p.state = "closed";
        p.auto_merge = false;
    });
    w.blocked("not OPEN");
    w.set_pr(|p| p.state = "open");
    w.set_pr(|p| p.base = "other".into());
    w.blocked("targets other, not main");
}

#[test]
fn plan_blocks_a_foreign_author() {
    let w = world(true);
    w.push_topic(
        "c",
        &format!("feat: foreign\n\nStw-Id: {}\n", w.id),
        &[
            ("GIT_AUTHOR_NAME", "Other"),
            ("GIT_AUTHOR_EMAIL", "o@example.com"),
        ],
    );
    w.blocked("identity of commit");
}

#[test]
fn plan_blocks_main_and_an_empty_topic() {
    let w = world(true);
    w.plan_for("main", 1);
    assert!(w.plan_doc()["blocked_reasons"]
        .to_string()
        .contains("topic branch is main"));
    git(&w.fx.path, &["branch", "empty", "main"]);
    git(&w.fx.path, &["push", "-q", "origin", "empty"]);
    w.plan_for("empty", 1);
    assert!(w.plan_doc()["blocked_reasons"]
        .to_string()
        .contains("no commit beyond"));
}

#[test]
fn plan_blocks_a_missing_remote_topic_and_a_differing_one() {
    let w = world(true);
    git(&w.fx.path, &["branch", "local-only", &w.two]);
    w.plan_for("local-only", 1);
    assert!(w.plan_doc()["blocked_reasons"]
        .to_string()
        .contains("remote topic branch local-only not found"));
    git(&w.fx.path, &["branch", "-f", "topic/x", &w.one]);
    w.blocked("local topic head differs");
}

#[test]
fn plan_refuses_an_out_file_inside_the_repository() {
    let w = world(true);
    let inside = w.fx.path.join("plan.json");
    let repo = w.fx.path.display().to_string();
    let o = w.cmd(
        &[
            "plan",
            "topic/x",
            "--pr",
            "7",
            "--github",
            "o/n",
            "--out",
            inside.to_str().unwrap(),
            "-C",
            &repo,
        ],
        None,
        &[],
    );
    assert_eq!(o.status.code(), Some(2), "{o:?}");
    assert!(s(&o).contains("out-inside-repo"));
    assert!(!inside.exists());
}

// ---- apply: refusals ----

#[test]
fn apply_refuses_when_stw_actor_is_set_also_empty_and_on_every_path() {
    let w = world(true);
    w.plan();
    for (key, value) in [
        ("STW_ACTOR", "someone"),
        ("STW_ACTOR", ""),
        ("STW_AGENT", ""),
    ] {
        for extra in [
            &[][..],
            &["--dry-run"],
            &["--resume"],
            &["--dry-run", "--resume"],
        ] {
            let o = w.apply_with(extra, None, &[(key, value)]);
            assert_eq!(o.status.code(), Some(2), "{value:?} {extra:?} {o:?}");
            assert!(s(&o).contains("owner-only"), "{o:?}");
        }
    }
    assert!(w.remote("refs/heads/main") != w.two);
    assert!(!w.remote("refs/heads/topic/x").is_empty());
}

fn rewrite(w: &W, f: impl FnOnce(&mut Value), rehash: bool) {
    let mut p = w.plan_doc();
    f(&mut p);
    if rehash && p.is_object() {
        let h = stw::topic::plan_hash(&p);
        p["plan_sha256"] = json!(h);
    }
    std::fs::write(w.out(), serde_json::to_string_pretty(&p).unwrap()).unwrap();
}

#[test]
fn apply_refuses_a_tampered_or_malformed_plan_with_exit_2() {
    let w = world(true);
    w.plan();
    let refs = w.remote_refs();
    rewrite(&w, |p| p["state"]["commit_count"] = json!(99), false);
    let o = w.apply(&[]);
    assert_eq!(o.status.code(), Some(2), "{o:?}");
    assert!(s(&o).contains("plan-tampered"));
    // valid hash, wrong content: version, types, missing fields, not an object
    for f in [
        (|p: &mut Value| p["version"] = json!(2)) as fn(&mut Value),
        |p| p["version"] = json!(0),
        |p| p["steps"][2] = json!(5),
        |p| p["steps"] = json!("x"),
        |p| p["state"]["topic_head_local"] = json!(5),
        |p| p["state"]["topic_head_local"] = json!("abc"),
        |p| p["state"]["pr"] = json!("x"),
        |p| p["state"]["repo"] = json!("relative"),
        |p| p["state"]["topic"] = json!("a b"),
        |p| p["state"]["target_ref"] = json!("refs/heads/other"),
        |p| *p = json!([1, 2]),
        |p| p["blocked"] = json!("no"),
    ] {
        w.plan();
        rewrite(&w, f, true);
        let o = w.apply(&[]);
        assert_eq!(o.status.code(), Some(2), "{o:?}");
        assert!(!s(&o).contains("panicked"), "{o:?}");
    }
    std::fs::write(w.out(), "not json").unwrap();
    assert_eq!(w.apply(&[]).status.code(), Some(2));
    let missing = w.dir.path().join("none.json");
    let o = w.cmd(&["apply", missing.to_str().unwrap()], None, &[]);
    assert_eq!(o.status.code(), Some(2));
    assert_eq!(refs, w.remote_refs());
}

#[test]
fn apply_refuses_a_blocked_plan() {
    let w = world(true);
    w.set_pr(|p| p.checks.push(("lint".into(), "failure".into(), 3)));
    w.plan_for("topic/x", 1);
    let o = w.apply(&[]);
    assert_eq!(o.status.code(), Some(2), "{o:?}");
    assert!(s(&o).contains("plan-blocked"));
    assert!(w.remote("refs/heads/main") != w.two);
}

fn deviation(name: &str, field: &str, change: impl FnOnce(&W)) {
    let w = world(true);
    w.plan();
    change(&w);
    let refs = w.remote_refs();
    let o = w.apply(&[]);
    assert_eq!(o.status.code(), Some(1), "{name}: {o:?}");
    assert!(
        s(&o).contains("state-deviates") && s(&o).contains(field),
        "{name}: {o:?}"
    );
    assert_eq!(refs, w.remote_refs(), "{name}");
    assert!(!w.local("refs/heads/topic/x").is_empty(), "{name}");
}

#[test]
fn apply_refuses_every_deviation_and_preserves_remote_refs() {
    deviation("origin main moved", "origin_main", |w| {
        git(&w.fx.path, &["commit", "-q", "--allow-empty", "-m", "m"]);
        git(&w.fx.path, &["push", "-q", "origin", "main"]);
    });
    deviation("topic got a commit", "topic_head", |w| {
        w.push_topic("c", &format!("feat: more\n\nStw-Id: {}\n", w.id), &[]);
    });
    deviation("check red", "ci[", |w| {
        w.set_pr(|p| p.checks[1].1 = "failure".into())
    });
    deviation("check rerun", "ci[", |w| w.set_pr(|p| p.checks[1].2 = 333));
    deviation("check added (list is longer)", "ci", |w| {
        w.set_pr(|p| p.checks.push(("x".into(), "success".into(), 9)))
    });
    deviation("check removed (list is shorter)", "ci", |w| {
        w.set_pr(|p| drop(p.checks.pop()))
    });
    deviation("clear gone", "changes", |w| {
        let p = w.ws.join("late");
        std::fs::write(&p, "l\n").unwrap();
        git(&w.ws, &["add", "-N", "."]);
        json(&w.ws, &["commit", "-m", "feat: late"], 0);
        json(&w.ws, &["save", &w.id], 0);
    });
    deviation("pr head", "pr.head", |w| {
        w.set_pr(|p| p.head = "1".repeat(40))
    });
    deviation("pr draft", "pr.draft", |w| w.set_pr(|p| p.draft = false));
    deviation("pr base", "pr.base", |w| {
        w.set_pr(|p| p.base = "other".into())
    });
    deviation("remote topic gone", "topic_head_remote", |w| {
        git(&w.bare, &["update-ref", "-d", "refs/heads/topic/x"]);
    });
}

#[test]
fn apply_aborts_when_the_fetch_fails() {
    let w = world(true);
    w.plan();
    w.fx.set_origin_url(w.dir.path().join("nowhere.git").to_str().unwrap());
    let refs = w.remote_refs();
    let o = w.apply(&[]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(s(&o).contains("read-failed"), "{o:?}");
    assert_eq!(refs, w.remote_refs());
}

// ---- apply: the run ----

#[test]
fn apply_lands_the_topic_and_deletes_it_everywhere() {
    let w = world(true);
    w.plan();
    let o = w.apply(&[]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    assert_eq!(w.remote("refs/heads/main"), w.two);
    assert!(w.remote("refs/heads/topic/x").is_empty());
    assert!(w.local("refs/heads/topic/x").is_empty());
    assert_eq!(w.local("refs/remotes/origin/main"), w.two);
    let text = s(&o);
    assert!(
        text.contains("landing topic/x") && text.contains(&w.two),
        "{text}"
    );
}

#[test]
fn apply_json_lists_the_steps() {
    let w = world(true);
    w.plan();
    let o = w.apply(&["--json"]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    let d: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(d["outcome"], "done");
    assert_eq!(d["steps"].as_array().unwrap().len(), 6);
    assert_eq!(d["steps"][5]["status"], "ok");
}

fn logging_git(dir: &Path, log: &Path, extra: &str) -> String {
    fake_git(dir, &format!("echo \"$*\" >> '{}'\n{extra}", log.display()))
}

#[test]
fn apply_refuses_blockers_that_the_plan_did_not_have_and_pushes_nothing() {
    let w = world(true);
    let green = |w: &W| {
        rewrite(
            w,
            |p| {
                p["blocked"] = json!(false);
                p["blocked_reasons"] = json!([]);
            },
            true,
        )
    };
    for (what, conclusion, needle) in [
        ("skipped", "skipped", "check x: SKIPPED"),
        ("neutral", "neutral", "check x: NEUTRAL"),
        ("running", "in_progress", "check x: IN_PROGRESS"),
    ] {
        w.set_pr(|p| p.checks.push(("x".into(), conclusion.into(), 9)));
        w.plan_for("topic/x", 1);
        // a plan that claims to be green although its own state holds the blocker
        green(&w);
        let refs = w.remote_refs();
        let o = w.apply(&[]);
        assert_eq!(o.status.code(), Some(1), "{what}: {o:?}");
        let t = s(&o);
        assert!(
            t.contains("state-deviates") && t.contains(needle),
            "{what}: {t}"
        );
        assert!(!t.contains("plan="), "{what}: {t}");
        assert_eq!(refs, w.remote_refs(), "{what}");
        assert!(!w.local("refs/heads/topic/x").is_empty(), "{what}");
        w.set_pr(|p| drop(p.checks.pop()));
    }
    w.set_pr(|p| p.statuses.push(("ci/status".into(), "failure".into(), 5)));
    w.plan_for("topic/x", 1);
    green(&w);
    let o = w.apply(&[]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(s(&o).contains("check ci/status: FAILURE"), "{o:?}");
    assert!(w.remote("refs/heads/main") != w.two);
}

#[test]
fn apply_stops_when_origin_main_is_not_the_plan_head_after_the_fetch() {
    let w = world(true);
    w.plan();
    // somebody builds on the plan head and pushes it right after our push
    let other = w.dir.path().join("other");
    git(
        w.dir.path(),
        &[
            "clone",
            "-q",
            w.bare.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    git(&other, &["fetch", "-q", "origin", "topic/x"]);
    git(&other, &["checkout", "-q", "-b", "later", &w.two]);
    git(&other, &["commit", "-q", "--allow-empty", "-m", "later"]);
    let bin = w.dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let log = w.dir.path().join("git.log");
    let race = format!(
        "case \"$*\" in *fetch*) if git --git-dir '{}' rev-parse -q --verify refs/heads/main | grep -q {}; then git -C '{}' push -q origin HEAD:main; fi;; esac",
        w.bare.display(),
        w.two,
        other.display()
    );
    let path = logging_git(&bin, &log, &race);
    let o = w.apply_with(&[], Some(&path), &[]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(s(&o).contains("origin/main is not the plan head"), "{o:?}");
    assert!(!w.remote("refs/heads/topic/x").is_empty());
    assert!(!w.local("refs/heads/topic/x").is_empty());
}

#[test]
fn apply_pushes_without_force_without_tags_and_deletes_with_a_lease_and_the_full_name() {
    let w = world(true);
    // not signed whatever the host configures (tag.gpgsign needs a message and a key)
    git(&w.fx.path, &["-c", "tag.gpgSign=false", "tag", "v1"]);
    w.plan();
    let bin = w.dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let log = w.dir.path().join("git.log");
    let path = logging_git(&bin, &log, "");
    let o = w.apply_with(&[], Some(&path), &[]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    let pushes: Vec<String> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .filter(|l| l.contains(" push "))
        .map(String::from)
        .collect();
    assert_eq!(pushes.len(), 2, "{pushes:?}");
    assert!(
        pushes[0].ends_with(&format!("-- origin {}:refs/heads/main", w.two)),
        "{}",
        pushes[0]
    );
    assert!(pushes[0].contains("--no-follow-tags"));
    for p in &pushes {
        assert!(
            !p.contains("--force ")
                && !p.contains(" -f")
                && !p.contains(":+")
                && !p.contains("--tags"),
            "{p}"
        );
    }
    assert!(pushes[0].find("--force-with-lease").is_none());
    assert!(
        pushes[1].contains(&format!("--force-with-lease=refs/heads/topic/x:{}", w.two)),
        "{}",
        pushes[1]
    );
    assert!(
        pushes[1].ends_with("-- origin :refs/heads/topic/x"),
        "{}",
        pushes[1]
    );
    assert!(w.remote("refs/tags/v1").is_empty());
}

#[test]
fn apply_deletes_only_the_full_name_of_a_branch_called_like_a_ref() {
    let w = world(true);
    // the topic is named `refs/heads/x`; the branch `x` on the remote must stay
    git(&w.fx.path, &["branch", "refs/heads/x", &w.two]);
    git(&w.fx.path, &["push", "-q", "origin", "main:refs/heads/x"]);
    git(
        &w.fx.path,
        &[
            "push",
            "-q",
            "origin",
            &format!("{}:refs/heads/refs/heads/x", w.two),
        ],
    );
    w.plan_for("refs/heads/x", 0);
    let o = w.apply(&[]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    assert!(w.remote("refs/heads/refs/heads/x").is_empty());
    assert!(
        !w.remote("refs/heads/x").is_empty(),
        "the branch x was deleted"
    );
}

#[test]
fn apply_with_a_pr_that_is_not_merged_stops_with_exit_1_and_resume_finishes() {
    let w = world(true);
    w.set_pr(|p| p.auto_merge = false);
    w.plan();
    let o = w.apply(&[]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    let t = s(&o);
    assert!(t.contains("pr-not-merged") && t.contains("--resume"), "{t}");
    assert_eq!(w.remote("refs/heads/main"), w.two);
    assert!(!w.remote("refs/heads/topic/x").is_empty());
    assert!(!w.local("refs/heads/topic/x").is_empty());
    w.set_pr(|p| p.auto_merge = true);
    let o = w.apply(&["--resume"]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    assert!(w.remote("refs/heads/topic/x").is_empty());
    assert!(w.local("refs/heads/topic/x").is_empty());
}

#[test]
fn apply_stops_when_the_push_is_rejected_and_deletes_nothing() {
    let w = world(true);
    w.plan();
    let hook = w.bare.join("hooks/pre-receive");
    std::fs::write(&hook, "#!/bin/sh\necho no >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let o = w.apply(&[]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(s(&o).contains("push-failed"));
    // the summary comes before the push, with the plan hash
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(
        out.contains("landing topic/x") && out.contains(&w.two),
        "{out}"
    );
    assert!(
        out.contains(w.plan_doc()["plan_sha256"].as_str().unwrap()),
        "{out}"
    );
    assert!(w.remote("refs/heads/main") != w.two);
    assert!(!w.remote("refs/heads/topic/x").is_empty());
    assert!(!w.local("refs/heads/topic/x").is_empty());
}

#[test]
fn apply_does_not_force_over_a_main_that_moved_during_the_push() {
    let w = world(true);
    w.plan();
    let other = w.dir.path().join("other");
    git(
        w.dir.path(),
        &[
            "clone",
            "-q",
            w.bare.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    git(&other, &["commit", "-q", "--allow-empty", "-m", "race"]);
    let bin = w.dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let log = w.dir.path().join("git.log");
    let race = format!(
        "case \"$*\" in *refs/heads/main*) git -C '{}' push -q origin HEAD:main;; esac",
        other.display()
    );
    let path = logging_git(&bin, &log, &race);
    let o = w.apply_with(&[], Some(&path), &[]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(w.remote("refs/heads/main") != w.two);
    assert!(!w.remote("refs/heads/topic/x").is_empty());
    assert!(!w.local("refs/heads/topic/x").is_empty());
}

#[test]
fn dry_run_preserves_remote_refs_also_with_resume() {
    let w = world(true);
    w.plan();
    let refs = w.remote_refs();
    let o = w.apply(&["--dry-run"]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    assert!(
        s(&o).contains("planned") && s(&o).contains("push origin"),
        "{o:?}"
    );
    assert_eq!(refs, w.remote_refs());
    // main is already the plan head: a resume would delete; a dry run must not
    git(
        &w.fx.path,
        &[
            "push",
            "-q",
            "origin",
            &format!("{}:refs/heads/main", w.two),
        ],
    );
    let refs = w.remote_refs();
    let o = w.apply(&["--dry-run", "--resume"]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    assert_eq!(refs, w.remote_refs());
    assert!(!w.remote("refs/heads/topic/x").is_empty());
    assert!(!w.local("refs/heads/topic/x").is_empty());
}

#[test]
fn resume_finishes_after_a_push_and_is_idempotent() {
    let w = world(true);
    w.plan();
    git(
        &w.fx.path,
        &[
            "push",
            "-q",
            "origin",
            &format!("{}:refs/heads/main", w.two),
        ],
    );
    let o = w.apply(&["--resume"]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    assert!(w.remote("refs/heads/topic/x").is_empty());
    assert!(w.local("refs/heads/topic/x").is_empty());
    let o = w.apply(&["--resume"]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
}

#[test]
fn resume_refuses_when_main_is_not_the_plan_head_or_the_pr_head_differs() {
    let w = world(true);
    w.plan();
    let o = w.apply(&["--resume"]);
    assert_eq!(o.status.code(), Some(2), "{o:?}");
    assert!(!w.remote("refs/heads/topic/x").is_empty());
    git(
        &w.fx.path,
        &[
            "push",
            "-q",
            "origin",
            &format!("{}:refs/heads/main", w.two),
        ],
    );
    w.set_pr(|p| p.head = "1".repeat(40));
    let o = w.apply(&["--resume"]);
    assert_eq!(o.status.code(), Some(2), "{o:?}");
    assert!(s(&o).contains("pr.head"), "{o:?}");
    assert!(!w.remote("refs/heads/topic/x").is_empty());
    assert!(!w.local("refs/heads/topic/x").is_empty());
}

#[test]
fn apply_does_not_delete_a_remote_topic_that_moved_after_the_push() {
    let w = world(true);
    w.plan();
    let other = w.dir.path().join("other");
    git(
        w.dir.path(),
        &[
            "clone",
            "-q",
            "-b",
            "topic/x",
            w.bare.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    git(&other, &["commit", "-q", "--allow-empty", "-m", "late"]);
    let bin = w.dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let log = w.dir.path().join("git.log");
    // after the fetch that follows the push, the topic moves on the remote
    let moved = format!(
        "case \"$*\" in *fetch*) if [ -n \"$(git --git-dir '{}' rev-parse -q --verify refs/heads/main | grep {})\" ]; then git -C '{}' push -q origin HEAD:topic/x; fi;; esac",
        w.bare.display(),
        w.two,
        other.display()
    );
    let path = logging_git(&bin, &log, &moved);
    let o = w.apply_with(&[], Some(&path), &[]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(s(&o).contains("not the plan head"), "{o:?}");
    assert!(!w.remote("refs/heads/topic/x").is_empty());
    assert!(!w.local("refs/heads/topic/x").is_empty());
}

#[test]
fn apply_does_not_delete_a_local_topic_that_moved_after_the_push() {
    let w = world(true);
    w.plan();
    let bin = w.dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let log = w.dir.path().join("git.log");
    let moved = format!(
        "case \"$*\" in *fetch*) if [ -n \"$(git --git-dir '{}' rev-parse -q --verify refs/heads/main | grep {})\" ]; then git -C '{}' branch -f topic/x {}; fi;; esac",
        w.bare.display(),
        w.two,
        w.fx.path.display(),
        w.one
    );
    let path = logging_git(&bin, &log, &moved);
    let o = w.apply_with(&[], Some(&path), &[]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(s(&o).contains("local topic head"), "{o:?}");
    assert_eq!(w.local("refs/heads/topic/x"), w.one);
    assert!(w.remote("refs/heads/topic/x").is_empty());
}

#[test]
fn apply_stops_when_the_fetch_after_the_push_fails() {
    let w = world(true);
    w.plan();
    let bin = w.dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let log = w.dir.path().join("git.log");
    let fail = format!(
        "case \"$*\" in *fetch*) if [ -n \"$(git --git-dir '{}' rev-parse -q --verify refs/heads/main | grep {})\" ]; then echo broken >&2; exit 1; fi;; esac",
        w.bare.display(),
        w.two
    );
    let path = logging_git(&bin, &log, &fail);
    let o = w.apply_with(&[], Some(&path), &[]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(s(&o).contains("step 3"), "{o:?}");
    assert!(!w.remote("refs/heads/topic/x").is_empty());
}

#[test]
fn local_branch_checked_out_in_a_worktree_is_kept() {
    let w = world(true);
    w.plan();
    let wt = w.dir.path().join("wt");
    git(
        &w.fx.path,
        &["worktree", "add", "-q", wt.to_str().unwrap(), "topic/x"],
    );
    let o = w.apply(&[]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    assert_eq!(w.remote("refs/heads/main"), w.two);
    assert!(w.remote("refs/heads/topic/x").is_empty());
    assert!(!w.local("refs/heads/topic/x").is_empty());
    assert!(s(&o).contains("worktree"));
}

#[test]
fn the_local_delete_needs_the_old_value() {
    let w = world(true);
    w.plan();
    // the local branch moves between the check and the delete: update-ref -d with the old value refuses
    let bin = w.dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let log = w.dir.path().join("git.log");
    let path = logging_git(&bin, &log, "");
    let o = w.apply_with(&[], Some(&path), &[]);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    let delete: Vec<String> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .filter(|l| l.contains("update-ref"))
        .map(String::from)
        .collect();
    assert_eq!(delete.len(), 1, "{delete:?}");
    assert!(
        delete[0].ends_with(&format!("-d refs/heads/topic/x {}", w.two)),
        "{}",
        delete[0]
    );
}

#[test]
fn topic_help_names_both_commands() {
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .args(["topic", "--help"])
        .output()
        .unwrap();
    let t = String::from_utf8_lossy(&out.stdout);
    assert!(
        t.contains("plan") && t.contains("apply") && t.contains("STW_ACTOR"),
        "{t}"
    );
}

#[test]
fn apply_refuses_a_wait_value_that_is_not_a_whole_number_of_seconds() {
    let w = world(true);
    w.plan();
    let refs = w.remote_refs();
    for v in ["nan", "inf", "-1", "1.5", "601", ""] {
        let o = w.apply_with(&[], None, &[("STW_TOPIC_PR_WAIT", v)]);
        assert_eq!(o.status.code(), Some(2), "{v:?} {o:?}");
        assert!(s(&o).contains("wait-invalid"), "{v:?} {o:?}");
        assert_eq!(refs, w.remote_refs());
    }
}

#[test]
fn resume_stops_when_the_fetch_fails() {
    let w = world(true);
    w.plan();
    git(
        &w.fx.path,
        &[
            "push",
            "-q",
            "origin",
            &format!("{}:refs/heads/main", w.two),
        ],
    );
    let bin = w.dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let log = w.dir.path().join("git.log");
    let path = logging_git(
        &bin,
        &log,
        "case \"$*\" in *fetch*) echo broken >&2; exit 1;; esac",
    );
    let o = w.apply_with(&["--resume"], Some(&path), &[]);
    assert_eq!(o.status.code(), Some(1), "{o:?}");
    assert!(s(&o).contains("step 3"), "{o:?}");
    assert!(!w.remote("refs/heads/topic/x").is_empty());
    assert!(!w.local("refs/heads/topic/x").is_empty());
}

#[test]
fn a_topic_with_a_conflict_commit_is_neither_planned_nor_applied() {
    use stw::conflicts::record::{
        Kind, LabeledSide, Origin, OriginKind, PathRecord, Record, Side, State,
    };
    let w = world(true);
    let main = w.local("refs/remotes/origin/main");
    let blob = git(&w.fx.path, &["rev-parse", &format!("{}:one", w.one)]);
    let oid = |hex: &str| gix::ObjectId::from_hex(hex.as_bytes()).unwrap();
    let side = || LabeledSide {
        side: Some(Side {
            oid: oid(&blob),
            mode: 0o100644,
        }),
        label: "side".to_string(),
    };
    w.plan();
    stw::record_conflict(
        &w.fx.path,
        &Record {
            schema: 1,
            change: w.id.clone(),
            commit: oid(&w.one),
            source: oid(&w.one),
            parent: oid(&main),
            origin: Origin {
                op: "test".to_string(),
                onto: oid(&main),
                old_head: oid(&w.one),
                kind: OriginKind::Rebase,
                at: 1,
            },
            paths: vec![PathRecord {
                path: "one".to_string(),
                kind: Kind::Text,
                terms: stw::conflicts::Merge::new(vec![side(), side(), side()]).unwrap(),
                blocks: None,
            }],
            state: State::Open,
            resolved_by: None,
            resolved_at: None,
            truncated: false,
            total_paths: 1,
        },
    )
    .unwrap();
    let refused = w.apply(&[]);
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    assert!(s(&refused).contains("blocker: conflicted:"), "{refused:?}");
    assert_eq!(w.remote("refs/heads/main"), main);
    w.blocked("conflicted");
}

#[test]
fn resume_recovery_quotes_plan_path_with_spaces() {
    let w = world(true);
    w.plan();
    let spaced = w.dir.path().join("topic plan.json");
    std::fs::rename(w.out(), &spaced).unwrap();
    let out = w.cmd(
        &[
            "apply",
            spaced.to_str().unwrap(),
            "--resume",
            "--dry-run",
            "--json",
        ],
        None,
        &[],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "resume-refused", "{doc}");
    let hint = doc["error"]["next"].as_str().unwrap();
    let binary = Path::new(env!("CARGO_BIN_EXE_stw"));
    let path = format!(
        "{}:{}",
        binary.parent().unwrap().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let follow = Command::new("sh")
        .arg("-c")
        .arg(format!("{hint} --resume --dry-run --json"))
        .current_dir(&w.fx.path)
        .env_remove("STW_ACTOR")
        .env_remove("STW_AGENT")
        .env("PATH", path)
        .env("GH_TOKEN", "TEST-TOKEN")
        .env("STW_GITHUB_API_URL", &w.api.url)
        .env("STW_TOPIC_PR_WAIT", "0")
        .output()
        .unwrap();
    let result: Value =
        serde_json::from_slice(&follow.stdout).unwrap_or_else(|_| panic!("{hint}: {follow:?}"));
    assert_eq!(result["error"]["code"], "resume-refused", "{result}");
}

#[test]
fn topic_plan_next_quotes_plan_path_with_spaces() {
    let w = world(true);
    let spaced = w.dir.path().join("topic plan.json");
    let mut args = w.plan_args("topic/x");
    let index = args.iter().position(|v| v == "--out").unwrap();
    args[index + 1] = spaced.to_str().unwrap().to_string();
    args.push("--json".into());
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = w.cmd(&refs, None, &[]);
    assert!(out.status.success(), "{out:?}");
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let hint = doc["next"][0]["command"].as_str().unwrap();
    let binary = Path::new(env!("CARGO_BIN_EXE_stw"));
    let path = format!(
        "{}:{}",
        binary.parent().unwrap().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let follow = Command::new("sh")
        .arg("-c")
        .arg(format!("{hint} --dry-run --json"))
        .current_dir(&w.fx.path)
        .env_remove("STW_ACTOR")
        .env_remove("STW_AGENT")
        .env("PATH", path)
        .env("GH_TOKEN", "TEST-TOKEN")
        .env("STW_GITHUB_API_URL", &w.api.url)
        .env("STW_TOPIC_PR_WAIT", "0")
        .output()
        .unwrap();
    assert!(follow.status.success(), "{hint}: {follow:?}");
}

#[test]
fn resume_recovery_treats_leading_dash_plan_names_as_paths() {
    let w = world(true);
    w.plan();
    let binary = Path::new(env!("CARGO_BIN_EXE_stw"));
    let path = format!(
        "{}:{}",
        binary.parent().unwrap().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    for name in ["-plan.json", "--help", "-owner's plan.json"] {
        std::fs::copy(w.out(), w.fx.path.join(name)).unwrap();
        let out = w.cmd(
            &["apply", "--resume", "--dry-run", "--json", "--", name],
            None,
            &[],
        );
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["error"]["code"], "resume-refused", "{doc}");
        let hint = doc["error"]["next"].as_str().unwrap();
        let follow = Command::new("sh")
            .arg("-c")
            .arg(format!("{hint} --resume --dry-run --json"))
            .current_dir(&w.fx.path)
            .env_remove("STW_ACTOR")
            .env_remove("STW_AGENT")
            .env("PATH", &path)
            .env("GH_TOKEN", "TEST-TOKEN")
            .env("STW_GITHUB_API_URL", &w.api.url)
            .env("STW_TOPIC_PR_WAIT", "0")
            .output()
            .unwrap();
        let result: Value =
            serde_json::from_slice(&follow.stdout).unwrap_or_else(|_| panic!("{hint}: {follow:?}"));
        assert_eq!(result["error"]["code"], "resume-refused", "{result}");
    }
}

#[test]
fn a_state_deviation_after_fetch_reports_the_tracking_write() {
    let w = world(true);
    w.plan();
    let tracking = "refs/remotes/origin/main";
    let old = git(&w.fx.path, &["rev-parse", tracking]);
    git(
        &w.fx.path,
        &["commit", "-q", "--allow-empty", "-m", "upstream moved"],
    );
    let new = git(&w.fx.path, &["rev-parse", "HEAD"]);
    git(&w.fx.path, &["push", "-q", "origin", "main"]);
    for json in [true, false] {
        git(&w.fx.path, &["update-ref", tracking, &old]);
        let out = if json {
            w.apply(&["--json"])
        } else {
            w.apply(&[])
        };
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        if json {
            let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(doc["error"]["code"], "state-deviates", "{doc}");
            assert_eq!(doc["writes"], serde_json::json!(["local-ref"]));
        }
        assert_eq!(git(&w.fx.path, &["rev-parse", tracking]), new);
        assert_eq!(w.remote("refs/heads/main"), new);
    }
}

#[test]
fn resume_reports_remote_main_read_failure() {
    let w = world(true);
    w.plan();
    let api = FakeRoutes::start(|_, _| (403, vec![], "{}".to_owned()));
    let out = w.apply_with(
        &["--resume", "--dry-run", "--json"],
        None,
        &[("STW_GITHUB_API_URL", &api.url)],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
}

#[test]
fn idle_fetch_does_not_report_ref_write() {
    let w = world(true);
    w.plan();
    let before = git(&w.fx.path, &["for-each-ref"]);
    let out = w.apply(&["--dry-run", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(before, git(&w.fx.path, &["for-each-ref"]));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["writes"], json!([]), "{doc}");
}

#[test]
fn resume_reports_pr_read_failure() {
    let w = world(true);
    w.plan();
    let head = w.two.clone();
    let api = FakeRoutes::start(move |path, _| {
        if path.contains("git/ref/heads/main") {
            (
                200,
                vec![],
                json!({"ref":"refs/heads/main","object":{"sha":head}}).to_string(),
            )
        } else {
            (403, vec![], "{}".to_owned())
        }
    });
    let out = w.apply_with(
        &["--resume", "--dry-run", "--json"],
        None,
        &[("STW_GITHUB_API_URL", &api.url)],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
}

#[test]
fn idle_plan_reports_only_the_plan_file() {
    let w = world(true);
    w.plan();
    let before = git(&w.fx.path, &["for-each-ref"]);
    let mut args = w.plan_args("topic/x");
    args.push("--json".into());
    let out = w.cmd(
        &args.iter().map(String::as_str).collect::<Vec<_>>(),
        None,
        &[],
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(before, git(&w.fx.path, &["for-each-ref"]));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["writes"], json!(["file"]), "{doc}");
}

#[test]
fn apply_reports_a_deleted_local_branch() {
    let w = world(true);
    w.plan();
    assert_eq!(w.local("refs/heads/topic/x"), w.two);
    let out = w.apply(&["--json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(w.local("refs/heads/topic/x").is_empty());
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        doc["writes"]
            .as_array()
            .unwrap()
            .contains(&json!("local-ref")),
        "{doc}"
    );
}
#[test]
fn a_second_resume_reports_no_new_writes() {
    let w = world(true);
    w.plan();
    assert!(w.apply(&[]).status.success());
    let before = (w.remote_refs(), git(&w.fx.path, &["for-each-ref"]));
    let out = w.apply(&["--resume", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        before,
        (w.remote_refs(), git(&w.fx.path, &["for-each-ref"]))
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["writes"], json!([]), "{doc}");
}
#[test]
fn a_deviation_after_idle_fetch_does_not_claim_a_ref_write() {
    let w = world(true);
    w.plan();
    w.pr.lock().unwrap().checks.clear();
    let before = git(&w.fx.path, &["for-each-ref"]);
    let out = w.apply(&["--json"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(before, git(&w.fx.path, &["for-each-ref"]));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["writes"], json!([]), "{doc}");
    assert!(
        !doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("fetch updated"),
        "{doc}"
    );
}

#[test]
fn a_failed_push_reports_local_refs_written_during_the_attempt() {
    let w = world(true);
    w.plan();
    let before = w.remote("refs/heads/main");
    let bin = w.dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let log = w.dir.path().join("git.log");
    let real_git = super::change::real_git();
    let intercept = format!(
        "case \"$*\" in *push*refs/heads/main*) '{}' update-ref refs/stw/push-fixture '{}'; exit 1;; esac",
        real_git.display(), w.two
    );
    let path = logging_git(&bin, &log, &intercept);
    let out = w.apply_with(&["--json"], Some(&path), &[]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "push-failed", "{doc}");
    assert_eq!(w.local("refs/stw/push-fixture"), w.two);
    assert_eq!(w.remote("refs/heads/main"), before);
    assert_eq!(doc["writes"], json!(["local-ref"]), "{doc}");
}

#[test]
fn resume_with_checked_out_branch_reports_deleted_tracking_ref() {
    let w = world(true);
    w.plan();
    let wt = w.dir.path().join("wt");
    git(
        &w.fx.path,
        &["worktree", "add", "-q", wt.to_str().unwrap(), "topic/x"],
    );
    git(
        &w.fx.path,
        &[
            "push",
            "-q",
            "origin",
            &format!("{}:refs/heads/main", w.two),
        ],
    );
    assert_eq!(w.local("refs/remotes/origin/main"), w.two);
    assert_eq!(w.local("refs/remotes/origin/topic/x"), w.two);
    let out = w.apply(&["--resume", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(w.remote("refs/heads/topic/x").is_empty());
    assert!(w.local("refs/remotes/origin/topic/x").is_empty());
    assert_eq!(w.local("refs/heads/topic/x"), w.two);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        doc["writes"]
            .as_array()
            .unwrap()
            .contains(&json!("local-ref")),
        "{doc}"
    );
    assert!(
        doc["writes"].as_array().unwrap().contains(&json!("remote")),
        "{doc}"
    );
}

#[test]
fn resume_with_only_local_ref_reports_local_delete() {
    let w = world(true);
    w.plan();
    git(
        &w.fx.path,
        &[
            "push",
            "-q",
            "origin",
            &format!("{}:refs/heads/main", w.two),
            ":refs/heads/topic/x",
        ],
    );
    assert_eq!(w.local("refs/remotes/origin/main"), w.two);
    assert!(w.local("refs/remotes/origin/topic/x").is_empty());
    assert_eq!(w.local("refs/heads/topic/x"), w.two);
    let out = w.apply(&["--resume", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(w.local("refs/heads/topic/x").is_empty());
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["writes"], json!(["local-ref"]), "{doc}");
}

#[test]
fn a_read_failure_after_a_successful_push_suggests_resume() {
    let w = world(true);
    w.plan();
    let dir = crate::common::tempdir();
    let bad = w.fx.path.join(".git/refs/heads/invalid-test-ref");
    let after = format!("printf invalid > '{}'", bad.display());
    let path = fake_git_wrapping(dir.path(), "push", "", &after);
    let out = w.apply_with(&["--json"], Some(&path), &[]);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{doc}");
    assert_eq!(doc["error"]["code"], "read-failed", "{doc}");
    assert!(
        doc["writes"].as_array().unwrap().contains(&json!("remote")),
        "{doc}"
    );
    assert!(
        doc["error"]["next"]
            .as_str()
            .unwrap()
            .ends_with(" --resume"),
        "{doc}"
    );
    assert_eq!(w.remote("refs/heads/main"), w.two);
}

#[test]
fn a_read_failure_after_a_failed_push_suggests_retry() {
    let w = world(true);
    w.plan();
    let before = w.remote("refs/heads/main");
    let dir = crate::common::tempdir();
    let bad = w.fx.path.join(".git/refs/heads/invalid-test-ref");
    let body = format!(
        "case \"$*\" in *push*) printf invalid > '{}'; exit 1;; esac",
        bad.display()
    );
    let path = fake_git(dir.path(), &body);
    let out = w.apply_with(&["--json"], Some(&path), &[]);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{doc}");
    assert_eq!(doc["error"]["code"], "read-failed", "{doc}");
    assert!(
        !doc["writes"].as_array().unwrap().contains(&json!("remote")),
        "{doc}"
    );
    assert!(
        !doc["error"]["next"]
            .as_str()
            .unwrap()
            .ends_with(" --resume"),
        "{doc}"
    );
    assert_eq!(w.remote("refs/heads/main"), before);
}
