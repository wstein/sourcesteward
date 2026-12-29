//! `stw status --review`: the review state of the open pull requests from their comments (Go: `--review` of
//! `internal/cli/status.go`, `internal/pulls/review.go`, `internal/cli/status_review_test.go`; the states come from the
//! M3 parser, `src/review.rs`). Cases follow `internal/reviewstate/state_test.go`: CLEAR at the head, FINDINGS, a
//! CLEAR of another head, a valid and an invalid carry-over, no review comment, a foreign author, later comments
//! that win. Deviations from Go are listed in README.md, "Review state in `stw status --review`".
use crate::common::FixtureCommand as _;
use std::collections::BTreeMap;
use std::process::{Command, Output};
use std::sync::Arc;

use crate::common::*;
use serde_json::{json, Value};

const TOKEN: &str = "SECRETTOKEN-0123456789";
/// Head of every pull request, and another head for stale reviews.
const HEAD: &str = "1111111111111111111111111111111111111111";
const OLD: &str = "2222222222222222222222222222222222222222";
const PATCH: &str = "3333333333333333333333333333333333333333";
const OTHER_PATCH: &str = "4444444444444444444444444444444444444444";

fn stw(api: Option<&str>, args: &[&str]) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_stw"));
    c.fixture_env_clear()
        .env("HOME", "/nonexistent")
        .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
        .env("GH_TOKEN", TOKEN);
    if let Some(a) = api {
        c.env("STW_GITHUB_API_URL", a);
    }
    c.args(args).output().unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn json_of(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{e}: {}", out(o)))
}

fn flat(t: &str) -> String {
    t.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect::<Vec<_>>()
        .join("\n")
}

fn review(verdict: &str, head: &str, patch: &str, pr: u64) -> String {
    format!("Review: {verdict} head={head} patch-id={patch} pr={pr}")
}

fn carried(from: &str, to: &str, patch: &str, pr: u64) -> String {
    format!("Carried-over: from={from} to={to} patch-id={patch} pr={pr}")
}

/// A comment of `login` with an `author_association`; `n` orders the comments in time.
fn comment(n: u64, login: &str, assoc: &str, body: &str) -> Value {
    let stamp = format!("2026-03-01T10:{:02}:00Z", n);
    json!({"id": 1000 + n, "user": {"login": login, "type": "User"}, "author_association": assoc,
           "created_at": stamp, "updated_at": stamp, "body": body})
}

fn owner(n: u64, body: &str) -> Value {
    comment(n, "boss", "OWNER", body)
}

/// What the comment read of one pull request answers.
#[derive(Clone)]
enum Answer {
    Comments(Vec<Value>),
    /// Every page is full: the list never ends.
    Endless,
    Status(u16, Vec<(String, String)>),
}

/// test/fixture with the given open pull requests `(number, head sha, title)` and their comment answers.
fn forge(prs: Vec<(u64, &'static str, &'static str)>, answers: Vec<(u64, Answer)>) -> FakeRoutes {
    forge_with(prs, answers, None, "clean")
}

/// `forge` with a fixed head ref for every pull request (None: `b{n}`) and the `mergeable_state` of the single-PR answer.
fn forge_with(
    prs: Vec<(u64, &'static str, &'static str)>,
    answers: Vec<(u64, Answer)>,
    head_ref: Option<&'static str>,
    merge_state: &'static str,
) -> FakeRoutes {
    let answers: Arc<BTreeMap<u64, Answer>> = Arc::new(answers.into_iter().collect());
    FakeRoutes::start(move |path, query| {
        let ok = |v: Value| (200, vec![], v.to_string());
        if let Some(b) = ci_docs(path) {
            return (200, vec![], b);
        }
        match path {
            "/repos/test/fixture/pulls" => ok(Value::Array(
                prs.iter()
                    .map(|(n, sha, title)| {
                        json!({"number": n, "title": title, "draft": false,
                               "user": {"login": "me", "type": "User"},
                               "head": {"ref": head_ref.map_or(format!("b{n}"), str::to_string), "sha": sha}, "state": "open", "merged_at": null})
                    })
                    .collect(),
            )),
            "/repos/test/fixture/issues" => ok(json!([])),
            p if p.ends_with("/reviews") => ok(json!([])),
            p if p.starts_with("/repos/test/fixture/pulls/") => ok(json!({"mergeable_state": merge_state})),
            p if p.starts_with("/repos/test/fixture/issues/") && p.ends_with("/comments") => {
                let n: u64 = p
                    .trim_start_matches("/repos/test/fixture/issues/")
                    .trim_end_matches("/comments")
                    .parse()
                    .unwrap();
                let (page, per) = page_of(query);
                match answers.get(&n) {
                    None => ok(json!([])),
                    Some(Answer::Comments(c)) => {
                        ok(Value::Array(c.iter().skip((page - 1) * per).take(per).cloned().collect()))
                    }
                    Some(Answer::Endless) => ok(Value::Array(
                        (0..per as u64)
                            .map(|i| {
                                let mut c = owner(0, &format!("chatter {page}/{i}"));
                                c["id"] = json!(100_000 + page as u64 * 1000 + i);
                                c
                            })
                            .collect(),
                    )),
                    Some(Answer::Status(code, h)) => (*code, h.clone(), "{}".into()),
                }
            }
            _ => (404, vec![], "{}".into()),
        }
    })
}

fn comment_hits(api: &FakeRoutes, n: u64) -> usize {
    let needle = format!("GET /repos/test/fixture/issues/{n}/comments?");
    api.hits().iter().filter(|h| h.starts_with(&needle)).count()
}

fn prs_json(o: &Output) -> Vec<Value> {
    json_of(o)["data"]["repos"][0]["pull_requests"]["value"]["items"]
        .as_array()
        .unwrap()
        .clone()
}

fn by_number(prs: &[Value], n: u64) -> &Value {
    prs.iter().find(|p| p["number"] == n).expect("pull request")
}

fn run_review(api: &FakeRoutes, extra: &[&str]) -> Output {
    let fx = status_fixture();
    let r = path_str(&fx.path);
    let mut args = vec!["status", "--root", &r, "--review"];
    args.extend_from_slice(extra);
    stw(Some(&api.url), &args)
}

#[test]
fn submitted_review_evidence_is_bound_and_combined_with_comments() {
    for (mode, expected) in [
        ("clear", "clear"),
        ("mismatched", "no-review"),
        ("dismissed", "no-review"),
        ("findings", "findings"),
        ("same-second", "unknown"),
        ("superseded", "clear"),
        ("denied", "unknown"),
    ] {
        let api = FakeRoutes::start(move |path, _| {
            if let Some(body) = ci_docs(path) {
                return (200, vec![], body);
            }
            let body = match path {
                "/repos/test/fixture/pulls" => json!([
                    {"number": 7, "title": "seven", "head": {"ref": "topic", "sha": HEAD}}
                ]),
                "/repos/test/fixture/pulls/7/reviews" => {
                    if mode == "denied" {
                        return (403, vec![], "{}".into());
                    }
                    json!([{
                        "id": 31, "user": {"login": "boss", "type": "User"},
                        "author_association": "OWNER",
                        "state": if mode == "dismissed" { "DISMISSED" } else { "COMMENTED" },
                        "commit_id": if mode == "mismatched" { PATCH } else { HEAD },
                        "submitted_at": "2026-03-01T10:02:00Z",
                        "body": review(if matches!(mode, "findings" | "same-second" | "superseded") { "FINDINGS" } else { "CLEAR" }, HEAD, PATCH, 7),
                    }])
                }
                "/repos/test/fixture/issues/7/comments"
                    if matches!(mode, "findings" | "denied" | "same-second" | "superseded") =>
                {
                    let clear = review("CLEAR", HEAD, PATCH, 7);
                    match mode {
                        "superseded" => json!([owner(2, &clear), owner(3, &clear)]),
                        "same-second" => json!([owner(2, &clear)]),
                        _ => json!([owner(1, &clear)]),
                    }
                }
                "/repos/test/fixture/issues/7/comments" | "/repos/test/fixture/issues" => json!([]),
                _ => json!({"mergeable_state": "clean"}),
            };
            (200, vec![], body.to_string())
        });
        let output = run_review(&api, &["--json"]);
        assert_eq!(output.status.code(), Some(0), "{mode}: {}", err(&output));
        let prs = prs_json(&output);
        crate::repositories::cli::validate_status(&json_of(&output));
        assert_eq!(by_number(&prs, 7)["review"], expected, "{mode}: {prs:?}");
        if mode == "clear" {
            let decisive = &by_number(&prs, 7)["review_state"]["decisive"];
            assert_eq!(decisive["review_id"], 31);
            assert!(decisive.get("comment_id").is_none());
        }
    }
}

