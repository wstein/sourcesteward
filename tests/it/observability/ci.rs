//! `stw ci`: the tested commits of the default branch with their workflow runs, jobs and Change. The class of a commit
//! is the class of `ci_main` (`status_ci_main`): check runs and statuses, `ready_check::check_class`.
use crate::common::FixtureCommand as _;
use std::process::{Command, Output};

use crate::common::*;
use serde_json::{json, Value};

const TOKEN: &str = "SECRETTOKEN-0123456789";
const OLD: &str = "1111111111111111111111111111111111111111";
const NEW: &str = "2222222222222222222222222222222222222222";

fn run_of(
    id: u64,
    wf: u64,
    sha: &str,
    event: &str,
    created: &str,
    status: &str,
    conclusion: Option<&str>,
) -> Value {
    json!({"id": id, "workflow_id": wf, "name": format!("wf{wf}"), "event": event, "status": status,
        "conclusion": conclusion, "head_sha": sha, "created_at": created, "run_attempt": 2,
        "run_started_at": created, "updated_at": "2026-11-17T11:00:00Z",
        "html_url": format!("https://github.com/test/fixture/actions/runs/{id}")})
}

fn job(
    name: &str,
    status: &str,
    conclusion: Option<&str>,
    runner: u64,
    created: &str,
    started: &str,
) -> Value {
    json!({"id": 7, "name": name, "status": status, "conclusion": conclusion, "runner_id": runner,
        "created_at": created, "started_at": started,
        "completed_at": if status == "completed" { json!("2026-11-17T10:20:00Z") } else { Value::Null },
        "steps": if runner == 0 { json!([]) } else { json!([{"name": "s"}]) }})
}

fn cr(sha: &str, status: &str, conclusion: Option<&str>) -> Value {
    json!({"id": 1, "name": "c", "status": status, "conclusion": conclusion, "head_sha": sha})
}

/// Answers by path; a path that is not named is 404.
#[derive(Clone)]
struct Gh {
    routes: Vec<(String, u16, Value)>,
}

impl Gh {
    fn new() -> Gh {
        Gh { routes: Vec::new() }
            .set("", 200, json!({"default_branch": "main"}))
            .set(
                "/actions/runs",
                200,
                json!({"total_count": 0, "workflow_runs": []}),
            )
    }
    fn set(mut self, tail: &str, status: u16, body: Value) -> Gh {
        let path = format!("/repos/test/fixture{tail}");
        self.routes.retain(|r| r.0 != path);
        self.routes.push((path, status, body));
        self
    }
    fn runs(self, runs: Vec<Value>) -> Gh {
        self.set(
            "/actions/runs",
            200,
            json!({"total_count": runs.len(), "workflow_runs": runs}),
        )
    }
    fn commit(self, sha: &str, runs: Vec<Value>) -> Gh {
        self.set(
            &format!("/commits/{sha}/check-runs"),
            200,
            json!({"total_count": runs.len(), "check_runs": runs}),
        )
        .set(&format!("/commits/{sha}/statuses"), 200, json!([]))
    }
    fn jobs(self, run: u64, jobs: Vec<Value>) -> Gh {
        self.set(
            &format!("/actions/runs/{run}/jobs"),
            200,
            json!({"total_count": jobs.len(), "jobs": jobs}),
        )
    }
    fn start(self) -> FakeRoutes {
        FakeRoutes::start(move |path, _| {
            let (status, body) = self
                .routes
                .iter()
                .find(|r| r.0 == path)
                .map_or((404, json!({})), |r| (r.1, r.2.clone()));
            (status, vec![], body.to_string())
        })
    }
}

