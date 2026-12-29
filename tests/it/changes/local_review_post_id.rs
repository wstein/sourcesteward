//! `stw review post [ID]`: the optional Change ID checks that the head belongs to that Change.
use std::{path::Path, process::Command};

use serde_json::Value;

use super::change::{commit, fixture, git, json as change, start};

fn review(repo: &Path, args: &[&str], exit: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(repo)
        .env_remove("STW_MODEL")
        .arg("review")
        .args(args)
        .args(["--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(exit), "{args:?} {output:?}");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {output:?}"))
}

fn as_agent<'a>(agent: &'a str, args: &[&'a str]) -> Vec<&'a str> {
    let mut all = args.to_vec();
    all.extend(["--as", agent]);
    all
}

/// A saved Change with a review request, and a second Change that records the same head.
fn shared_head(repo: &Path) -> (String, String, String, std::path::PathBuf) {
    let (a, worktree) = start(repo);
    let head = commit(&worktree, "notes.txt", "first\n", "Work one");
    change(&worktree, &["save", &a], 0);
    review(repo, &as_agent("terra", &["start", &a]), 0);
    let (b, other) = start(repo);
    git(&other, &["checkout", "--detach", &head]);
    change(&other, &["save", &b], 0);
    (a, b, head, worktree)
}

const VOTE: [&str; 2] = ["--vote", "Code-Review=+1"];

fn post(repo: &Path, id: Option<&str>, head: &str, extra: &[&str], exit: i32) -> Value {
    let mut args = vec!["post"];
    args.extend(id);
    args.extend(["--head", head]);
    args.extend(VOTE);
    args.extend(extra);
    review(repo, &as_agent("sol", &args), exit)
}

#[test]
fn a_head_that_is_not_in_the_named_change_is_refused_with_exit_2() {
    let fx = fixture();
    let (a, _, head, _) = shared_head(&fx.path);
    let (c, worktree) = start(&fx.path);
    commit(&worktree, "other.txt", "x\n", "Other");
    change(&worktree, &["save", &c], 0);
    let meta = format!("refs/stw/review/{a}/meta");
    let before = git(&fx.path, &["rev-parse", &meta]);
    let refused = post(&fx.path, Some(&c), &head, &[], 2);
    assert_eq!(refused["code"], "head-not-in-change");
    let text = refused["message"].as_str().unwrap();
    assert!(text.contains(&c) && text.contains(&head), "{text}");
    assert_eq!(git(&fx.path, &["rev-parse", &meta]), before);
}

#[test]
fn the_id_also_decides_a_branch_whose_head_two_changes_record() {
    let fx = fixture();
    let (a, _, head, _) = shared_head(&fx.path);
    let branch = format!("refs/heads/{a}/1");
    git(&fx.path, &["update-ref", &branch, &head]);
    let ambiguous = post(&fx.path, None, &branch, &[], 1);
    assert_eq!(ambiguous["code"], "ambiguous-change");
    let posted = post(&fx.path, Some(&a), &branch, &[], 0);
    assert_eq!(posted["entry"]["subject"], format!("change:{a}"));
    assert_eq!(posted["entry"]["head"], head);
}

#[test]
fn the_id_decides_a_head_that_two_changes_record() {
    let fx = fixture();
    let (a, b, head, _) = shared_head(&fx.path);
    let meta = format!("refs/stw/review/{a}/meta");
    let before = git(&fx.path, &["rev-parse", &meta]);
    let refused = post(&fx.path, None, &head, &[], 1);
    assert_eq!(refused["code"], "ambiguous-change");
    let text = refused["message"].as_str().unwrap();
    assert!(text.contains(&a) && text.contains(&b), "{text}");
    assert_eq!(git(&fx.path, &["rev-parse", &meta]), before);
    let posted = post(&fx.path, Some(&a), &head, &[], 0);
    assert_eq!(posted["entry"]["subject"], format!("change:{a}"));
    assert_ne!(git(&fx.path, &["rev-parse", &meta]), before);
}

#[test]
fn an_abandoned_change_on_the_same_head_still_needs_the_id() {
    let fx = fixture();
    let (a, b, head, _) = shared_head(&fx.path);
    change(&fx.path, &["abandon", &b], 0);
    let refused = post(&fx.path, None, &head, &[], 1);
    assert_eq!(refused["code"], "ambiguous-change");
    let text = refused["message"].as_str().unwrap();
    assert!(text.contains(&a) && text.contains(&b), "{text}");
    let posted = post(&fx.path, Some(&a), &head, &[], 0);
    assert_eq!(posted["entry"]["subject"], format!("change:{a}"));
}

/// Make ordinary records for the read boundary without starting a worktree
/// or spawning Git twice per Change. The fixture keeps its own loose refs.
fn fill_records(repo: &Path, namespace: &str, count: usize) {
    use std::fmt::Write as _;

    let db = gix::open(repo).unwrap();
    let tip = git(repo, &["rev-parse", "HEAD"]);
    let mut packed = String::new();
    for n in 0..count {
        let id = format!("G{n:012}");
        let record = serde_json::json!({"schema":1,"id":id,"facts":[
            {"k":"name","at":1,"v":"saved"},
            {"k":"status","at":1,"v":if namespace == "changes" {"open"} else {"abandoned"}},
            {"k":"base","at":1,"v":tip,"why":"start","rev":"HEAD"}
        ]});
        let blob = db.write_blob(record.to_string().as_bytes()).unwrap();
        writeln!(packed, "{tip} refs/stw/{namespace}/{id}/head").unwrap();
        writeln!(packed, "{blob} refs/stw/{namespace}/{id}/meta").unwrap();
    }
    std::fs::write(repo.join(".git/packed-refs"), packed).unwrap();
}

#[test]
fn closed_changes_do_not_use_the_open_limit_but_still_compete_for_a_head() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let head = commit(&ws, "notes.txt", "first\n", "Work one");
    change(&ws, &["save", &id], 0);
    fill_records(&fx.path, "recovery", 2000);
    review(&fx.path, &as_agent("terra", &["start", &id]), 0);
    let competing = "refs/stw/recovery/G000000001999/head";
    git(&fx.path, &["update-ref", competing, &head]);
    let meta = format!("refs/stw/review/{id}/meta");
    let before = git(&fx.path, &["rev-parse", &meta]);
    let refused = review(&fx.path, &as_agent("terra", &["start", &id]), 1);
    assert_eq!(refused["code"], "ambiguous", "{refused}");
    assert_eq!(git(&fx.path, &["rev-parse", &meta]), before);
}