#[test]
fn a_clear_at_the_head_is_shown_in_the_text_and_in_the_json() {
    let api = forge(
        vec![(7, HEAD, "seven")],
        vec![(
            7,
            Answer::Comments(vec![owner(1, &review("CLEAR", HEAD, PATCH, 7))]),
        )],
    );
    let o = run_review(&api, &[]);
    assert_eq!(o.status.code(), Some(0), "{}{}", out(&o), err(&o));
    let t = out(&o);
    assert!(t.contains("#7 seven [b7, review clear, CLEAN]"), "{t}");
    assert!(flat(&t).contains("\nreviews: 1 clear\n"), "{t}");
    let o2 = run_review(&api, &["--json"]);
    let prs = prs_json(&o2);
    assert_eq!(prs[0]["review"], "clear");
    let st = &prs[0]["review_state"];
    assert_eq!(st["status"], "clear");
    assert_eq!(st["head"], HEAD);
    assert_eq!(st["decisive"]["comment_id"], 1001);
    assert_eq!(st["decisive"]["author"], "boss");
    assert!(st["read_error"].is_null());
    let v = json_of(&o2);
    assert_eq!(v["data"]["options"]["review"], true);
    let rv = &v["data"]["repos"][0]["pull_requests"]["value"]["review"];
    assert_eq!(rv["states"]["clear"], 1);
    assert_eq!(rv["not_read"], 0);
    assert_eq!(rv["limit"], 200);
}

/// Go `state_test.go` (clear, findings, clear-stale, carried, unparsed, none) with the M3 states.
#[test]
fn the_states_of_a_mixed_set_of_pull_requests() {
    let a = |c: Vec<Value>| Answer::Comments(c);
    let api = forge(
        vec![
            (1, HEAD, "clear"),
            (2, HEAD, "findings"),
            (3, HEAD, "other head"),
            (4, HEAD, "carried"),
            (5, HEAD, "bad carry"),
            (6, HEAD, "no comment"),
            (7, HEAD, "foreign author"),
            (8, HEAD, "findings after clear"),
            (9, HEAD, "clear after findings"),
            (10, HEAD, "other pr"),
            (11, HEAD, "chat only"),
            (12, HEAD, "member"),
            (13, HEAD, "collaborator"),
            (14, HEAD, "contributor"),
        ],
        vec![
            (1, a(vec![owner(1, &review("CLEAR", HEAD, PATCH, 1))])),
            (2, a(vec![owner(1, &review("FINDINGS", HEAD, PATCH, 2))])),
            (3, a(vec![owner(1, &review("CLEAR", OLD, PATCH, 3))])),
            (
                4,
                a(vec![
                    owner(1, &review("CLEAR", OLD, PATCH, 4)),
                    owner(2, &carried(OLD, HEAD, PATCH, 4)),
                ]),
            ),
            (
                5,
                a(vec![
                    owner(1, &review("CLEAR", OLD, PATCH, 5)),
                    owner(2, &carried(OLD, HEAD, OTHER_PATCH, 5)),
                ]),
            ),
            (
                7,
                a(vec![
                    comment(1, "stranger", "NONE", &review("CLEAR", HEAD, PATCH, 7)),
                    owner(2, "looks fine"),
                ]),
            ),
            (
                8,
                a(vec![
                    owner(1, &review("CLEAR", HEAD, PATCH, 8)),
                    owner(2, &review("FINDINGS", HEAD, PATCH, 8)),
                ]),
            ),
            (
                9,
                a(vec![
                    owner(1, &review("FINDINGS", HEAD, PATCH, 9)),
                    owner(2, &review("CLEAR", HEAD, PATCH, 9)),
                ]),
            ),
            (10, a(vec![owner(1, &review("CLEAR", HEAD, PATCH, 99))])),
            (11, a(vec![owner(1, "thanks"), owner(2, "will do")])),
            (
                12,
                a(vec![comment(
                    1,
                    "mem",
                    "MEMBER",
                    &review("CLEAR", HEAD, PATCH, 12),
                )]),
            ),
            (
                13,
                a(vec![comment(
                    1,
                    "col",
                    "COLLABORATOR",
                    &review("CLEAR", HEAD, PATCH, 13),
                )]),
            ),
            (
                14,
                a(vec![comment(
                    1,
                    "con",
                    "CONTRIBUTOR",
                    &review("CLEAR", HEAD, PATCH, 14),
                )]),
            ),
        ],
    );
    let o = run_review(&api, &["--json"]);
    assert_eq!(o.status.code(), Some(0), "{}{}", out(&o), err(&o));
    let prs = prs_json(&o);
    let label = |n: u64| by_number(&prs, n)["review"].as_str().unwrap().to_string();
    assert_eq!(label(1), "clear");
    assert_eq!(label(2), "findings");
    assert_eq!(
        label(3),
        "no-review",
        "a CLEAR of another head says nothing about this head"
    );
    assert_eq!(label(4), "clear-carried");
    assert_eq!(
        label(5),
        "no-review",
        "a carry-over with another patch-id is not valid"
    );
    assert_eq!(label(6), "no-review");
    assert_eq!(label(7), "unverified-author");
    assert_eq!(label(8), "findings");
    assert_eq!(label(9), "clear");
    assert_eq!(
        label(10),
        "unknown",
        "a trusted line of another pull request that names the head"
    );
    assert_eq!(label(11), "no-review");
    assert_eq!(label(12), "clear", "MEMBER is trusted");
    assert_eq!(label(13), "clear", "COLLABORATOR is trusted");
    assert_eq!(label(14), "unverified-author", "CONTRIBUTOR is not trusted");
    let kinds = |n: u64| -> Vec<String> {
        by_number(&prs, n)["review_state"]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["kind"].as_str().unwrap().to_string())
            .collect()
    };
    assert!(
        kinds(5).contains(&"invalid-carry-chain".to_string()),
        "{:?}",
        kinds(5)
    );
    assert!(kinds(3).contains(&"stale-head".to_string()));
    assert!(kinds(7).contains(&"untrusted-author".to_string()));
    assert!(kinds(10).contains(&"wrong-pr".to_string()));
    let chain = by_number(&prs, 4)["review_state"]["chain"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(chain, 2, "the CLEAR and the carry-over");
    let rv = &json_of(&o)["data"]["repos"][0]["pull_requests"]["value"]["review"];
    assert_eq!(
        rv["states"],
        json!({"clear": 4, "clear_carried": 1, "findings": 2, "no_review": 4, "unverified_author": 2, "unknown": 1})
    );
    let t = out(&run_review(&api, &[]));
    assert!(
        flat(&t).contains("\nreviews: 4 clear, 1 clear-carried, 2 findings, 4 no-review, 2 unverified-author, 1 ?\n"),
        "{t}"
    );
    assert!(t.contains("#10 other pr [b10, review ?, CLEAN]"), "{t}");
}

#[test]
fn each_pull_request_costs_one_comment_read_and_the_counts_do_not_change() {
    let api = forge(
        vec![(1, HEAD, "one"), (2, HEAD, "two"), (3, HEAD, "three")],
        vec![(
            2,
            Answer::Comments(vec![owner(1, &review("CLEAR", HEAD, PATCH, 2))]),
        )],
    );
    let fx = status_fixture();
    let r = path_str(&fx.path);
    let plain = stw(Some(&api.url), &["status", "--root", &r, "--json"]);
    assert!(
        api.hits().iter().all(|h| !h.contains("/comments")),
        "a plain run reads no comments"
    );
    let with = stw(
        Some(&api.url),
        &["status", "--root", &r, "--review", "--json"],
    );
    for n in [1, 2, 3] {
        assert_eq!(comment_hits(&api, n), 1, "PR {n}: {:?}", api.hits());
    }
    let (p, w) = (json_of(&plain), json_of(&with));
    assert_eq!(
        p["data"]["repos"][0]["counts"],
        w["data"]["repos"][0]["counts"]
    );
    assert_eq!(p["data"]["totals"], w["data"]["totals"]);
    assert_eq!(p["data"]["summary"], w["data"]["summary"]);
    // a plain run has no review state anywhere
    assert_eq!(p["data"]["options"]["review"], false);
    assert!(p["data"]["repos"][0]["pull_requests"]["value"]["review"].is_null());
    for pr in p["data"]["repos"][0]["pull_requests"]["value"]["items"]
        .as_array()
        .unwrap()
    {
        assert!(
            pr["review"].is_null() && pr["review_state"].is_null(),
            "{pr}"
        );
    }
    // text: the Counts block is the same, no review words in a plain run
    let (tp, tw) = (
        out(&stw(Some(&api.url), &["status", "--root", &r])),
        out(&stw(Some(&api.url), &["status", "--root", &r, "--review"])),
    );
    let counts = |t: &str| t.split("\n\n").next().unwrap().to_string();
    assert_eq!(counts(&tp), counts(&tw));
    assert!(!tp.contains("review"), "{tp}");
}