/// Two tested commits: the newer one failed (a macOS job without a runner and a real failure), the older one passed.
fn two_commits() -> Gh {
    Gh::new()
        .runs(vec![
            run_of(
                20,
                1,
                NEW,
                "push",
                "2026-11-17T10:00:00Z",
                "completed",
                Some("failure"),
            ),
            run_of(
                19,
                1,
                NEW,
                "push",
                "2026-11-17T09:59:00Z",
                "completed",
                Some("success"),
            ),
            run_of(
                21,
                2,
                NEW,
                "pull_request",
                "2026-11-17T10:30:00Z",
                "completed",
                Some("success"),
            ),
            run_of(
                10,
                1,
                OLD,
                "push",
                "2026-11-17T08:00:00Z",
                "completed",
                Some("success"),
            ),
        ])
        .commit(
            NEW,
            vec![
                cr(NEW, "completed", Some("cancelled")),
                cr(NEW, "completed", Some("failure")),
            ],
        )
        .commit(OLD, vec![cr(OLD, "completed", Some("success"))])
        .jobs(
            20,
            vec![
                job(
                    "macos",
                    "completed",
                    Some("cancelled"),
                    0,
                    "2026-11-17T10:00:00Z",
                    "2026-11-17T10:00:00Z",
                ),
                job(
                    "linux",
                    "completed",
                    Some("failure"),
                    5,
                    "2026-11-17T10:00:00Z",
                    "2026-11-17T10:00:30Z",
                ),
            ],
        )
        .jobs(
            10,
            vec![job(
                "linux",
                "completed",
                Some("success"),
                5,
                "2026-11-17T09:00:00Z",
                "2026-11-17T08:00:05Z",
            )],
        )
}

fn stw(api: &str, token: Option<&str>, args: &[&str]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_stw"));
    c.fixture_env_clear()
        .env("HOME", "/nonexistent")
        .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
        .env("STW_GITHUB_API_URL", api);
    if let Some(t) = token {
        c.env("GH_TOKEN", t);
    }
    let o = c.args(args).output().unwrap();
    for text in [&o.stdout, &o.stderr] {
        assert!(!String::from_utf8_lossy(text).contains("SECRETTOKEN"));
    }
    o
}

fn doc_of(fx: &Fx, gh: Gh, extra: &[&str]) -> (Value, i32, Vec<String>) {
    let api = gh.start();
    let root = path_str(&fx.path);
    let mut args = vec!["ci", root.as_str(), "--json"];
    args.extend_from_slice(extra);
    let o = stw(&api.url, Some(TOKEN), &args);
    let v = serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&o.stderr)));
    (v, o.status.code().unwrap(), api.hits())
}

fn doc(gh: Gh) -> Value {
    let (v, code, _) = doc_of(&status_fixture(), gh, &[]);
    assert_eq!(code, 0, "{v}");
    v
}

#[test]
fn tested_commits_come_newest_first_with_the_class_of_ci_main() {
    let v = doc(two_commits());
    assert_eq!(v["command"], "ci");
    assert_eq!(v["repository"], "test/fixture");
    assert_eq!(v["branch"], "main");
    assert_eq!(v["read"], true);
    let c = v["commits"].as_array().unwrap();
    assert_eq!(c.len(), 2, "{v}");
    assert_eq!(
        (c[0]["sha"].as_str(), c[0]["class"].as_str()),
        (Some(NEW), Some("red"))
    );
    assert_eq!(
        (c[1]["sha"].as_str(), c[1]["class"].as_str()),
        (Some(OLD), Some("green"))
    );
    assert_eq!(c[0]["source"], "check-runs");
    assert_eq!(c[0]["change"], Value::Null);
}

#[test]
fn the_newest_run_of_each_workflow_counts_and_pull_request_runs_are_left_out() {
    let v = doc(two_commits());
    let w = v["commits"][0]["workflows"].as_array().unwrap();
    assert_eq!(w.len(), 1, "{v}");
    assert_eq!(w[0]["name"], "wf1");
    assert_eq!(w[0]["event"], "push");
    assert_eq!(w[0]["conclusion"], "failure");
    assert_eq!(w[0]["attempt"], 2);
    assert_eq!(
        w[0]["url"],
        "https://github.com/test/fixture/actions/runs/20"
    );
    assert_eq!(w[0]["created_at"], "2026-11-17T10:00:00Z");
    assert_eq!(w[0]["updated_at"], "2026-11-17T11:00:00Z");
}