#[test]
fn the_review_read_limit_accepts_2000_open_changes_and_refuses_one_more() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "notes.txt", "first\n", "Work one");
    change(&ws, &["save", &id], 0);
    fill_records(&fx.path, "changes", 1999);
    review(&fx.path, &as_agent("terra", &["start", &id]), 0);
    let meta = format!("refs/stw/review/{id}/meta");
    let before = git(&fx.path, &["rev-parse", &meta]);
    super::change_id_length::record(&fx, "G000000001999");
    let refused = review(&fx.path, &as_agent("terra", &["start", &id]), 3);
    assert_eq!(refused["code"], "incomplete", "{refused}");
    assert_eq!(refused["message"], "too many Changes to read", "{refused}");
    assert_eq!(git(&fx.path, &["rev-parse", &meta]), before);
}

#[test]
fn an_old_record_without_stored_numbers_names_the_migration() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "first", "one\n", "First");
    change(&ws, &["save", &id], 0);
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    commit(&ws, "second", "two\n", "Second");
    change(&ws, &["save", &id], 0);
    let other = git(&ws, &["rev-parse", "HEAD"]);
    change(&fx.path, &["repair", &id, "--discard-head", &other], 0);

    // An older writer recorded the discard before numbering patch sets.
    let mut record = super::change::record(&fx, &id);
    record.as_object_mut().unwrap().remove("current");
    for fact in record["facts"].as_array_mut().unwrap() {
        let fields = fact.as_object_mut().unwrap();
        fields.remove("number");
        fields.remove("legacy_numbers");
    }
    let repo = gix::open(&fx.path).unwrap();
    let install = |doc: &Value| {
        let meta = repo.write_blob(doc.to_string().as_bytes()).unwrap();
        git(
            &fx.path,
            &[
                "update-ref",
                &format!("refs/stw/changes/{id}/meta"),
                &meta.to_string(),
            ],
        );
    };
    // Without frozen numbers the discarded patch becomes number 1.
    // The marker from today's writer would point to that discarded patch.
    install(&record);
    let broken = review(&fx.path, &as_agent("terra", &["status", &id]), 3);
    assert_eq!(broken["error"]["code"], "incomplete", "{broken}");
    assert!(
        broken["error"]["message"]
            .as_str()
            .unwrap()
            .contains("invalid current patch set"),
        "{broken}"
    );
    let refused = review(&fx.path, &as_agent("terra", &["status", &id]), 1);
    assert_eq!(
        refused["error"]["code"], "record-migration-required",
        "{refused}"
    );
    assert!(
        refused["error"].to_string().contains("WI-0341"),
        "{refused}"
    );
}