#[test]
fn a_comment_read_that_is_denied_missing_or_broken_is_a_question_mark_and_a_notice_never_a_state() {
    let st = |c: u16| Answer::Status(c, vec![]);
    let api = forge(
        vec![(1, HEAD, "one"), (2, HEAD, "two"), (3, HEAD, "three")],
        vec![(1, st(403)), (2, st(404)), (3, st(500))],
    );
    let o = run_review(&api, &[]);
    assert_eq!(o.status.code(), Some(0), "{}{}", out(&o), err(&o));
    let t = out(&o);
    for n in 1..=3 {
        assert!(
            t.contains(&format!("#{n} ")) && t.contains(&format!("b{n}, review ?, CLEAN]")),
            "{t}"
        );
    }
    assert!(flat(&t).contains("\nreviews: 3 ?\n"), "{t}");
    let notices = t
        .split("\n\n")
        .find(|b| b.starts_with("Notices ("))
        .unwrap();
    assert!(
        notices.contains("repo: review state not read for 3 pull requests (#1:"),
        "{notices}"
    );
    assert!(flat(&t).contains("PRs 3 (bot 0)"), "the counts stay: {t}");
    let o = run_review(&api, &["--json"]);
    let prs = prs_json(&o);
    for n in 1..=3 {
        let p = by_number(&prs, n);
        assert_eq!(p["review"], "unknown", "{p}");
        assert!(p["review_state"]["decisive"].is_null());
        assert!(p["review_state"]["read_error"].is_string(), "{p}");
    }
    let err_of = |n: u64| {
        by_number(&prs, n)["review_state"]["read_error"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert!(
        err_of(1).contains("403") && err_of(1).contains("permission"),
        "{}",
        err_of(1)
    );
    assert!(err_of(2).contains("404"), "{}", err_of(2));
    assert!(err_of(3).contains("500"), "{}", err_of(3));
}

#[test]
fn a_comment_list_that_hits_the_read_budget_is_unknown() {
    let api = forge(
        vec![(1, HEAD, "short thread"), (2, HEAD, "endless")],
        vec![(2, Answer::Endless)],
    );
    let o = run_review(&api, &["--json"]);
    assert_eq!(o.status.code(), Some(0), "{}{}", out(&o), err(&o));
    let p = prs_json(&o);
    assert_eq!(by_number(&p, 2)["review"], "unknown");
    let why = by_number(&p, 2)["review_state"]["read_error"]
        .as_str()
        .unwrap();
    assert!(why.contains("item budget of 500"), "{why}");
    assert_eq!(
        comment_hits(&api, 2),
        6,
        "5 full pages fill the item budget, the first item of page 6 trips it: no further page"
    );
    assert_eq!(by_number(&p, 1)["review"], "no-review");
}

#[test]
fn review_is_a_usage_error_with_offline_and_nothing_is_read() {
    let fx = status_fixture();
    let r = path_str(&fx.path);
    let api = forge(vec![(1, HEAD, "one")], vec![]);
    for args in [vec!["--offline", "--review"], vec!["--review", "--offline"]] {
        let mut a = vec!["status", "--root", &r];
        a.extend(args.iter());
        let o = stw(Some(&api.url), &a);
        assert_eq!(o.status.code(), Some(2), "{}", err(&o));
        assert!(
            err(&o).contains("--review") && err(&o).contains("--offline"),
            "{}",
            err(&o)
        );
        assert!(out(&o).is_empty());
    }
    assert!(api.hits().is_empty());
    // --review=maybe is no flag value
    let o = stw(None, &["status", "--root", &r, "--review=maybe"]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn a_pull_request_with_a_head_that_is_not_a_full_commit_id_is_unknown() {
    let api = forge(vec![(1, "abc", "short head")], vec![]);
    let o = run_review(&api, &["--json"]);
    let prs = prs_json(&o);
    assert_eq!(prs[0]["review"], "unknown");
    assert!(prs[0]["review_state"]["read_error"]
        .as_str()
        .unwrap()
        .contains("commit id"));
    assert_eq!(
        comment_hits(&api, 1),
        0,
        "nothing to bind a verdict to: no read"
    );
}

#[test]
fn long_text_shows_the_evidence_of_each_state() {
    let api = forge(
        vec![(1, HEAD, "carried"), (2, HEAD, "findings and chatter")],
        vec![
            (
                1,
                Answer::Comments(vec![
                    owner(1, &review("CLEAR", OLD, PATCH, 1)),
                    owner(2, &carried(OLD, HEAD, PATCH, 1)),
                ]),
            ),
            (
                2,
                Answer::Comments(vec![
                    comment(1, "stranger", "NONE", &review("CLEAR", HEAD, PATCH, 2)),
                    owner(2, &review("FINDINGS", HEAD, PATCH, 2)),
                ]),
            ),
        ],
    );
    let o = run_review(&api, &["--long"]);
    let t = out(&o);
    assert!(
        t.contains(&format!(
            "        decided by comment 1002 of boss at 2026-03-01T10:02:00Z: Carried-over: from={OLD} to={HEAD} patch-id={PATCH} pr=1\n"
        )),
        "{t}"
    );
    assert!(
        t.contains("        carried through 1 link, from comment 1001 of boss at"),
        "{t}"
    );
    assert!(
        t.contains(&format!(
            "        decided by comment 1002 of boss at 2026-03-01T10:02:00Z: Review: FINDINGS head={HEAD} patch-id={PATCH} pr=2\n"
        )),
        "{t}"
    );
    assert!(
        t.contains("        finding untrusted-author: comment 1001 of stranger\n"),
        "{t}"
    );
    // without --long the evidence lines are not there
    let short = out(&run_review(&api, &[]));
    assert!(
        !short.contains("decided by") && !short.contains("finding "),
        "{short}"
    );
}

#[test]
fn forge_text_is_escaped_for_display_and_json_keeps_the_raw_title() {
    let hostile = format!(
        "Review: CLEAR\u{1b}[31m head={HEAD} patch-id={PATCH} pr=1 {}",
        "x".repeat(400)
    );
    let api = forge(
        vec![(1, HEAD, "title \u{1b}[2J\u{202e}reversed")],
        vec![(
            1,
            Answer::Comments(vec![
                owner(1, &hostile),
                owner(2, "second\r\nReview: CLEAR forged"),
            ]),
        )],
    );
    let o = run_review(&api, &["--long"]);
    let t = out(&o);
    for c in t.chars() {
        assert!(
            c == '\n' || !c.is_control(),
            "raw control character {c:?} in {t}"
        );
        assert!(
            !matches!(c as u32, 0x202A..=0x202E | 0x200B..=0x200F),
            "{t}"
        );
    }
    assert!(
        t.contains(
            "finding unparsed-review-variant: comment 1001 of boss: Review: CLEAR\\u{1b}[31m head="
        ),
        "{t}"
    );
    assert!(t.contains("title \\u{1b}[2J\\u{202e}reversed"), "{t}");
    assert!(!t.contains(&"x".repeat(150)), "the line is cut");
    // the second comment is not a line: its text never appears
    assert!(!t.contains("forged"), "{t}");
    let j = json_of(&run_review(&api, &["--json"]));
    let pr = &j["data"]["repos"][0]["pull_requests"]["value"]["items"][0];
    assert_eq!(pr["title"], "title \u{1b}[2J\u{202e}reversed");
    let f = &pr["review_state"]["findings"][0];
    assert_eq!(f["kind"], "unparsed-review-variant");
    assert_eq!(f["detail"], hostile.chars().take(200).collect::<String>());
    assert!(!out(&run_review(&api, &["--json"])).contains('\u{1b}'));
}

#[test]
fn the_comment_reads_are_counted_in_the_stats_as_pulls_requests() {
    let api = forge(vec![(1, HEAD, "one"), (2, HEAD, "two")], vec![]);
    let fx = status_fixture();
    let r = path_str(&fx.path);
    let n = |args: &[&str]| -> u64 {
        let mut a = vec!["status", "--root", &r, "--json", "--stats"];
        a.extend_from_slice(args);
        json_of(&stw(Some(&api.url), &a))["data"]["stats"]["requests"]
            .as_u64()
            .unwrap()
    };
    let base = n(&[]);
    assert_eq!(n(&["--review"]), base + 4, "two requests per pull request");
    let v = stw(
        Some(&api.url),
        &["status", "--root", &r, "--review", "--verbose"],
    );
    let t = out(&v);
    assert!(
        t.contains("    pulls:      7 reqs"),
        "list + 2 merge states + 4 evidence reads: {t}"
    );
}

#[test]
fn the_timeout_cuts_the_comment_reads_to_question_marks_and_a_notice() {
    // Hold the comment response until the command exits. A bounded fallback avoids
    // hanging the test if the client waits for the response instead of honoring its deadline.
    let release = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let route_gate = Arc::clone(&release);
    let expired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let route_expired = Arc::clone(&expired);
    let api = FakeRoutes::start(move |path, _| {
        if path.ends_with("/comments") {
            let (lock, ready) = &*route_gate;
            let (_released, result) = ready
                .wait_timeout_while(
                    lock.lock().unwrap(),
                    std::time::Duration::from_secs(10),
                    |released| !*released,
                )
                .unwrap();
            if result.timed_out() {
                route_expired.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            return (200, vec![], "[]".into());
        }
        let body = match path {
            "/repos/test/fixture/pulls" => json!([
                {"number": 1, "title": "one", "draft": false, "user": {"login": "me", "type": "User"},
                 "head": {"ref": "b1", "sha": HEAD}},
                {"number": 2, "title": "two", "draft": false, "user": {"login": "me", "type": "User"},
                 "head": {"ref": "b2", "sha": HEAD}}]),
            "/repos/test/fixture/issues" => json!([]),
            _ => json!({"mergeable_state": "clean"}),
        };
        (200, vec![], body.to_string())
    });
    let o = run_review(&api, &["--timeout", "1s"]);
    let (lock, ready) = &*release;
    *lock.lock().unwrap() = true;
    ready.notify_all();
    assert!(comment_hits(&api, 1) + comment_hits(&api, 2) > 0);
    assert!(
        !expired.load(std::sync::atomic::Ordering::SeqCst),
        "client waited for the held comment response"
    );
    assert_eq!(o.status.code(), Some(0), "{}{}", out(&o), err(&o));
    let t = out(&o);
    assert!(flat(&t).contains("\nreviews: 2 ?\n"), "{t}");
    let notices = t
        .split("\n\n")
        .find(|b| b.starts_with("Notices ("))
        .unwrap();
    assert!(
        notices.contains("review state not read for 2 pull requests"),
        "{notices}"
    );
    assert!(notices.contains("--timeout of 1s"), "{notices}");
    assert!(
        flat(&t).contains("PRs 2 (bot 0)"),
        "the PR count is intact: {t}"
    );
}

/// More pull requests than the limit (several repositories can add up to it): exactly `REVIEW_LIMIT` reads, the rest
/// is `not read`, in the text and the JSON counters.
#[test]
fn at_most_the_review_limit_of_pull_requests_is_read_and_the_rest_is_not_read() {
    use stw::auth::TokenSource;
    use stw::github::OpenPr;
    use stw::status::{collect_local, StatusOpts};
    use stw::status_review::{read_reviews, tally, REVIEW_LIMIT};
    let fx = status_fixture();
    let root = fx.path.clone();
    let rr = stw::repo::RepoRef {
        name: "fixture".into(),
        path: root.clone(),
    };
    let api = FakeRoutes::start(|_, _| (200, vec![], "[]".into()));
    let client = stw::github::Client::with_base(TOKEN.into(), TokenSource::Env, api.url.clone());
    let mut s = collect_local(&rr, &root, &StatusOpts::default(), None);
    s.slug = Some("test/fixture".into());
    s.pr_read = true;
    s.prs = (1..=REVIEW_LIMIT as u64 + 5)
        .map(|n| OpenPr {
            number: n,
            title: format!("pr {n}"),
            head: format!("b{n}"),
            head_sha: HEAD.into(),
            head_repo: "test/fixture".into(),
            base: String::new(),
            base_sha: String::new(),
            retarget: None,
            retarget_reason: None,
            default_branch: String::new(),
            draft: false,
            author: "me".into(),
            bot: false,
            review: None,
            merge_state: None,
        })
        .collect();
    let list = read_reviews(vec![s], &client);
    assert_eq!(api.hits().len(), 2 * REVIEW_LIMIT);
    let t = tally(&list[0].prs);
    assert_eq!((t.no_review, t.not_read), (REVIEW_LIMIT, 5));
    assert!(list[0].prs[REVIEW_LIMIT - 1].review.is_some());
    assert!(list[0].prs[REVIEW_LIMIT].review.is_none());
    let notices = stw::status_review::notices(&list[0]);
    assert_eq!(
        notices,
        vec![stw::status::Notice {
            code: "review-limit",
            source: "reviews",
            repos: vec!["fixture".to_string()],
            repo_path: Some(list[0].checkout_path().to_path_buf()),
            message:
                "fixture: review state not read for 5 pull requests beyond the limit of 200 per run"
                    .to_string(),
            count: 5,
        }]
    );
}

/// The head branch and the merge state of a pull request are text from the forge: escaped in the text.
#[test]
fn head_branch_and_merge_state_are_escaped_in_the_pull_request_line() {
    let api = forge_with(
        vec![(1, HEAD, "plain")],
        vec![],
        Some("br\u{1b}[2J\rx\u{202e}y"),
        "clean\u{1b}[31m",
    );
    let t = out(&run_review(&api, &[]));
    for c in t.chars() {
        assert!(
            c == '\n' || !c.is_control(),
            "raw control character {c:?} in {t}"
        );
        assert!(!matches!(c as u32, 0x202A..=0x202E), "{t}");
    }
    assert!(
        t.contains("[br\\u{1b}[2J\\rx\\u{202e}y, review no-review, CLEAN\\u{1b}[31M]"),
        "{t}"
    );
}

/// A pull request of the list for the hint tests: `(number, draft, base ref, default branch)`; an empty text is
/// a missing field.
type HintPr = (u64, bool, &'static str, &'static str);

fn forge_hints(prs: Vec<HintPr>, answers: Vec<(u64, Answer)>) -> FakeRoutes {
    let answers: Arc<BTreeMap<u64, Answer>> = Arc::new(answers.into_iter().collect());
    FakeRoutes::start(move |path, query| {
        let ok = |v: Value| (200, vec![], v.to_string());
        if let Some(b) = ci_docs(path) {
            return (200, vec![], b);
        }
        match path {
            "/repos/test/fixture/pulls" if query.contains("state=closed") => ok(json!([])),
            "/repos/test/fixture/pulls" => ok(Value::Array(
                prs.iter()
                    .map(|(n, draft, base, def)| {
                        let mut b = json!({});
                        if !base.is_empty() {
                            b["ref"] = json!(base);
                        }
                        if !def.is_empty() {
                            b["repo"] = json!({"default_branch": def});
                        }
                        json!({"number": n, "title": format!("pr {n}"), "draft": draft,
                               "user": {"login": "me", "type": "User"},
                               "head": {"ref": format!("b{n}"), "sha": HEAD}, "base": b})
                    })
                    .collect(),
            )),
            "/repos/test/fixture/issues" => ok(json!([])),
            p if p.ends_with("/reviews") => ok(json!([])),
            p if p.starts_with("/repos/test/fixture/pulls/") => {
                ok(json!({"mergeable_state": "clean"}))
            }
            p if p.starts_with("/repos/test/fixture/issues/") && p.ends_with("/comments") => {
                let n: u64 = p
                    .trim_start_matches("/repos/test/fixture/issues/")
                    .trim_end_matches("/comments")
                    .parse()
                    .unwrap();
                match answers.get(&n) {
                    Some(Answer::Comments(c)) => ok(Value::Array(c.clone())),
                    Some(Answer::Status(code, h)) => (*code, h.clone(), "{}".into()),
                    _ => ok(json!([])),
                }
            }
            _ => (404, vec![], "{}".into()),
        }
    })
}

fn clear_for(n: u64) -> Answer {
    Answer::Comments(vec![owner(1, &review("CLEAR", HEAD, PATCH, n))])
}

fn hints_of(prs: &[Value], n: u64) -> Vec<String> {
    by_number(prs, n)["hints"]
        .as_array()
        .unwrap_or_else(|| panic!("hints of #{n}: {}", by_number(prs, n)))
        .iter()
        .map(|h| h.as_str().unwrap().to_string())
        .collect()
}

fn retarget_fixture() -> (FakeRoutes, Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let denied = Arc::new(AtomicBool::new(false));
    let deny_closed = denied.clone();
    let api = FakeRoutes::start(move |path, query| {
        let ok = |v: Value| (200, vec![], v.to_string());
        if let Some(b) = ci_docs(path) {
            return (200, vec![], b);
        }
        let pr = |n, head: &str, base: &str, repo: &str, merged: bool| {
            json!({"number": n, "title": format!("pr {n}"),
                   "state": if merged { "closed" } else { "open" },
                   "merged_at": if merged { json!("2026-03-01T10:00:00Z") } else { Value::Null },
                   "head": {"ref": head, "sha": HEAD, "repo": {"full_name": repo}},
                   "base": {"ref": base, "sha": HEAD, "repo": {"default_branch": "main", "full_name": "test/fixture"}}})
        };
        match path {
            "/repos/test/fixture/pulls"
                if query.contains("state=closed") && deny_closed.load(Ordering::Relaxed) =>
            {
                (403, vec![], "{}".into())
            }
            "/repos/test/fixture/pulls" if query.contains("state=closed") => {
                let branch = query
                    .split('&')
                    .find_map(|q| q.strip_prefix("head=test%3A"));
                let mut rows = vec![
                    ({
                        let mut p = pr(10, "parent", "grandparent", "test/fixture", true);
                        p["head"]["sha"] = json!(OLD);
                        p["base"]["sha"] = json!(PATCH);
                        p
                    }),
                    ({
                        let mut p = pr(17, "grandparent", "main", "test/fixture", true);
                        p["head"]["sha"] = json!(PATCH);
                        p
                    }),
                    pr(18, "release/1", "main", "test/fixture", true),
                    pr(19, "stale-parent", "main", "test/fixture", true),
                    pr(21, "closed-and-merged", "main", "test/fixture", true),
                    ({
                        let mut p = pr(22, "closed-and-merged", "main", "test/fixture", false);
                        p["state"] = json!("closed");
                        p
                    }),
                    ({
                        let mut p = pr(23, "multiple-mismatches", "main", "test/fixture", true);
                        p["head"]["sha"] = json!(OLD);
                        p
                    }),
                    ({
                        let mut p = pr(24, "multiple-mismatches", "main", "test/fixture", true);
                        p["head"]["sha"] = json!(PATCH);
                        p
                    }),
                    pr(11, "fork-parent", "main", "other/fixture", true),
                    pr(12, "still-open", "main", "test/fixture", true),
                    pr(13, "ambiguous", "main", "test/fixture", true),
                    pr(14, "ambiguous", "grandparent", "test/fixture", true),
                    ({
                        let mut p = pr(15, "abandoned", "main", "test/fixture", false);
                        p["state"] = json!("closed");
                        p
                    }),
                    ({
                        let mut p = pr(16, "reused", "main", "test/fixture", true);
                        p["head"]["sha"] = json!(OLD);
                        p
                    }),
                ];
                if let Some(branch) = branch {
                    rows.retain(|p| {
                        p["head"]["ref"].as_str().unwrap().replace('/', "%2F") == branch
                    });
                }
                ok(json!(rows))
            }
            "/repos/test/fixture/pulls" => ok(json!([
                ({
                    let mut p = pr(1, "child", "parent", "test/fixture", false);
                    p["base"]["sha"] = json!(OLD);
                    p
                }),
                pr(2, "child2", "fork-parent", "test/fixture", false),
                pr(3, "child3", "still-open", "test/fixture", false),
                pr(4, "still-open", "main", "test/fixture", false),
                pr(5, "child5", "ambiguous", "test/fixture", false),
                pr(6, "child6", "abandoned", "test/fixture", false),
                pr(7, "child7", "reused", "test/fixture", false),
                pr(8, "child8", "release/1", "test/fixture", false),
                pr(9, "release/1", "main", "other/fixture", false),
                ({
                    let mut p = pr(20, "child20", "stale-parent", "test/fixture", false);
                    p["base"]["repo"]["default_branch"] = json!("trunk");
                    p
                }),
                pr(25, "child25", "closed-and-merged", "test/fixture", false),
                pr(26, "child26", "multiple-mismatches", "test/fixture", false)
            ])),
            "/repos/test/fixture/issues" => ok(json!([])),
            p if p.ends_with("/reviews") || p.ends_with("/comments") => ok(json!([])),
            p if p.starts_with("/repos/test/fixture/pulls/") => {
                ok(json!({"mergeable_state": "clean"}))
            }
            _ => (404, vec![], "{}".into()),
        }
    });
    (api, denied)
}

#[test]
fn parent_merged_retarget_reports_the_parent_target() {
    use std::sync::atomic::Ordering;
    let (api, denied) = retarget_fixture();
    let o = run_review(&api, &["--json"]);
    assert_eq!(o.status.code(), Some(0), "{}{}", out(&o), err(&o));
    let prs = prs_json(&o);
    assert_eq!(
        hints_of(&prs, 1),
        ["base-not-default", "parent-merged-retarget"]
    );
    assert_eq!(
        by_number(&prs, 1)["retarget"],
        json!({"parent": 10, "target": "main"})
    );
    for n in [2, 3, 5, 6, 7, 20, 26] {
        assert_eq!(hints_of(&prs, n), ["base-not-default"]);
        assert!(by_number(&prs, n)["retarget"].is_null());
    }
    assert_eq!(
        json_of(&o)["data"]["repos"][0]["pull_requests"]["value"]["review"]["hints"]
            ["parent_merged_retarget"],
        3
    );
    assert_eq!(
        api.hits()
            .iter()
            .filter(|h| h.contains("state=closed"))
            .count(),
        11
    );
    let text = out(&run_review(&api, &[]));
    assert!(text.contains("parent-merged-retarget"), "{text}");
    assert!(
        text.contains("parent #10 merged; proposed target main"),
        "{text}"
    );
    let fx = status_fixture();
    let root = path_str(&fx.path);
    let before = api
        .hits()
        .iter()
        .filter(|h| h.contains("state=closed"))
        .count();
    let plain = stw(Some(&api.url), &["status", "--root", &root, "--json"]);
    assert!(plain.status.success());
    assert!(by_number(&prs_json(&plain), 1)["retarget"].is_null());
    assert_eq!(
        api.hits()
            .iter()
            .filter(|h| h.contains("state=closed"))
            .count(),
        before
    );
    denied.store(true, Ordering::Relaxed);
    let denied_result = run_review(&api, &["--json"]);
    assert!(denied_result.status.success());
    assert!(by_number(&prs_json(&denied_result), 1)["retarget"].is_null());
    assert!(json_of(&denied_result)["notices"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["code"] == "retarget-not-read"));
}

#[test]
fn parent_merged_retarget_explains_mismatched_commit() {
    let (api, _) = retarget_fixture();
    let o = run_review(&api, &["--json"]);
    let prs = prs_json(&o);
    assert!(by_number(&prs, 7)["retarget"].is_null());
    assert_eq!(
        by_number(&prs, 7)["retarget_reason"],
        "merged parent #16 does not match the base commit"
    );
    assert!(
        out(&run_review(&api, &[])).contains("merged parent #16 does not match the base commit")
    );
}

#[test]
fn parent_merged_retarget_queries_exact_parent_branch() {
    let (api, _) = retarget_fixture();
    let o = run_review(&api, &["--json"]);
    assert_eq!(
        by_number(&prs_json(&o), 8)["retarget"],
        json!({"parent": 18, "target": "main"})
    );
    let hits = api.hits();
    let closed = hits
        .iter()
        .filter(|h| h.contains("state=closed"))
        .collect::<Vec<_>>();
    assert!(
        closed.iter().all(|h| h.contains("head=test%3A")),
        "{closed:?}"
    );
    assert_eq!(
        closed
            .iter()
            .filter(|h| h.contains("head=test%3Arelease%2F1"))
            .count(),
        1
    );
}

#[test]
fn parent_merged_retarget_renamed_default_needs_known_target() {
    let (api, _) = retarget_fixture();
    let prs = prs_json(&run_review(&api, &["--json"]));
    let child = by_number(&prs, 20);
    assert!(child["retarget"].is_null(), "{child}");
    assert!(
        child["retarget_reason"]
            .as_str()
            .is_some_and(|s| s.contains("target")),
        "{child}"
    );
}

#[test]
fn parent_merged_retarget_ignores_closed_unmerged_duplicate() {
    let (api, _) = retarget_fixture();
    let prs = prs_json(&run_review(&api, &["--json"]));
    assert_eq!(
        by_number(&prs, 25)["retarget"],
        json!({"parent": 21, "target": "main"})
    );
}

#[test]
fn parent_merged_retarget_explains_multiple_mismatches() {
    let (api, _) = retarget_fixture();
    let prs = prs_json(&run_review(&api, &["--json"]));
    let child = by_number(&prs, 26);
    assert!(child["retarget"].is_null(), "{child}");
    assert!(
        child["retarget_reason"]
            .as_str()
            .is_some_and(|s| s.contains("base commit")),
        "{child}"
    );
}

#[test]
fn parent_merged_retarget_partial_read_requires_commit() {
    let api = FakeRoutes::start(move |path, query| {
        let ok = |v: Value| (200, vec![], v.to_string());
        if let Some(b) = ci_docs(path) {
            return (200, vec![], b);
        }
        let pr = |n, head: &str, base: &str, repo: &str, merged: bool| {
            json!({"number": n, "title": format!("pr {n}"),
              "state": if merged { "closed" } else { "open" },
              "merged_at": if merged { json!("2026-03-01T10:00:00Z") } else { Value::Null },
              "head": {"ref": head, "sha": HEAD, "repo": {"full_name": repo}},
              "base": {"ref": base, "sha": HEAD, "repo": {"default_branch": "main", "full_name": "test/fixture"}}})
        };
        match path {
            "/repos/test/fixture/pulls" if query.contains("state=closed") => {
                let (page, _) = crate::common::page_of(query);
                if page > 1 {
                    return (500, vec![], "{}".into());
                }
                let mut rows = vec![pr(10, "parent", "main", "test/fixture", true)];
                rows.extend((20..119).map(|n| pr(n, "parent", "main", "test/other", true)));
                (200, vec![], json!(rows).to_string())
            }
            "/repos/test/fixture/pulls" => {
                let mut unknown = pr(2, "child2", "parent", "test/fixture", false);
                unknown["base"].as_object_mut().unwrap().remove("sha");
                ok(json!([
                    pr(1, "child1", "parent", "test/fixture", false),
                    unknown
                ]))
            }
            "/repos/test/fixture/issues" => ok(json!([])),
            p if p.ends_with("/reviews") || p.ends_with("/comments") => ok(json!([])),
            p if p.starts_with("/repos/test/fixture/pulls/") => {
                ok(json!({"mergeable_state": "clean"}))
            }
            _ => (404, vec![], "{}".into()),
        }
    });
    let o = run_review(&api, &["--json"]);
    let prs = prs_json(&o);
    assert_eq!(
        by_number(&prs, 1)["retarget"],
        json!({"parent": 10, "target": "main"})
    );
    assert!(by_number(&prs, 2)["retarget"].is_null());
    assert!(json_of(&o)["notices"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["code"] == "retarget-not-read"));
}

/// Go `reviewstate/hints.go` (`clear-not-ready`, `base-not-default`) with the data of the pull request list.
#[test]
fn hints_clear_not_ready_and_base_not_default_in_json_text_and_counts() {
    let api = forge_hints(
        vec![
            (1, true, "main", "main"),
            (2, false, "main", "main"),
            (3, true, "main", "main"),
            (4, false, "feat/x", "main"),
            (5, true, "feat/x", "main"),
            (6, false, "", ""),
            (7, false, "feat/x", ""),
            (8, false, "Main", "main"),
            (9, true, "main", "main"),
            (10, false, "", "main"),
        ],
        vec![
            (1, clear_for(1)),
            (2, clear_for(2)),
            (
                4,
                Answer::Comments(vec![owner(1, &review("FINDINGS", HEAD, PATCH, 4))]),
            ),
            (
                5,
                Answer::Comments(vec![
                    owner(1, &review("CLEAR", OLD, PATCH, 5)),
                    owner(2, &carried(OLD, HEAD, PATCH, 5)),
                ]),
            ),
            (
                9,
                Answer::Comments(vec![owner(1, &review("FINDINGS", HEAD, PATCH, 9))]),
            ),
        ],
    );
    let o = run_review(&api, &["--json"]);
    assert_eq!(o.status.code(), Some(0), "{}{}", out(&o), err(&o));
    let prs = prs_json(&o);
    assert_eq!(hints_of(&prs, 1), ["clear-not-ready"], "CLEAR and draft");
    assert!(
        hints_of(&prs, 2).is_empty(),
        "CLEAR, not a draft, default base"
    );
    assert!(hints_of(&prs, 3).is_empty(), "a draft without CLEAR");
    assert_eq!(hints_of(&prs, 4), ["base-not-default"]);
    assert_eq!(
        hints_of(&prs, 5),
        ["clear-not-ready", "base-not-default"],
        "carried CLEAR counts, document order"
    );
    assert!(
        hints_of(&prs, 6).is_empty(),
        "no base data: unknown, no hint"
    );
    assert!(
        hints_of(&prs, 7).is_empty(),
        "no default branch: unknown, no hint"
    );
    assert_eq!(
        hints_of(&prs, 8),
        ["base-not-default"],
        "branch names compare exactly"
    );
    assert!(
        hints_of(&prs, 9).is_empty(),
        "a draft with FINDINGS is not clear-not-ready"
    );
    assert!(
        hints_of(&prs, 10).is_empty(),
        "no base.ref, default branch known: no hint"
    );
    assert_eq!(by_number(&prs, 4)["base"], "feat/x");
    assert_eq!(by_number(&prs, 4)["default_branch"], "main");
    assert!(by_number(&prs, 6)["base"].is_null());
    let rv = &json_of(&o)["data"]["repos"][0]["pull_requests"]["value"]["review"];
    assert_eq!(
        rv["hints"],
        json!({"clear_not_ready": 2, "base_not_default": 3, "parent_merged_retarget": 0})
    );
    let t = out(&run_review(&api, &[]));
    assert!(
        t.contains("#1 pr 1 [b1 draft, review clear, CLEAN] {clear-not-ready}\n"),
        "{t}"
    );
    assert!(t.contains("#2 pr 2 [b2, review clear, CLEAN]\n"), "{t}");
    assert!(
        t.contains("#4 pr 4 [b4, review findings, CLEAN] {base-not-default}\n"),
        "{t}"
    );
    assert!(
        t.contains(
            "#5 pr 5 [b5 draft, review clear-carried, CLEAN] {clear-not-ready, base-not-default}\n"
        ),
        "{t}"
    );
    assert!(
        flat(&t).contains(
            "\nreviews: 2 clear, 1 clear-carried, 2 findings, 5 no-review (hints: 2 clear-not-ready, 3 base-not-default)\n"
        ),
        "{t}"
    );
    // no read besides the list, the merge state and the comments (and the CI of the default branch, which is read
    // with or without a hint): the hints cost nothing
    for h in api.hits() {
        assert!(
            h.contains("/pulls?")
                || h.contains("GET /repos/test/fixture HTTP")
                || h.contains("/branches/main")
                || h.contains(&format!("/commits/{CI_SHA}/"))
                || h.contains(&format!("/actions/runs?head_sha={CI_SHA}"))
                || h.contains("/pulls/")
                || h.contains("/comments?")
                || h.contains("/reviews?")
                || h.contains("/issues?")
                || h.starts_with("POST /graphql "),
            "{h}"
        );
    }
}

#[test]
fn hints_are_explained_in_the_long_text_and_absent_without_review() {
    let api = forge_hints(vec![(1, true, "feat/x", "main")], vec![(1, clear_for(1))]);
    let t = out(&run_review(&api, &["--long"]));
    assert!(
        t.contains("        hint clear-not-ready: the review is CLEAR for the head, but the pull request is a draft\n"),
        "{t}"
    );
    assert!(
        t.contains(
            "        hint base-not-default: the base is feat/x, the default branch is main\n"
        ),
        "{t}"
    );
    assert!(
        !out(&run_review(&api, &[])).contains("hint "),
        "the short text has no explanation"
    );
    // a plain run: no hint in text or JSON
    let fx = status_fixture();
    let r = path_str(&fx.path);
    let plain = stw(Some(&api.url), &["status", "--root", &r, "--long"]);
    let pt = out(&plain);
    assert!(
        !pt.lines()
            .any(|line| line.trim_start().starts_with("hint ")),
        "{pt}"
    );
    for l in pt.lines().filter(|l| l.trim_start().starts_with('#')) {
        assert!(!l.contains('{'), "no hints without --review: {l}");
    }
    let pj = stw(Some(&api.url), &["status", "--root", &r, "--json"]);
    let prs = prs_json(&pj);
    assert!(prs[0]["hints"].is_null(), "{}", prs[0]);
}

#[test]
fn a_clear_that_could_not_be_read_gives_no_clear_not_ready() {
    let api = forge_hints(
        vec![(1, true, "main", "main"), (2, true, "main", "main")],
        vec![(1, Answer::Status(500, vec![])), (2, clear_for(2))],
    );
    let prs = prs_json(&run_review(&api, &["--json"]));
    assert!(hints_of(&prs, 1).is_empty(), "? is no CLEAR");
    assert_eq!(hints_of(&prs, 2), ["clear-not-ready"]);
}

#[test]
fn branch_names_in_hints_are_escaped_and_cut() {
    let api = forge_hints(vec![(1, false, "ev\u{1b}[2J\u{202e}il", "ma\rin")], vec![]);
    let t = out(&run_review(&api, &["--long"]));
    for c in t.chars() {
        assert!(
            c == '\n' || !c.is_control(),
            "raw control character {c:?} in {t}"
        );
        assert!(!matches!(c as u32, 0x202A..=0x202E), "{t}");
    }
    assert!(
        t.contains("hint base-not-default: the base is ev\\u{1b}[2J\\u{202e}il, the default branch is ma\\rin\n"),
        "{t}"
    );
    let j = json_of(&run_review(&api, &["--json"]));
    let p = &j["data"]["repos"][0]["pull_requests"]["value"]["items"][0];
    assert_eq!(p["base"], "ev\u{1b}[2J\u{202e}il");
    assert_eq!(p["default_branch"], "ma\rin");
}

/// A forge whose k-th comment read (in the order the server sees them) and every later one answer `status` with
/// `headers`; the reads before answer with an empty thread. `delay` slows the answers after the k-th, so that no
/// read can start after the first rate limit answer has been seen by the client (the fake server is serial).
fn forge_rate(
    n: u64,
    k: usize,
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
    delay: bool,
) -> FakeRoutes {
    let seen = std::sync::atomic::AtomicUsize::new(0);
    FakeRoutes::start(move |path, _| {
        let ok = |v: Value| (200, vec![], v.to_string());
        if let Some(b) = ci_docs(path) {
            return (200, vec![], b);
        }
        match path {
            "/repos/test/fixture/pulls" => ok(Value::Array(
                (1..=n)
                    .map(|i| {
                        json!({"number": i, "title": format!("pr {i}"), "draft": false,
                               "user": {"login": "me", "type": "User"},
                               "head": {"ref": format!("b{i}"), "sha": HEAD}})
                    })
                    .collect(),
            )),
            "/repos/test/fixture/issues" => ok(json!([])),
            p if p.ends_with("/comments") => {
                let i = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                if i < k {
                    ok(json!([]))
                } else {
                    if delay && i > k {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    (status, headers.clone(), body.clone())
                }
            }
            p if p.ends_with("/reviews") => ok(json!([])),
            p if p.starts_with("/repos/test/fixture/pulls/") => {
                ok(json!({"mergeable_state": "clean"}))
            }
            _ => (404, vec![], "{}".into()),
        }
    })
}

/// A body that starts with `text` and is padded with `x` up to `len` bytes.
fn padded(text: &str, len: usize) -> String {
    format!("{text}{}", "x".repeat(len - text.len()))
}

fn all_comment_hits(api: &FakeRoutes) -> usize {
    api.hits()
        .iter()
        .filter(|h| h.contains("/comments?"))
        .count()
}

const SKIP_TEXT: &str = "no further comment read was started";

/// A rate limit answer (429; 403 with `Retry-After`; 403 with an exhausted limit) stops every comment read that has
/// not started: at most `k` plus the 15 other reads in flight (16 in parallel) reach the server, the rest is `?`.
#[test]
fn after_a_rate_limit_no_further_comment_read_starts_and_the_rest_is_unknown() {
    const N: u64 = 60;
    const K: usize = 3;
    type Variant = (u16, Vec<(String, String)>, String);
    let h = |k: &str, v: &str| vec![(k.to_string(), v.to_string())];
    let variants: Vec<Variant> = vec![
        (429, vec![], "{}".into()),
        (403, h("retry-after", "60"), "{}".into()),
        (403, h("x-ratelimit-remaining", "0"), "{}".into()),
        // a secondary limit without headers: only the body says so (as in Go)
        (
            403,
            vec![],
            r#"{"message":"You have exceeded a secondary Rate Limit. Please wait."}"#.into(),
        ),
        (
            403,
            vec![],
            r#"{"message":"You have triggered an abuse detection mechanism."}"#.into(),
        ),
        // bodies of 4096 bytes and more: the first 4096 bytes decide (no cut, no drop), also inside a multibyte character
        (403, vec![], padded("rate limit", 5063)),
        (403, vec![], padded("rate limit", 4096)),
        (
            403,
            vec![],
            format!(
                "{}{}",
                padded("abuse detection", 4093),
                "\u{e9}".repeat(300)
            ),
        ),
    ];
    for (status, headers, body) in variants {
        let api = forge_rate(N, K, status, headers.clone(), body.clone(), true);
        let o = run_review(&api, &["--json"]);
        assert_eq!(
            o.status.code(),
            Some(0),
            "{status} {headers:?}: {}{}",
            out(&o),
            err(&o)
        );
        let h = all_comment_hits(&api);
        assert!(
            (K..=K + 15).contains(&h),
            "{status} {headers:?}: {h} comment reads reached the server"
        );
        let prs = prs_json(&o);
        assert_eq!(prs.len() as u64, N);
        let label = |p: &Value| p["review"].as_str().unwrap().to_string();
        let no_review = prs.iter().filter(|p| label(p) == "no-review").count();
        let unknown: Vec<&Value> = prs.iter().filter(|p| label(p) == "unknown").collect();
        assert!(
            no_review < K,
            "only PRs with both lists read before the limit have a complete result"
        );
        assert_eq!(no_review + unknown.len(), N as usize, "never another state");
        let skipped = unknown
            .iter()
            .filter(|p| {
                p["review_state"]["read_error"]
                    .as_str()
                    .unwrap()
                    .contains(SKIP_TEXT)
            })
            .count();
        assert_eq!(
            skipped,
            N as usize - h,
            "every read that was not sent is skipped: {h} sent"
        );
        assert!(skipped > 0);
        for p in unknown.iter().filter(|p| {
            !p["review_state"]["read_error"]
                .as_str()
                .unwrap()
                .contains(SKIP_TEXT)
        }) {
            let e = p["review_state"]["read_error"].as_str().unwrap();
            assert!(
                e.contains("rate limit reached"),
                "a limited read says so: {e}"
            );
        }
        assert!(unknown
            .iter()
            .all(|p| p["review_state"]["decisive"].is_null()));
        // the text: `?`, one notice for the run, one for the repository with the reads that did fail
        let api = forge_rate(N, K, status, headers.clone(), body.clone(), true);
        let o = run_review(&api, &[]);
        assert_eq!(o.status.code(), Some(0));
        let t = out(&o);
        let h = all_comment_hits(&api);
        let notices = t
            .split("\n\n")
            .find(|b| b.starts_with("Notices ("))
            .unwrap();
        assert!(notices.starts_with("Notices (2)\n"), "{notices}");
        assert!(
            notices.contains(&format!(
                "rate limit reached, {} reads skipped",
                N as usize - h
            )),
            "{h}: {notices}"
        );
        assert!(
            (h - (K - 1)..=h).any(|count| {
                let plural = if count == 1 { "" } else { "s" };
                notices.contains(&format!(
                    "repo: review state not read for {count} pull request{plural} (#"
                ))
            }),
            "{h}: {notices}"
        );
        assert!(
            !notices.contains(SKIP_TEXT),
            "the skipped reads are named once: {notices}"
        );
        let text = flat(&t);
        assert!(
            text.contains(&format!("\nreviews: {N} ?\n"))
                || (1..K).any(|complete| text.contains(&format!(
                    "\nreviews: {complete} no-review, {} ?\n",
                    N as usize - complete
                ))),
            "{t}"
        );
    }
}

#[test]
fn a_forbidden_answer_without_a_rate_limit_does_not_stop_the_reads() {
    let bodies = [
        r#"{"message":"Resource not accessible by integration"}"#.to_string(),
        // the words come after the first 4096 bytes: not seen (as in Go)
        format!("{}rate limit", padded("{", 4096)),
    ];
    for plain in bodies {
        let api = forge_rate(20, 1, 403, vec![], plain.clone(), false);
        let o = run_review(&api, &["--json"]);
        assert_eq!(o.status.code(), Some(0));
        assert_eq!(all_comment_hits(&api), 20, "every pull request is read");
        for p in prs_json(&o) {
            let e = p["review_state"]["read_error"].as_str().unwrap();
            assert!(e.contains("permission") && !e.contains(SKIP_TEXT), "{e}");
        }
        let t = out(&run_review(
            &forge_rate(20, 1, 403, vec![], plain, false),
            &[],
        ));
        assert!(!t.contains("rate limit"), "{t}");
    }
}

/// The stop is for the whole run: reads of other repositories do not start either.
#[test]
fn the_rate_limit_stop_covers_every_repository_of_the_run() {
    use stw::auth::TokenSource;
    use stw::github::OpenPr;
    use stw::status::{collect_local, StatusOpts};
    use stw::status_review::{rate_limit_notice, read_reviews};
    let fx = status_fixture();
    let root = fx.path.clone();
    let api = forge_rate_any();
    let client = stw::github::Client::with_base(TOKEN.into(), TokenSource::Env, api.url.clone());
    let repo = |name: &str, slug: &str| {
        let rr = stw::repo::RepoRef {
            name: name.into(),
            path: root.clone(),
        };
        let mut s = collect_local(&rr, &root, &StatusOpts::default(), None);
        s.slug = Some(slug.into());
        s.pr_read = true;
        s.prs = (1..=20u64)
            .map(|n| OpenPr {
                number: n,
                title: format!("pr {n}"),
                head: format!("b{n}"),
                head_sha: HEAD.into(),
                head_repo: slug.into(),
                base: String::new(),
                base_sha: String::new(),
                retarget: None,
                retarget_reason: None,
                default_branch: String::new(),
                draft: false,
                author: "me".into(),
                bot: false,
                review: None,
                merge_state: None,
            })
            .collect();
        s
    };
    let list = read_reviews(
        vec![repo("one", "test/one"), repo("two", "test/two")],
        &client,
    );
    assert!(client.rate_limited());
    let h = api.hits();
    assert!(h.len() <= 16 && !h.is_empty(), "{h:?}");
    assert!(
        h.iter().all(|l| l.contains("/repos/test/one/")),
        "no read of the second repository started: {h:?}"
    );
    assert!(list[1]
        .prs
        .iter()
        .all(|p| p.review.as_ref().unwrap().skipped));
    assert!(list[0].prs.iter().all(|p| p.review.is_some()));
    let n = 40 - h.len();
    assert_eq!(
        rate_limit_notice(&list),
        Some(stw::status::Notice {
            code: "rate-limited",
            source: "reviews",
            repos: vec![],
            repo_path: None,
            message: format!("rate limit reached, {n} reads skipped (review state ?)"),
            count: n,
        })
    );
}

/// Every comment read answers 429; the later ones wait so that the stop is seen before a read can start.
fn forge_rate_any() -> FakeRoutes {
    let seen = std::sync::atomic::AtomicUsize::new(0);
    FakeRoutes::start(move |_, _| {
        if seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        (429, vec![], "{}".into())
    })
}

/// A rate limit seen by any other request of the run (the merge state of a pull request, the issue list) stops the
/// comment reads too: none starts and every pull request is `?`, skipped.
#[test]
fn a_rate_limit_on_another_read_stops_the_comment_reads() {
    for limited in ["/repos/test/fixture/pulls/", "/repos/test/fixture/issues"] {
        let api = FakeRoutes::start(move |path, _| {
            if path.starts_with(limited) && !path.ends_with("/comments") {
                return (429, vec![], "{}".into());
            }
            let body = match path {
                "/repos/test/fixture/pulls" => json!([
                    {"number": 1, "title": "one", "draft": false, "user": {"login": "me", "type": "User"},
                     "head": {"ref": "b1", "sha": HEAD}},
                    {"number": 2, "title": "two", "draft": false, "user": {"login": "me", "type": "User"},
                     "head": {"ref": "b2", "sha": HEAD}}]),
                "/repos/test/fixture/issues" => json!([]),
                p if p.ends_with("/comments") => json!([]),
                _ => json!({"mergeable_state": "clean"}),
            };
            (200, vec![], body.to_string())
        });
        let o = run_review(&api, &["--json"]);
        assert_eq!(
            o.status.code(),
            Some(0),
            "{limited}: {}{}",
            out(&o),
            err(&o)
        );
        assert_eq!(all_comment_hits(&api), 0, "{limited}: {:?}", api.hits());
        for p in prs_json(&o) {
            assert_eq!(p["review"], "unknown", "{limited}: {p}");
            assert!(p["review_state"]["read_error"]
                .as_str()
                .unwrap()
                .contains(SKIP_TEXT));
        }
        let t = out(&run_review(&api, &[]));
        assert!(
            t.contains("rate limit reached, 2 reads skipped"),
            "{limited}: {t}"
        );
    }
}

/// The notices of `--review` in the JSON: a failed comment read (`review-not-read`, count = pull requests, cause in
/// the message) and the stop after a rate limit (`rate-limited`, count = reads skipped), in the order of the text.
#[test]
fn the_review_notices_are_in_the_json_with_code_count_and_the_text_order() {
    let st = |c: u16| Answer::Status(c, vec![]);
    let api = forge(
        vec![(1, HEAD, "one"), (2, HEAD, "two"), (3, HEAD, "three")],
        vec![(1, st(403)), (2, st(404)), (3, st(500))],
    );
    let o = run_review(&api, &["--json"]);
    let v = json_of(&o);
    let n = v["notices"].as_array().unwrap();
    assert_eq!(n.len(), 1, "{v}");
    assert_eq!(n[0]["code"], "review-not-read");
    assert_eq!(n[0]["source"], "reviews");
    assert_eq!(n[0]["count"], 3);
    let name = v["data"]["repos"][0]["repo"].as_str().unwrap();
    assert_eq!(n[0]["repos"], json!([name]));
    let text = out(&run_review(&api, &[]));
    let block = text
        .split("\n\n")
        .find(|b| b.starts_with("Notices ("))
        .unwrap();
    assert_eq!(
        block,
        format!("Notices (1)\n  {}", n[0]["message"].as_str().unwrap())
    );
    // the rate limit: the repository notice first, the run notice after it
    let api = forge_rate(60, 3, 429, vec![], "{}".into(), true);
    let v = json_of(&run_review(&api, &["--json"]));
    let n = v["notices"].as_array().unwrap();
    let codes: Vec<&str> = n.iter().map(|x| x["code"].as_str().unwrap()).collect();
    assert_eq!(codes, ["review-not-read", "rate-limited"], "{v}");
    assert_eq!(n[1]["repos"], json!([]));
    let skipped = n[1]["count"].as_u64().unwrap();
    assert!(
        n[1]["message"]
            .as_str()
            .unwrap()
            .contains(&format!("{skipped} reads skipped")),
        "{}",
        n[1]
    );
    let text = out(&run_review(
        &forge_rate(60, 3, 429, vec![], "{}".into(), true),
        &[],
    ));
    assert!(text.contains("Notices (2)\n"), "{text}");
    // the timeout names the cause in the message of the same code
    let api = FakeRoutes::start(|path, _| {
        if let Some(b) = ci_docs(path) {
            return (200, vec![], b);
        }
        if path.ends_with("/comments") {
            std::thread::sleep(std::time::Duration::from_secs(3));
            return (200, vec![], "[]".into());
        }
        let body = match path {
            "/repos/test/fixture/pulls" => json!([
                {"number": 1, "title": "one", "draft": false, "user": {"login": "me", "type": "User"},
                 "head": {"ref": "b1", "sha": HEAD}}]),
            "/repos/test/fixture/issues" => json!([]),
            _ => json!({"mergeable_state": "clean"}),
        };
        (200, vec![], body.to_string())
    });
    let v = json_of(&run_review(&api, &["--json", "--timeout", "1s"]));
    let n = v["notices"].as_array().unwrap();
    assert_eq!(n[0]["code"], "review-not-read", "{v}");
    assert!(n[0]["message"]
        .as_str()
        .unwrap()
        .contains("--timeout of 1s"));
}

#[test]
fn a_review_author_is_escaped_once_in_the_evidence() {
    let body = review("CLEAR", HEAD, PATCH, 1);
    let api = forge(
        vec![(1, HEAD, "one")],
        vec![(
            1,
            Answer::Comments(vec![
                comment(1, "boss\u{1b}[31m\u{202e}", "OWNER", &body),
                comment(2, "stranger\u{1b}[32m", "NONE", &body),
            ]),
        )],
    );
    let text = out(&run_review(&api, &["--long"]));
    assert!(
        text.contains("comment 1001 of boss\\u{1b}[31m\\u{202e} at"),
        "{text}"
    );
    assert!(
        text.contains("comment 1002 of stranger\\u{1b}[32m"),
        "{text}"
    );
    assert!(!text.contains(['\u{1b}', '\u{202e}']), "{text:?}");
}

#[test]
fn long_base_names_are_cut_in_hints_and_complete_in_json() {
    let base = "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
    let default = "yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy";
    let api = forge_hints(vec![(1, false, base, default)], vec![(1, clear_for(1))]);
    let text = out(&run_review(&api, &["--long"]));
    assert!(
        text.contains(&format!(
            "the base is {}…, the default branch is {}…",
            "x".repeat(100),
            "y".repeat(100)
        )),
        "{text}"
    );
    let json = prs_json(&run_review(&api, &["--json"]));
    assert_eq!(json[0]["base"], json!(base));
    assert_eq!(json[0]["default_branch"], json!(default));
}

#[test]
fn truncated_review_branch_json_keeps_no_display_marker() {
    let head = format!("{}\u{202e}suffix", "x".repeat(199));
    let value = stw::status_review::esc_opt_cut(&head, 200);
    assert_eq!(value, json!(format!("{}\\u{{202e}}", "x".repeat(199))));
}