#[test]
fn a_cancelled_job_without_a_runner_is_told_apart_from_a_failure() {
    let v = doc(two_commits());
    let j = &v["commits"][0]["workflows"][0]["jobs"];
    assert_eq!(j[0]["name"], "macos");
    assert_eq!(j[0]["no_runner"], true);
    assert_eq!(j[0]["waited_seconds"], 1200);
    assert_eq!(j[0]["started_at"], Value::Null);
    assert_eq!(j[1]["no_runner"], false);
    assert_eq!(j[1]["waited_seconds"], 30);
    assert_eq!(j[1]["started_at"], "2026-11-17T10:00:30Z");
    // a job carried over by a re-run started before it was created again: no wait is known
    let carried = &v["commits"][1]["workflows"][0]["jobs"][0];
    assert_eq!(carried["waited_seconds"], Value::Null);
}

#[test]
fn a_queued_job_waits_until_now_and_the_commit_is_pending() {
    let gh = Gh::new()
        .runs(vec![run_of(
            30,
            1,
            NEW,
            "push",
            "2020-01-01T00:00:00Z",
            "queued",
            None,
        )])
        .commit(NEW, vec![cr(NEW, "queued", None)])
        .jobs(
            30,
            vec![job(
                "macos",
                "queued",
                None,
                0,
                "2020-01-01T00:00:00Z",
                "2020-01-01T00:00:00Z",
            )],
        );
    let v = doc(gh);
    assert_eq!(v["commits"][0]["class"], "pending");
    let j = &v["commits"][0]["workflows"][0]["jobs"][0];
    assert_eq!(j["no_runner"], false);
    assert_eq!(j["started_at"], Value::Null);
    assert!(j["waited_seconds"].as_i64().unwrap() > 86_400, "{v}");
}

/// A record as `stw change` keeps it, with `base` and `head`.
fn record(fx: &Fx, id: &str, status: &str, base: &str, head: &str) {
    let meta = json!({"schema": 1, "id": id, "facts": [
        {"k": "name", "at": 1, "v": "c"}, {"k": "status", "at": 1, "v": status},
        {"k": "base", "at": 1, "v": base, "why": "start", "rev": "HEAD"}]});
    let blob = fx
        .repo()
        .write_blob(meta.to_string().as_bytes())
        .unwrap()
        .detach();
    let head = gix::ObjectId::from_hex(head.as_bytes()).unwrap();
    fx.set_ref(&format!("refs/stw/changes/{id}/head"), head);
    fx.set_ref(&format!("refs/stw/changes/{id}/meta"), blob);
}

#[test]
fn a_commit_names_the_change_whose_last_commit_it_is() {
    let fx = status_fixture();
    let base = fx.commit(None, &[("b.txt", Some("1\n"))], "base");
    let tip = fx.commit(Some(base), &[("b.txt", Some("2\n"))], "tip");
    let (base, tip) = (base.to_string(), tip.to_string());
    record(&fx, "K7M39QW2X4TB0", "landed", &base, &tip);
    record(&fx, "K7M39QW2X4TB1", "abandoned", &base, &tip);
    // an open change without a commit of its own stands on `base`: `base` is not its last commit
    record(&fx, "K7M39QW2X4TB2", "open", &base, &base);
    let gh = Gh::new()
        .runs(vec![
            run_of(
                2,
                1,
                &tip,
                "push",
                "2026-11-17T10:00:00Z",
                "completed",
                Some("success"),
            ),
            run_of(
                1,
                1,
                &base,
                "push",
                "2026-11-17T09:00:00Z",
                "completed",
                Some("success"),
            ),
        ])
        .commit(&tip, vec![cr(&tip, "completed", Some("success"))])
        .commit(&base, vec![cr(&base, "completed", Some("success"))])
        .jobs(1, vec![])
        .jobs(2, vec![]);
    let (v, code, _) = doc_of(&fx, gh, &[]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["commits"][0]["change"], "K7M39QW2X4TB0", "{v}");
    assert_eq!(v["commits"][1]["change"], Value::Null, "{v}");
}