#[test]
fn a_numbered_record_still_refuses_a_discarded_patch_set() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "first", "one\n", "First");
    change(&ws, &["save", &id], 0);
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    commit(&ws, "second", "two\n", "Second");
    change(&ws, &["save", &id], 0);
    let other = git(&ws, &["rev-parse", "HEAD"]);
    change(&fx.path, &["repair", &id, "--discard-head", &other], 0);
    let status = review(&fx.path, &as_agent("terra", &["status", &id]), 0);
    let versions = status["data"]["items"][0]["patch_sets"].as_array().unwrap();
    let discarded = versions.iter().find(|ps| ps["head"] == other).unwrap();
    assert_eq!(discarded["discarded"], true, "{status}");
    let number = discarded["number"].as_u64().unwrap().to_string();
    let refused = review(
        &fx.path,
        &as_agent("terra", &["start", &id, "--ps", &number]),
        1,
    );
    assert_eq!(refused["code"], "discarded", "{refused}");
    let current = versions.iter().find(|ps| ps["discarded"] == false).unwrap()["number"]
        .as_u64()
        .unwrap()
        .to_string();
    review(
        &fx.path,
        &as_agent("terra", &["start", &id, "--ps", &current]),
        0,
    );
}

#[test]
fn id_spellings_match_review_check_and_historical_needs_the_flag() {
    let fx = fixture();
    let (id, worktree) = start(&fx.path);
    let old = commit(&worktree, "notes.txt", "first\n", "Work one");
    change(&worktree, &["save", &id], 0);
    review(&fx.path, &as_agent("terra", &["start", &id]), 0);
    let new = commit(&worktree, "new", "new\n", "New work");
    change(&worktree, &["save", &id], 0);
    git(&fx.path, &["branch", "review-tip", &new]);
    let posted = post(&fx.path, Some("refs/heads/review-tip"), &new, &[], 0);
    assert_eq!(posted["entry"]["subject"], format!("change:{id}"));
    assert_eq!(posted["entry"]["head"], new);
    let lower = id.to_lowercase();
    let prefixed = format!("change:{id}");
    for spelling in [&id, &lower, &prefixed] {
        post(&fx.path, Some(spelling), &new, &[], 0);
    }
    assert_eq!(
        post(&fx.path, Some(&id), &old, &[], 1)["code"],
        "review-head-moved"
    );
    post(&fx.path, Some(&id), &old, &["--historical"], 0);
    let (other, other_ws) = start(&fx.path);
    commit(&other_ws, "o.txt", "o\n", "O");
    change(&other_ws, &["save", &other], 0);
    assert_eq!(
        post(&fx.path, Some(&other), &old, &["--historical"], 2)["code"],
        "head-not-in-change"
    );
    assert_eq!(
        post(&fx.path, Some("zzzzzzzz"), &new, &[], 1)["code"],
        "not-a-change"
    );
}

#[test]
fn astra_explicit_address_disambiguates_shared_head() {
    let fx = fixture();
    let (a, _, head, _) = shared_head(&fx.path);
    let posted = post(&fx.path, None, &format!("{a}/1"), &[], 0);
    assert_eq!(posted["entry"]["subject"], format!("change:{a}"));
    assert_eq!(posted["entry"]["head"], head);
}

#[test]
fn astra_comment_address_disambiguates_shared_head() {
    let fx = fixture();
    let (a, _, _, _) = shared_head(&fx.path);
    let id = format!("{a}/1");
    let comment = review(
        &fx.path,
        &as_agent(
            "sol",
            &[
                "comment",
                "--head",
                &id,
                "--file",
                "notes.txt",
                "--line",
                "1",
                "--text",
                "Test",
                "--severity",
                "blocking",
            ],
        ),
        0,
    );
    let key = comment["data"]["items"][0]["changes"][0]["finding"]["id"]
        .as_str()
        .unwrap();
    let _resolved = review(
        &fx.path,
        &as_agent(
            "sol",
            &[
                "resolve",
                "--head",
                &id,
                key,
                "--withdrawn",
                "--note",
                "Withdraw",
            ],
        ),
        0,
    );
}
