//! `stw ci`: the tested commits of the default branch with their workflow runs, jobs and Change. The class of a commit
//! is the class of `ci_main` (`status_ci_main`): check runs and statuses, `ready_check::check_class`.
use crate::common::FixtureCommand as _;
use std::process::{Command, Output};

use crate::common::*;
use serde_json::{json, Value};

const TOKEN: &str = "SECRETTOKEN-0123456789";
const OLD: &str = "1111111111111111111111111111111111111111";
const NEW: &str = "2222222222222222222222222222222222222222";
const LOST: &str = "The job was not acquired by Runner of type hosted even after multiple attempts";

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
    /// Further pages of the run list; page 1 is the route.
    pages: Vec<Vec<Value>>,
}

impl Gh {
    fn new() -> Gh {
        Gh {
            routes: Vec::new(),
            pages: Vec::new(),
        }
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
    fn annotations(self, job: u64, message: &str) -> Gh {
        self.set(
            &format!("/check-runs/{job}/annotations"),
            200,
            json!([{"annotation_level": "failure", "message": message}]),
        )
    }
    fn jobs(self, run: u64, jobs: Vec<Value>) -> Gh {
        self.set(
            &format!("/actions/runs/{run}/jobs"),
            200,
            json!({"total_count": jobs.len(), "jobs": jobs}),
        )
    }
    fn run_pages(self, mut pages: Vec<Vec<Value>>) -> Gh {
        let first = pages.remove(0);
        let mut gh = self.runs(first);
        gh.pages = pages;
        gh
    }
    fn start(self) -> FakeRoutes {
        FakeRoutes::start(move |path, query| {
            let page: usize = query
                .split('&')
                .find_map(|p| p.strip_prefix("page="))
                .map_or(1, |n| n.parse().unwrap());
            if path.ends_with("/actions/runs") && page > 1 {
                let runs = self.pages.get(page - 2).cloned().unwrap_or_default();
                let body = json!({"total_count": runs.len(), "workflow_runs": runs});
                return (200, vec![], body.to_string());
            }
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
        .annotations(7, LOST)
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

fn report(o: &Output) -> Value {
    static VALIDATOR: std::sync::LazyLock<jsonschema::Validator> = std::sync::LazyLock::new(|| {
        jsonschema::validator_for(&stw_model::schema::ci(true)).unwrap()
    });
    let mut envelope: Value = serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&o.stderr)));
    if let Err(error) = VALIDATOR.validate(&envelope) {
        panic!("{error}: {envelope}");
    }
    assert_eq!(envelope["schema_version"], 5);
    assert_eq!(envelope["command"], "ci");
    assert_eq!(
        envelope["outcome"],
        if o.status.success() {
            "listed"
        } else {
            "failed"
        }
    );
    let mut data = envelope["data"].take();
    data["error"] = envelope["error"].take();
    data["notices"] = envelope["notices"].take();
    data
}

fn doc_of(fx: &Fx, gh: Gh, extra: &[&str]) -> (Value, i32, Vec<String>) {
    let api = gh.start();
    let root = path_str(&fx.path);
    let mut args = vec!["ci", root.as_str(), "--json"];
    args.extend_from_slice(extra);
    let o = stw(&api.url, Some(TOKEN), &args);
    let v = report(&o);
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
    assert_eq!(v["github"], "test/fixture");
    assert_eq!(v["branch"], "main");
    assert_eq!(v["commits"]["state"], "ok");
    let c = v["commits"]["value"].as_array().unwrap();
    assert_eq!(c.len(), 2, "{v}");
    assert_eq!(
        (c[0]["commit"].as_str(), c[0]["class"]["value"].as_str()),
        (Some(NEW), Some("red"))
    );
    assert_eq!(
        (c[1]["commit"].as_str(), c[1]["class"]["value"].as_str()),
        (Some(OLD), Some("green"))
    );
    assert_eq!(c[0]["source"], "check-runs");
    assert_eq!(c[0]["change"], Value::Null);
}

#[test]
fn the_newest_run_of_each_workflow_counts_and_pull_request_runs_are_left_out() {
    let v = doc(two_commits());
    let w = v["commits"]["value"][0]["workflows"].as_array().unwrap();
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
    let (v, code, _) = doc_of(&status_fixture(), two_commits(), &["--jobs", "all"]);
    assert_eq!(code, 0, "{v}");
    let j = &v["commits"]["value"][0]["workflows"][0]["jobs"];
    assert_eq!(j[0]["name"], "macos");
    assert_eq!(j[0]["no_runner"], true);
    assert_eq!(j[0]["never_started"], true);
    assert_eq!(j[0]["waited_seconds"], 1200);
    assert_eq!(j[0]["started_at"], Value::Null);
    assert_eq!(j[1]["no_runner"], false);
    assert_eq!(j[1]["waited_seconds"], 30);
    assert_eq!(j[1]["started_at"], "2026-11-17T10:00:30Z");
    // a job carried over by a re-run started before it was created again: no wait is known
    let carried = &v["commits"]["value"][1]["workflows"][0]["jobs"][0];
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
    assert_eq!(v["commits"]["value"][0]["class"]["value"], "pending");
    let j = &v["commits"]["value"][0]["workflows"][0]["jobs"][0];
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
    assert_eq!(v["commits"]["value"][0]["change"], "K7M39QW2X4TB0", "{v}");
    assert_eq!(v["commits"]["value"][1]["change"], Value::Null, "{v}");
}

#[test]
fn the_requests_are_bounded_by_the_limit_and_counted() {
    let (v, code, hits) = doc_of(&status_fixture(), two_commits(), &["--limit", "1"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["commits"]["value"].as_array().unwrap().len(), 1);
    // the repository, the run list, check runs, statuses, the jobs of one run, the annotations of the lost job
    assert_eq!(hits.len(), 6, "{hits:?}");
    assert_eq!(v["requests"], 6);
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
    assert_eq!(v["commits"]["state"], "unknown");
    assert_eq!(v["commits"]["reason"], "forbidden");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Actions: Read"),
        "{v}"
    );
}

#[test]
fn a_failed_read_of_one_commit_is_unknown_never_green() {
    let gh = two_commits()
        .set(&format!("/commits/{OLD}/check-runs"), 500, json!({}))
        .set("/actions/runs/20/jobs", 403, json!({}));
    let v = doc(gh);
    let c = &v["commits"]["value"];
    assert_eq!(c[1]["class"]["state"], "unknown");
    assert!(c[1]["reason"].as_str().unwrap().contains("500"), "{v}");
    assert_eq!(c[0]["class"]["value"], "red");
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
        (v["commits"]["state"].clone(), v["commits"]["value"].clone()),
        (json!("ok"), json!([]))
    );

    let fx = status_fixture();
    let api = Gh::new().start();
    let o = stw(&api.url, None, &["ci", &path_str(&fx.path), "--json"]);
    let v = report(&o);
    assert_eq!(o.status.code(), Some(1), "{v}");
    assert_eq!(v["commits"]["state"], "unknown");
    assert!(
        v["error"]["message"].as_str().unwrap().contains("token"),
        "{v}"
    );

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
        (code, v["commits"]["state"].clone(), v["github"].clone()),
        (0, json!("ok"), Value::Null),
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

/// One commit with one run of one workflow, its check runs and its jobs.
fn one(status: &str, conclusion: Option<&str>, checks: Vec<Value>, jobs: Vec<Value>) -> Gh {
    Gh::new()
        .runs(vec![run_of(
            40,
            1,
            NEW,
            "push",
            "2026-11-17T10:00:00Z",
            status,
            conclusion,
        )])
        .commit(NEW, checks)
        .jobs(40, jobs)
}

#[test]
fn a_listed_run_that_runs_or_failed_is_never_green() {
    let ok = || vec![cr(NEW, "completed", Some("success"))];
    for (status, conclusion, class) in [
        ("in_progress", None, "pending"),
        ("queued", None, "pending"),
        ("completed", Some("startup_failure"), "red"),
        ("completed", Some("failure"), "red"),
        ("completed", Some("success"), "green"),
    ] {
        let v = doc(one(status, conclusion, ok(), vec![]));
        assert_eq!(
            v["commits"]["value"][0]["class"]["value"], class,
            "{status} {conclusion:?}"
        );
    }
    // red before pending, whichever side has it
    let v = doc(one(
        "in_progress",
        None,
        vec![cr(NEW, "completed", Some("failure"))],
        vec![],
    ));
    assert_eq!(v["commits"]["value"][0]["class"]["value"], "red");
    // no check run at all: the runs still count
    let v = doc(one("completed", Some("startup_failure"), vec![], vec![]));
    assert_eq!(v["commits"]["value"][0]["class"]["value"], "red");
}

#[test]
fn no_runner_needs_evidence() {
    let quick = json!({"name": "a", "status": "completed", "conclusion": "cancelled", "runner_id": 0, "steps": [],
        "created_at": "2026-11-17T10:00:00Z", "started_at": "2026-11-17T10:00:00Z",
        "completed_at": "2026-11-17T10:00:03Z"});
    let silent = json!({"name": "b", "status": "completed", "conclusion": "cancelled",
        "created_at": "2026-11-17T10:00:00Z", "started_at": "2026-11-17T10:00:00Z",
        "completed_at": "2026-11-17T10:20:00Z"});
    let v = doc(one(
        "completed",
        Some("cancelled"),
        vec![],
        vec![quick, silent],
    ));
    let j = &v["commits"]["value"][0]["workflows"][0]["jobs"];
    assert_eq!(
        (j[0]["never_started"].clone(), j[0]["no_runner"].clone()),
        (json!(true), json!(false)),
        "{v}"
    );
    assert_eq!(j[0]["waited_seconds"], 3);
    assert_eq!(
        (j[1]["never_started"].clone(), j[1]["no_runner"].clone()),
        (Value::Null, Value::Null),
        "{v}"
    );
    assert_eq!(j[1]["waited_seconds"], Value::Null);
}

#[test]
fn a_job_that_waits_for_an_approval_has_no_wait_for_a_runner() {
    let gh = one(
        "waiting",
        None,
        vec![],
        vec![job(
            "a",
            "waiting",
            None,
            0,
            "2020-01-01T00:00:00Z",
            "2020-01-01T00:00:00Z",
        )],
    );
    let v = doc(gh);
    assert_eq!(
        v["commits"]["value"][0]["workflows"][0]["jobs"][0]["waited_seconds"],
        Value::Null,
        "{v}"
    );
}

#[test]
fn only_an_https_url_of_github_is_passed_on() {
    for url in [
        "javascript:alert(1)",
        "http://github.com/test/fixture/actions/runs/1",
        "https://github.com.evil.test/x",
    ] {
        let mut run = run_of(
            1,
            1,
            NEW,
            "push",
            "2026-11-17T10:00:00Z",
            "completed",
            Some("success"),
        );
        run["html_url"] = json!(url);
        let v = doc(Gh::new().runs(vec![run]).commit(NEW, vec![]));
        assert_eq!(
            v["commits"]["value"][0]["workflows"][0]["url"],
            Value::Null,
            "{url}"
        );
    }
}

#[test]
fn job_lists_are_read_only_for_runs_that_are_not_green_unless_all_are_asked_for() {
    let (v, _, hits) = doc_of(&status_fixture(), two_commits(), &[]);
    let green = &v["commits"]["value"][1]["workflows"][0];
    assert_eq!(
        (green["jobs"].clone(), green["jobs_not_read"].clone()),
        (Value::Null, json!(true)),
        "{v}"
    );
    assert_eq!(
        v["commits"]["value"][0]["workflows"][0]["jobs_not_read"],
        false
    );
    assert_eq!(hits.len(), 8, "{hits:?}");
    let (v, _, hits) = doc_of(&status_fixture(), two_commits(), &["--jobs", "all"]);
    assert_eq!(
        v["commits"]["value"][1]["workflows"][0]["jobs"][0]["name"], "linux",
        "{v}"
    );
    assert_eq!(hits.len(), 9, "{hits:?}");
}

#[test]
fn at_most_forty_job_lists_are_read() {
    let runs: Vec<Value> = (1..=41)
        .map(|n| {
            run_of(
                n,
                n,
                NEW,
                "push",
                "2026-11-17T10:00:00Z",
                "completed",
                Some("failure"),
            )
        })
        .collect();
    let mut gh = Gh::new().runs(runs).commit(NEW, vec![]);
    for n in 1..=41 {
        gh = gh.jobs(n, vec![]);
    }
    let (v, _, hits) = doc_of(&status_fixture(), gh, &[]);
    assert_eq!(hits.iter().filter(|h| h.contains("/jobs")).count(), 40);
    let cut = v["commits"]["value"][0]["workflows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["jobs_error"].as_str().is_some_and(|e| e.contains("40")))
        .count();
    assert_eq!(cut, 1, "{v}");
}

/// A full page of runs of one commit.
fn full_page(sha: &str, event: &str) -> Vec<Value> {
    (0..100)
        .map(|n| {
            run_of(
                1000 + n,
                1,
                sha,
                event,
                "2026-11-17T10:00:00Z",
                "completed",
                Some("success"),
            )
        })
        .collect()
}

fn older_push() -> Vec<Value> {
    vec![run_of(
        10,
        1,
        OLD,
        "push",
        "2026-11-17T08:00:00Z",
        "completed",
        Some("success"),
    )]
}

fn both_checked(gh: Gh) -> Gh {
    gh.commit(NEW, vec![]).commit(OLD, vec![])
}

#[test]
fn a_full_page_is_followed_by_the_next() {
    for (event, shas) in [("schedule", vec![NEW, OLD]), ("pull_request", vec![OLD])] {
        let gh = both_checked(Gh::new().run_pages(vec![full_page(NEW, event), older_push()]));
        let v = doc(gh);
        let got: Vec<&str> = v["commits"]["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["commit"].as_str().unwrap())
            .collect();
        assert_eq!(got, shas, "{event}");
        assert_eq!(v["truncated"], Value::Null, "{v}");
    }
    // enough commits are complete: no further page is asked for
    let mut first = full_page(NEW, "push");
    first[99] = older_push().remove(0);
    let gh = both_checked(Gh::new().run_pages(vec![first, vec![]]));
    let (v, code, hits) = doc_of(&status_fixture(), gh, &["--limit", "1"]);
    assert_eq!((code, v["truncated"].clone()), (0, Value::Null), "{v}");
    assert_eq!(
        hits.iter().filter(|h| h.contains("/actions/runs?")).count(),
        1,
        "{hits:?}"
    );
}

#[test]
fn past_the_page_bound_the_list_is_cut_and_never_empty_and_read() {
    let gh = Gh::new().run_pages(vec![full_page(NEW, "schedule"); 7]);
    let (v, code, hits) = doc_of(&status_fixture(), gh, &[]);
    assert_eq!(
        (code, v["commits"]["state"].clone()),
        (1, json!("unknown")),
        "{v}"
    );
    assert!(
        v["error"]["message"].as_str().unwrap().contains("500"),
        "{v}"
    );
    assert_eq!(hits.len(), 6, "{hits:?}");
    // with some complete commits the list is given and says that it is cut
    let mut first = full_page(NEW, "schedule");
    first[0] = run_of(
        9,
        1,
        OLD,
        "push",
        "2026-11-17T11:00:00Z",
        "completed",
        Some("success"),
    );
    let mut pages = vec![first];
    pages.extend(vec![full_page(NEW, "schedule"); 6]);
    let v = doc(both_checked(Gh::new().run_pages(pages)));
    assert_eq!(v["commits"]["value"].as_array().unwrap().len(), 1, "{v}");
    assert!(v["truncated"].as_str().unwrap().contains("500"), "{v}");
}

#[test]
fn the_trailer_of_the_commit_has_to_name_the_change() {
    let ids = ["K7M39QW2X4TB0", "K7M39QW2X4TB1"];
    let named = |id: &str| format!("Stw-Id: {id}");
    let both = format!("{}\n{}", named(ids[0]), named(ids[1]));
    for (trailer, records, expected) in [
        (named("ZZZZZZZZZZZZZ"), 1, None),
        (named(ids[0]), 1, Some(ids[0])),
        (String::new(), 1, Some(ids[0])),
        (named(ids[1]), 2, Some(ids[1])),
        (String::new(), 2, None),
        (both.clone(), 2, None),
        (both, 1, None),
    ] {
        let fx = status_fixture();
        let base = fx.commit(None, &[("b.txt", Some("1\n"))], "base");
        let tip = fx.commit(
            Some(base),
            &[("b.txt", Some("2\n"))],
            &format!("tip\n\n{trailer}\n"),
        );
        let (base, tip) = (base.to_string(), tip.to_string());
        for id in &ids[..records] {
            record(&fx, id, "landed", &base, &tip);
        }
        let gh = Gh::new()
            .runs(vec![run_of(
                2,
                1,
                &tip,
                "push",
                "2026-11-17T10:00:00Z",
                "completed",
                Some("success"),
            )])
            .commit(&tip, vec![]);
        let (v, _, _) = doc_of(&fx, gh, &[]);
        assert_eq!(
            v["commits"]["value"][0]["change"].as_str(),
            expected,
            "{trailer:?} {records}: {v}"
        );
    }
}

#[test]
fn offline_reads_nothing_and_says_unknown() {
    let api = two_commits().start();
    let fx = status_fixture();
    let o = stw(
        &api.url,
        Some(TOKEN),
        &["ci", &path_str(&fx.path), "--offline", "--json"],
    );
    let v = report(&o);
    assert_eq!(
        (o.status.code(), v["commits"]["state"].clone()),
        (Some(0), json!("unknown")),
        "{v}"
    );
    assert!(
        v["notices"][0]["message"]
            .as_str()
            .unwrap()
            .contains("--offline"),
        "{v}"
    );
    assert!(api.hits().is_empty());
}

#[test]
fn an_older_run_that_is_run_again_prevents_green_and_stands_in_the_list() {
    for (older_start, listed) in [("2026-11-17T12:00:00Z", 1), ("2026-11-17T09:00:00Z", 2)] {
        let newer = run_of(
            51,
            1,
            NEW,
            "push",
            "2026-11-17T10:00:00Z",
            "completed",
            Some("success"),
        );
        let mut older = run_of(
            50,
            1,
            NEW,
            "push",
            "2026-11-17T09:00:00Z",
            "in_progress",
            None,
        );
        older["run_started_at"] = json!(older_start);
        let gh = Gh::new()
            .runs(vec![newer, older])
            .commit(NEW, vec![cr(NEW, "completed", Some("success"))])
            .jobs(50, vec![]);
        let v = doc(gh);
        let c = &v["commits"]["value"][0];
        assert_eq!(c["class"]["value"], "pending", "{v}");
        let w = c["workflows"].as_array().unwrap();
        assert_eq!(w.len(), listed, "{v}");
        assert_eq!(w[0]["status"], "in_progress", "{v}");
    }
}

#[test]
fn no_runner_needs_the_word_of_github() {
    let waited = || {
        job(
            "a",
            "completed",
            Some("cancelled"),
            0,
            "2026-11-17T10:00:00Z",
            "2026-11-17T10:00:00Z",
        )
    };
    let gh = || one("completed", Some("cancelled"), vec![], vec![waited()]);
    let of =
        |gh: Gh| doc(gh)["commits"]["value"][0]["workflows"][0]["jobs"][0]["no_runner"].clone();
    // cancelled while it waited for an approval, or by a person
    assert_eq!(
        of(gh().annotations(7, "The operation was canceled.")),
        json!(false)
    );
    assert_eq!(of(gh().annotations(7, LOST)), json!(true));
    // the annotations cannot be read
    assert_eq!(of(gh()), Value::Null);
}

#[test]
fn a_stale_or_unknown_result_of_a_run_is_never_green() {
    for (conclusion, class) in [
        ("stale", "unknown"),
        ("something_new", "unknown"),
        ("neutral", "green"),
        ("skipped", "green"),
    ] {
        let checks = vec![cr(NEW, "completed", Some("success"))];
        let v = doc(one("completed", Some(conclusion), checks, vec![]));
        if class == "unknown" {
            assert_eq!(v["commits"]["value"][0]["class"]["state"], "unknown", "{v}");
            continue;
        }
        assert_eq!(
            v["commits"]["value"][0]["class"]["value"], class,
            "{conclusion}: {v}"
        );
    }
}

#[test]
fn a_list_shorter_than_its_total_count_is_said_to_be_cut() {
    let run = run_of(
        1,
        1,
        NEW,
        "push",
        "2026-11-17T10:00:00Z",
        "completed",
        Some("failure"),
    );
    let gh = Gh::new()
        .set(
            "/actions/runs",
            200,
            json!({"total_count": 500, "workflow_runs": [run]}),
        )
        .set(
            &format!("/commits/{NEW}/check-runs"),
            200,
            json!({"total_count": 500, "check_runs": []}),
        )
        .set(&format!("/commits/{NEW}/statuses"), 200, json!([]))
        .set(
            "/actions/runs/1/jobs",
            200,
            json!({"total_count": 500, "jobs": []}),
        );
    let v = doc(gh);
    assert!(v["truncated"].as_str().unwrap().contains("500"), "{v}");
    assert_eq!(v["commits"]["value"][0]["class"]["state"], "unknown", "{v}");
    assert!(
        v["commits"]["value"][0]["workflows"][0]["jobs_error"]
            .as_str()
            .unwrap()
            .contains("500"),
        "{v}"
    );
}

#[test]
fn at_most_ten_annotation_lists_are_read() {
    let jobs: Vec<Value> = (101..=112)
        .map(|id| {
            let mut lost = job(
                "a",
                "completed",
                Some("cancelled"),
                0,
                "2026-11-17T10:00:00Z",
                "2026-11-17T10:00:00Z",
            );
            lost["id"] = json!(id);
            lost
        })
        .collect();
    let mut gh = one("completed", Some("cancelled"), vec![], jobs);
    for id in 101..=112 {
        gh = gh.annotations(id, LOST);
    }
    let (v, _, hits) = doc_of(&status_fixture(), gh, &[]);
    assert_eq!(
        hits.iter().filter(|h| h.contains("/annotations")).count(),
        10,
        "{hits:?}"
    );
    let got: Vec<Value> = v["commits"]["value"][0]["workflows"][0]["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j["no_runner"].clone())
        .collect();
    let mut expected = vec![json!(true); 10];
    expected.extend([Value::Null, Value::Null]);
    assert_eq!(got, expected, "{v}");
}

#[test]
fn repository_name_follows_the_main_checkout() {
    fn repo(path: &std::path::Path) -> String {
        let o = stw(
            "http://127.0.0.1:1",
            None,
            &["ci", &path_str(path), "--offline", "--json"],
        );
        let envelope: Value = serde_json::from_slice(&o.stdout).unwrap();
        envelope["data"]["repo"].as_str().unwrap().to_owned()
    }
    let fx = status_fixture();
    assert_eq!(repo(&fx.path), ".");
    let sub = fx.path.join("child");
    let outside = tempfile::tempdir().unwrap();
    let linked = outside.path().join("linked");
    let git = |dir: &std::path::Path, args: &[&str]| {
        let output = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&fx.path, &["clone", "--local", ".", "child"]);
    git(&fx.path, &["add", "child"]);
    assert_eq!(repo(&sub), "child");
    let internal = fx.path.join("second-checkout");
    git(&sub, &["worktree", "add", "--detach", &path_str(&internal)]);
    assert_eq!(repo(&internal), "child");
    git(&sub, &["worktree", "add", "--detach", &path_str(&linked)]);
    assert_eq!(repo(&linked), "child");
}

#[test]
fn http_errors_do_not_take_the_class_from_the_commit_id() {
    for digits in ["403", "401"] {
        let sha = format!("1a{digits}{}", "b".repeat(35));
        let gh = Gh::new()
            .runs(vec![run_of(
                1,
                1,
                &sha,
                "push",
                "2026-11-17T10:00:00Z",
                "completed",
                Some("success"),
            )])
            .set(&format!("/commits/{sha}/check-runs"), 500, json!({}));
        let v = doc(gh);
        assert_eq!(v["commits"]["value"][0]["class"]["reason"], "failed", "{v}");
    }
}

#[test]
fn the_rate_limit_of_a_later_commit_does_not_change_an_earlier_error() {
    let v = doc(two_commits()
        .set(&format!("/commits/{NEW}/check-runs"), 500, json!({}))
        .set(&format!("/commits/{OLD}/check-runs"), 429, json!({})));
    let c = &v["commits"]["value"];
    assert_eq!(c[0]["class"]["reason"], "failed", "{v}");
    assert_eq!(c[1]["class"]["reason"], "rate-limited", "{v}");
}

#[test]
fn the_overall_deadline_is_a_time_budget() {
    use stw::{auth::TokenSource, ci, github::Client};
    let client = Client::with_base(TOKEN.into(), TokenSource::Env, "http://127.0.0.1:0".into());
    client.arm_deadline(std::time::Duration::ZERO);
    let doc = ci::document(
        std::path::Path::new("."),
        Some("test/fixture"),
        Ok(&client),
        &ci::Ask {
            limit: 1,
            all_jobs: false,
        },
        0,
    );
    let report = ci::report(&doc, stw_model::Repo(".".into()), None).unwrap();
    let v = serde_json::to_value(report).unwrap();
    assert_eq!(v["data"]["commits"]["reason"], "time-budget", "{v}");
}

#[test]
fn the_repository_response_distinguishes_rate_limits_from_missing_rights() {
    for (body, reason) in [
        (json!({"message":"rate limit exceeded"}), "rate-limited"),
        (json!({"message":"denied"}), "forbidden"),
    ] {
        let (v, code, _) = doc_of(&status_fixture(), Gh::new().set("", 403, body), &[]);
        assert_eq!(code, 1);
        assert_eq!(v["commits"]["reason"], reason, "{v}");
    }
}

fn full_check_page() -> Value {
    json!({"total_count":101, "check_runs":vec![cr(NEW,"completed",Some("success"));100]})
}

fn one_workflow() -> Value {
    let run = run_of(
        1,
        1,
        NEW,
        "push",
        "2026-11-17T10:00:00Z",
        "completed",
        Some("success"),
    );
    json!({"workflow_runs":[run], "total_count":1})
}

#[test]
fn check_run_pages_keep_the_cause_of_a_failed_read() {
    let fx = status_fixture();
    for (bad_page, status, body, expected) in [
        (2, 429, "{}", "rate-limited"),
        (2, 403, "{}", "forbidden"),
        (2, 401, "{}", "unauthorized"),
        (1, 200, "{", "unreadable"),
        (2, 200, "{", "unreadable"),
        (2, 500, "{}", "failed"),
    ] {
        let api = FakeRoutes::start(move |path, query| {
            let body = if path.ends_with("/check-runs") {
                let target = format!("page={bad_page}");
                if query.split('&').any(|p| p == target) {
                    return (status, vec![], body.to_string());
                }
                full_check_page()
            } else if path.ends_with("/actions/runs") {
                one_workflow()
            } else {
                json!({"default_branch":"main"})
            };
            (200, vec![], body.to_string())
        });
        let o = stw(
            &api.url,
            Some(TOKEN),
            &["ci", &path_str(&fx.path), "--json"],
        );
        let data = report(&o);
        let c = &data["commits"]["value"][0];
        assert_eq!(
            c["class"]["reason"], expected,
            "page {bad_page}, {status}: {data}"
        );
    }
}

#[test]
fn a_deadline_after_the_first_check_run_page_keeps_its_class() {
    use std::sync::{Arc, OnceLock};
    use stw::{auth::TokenSource, ci, github::Client};

    let client = Arc::new(OnceLock::<Client>::new());
    let server = client.clone();
    let api = FakeRoutes::start(move |path, _| {
        let body = if path.ends_with("/check-runs") {
            // Expire the deadline after request 1 has reached the endpoint.
            server
                .get()
                .unwrap()
                .arm_deadline(std::time::Duration::ZERO);
            full_check_page()
        } else if path.ends_with("/actions/runs") {
            one_workflow()
        } else {
            json!({"default_branch":"main"})
        };
        (200, vec![], body.to_string())
    });
    let gh =
        client.get_or_init(|| Client::with_base(TOKEN.into(), TokenSource::Env, api.url.clone()));
    let doc = ci::document(
        std::path::Path::new("."),
        Some("test/fixture"),
        Ok(gh),
        &ci::Ask {
            limit: 1,
            all_jobs: false,
        },
        0,
    );
    let envelope = ci::report(&doc, stw_model::Repo(".".into()), None).unwrap();
    let value = serde_json::to_value(envelope).unwrap();
    assert_eq!(
        value["data"]["commits"]["value"][0]["class"]["reason"], "time-budget",
        "{value}"
    );
}