#[test]
fn the_requests_are_bounded_by_the_limit_and_counted() {
    let (v, code, hits) = doc_of(&status_fixture(), two_commits(), &["--limit", "1"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["commits"].as_array().unwrap().len(), 1);
    // the repository, the run list, check runs, statuses, the jobs of one run
    assert_eq!(hits.len(), 5, "{hits:?}");
    assert_eq!(v["requests"], 5);
    assert!(hits.iter().all(|h| h.starts_with("GET ")));
    for bad in ["0", "21"] {
        let o = stw("http://127.0.0.1:1", Some(TOKEN), &["ci", "--limit", bad]);
        assert_eq!(o.status.code(), Some(2), "{bad}");
    }
}

#[test]
fn a_refused_run_list_is_not_read_with_the_right_and_exit_1() {
    let gh = Gh::new().set("/actions/runs", 403, json!({"message": "no"}));
    let (v, code, _) = doc_of(&status_fixture(), gh, &[]);
    assert_eq!(code, 1, "{v}");
    assert_eq!(v["read"], false);
    assert_eq!(v["commits"], json!([]));
    assert!(
        v["error"].as_str().unwrap().contains("Actions: Read"),
        "{v}"
    );
}

#[test]
fn a_failed_read_of_one_commit_is_unknown_never_green() {
    let gh = two_commits()
        .set(&format!("/commits/{OLD}/check-runs"), 500, json!({}))
        .set("/actions/runs/20/jobs", 403, json!({}));
    let v = doc(gh);
    let c = &v["commits"];
    assert_eq!(c[1]["class"], "unknown");
    assert!(c[1]["reason"].as_str().unwrap().contains("500"), "{v}");
    assert_eq!(c[0]["class"], "red");
    assert_eq!(c[0]["workflows"][0]["jobs"], Value::Null);
    assert!(
        c[0]["workflows"][0]["jobs_error"]
            .as_str()
            .unwrap()
            .contains("403"),
        "{v}"
    );
}

#[test]
fn no_run_no_token_and_no_github_origin() {
    let v = doc(Gh::new());
    assert_eq!(
        (v["read"].clone(), v["commits"].clone()),
        (json!(true), json!([]))
    );

    let fx = status_fixture();
    let api = Gh::new().start();
    let o = stw(&api.url, None, &["ci", &path_str(&fx.path), "--json"]);
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(o.status.code(), Some(1), "{v}");
    assert_eq!(v["read"], false);
    assert!(v["error"].as_str().unwrap().contains("token"), "{v}");

    let bare = Fx::new();
    let c0 = bare.commit(None, &[("a.txt", Some("a\n"))], "c0");
    bare.branch("main", c0);
    bare.set_head("main");
    bare.checkout_head();
    let config = bare.path.join(".git/config");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(
        &config,
        text.replace("https://github.com/test/fixture", "../elsewhere"),
    )
    .unwrap();
    let (v, code, hits) = doc_of(&bare, Gh::new(), &[]);
    assert_eq!(
        (code, v["read"].clone(), v["repository"].clone()),
        (0, json!(true), Value::Null),
        "{v}"
    );
    assert!(hits.is_empty(), "{hits:?}");
}

#[test]
fn the_text_names_commit_class_workflow_and_job() {
    let api = two_commits().start();
    let fx = status_fixture();
    let o = stw(&api.url, Some(TOKEN), &["ci", &path_str(&fx.path)]);
    let text = String::from_utf8(o.stdout).unwrap();
    assert!(text.contains("2222222222  red"), "{text}");
    assert!(text.contains("wf1 (push), attempt 2: failure"), "{text}");
    assert!(
        text.contains("macos: cancelled, no runner, waited 20m"),
        "{text}"
    );
    assert!(text.contains("linux: failure, waited 30s"), "{text}");
}
