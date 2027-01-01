//! `stw status --json`: the top-level `notices` array. It is made from the same list as the text block
//! `Notices (N)`: one element per line, same order, same message. Codes: README.md, "Notices".
use crate::common::FixtureCommand as _;
use std::process::{Command, Output};

use crate::common::*;
use crate::synchronization::sync_flags::World;
use serde_json::Value;

const TOKEN: &str = "SECRETTOKEN-0123456789";

fn stw(token: bool, api: Option<&str>, args: &[&str]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_stw"));
    c.fixture_env_clear()
        .env("HOME", "/nonexistent")
        .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service");
    if token {
        c.env("GH_TOKEN", TOKEN);
    }
    if let Some(a) = api {
        c.env("STW_GITHUB_API_URL", a);
    }
    c.args(args).output().unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn json_of(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{e}: {}", out(o)))
}

/// The lines of the text block `Notices (N)` and N.
fn text_notices(t: &str) -> (usize, Vec<String>) {
    let b = t
        .split("\n\n")
        .find(|b| b.starts_with("Notices ("))
        .unwrap_or_else(|| panic!("no Notices block: {t}"));
    let mut lines = b.lines();
    let head = lines.next().unwrap();
    let n: usize = head
        .trim_start_matches("Notices (")
        .trim_end_matches(')')
        .parse()
        .unwrap();
    let rest: Vec<String> = lines
        .map(|l| l.trim_start().to_string())
        .filter(|l| l != "none")
        .collect();
    (n, rest)
}

/// Text and JSON of the same run (`args` without `--json`), checked against each other: the count, the order and
/// the messages are the same. Returns the `notices` array.
fn both(token: bool, api: Option<&str>, args: &[&str]) -> Vec<Value> {
    let t = out(&stw(token, api, args));
    let mut j = args.to_vec();
    j.push("--json");
    let o = stw(token, api, &j);
    let v = json_of(&o);
    let arr = v["notices"]
        .as_array()
        .unwrap_or_else(|| panic!("notices is not an array: {v}"))
        .clone();
    let (n, lines) = text_notices(&t);
    assert_eq!(n, arr.len(), "count: {t}\n{v}");
    let msgs: Vec<&str> = arr.iter().map(|x| x["message"].as_str().unwrap()).collect();
    assert_eq!(lines, msgs, "text lines and JSON messages differ");
    let raw = out(&o);
    assert!(
        !raw.chars().any(|c| c.is_control() && c != '\n'),
        "raw control character in {raw:?}"
    );
    for x in &arr {
        let mut k: Vec<&str> = x.as_object().unwrap().keys().map(String::as_str).collect();
        k.sort();
        assert_eq!(
            k,
            ["changes", "code", "count", "message", "repos", "source"],
            "{x}"
        );
        assert!(x["code"].is_string() && x["source"].is_string());
        assert!(x["repos"].is_array() && x["count"].is_u64() && x["count"].as_u64() >= Some(1));
    }
    arr
}

fn codes(a: &[Value]) -> Vec<&str> {
    a.iter().map(|x| x["code"].as_str().unwrap()).collect()
}

#[test]
fn a_run_without_notices_has_an_empty_array_and_none_in_the_text() {
    let fx = status_fixture();
    let r = path_str(&fx.path);
    let api = FakeRoutes::start(|path, _| match ci_docs(path) {
        Some(b) => (200, vec![], b),
        None => (200, vec![], "[]".into()),
    });
    let a = both(true, Some(&api.url), &["status", "--root", &r]);
    assert!(a.is_empty(), "{a:?}");
    let o = stw(true, Some(&api.url), &["status", "--root", &r, "--json"]);
    assert_eq!(json_of(&o)["notices"], serde_json::json!([]));
    assert_eq!(json_of(&o)["schema_version"], 5);
    assert!(out(&stw(true, Some(&api.url), &["status", "--root", &r]))
        .contains("Notices (0)\n  none\n"));
}

#[test]
fn offline_and_no_token_have_the_go_codes_and_the_github_note_as_message() {
    let fx = status_fixture();
    let r = path_str(&fx.path);
    let a = both(false, None, &["status", "--root", &r, "--offline"]);
    assert_eq!(codes(&a), ["offline"]);
    assert_eq!(a[0]["source"], "github");
    assert_eq!(a[0]["repos"], serde_json::json!([]));
    assert_eq!(a[0]["count"], 1);
    let v = json_of(&stw(
        false,
        None,
        &["status", "--root", &r, "--offline", "--json"],
    ));
    assert_eq!(a[0]["message"], v["data"]["github"]["note"]);
    let a = both(false, None, &["status", "--root", &r]);
    assert_eq!(codes(&a), ["no-token"]);
    assert!(a[0]["message"]
        .as_str()
        .unwrap()
        .starts_with("GitHub not read: no GitHub token found"));
    let v = json_of(&stw(false, None, &["status", "--root", &r, "--json"]));
    assert_eq!(a[0]["message"], v["data"]["github"]["note"]);
}

#[test]
fn a_failed_pull_request_or_issue_read_is_one_notice_per_source_and_the_old_fields_stay() {
    let fx = status_fixture();
    let r = path_str(&fx.path);
    for status in [401u16, 403, 429, 500] {
        let api = match status {
            401 => FakeApi::start(401, "{}"),
            403 => FakeApi::start(403, "{}"),
            429 => FakeApi::start(429, "{}"),
            _ => FakeApi::start(500, "{}"),
        };
        let a = both(true, Some(&api.url), &["status", "--root", &r]);
        // the CI of the default branch is read after the issues and fails the same way
        assert_eq!(
            codes(&a),
            ["prs-not-read", "issues-not-read", "ci-not-read"],
            "{status}"
        );
        assert_eq!(a[0]["source"], "pulls");
        assert_eq!(a[1]["source"], "issues");
        let v = json_of(&stw(
            true,
            Some(&api.url),
            &["status", "--root", &r, "--json"],
        ));
        let name = v["data"]["repos"][0]["name"].as_str().unwrap();
        for x in &a {
            assert_eq!(
                x["repos"],
                serde_json::json!([v["data"]["repos"][0]["repo"]])
            );
            assert!(
                x["message"].as_str().unwrap().contains(&status.to_string()),
                "{x}"
            );
        }
        assert!(a[0]["message"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{name}: pull requests not read (")));
        for source in [
            &v["data"]["repos"][0]["pull_requests"],
            &v["data"]["repos"][0]["counts"]["issues"],
        ] {
            assert_eq!(source["state"], "unknown");
            assert!(source["reason"].is_string());
        }
        assert!(v["data"]["github"]["note"].is_null());
    }
}

fn assert_deadline_notices(text: &str, notices: &[Value]) {
    let (count, lines) = text_notices(text);
    assert_eq!(count, notices.len());
    assert_eq!(lines.len(), count);
    let names_limit = |message: &str| {
        message.contains("deadline: the --timeout of 1s") || message.contains("timeout: global")
    };
    assert!(lines.iter().all(|line| names_limit(line)), "{lines:?}");
    assert!(
        notices
            .iter()
            .all(|notice| notice["message"].as_str().is_some_and(names_limit)),
        "{notices:?}"
    );
    assert_eq!(
        codes(notices),
        ["prs-not-read", "issues-not-read", "ci-not-read"]
    );
}

#[test]
fn deadline_comparison_rejects_missing_time_limits() {
    let good = "Notices (3)\n  deadline: the --timeout of 1s passed: prs\n  timeout: global: issues\n  deadline: the --timeout of 1s passed: ci";
    let notices = vec![
        serde_json::json!({"code":"prs-not-read","message":"deadline: the --timeout of 1s passed: prs"}),
        serde_json::json!({"code":"issues-not-read","message":"timeout: global: issues"}),
        serde_json::json!({"code":"ci-not-read","message":"deadline: the --timeout of 1s passed: ci"}),
    ];
    assert_deadline_notices(good, &notices);
    let missing_text = good.replace("timeout: global: issues", "deadline: issues");
    assert!(std::panic::catch_unwind(|| assert_deadline_notices(&missing_text, &notices)).is_err());
    let mut missing_json = notices.clone();
    missing_json[1]["message"] = serde_json::json!("deadline: issues");
    assert!(std::panic::catch_unwind(|| assert_deadline_notices(good, &missing_json)).is_err());
}

#[test]
fn deadline_comparison_allows_independent_timeout_details() {
    let text = "Notices (3)\n  deadline: the --timeout of 1s passed: prs\n  timeout: global: issues\n  deadline: the --timeout of 1s passed: ci";
    let notices = vec![
        serde_json::json!({"code":"prs-not-read","message":"timeout: global: prs"}),
        serde_json::json!({"code":"issues-not-read","message":"deadline: the --timeout of 1s passed: issues"}),
        serde_json::json!({"code":"ci-not-read","message":"deadline: the --timeout of 1s passed: ci"}),
    ];
    assert_deadline_notices(text, &notices);
}

#[test]
fn the_deadline_is_a_notice_of_the_read_it_cut() {
    let fx = status_fixture();
    let r = path_str(&fx.path);
    let api = FakeRoutes::start(|_, _| {
        std::thread::sleep(std::time::Duration::from_secs(3));
        (200, vec![], "[]".into())
    });
    let args = ["status", "--root", &r, "--timeout", "1s"];
    let text = out(&stw(true, Some(&api.url), &args));
    let json = json_of(&stw(
        true,
        Some(&api.url),
        &[&args[..], &["--json"]].concat(),
    ));
    let notices = json["notices"].as_array().unwrap();
    assert_deadline_notices(&text, notices);
}

/// ESC, CR, LF and U+202E in the error text of a failed fetch (the URL of the remote carries them).
#[test]
fn a_failed_fetch_is_a_notice_and_hostile_characters_stay_escaped() {
    let w = World::new();
    let seed = w.p("seed");
    std::fs::create_dir(&seed).unwrap();
    w.git(&seed, &["init", "-q"]);
    w.commit(&seed, "a.txt", "a\n");
    w.git(&w.base, &["clone", "-q", "seed", "ws"]);
    let ws = w.p("ws");
    for url in [
        "ext::sh -c \u{1b}[31mx\rLINE\nTWO\u{202e}evil",
        "/nonexistent/stw/gone",
    ] {
        w.git(&ws, &["remote", "set-url", "origin", url]);
        let run = |json: bool| {
            let mut c = Command::new(env!("CARGO_BIN_EXE_stw"));
            c.fixture_env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("HOME", &w.home)
                .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
                .current_dir(&w.base)
                .args(["status", "--offline", "--fetch", "--root"])
                .arg(&ws);
            if json {
                c.arg("--json");
            }
            c.output().unwrap()
        };
        let (t, j) = (run(false), run(true));
        assert_eq!(j.status.code(), Some(0));
        let v = json_of(&j);
        let a = v["notices"].as_array().unwrap();
        assert_eq!(codes(a), ["offline", "fetch-failed"], "{url}");
        let f = &a[1];
        assert_eq!(f["source"], "fetch");
        assert_eq!(f["repos"], serde_json::json!(["."]));
        let m = f["message"].as_str().unwrap();
        assert!(m.starts_with("ws: fetch failed ("), "{m}");
        assert!(v["data"]["repos"][0]["fetch"]["error"].is_string());
        // the notices carry no bidi override (older fields such as `fetch_error` are unchanged)
        let raw = serde_json::to_string(a).unwrap();
        assert!(
            !raw.chars().any(|c| c.is_control() || c == '\u{202e}'),
            "{raw:?}"
        );
        let all = out(&j);
        assert!(!all.chars().any(|c| c.is_control() && c != '\n'), "{all:?}");
        if url.starts_with("ext::") {
            for esc in ["\\u{1b}", "\\u{202e}", "\\r", "\\n"] {
                assert!(m.contains(esc), "{esc} missing in {m:?}");
            }
            assert!(
                !m.chars().any(|c| c.is_control() || c == '\u{202e}'),
                "{m:?}"
            );
        }
        let (n, lines) = text_notices(&out(&t));
        assert_eq!((n, lines[1].as_str()), (2, m));
    }
}

#[test]
fn an_unreadable_repository_has_no_notice_and_exit_1() {
    let fx = status_fixture();
    fx.write(
        ".gitmodules",
        "[submodule \"broken\"]\n\tpath = broken\n\turl = x\n\tignore = all\n",
    );
    fx.write("broken/.git", "gitdir: /nonexistent/stw/gitdir\n");
    let r = path_str(&fx.path);
    let o = stw(
        false,
        None,
        &["status", "--root", &r, "--offline", "--json"],
    );
    assert_eq!(o.status.code(), Some(1));
    let v = json_of(&o);
    assert_eq!(codes(v["notices"].as_array().unwrap()), ["offline"]);
}

#[test]
fn the_order_is_note_then_per_repository_then_rate_limit_then_paths() {
    // fetch (per repository) comes before pull requests, pull requests before issues
    let fx = status_fixture();
    let r = path_str(&fx.path);
    let api = FakeApi::start(500, "{}");
    let a = both(true, Some(&api.url), &["status", "--root", &r]);
    assert_eq!(
        codes(&a),
        ["prs-not-read", "issues-not-read", "ci-not-read"]
    );
    // two runs give the same list
    let b = both(true, Some(&api.url), &["status", "--root", &r]);
    assert_eq!(a, b);
}

#[test]
fn reading_the_notices_changes_nothing_in_the_workspace() {
    let fx = status_fixture();
    let r = path_str(&fx.path);
    let before = std::fs::read(fx.path.join(".git/HEAD")).unwrap();
    let idx = std::fs::metadata(fx.path.join(".git/index"))
        .ok()
        .map(|m| m.modified().unwrap());
    let api = FakeApi::start(500, "{}");
    both(true, Some(&api.url), &["status", "--root", &r]);
    assert_eq!(before, std::fs::read(fx.path.join(".git/HEAD")).unwrap());
    assert_eq!(
        idx,
        std::fs::metadata(fx.path.join(".git/index"))
            .ok()
            .map(|m| m.modified().unwrap())
    );
}

/// Several repositories, a hostile name of the root directory (ESC, U+202E) and a failed fetch in each: the notices
/// come in the order of `repos`, and the name is escaped in `message` and `repos` (the text is the same list).
#[test]
fn notices_of_several_repositories_keep_the_list_order_and_escape_the_name() {
    let w = World::new();
    let seed = w.p("seed");
    std::fs::create_dir(&seed).unwrap();
    w.git(&seed, &["init", "-q"]);
    w.commit(&seed, "a.txt", "a\n");
    let root_name = "h\u{1b}[31m\u{202e}x";
    let ws = w.p(root_name);
    w.git(&w.base, &["clone", "-q", "seed", root_name]);
    std::fs::create_dir(ws.join("sub")).unwrap();
    for d in ["sub/x", "sub/y"] {
        w.git(
            &w.base,
            &["clone", "-q", "seed", &format!("{root_name}/{d}")],
        );
    }
    std::fs::write(
        ws.join(".gitmodules"),
        "[submodule \"x\"]\n\tpath = sub/x\n\turl = ../seed\n[submodule \"y\"]\n\tpath = sub/y\n\turl = ../seed\n",
    )
    .unwrap();
    w.git(&ws, &["add", "sub/x", "sub/y"]);
    for d in [".", "sub/x", "sub/y"] {
        w.git(
            &ws.join(d),
            &["remote", "set-url", "origin", "/nonexistent/stw/gone"],
        );
    }
    let run = |json: bool| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_stw"));
        c.fixture_env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &w.home)
            .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
            .current_dir(&w.base)
            .args(["status", "--offline", "--fetch", "--root"])
            .arg(&ws);
        if json {
            c.arg("--json");
        }
        c.output().unwrap()
    };
    let (t, j) = (run(false), run(true));
    let v = json_of(&j);
    let a = v["notices"].as_array().unwrap();
    assert_eq!(
        codes(a),
        ["offline", "fetch-failed", "fetch-failed", "fetch-failed"],
        "{v}"
    );
    let names: Vec<&str> = v["data"]["repos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 3, "{v}");
    let esc_root = "h\\u{1b}[31m\\u{202e}x";
    let expect = [esc_root, "sub/x", "sub/y"];
    for (i, (n, want)) in a[1..].iter().zip(expect).enumerate() {
        assert_eq!(
            n["repos"],
            serde_json::json!([v["data"]["repos"][i]["repo"]]),
            "{n}"
        );
        assert!(
            n["message"]
                .as_str()
                .unwrap()
                .starts_with(&format!("{want}: fetch failed (")),
            "{n}"
        );
    }
    assert!(names[1..] == expect[1..], "{names:?}");
    let (n, lines) = text_notices(&out(&t));
    assert_eq!(n, 4);
    let msgs: Vec<&str> = a.iter().map(|x| x["message"].as_str().unwrap()).collect();
    assert_eq!(lines, msgs);
    let all = out(&t);
    assert!(
        !all.contains('\u{1b}') && !all.contains('\u{202e}'),
        "{all:?}"
    );
}
