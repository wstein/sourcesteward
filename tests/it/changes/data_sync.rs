//! `stw push --data` and `stw data fetch` against a local bare remote (the integration test of the P0 spike
//! questions: records go out and come in without a branch; GitHub itself is not asked).
use std::path::{Path, PathBuf};

use serde_json::json;

use super::change::{fixture, git};
use super::data_store::data;
use crate::common::Fx;

/// A bare remote and two clones of it, each with an identity of its own (fixture data of a throwaway repo).
fn pair() -> (tempfile::TempDir, PathBuf, Fx, PathBuf) {
    let remote = tempfile::tempdir().unwrap();
    let bare = remote.path().join("origin.git");
    std::fs::create_dir(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare"]);
    git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let one = fixture();
    one.set_origin_url(bare.to_str().unwrap());
    git(&one.path, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
    let two = remote.path().join("second");
    git(
        remote.path(),
        &["clone", "-q", bare.to_str().unwrap(), two.to_str().unwrap()],
    );
    for dir in [&one.path, &two] {
        git(dir, &["config", "user.name", "Fixture"]);
        git(dir, &["config", "user.email", "fixture@example.test"]);
    }
    (remote, bare, one, two)
}

fn remote_refs(bare: &Path) -> String {
    git(bare, &["for-each-ref", "--format=%(refname)", "refs/stw/"])
}

#[test]
fn a_long_data_push_reports_the_refused_ref_and_the_error_from_git_first() {
    let (_keep, _bare, fx, _two) = pair();
    data(&fx.path, &["append", "decisions", "D-1"], "{}");
    let bin = crate::common::tempdir();
    let path = super::change::fake_git(
        bin.path(),
        r#"case "$*" in *" push "*)
        for i in $(seq 1 200); do printf '=\trefs/stw/data/decisions/D-%s\t[up to date]\n' "$i"; done
        printf '!\trefs/stw/data/decisions/D-1:refs/stw/data/decisions/D-1\t[remote rejected]\n'
        echo "remote: quota exceeded" >&2
        exit 1;;
    esac"#,
    );
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("PATH", path)
        .args(["push", "--data", "--json"])
        .output()
        .unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(result.status.code(), Some(1), "{doc}");
    assert_eq!(doc["error"]["code"], "failed", "{doc}");
    let message = doc["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("quota exceeded") && message.contains("D-1:"),
        "{doc}"
    );
}

#[test]
fn records_are_sent_only_by_an_explicit_push_and_only_the_public_ones() {
    let (_keep, bare, one, _two) = pair();
    data(
        &one.path,
        &["append", "backlog", "K7M39QW2X4TB0"],
        r#"{"state":"landed"}"#,
    );
    data(&one.path, &["append", "decisions", "D-1"], "{}");
    data(&one.path, &["append", "dayboard", "today"], "{}");
    data(&one.path, &["append", "conflicts", "K7M39QW2X4TB0"], "{}");
    assert_eq!(remote_refs(&bare), "", "an append never sends");
    let (code, doc) = data(&one.path, &["push", "--data"], "");
    assert_eq!(code, 0, "{doc}");
    assert_eq!(
        remote_refs(&bare),
        "refs/stw/data/backlog/K7M39QW2X4TB0\nrefs/stw/data/decisions/D-1"
    );
    assert_eq!(
        doc["pushed"],
        json!(["backlog/K7M39QW2X4TB0", "decisions/D-1"]),
        "{doc}"
    );
    assert_eq!(
        git(&bare, &["branch", "--list"]).lines().count(),
        1,
        "no branch was made"
    );
    // nothing new: the second push has nothing to send
    let (code, doc) = data(&one.path, &["push", "--data"], "");
    assert_eq!((code, &doc["outcome"]), (0, &json!("done")), "{doc}");
}

#[test]
fn a_fetch_brings_records_in_without_branches_or_staging_refs() {
    let (_keep, _bare, one, two) = pair();
    data(&one.path, &["append", "backlog", "B-1"], r#"{"n":1}"#);
    data(&one.path, &["push", "--data"], "");
    let before = git(&two, &["for-each-ref", "refs/heads", "refs/remotes"]);
    let (code, doc) = data(&two, &["fetch"], "");
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["schema_version"], 5);
    assert_eq!(doc["command"], "data fetch");
    assert_eq!(doc["writes"], json!(["local-refs"]));
    let item = &doc["data"]["items"][0];
    assert_eq!(item["repo"], ".");
    assert_eq!(item["remote"], "origin");
    assert_eq!(item["changes"], json!([]));
    assert_eq!(item["updated"], json!(["backlog/B-1"]), "{doc}");
    let (_, doc) = data(&two, &["read", "backlog", "B-1"], "");
    assert_eq!(doc["data"]["events"], json!([{"n": 1}]));
    assert_eq!(git(&two, &["for-each-ref", "refs/stw/data-incoming"]), "");
    assert_eq!(
        git(&two, &["for-each-ref", "refs/heads", "refs/remotes"]),
        before
    );
    let (_, doc) = data(&two, &["fetch"], "");
    assert_eq!(
        doc["data"]["items"][0]["updated"],
        json!([]),
        "a second fetch changes nothing: {doc}"
    );
}

#[test]
fn a_record_that_runs_ahead_is_kept_and_a_record_that_runs_behind_follows() {
    let (_keep, _bare, one, two) = pair();
    data(&one.path, &["append", "logbook", "2026-12"], r#"{"n":1}"#);
    data(&one.path, &["push", "--data"], "");
    data(&two, &["fetch"], "");
    // two is ahead by an unpushed event: a fetch keeps it
    data(&two, &["append", "logbook", "2026-12"], r#"{"n":2}"#);
    let (code, doc) = data(&two, &["fetch"], "");
    assert_eq!(
        (code, &doc["data"]["items"][0]["updated"]),
        (0, &json!([])),
        "{doc}"
    );
    let (_, doc) = data(&two, &["read", "logbook", "2026-12"], "");
    assert_eq!(doc["data"]["events"], json!([{"n": 1}, {"n": 2}]));
    // two sends it; one is behind and follows
    let (code, _) = data(&two, &["push", "--data"], "");
    assert_eq!(code, 0);
    let (_, doc) = data(&one.path, &["fetch"], "");
    assert_eq!(
        doc["data"]["items"][0]["updated"],
        json!(["logbook/2026-12"]),
        "{doc}"
    );
    let (_, doc) = data(&one.path, &["read", "logbook", "2026-12"], "");
    assert_eq!(doc["data"]["events"], json!([{"n": 1}, {"n": 2}]));
}

#[test]
fn two_events_at_the_same_place_are_refused_on_both_ways_and_nothing_moves() {
    let (_keep, bare, one, two) = pair();
    data(&one.path, &["append", "decisions", "D-9"], r#"{"n":0}"#);
    data(&one.path, &["push", "--data"], "");
    data(&two, &["fetch"], "");
    data(
        &one.path,
        &["append", "decisions", "D-9"],
        r#"{"who":"one"}"#,
    );
    data(&two, &["append", "decisions", "D-9"], r#"{"who":"two"}"#);
    let (code, _) = data(&one.path, &["push", "--data"], "");
    assert_eq!(code, 0);
    let remote_before = git(&bare, &["rev-parse", "refs/stw/data/decisions/D-9"]);
    let local_before = git(&two, &["rev-parse", "refs/stw/data/decisions/D-9"]);
    let (code, doc) = data(&two, &["push", "--data"], "");
    assert_ne!(code, 0, "{doc}");
    assert_eq!(doc["error"]["code"], "divergent-record", "{doc}");
    assert_eq!(
        git(&bare, &["rev-parse", "refs/stw/data/decisions/D-9"]),
        remote_before
    );
    let has_remote_object = || {
        std::process::Command::new("git")
            .current_dir(&two)
            .args(["cat-file", "-e", &remote_before])
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(!has_remote_object());
    let (code, doc) = data(&two, &["fetch"], "");
    assert!(has_remote_object());
    assert_eq!(code, 1, "{doc}");
    assert_eq!(doc["error"]["code"], "divergent-record", "{doc}");
    assert_eq!(doc["error"]["next"][0]["command"], "stw data list", "{doc}");
    assert_eq!(
        git(&two, &["rev-parse", "refs/stw/data/decisions/D-9"]),
        local_before
    );
    assert_eq!(git(&two, &["for-each-ref", "refs/stw/data-incoming"]), "");
}

#[test]
fn a_fetch_does_not_consume_or_remove_another_runs_staging_refs() {
    let (_keep, _bare, one, two) = pair();
    assert_eq!(data(&one.path, &["append", "backlog", "old"], "{}").0, 0);
    assert_eq!(data(&one.path, &["push", "--data"], "").0, 0);
    assert_eq!(data(&two, &["fetch"], "").0, 0);
    let old = git(&two, &["rev-parse", "refs/stw/data/backlog/old"]);
    let staged = "refs/stw/data-incoming/backlog/old";
    git(&two, &["update-ref", staged, &old]);
    assert_eq!(data(&one.path, &["append", "backlog", "new"], "{}").0, 0);
    assert_eq!(data(&one.path, &["push", "--data"], "").0, 0);
    let (code, doc) = data(&two, &["fetch"], "");
    assert_eq!(code, 0, "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["updated"],
        json!(["backlog/new"]),
        "{doc}"
    );
    assert_eq!(
        git(
            &two,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/stw/data-incoming/"
            ]
        ),
        staged
    );
}

#[test]
fn an_unknown_remote_is_refused() {
    let fx = fixture();
    let dir = crate::common::tempdir();
    fx.set_origin_url(dir.path().join("missing.git").to_str().unwrap());
    data(&fx.path, &["append", "backlog", "X"], "{}");
    for verb in ["fetch", "push"] {
        let (code, doc) = data(&fx.path, &[verb], "");
        assert_ne!(code, 0, "{verb}: {doc}");
        assert!(doc["error"]["code"].is_string(), "{doc}");
    }
}

#[test]
fn fetch_keeps_a_local_record_ahead_of_its_oversized_remote_ancestor() {
    let (_keep, _bare, one, two) = pair();
    let name = "refs/stw/data/backlog/old";
    assert_eq!(data(&one.path, &["append", "backlog", "old"], "{}").0, 0);
    super::data_store::legacy_large_event(&one.path, "old");
    assert_eq!(data(&one.path, &["push", "--data"], "").0, 0);
    // A legacy local history continued after the remote's last event.
    let remote_tip = git(&one.path, &["rev-parse", name]);
    git(&two, &["fetch", "-q", "origin", name]);
    git(&two, &["read-tree", &remote_tip]);
    std::fs::write(two.join("000003.json"), "{}\n").unwrap();
    git(&two, &["add", "000003.json"]);
    let tree = git(&two, &["write-tree"]);
    let local_tip = git(
        &two,
        &[
            "commit-tree",
            &tree,
            "-p",
            &remote_tip,
            "-m",
            "legacy advance",
        ],
    );
    git(&two, &["update-ref", name, &local_tip]);
    let (code, doc) = data(&two, &["fetch"], "");
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"]["items"][0]["updated"], json!([]), "{doc}");
    assert_eq!(doc["data"]["items"][0]["oversized"], json!([]), "{doc}");
    assert_eq!(git(&two, &["rev-parse", name]), local_tip);
}

#[test]
fn fetch_limits_the_total_event_bytes_of_each_record_and_reports_skips() {
    let (_keep, _bare, one, two) = pair();
    const LIMIT: usize = 1024 * 1024;
    fn event(bytes: usize) -> String {
        let overhead = serde_json::to_string_pretty(&json!({"x": ""}))
            .unwrap()
            .len()
            + 1;
        json!({"x": "x".repeat(bytes - overhead)}).to_string()
    }
    for (id, bytes) in [("below", LIMIT - 1), ("exact", LIMIT)] {
        let (code, doc) = data(&one.path, &["append", "backlog", id], &event(bytes));
        assert_eq!(code, 0, "{doc}");
    }
    // Two individually small events together exceed the record limit.
    let (code, doc) = data(
        &one.path,
        &["append", "backlog", "above"],
        &event(LIMIT / 2),
    );
    assert_eq!(code, 0, "{doc}");
    assert_eq!(data(&one.path, &["push", "--data"], "").0, 0);
    // Take the initial record, then refuse only its oversized advance.
    let (code, doc) = data(&two, &["fetch"], "");
    assert_eq!(code, 0, "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["updated"],
        json!(["backlog/above", "backlog/below", "backlog/exact"]),
        "{doc}"
    );
    assert_eq!(doc["data"]["items"][0]["oversized"], json!([]), "{doc}");
    let prior = git(&two, &["rev-parse", "refs/stw/data/backlog/above"]);
    super::data_store::legacy_large_event(&one.path, "above");
    assert_eq!(data(&one.path, &["append", "backlog", "other"], "{}").0, 0);
    assert_eq!(data(&one.path, &["push", "--data"], "").0, 0);
    let (code, doc) = data(&one.path, &["fetch"], "");
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"]["items"][0]["oversized"], json!([]), "{doc}");
    let (code, doc) = data(&two, &["fetch"], "");
    assert_eq!(code, 0, "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["updated"],
        json!(["backlog/other"]),
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["oversized"],
        json!(["backlog/above"]),
        "{doc}"
    );
    assert_eq!(
        git(&two, &["rev-parse", "refs/stw/data/backlog/above"]),
        prior
    );
    let records = git(
        &two,
        &["for-each-ref", "--format=%(refname)", "refs/stw/data/"],
    );
    for name in ["below", "exact", "other"] {
        assert!(
            records
                .lines()
                .any(|line| line == format!("refs/stw/data/backlog/{name}")),
            "{records}"
        );
    }
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&two)
        .args(["data", "fetch"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("backlog/above") && text.contains("1 MiB"),
        "{text}"
    );
    assert_eq!(git(&two, &["for-each-ref", "refs/stw/data-incoming"]), "");
}

#[test]
fn push_plans_without_writes_and_sends_only_the_default_branch() {
    let (_keep, bare, one, _) = pair();
    let old = git(&bare, &["rev-parse", "main"]);
    git(&one.path, &["commit", "--allow-empty", "-qm", "next"]);
    git(&one.path, &["tag", "local"]);
    git(&one.path, &["config", "push.followTags", "true"]);
    data(&one.path, &["append", "backlog", "X"], "{}");
    let (code, plan) = data(&one.path, &["push", "--dry-run", "--data"], "");
    assert_eq!(code, 0, "{plan}");
    assert_eq!(plan["repositories"][0]["records"], json!(["backlog/X"]));
    assert_eq!(plan["repositories"][0]["commits"][0]["clear"], false);
    assert_eq!(git(&bare, &["rev-parse", "main"]), old);
    assert_eq!(remote_refs(&bare), "");
    let (code, result) = data(&one.path, &["push"], "");
    assert_eq!(code, 0, "{result}");
    assert_eq!(
        git(&bare, &["rev-parse", "main"]),
        git(&one.path, &["rev-parse", "HEAD"])
    );
    assert_eq!(remote_refs(&bare), "");
    assert_eq!(git(&bare, &["tag"]), "");
}

fn add_local_child(one: &Fx, child_remote: &Path) {
    git(
        &one.path,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            child_remote.to_str().unwrap(),
            "child",
        ],
    );
    let sub = one.path.join("child");
    git(&sub, &["commit", "--allow-empty", "-qm", "child change"]);
    git(&one.path, &["add", "child"]);
    git(&one.path, &["commit", "-qm", "raise child"]);
}

fn check_child_history(checked_out: bool) {
    let (_keep, bare, one, _) = pair();
    let (_child, child_remote, _child_repo, _other) = pair();
    let parent_before = git(&bare, &["rev-parse", "main"]);
    add_local_child(&one, &child_remote);
    let sub = one.path.join("child");
    let peer = git(
        &sub,
        &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "peer"],
    );
    git(&sub, &["replace", "HEAD^", &peer]);
    if !checked_out {
        git(&one.path, &["submodule", "deinit", "-q", "--", "child"]);
    }
    let (code, doc) = data(&one.path, &["push", "--plan"], "");
    assert_ne!(code, 0, "{doc}");
    assert!(doc.to_string().contains("gitlink"), "{doc}");
    assert_eq!(git(&bare, &["rev-parse", "main"]), parent_before);
}

#[test]
fn push_checks_child_history_in_workspace() {
    check_child_history(true);
}

#[test]
fn push_checks_child_history_without_checkout() {
    check_child_history(false);
}

#[test]
fn push_checks_outgoing_history() {
    let (_keep, bare, one, _) = pair();
    let (_child, child_remote, _child_repo, _other) = pair();
    let parent_before = git(&bare, &["rev-parse", "main"]);
    add_local_child(&one, &child_remote);
    let original = git(&one.path, &["rev-parse", "HEAD"]);
    let sibling = git(
        &one.path,
        &[
            "commit-tree",
            "HEAD^1^{tree}",
            "-p",
            &parent_before,
            "-m",
            "peer",
        ],
    );
    git(&one.path, &["replace", &original, &sibling]);
    let (code, doc) = data(&one.path, &["push"], "");
    assert_ne!(code, 0, "{doc}");
    assert!(doc.to_string().contains("gitlink"), "{doc}");
    assert_eq!(git(&bare, &["rev-parse", "main"]), parent_before);
}

#[test]
fn push_all_checks_gitlinks_and_stops_before_the_parent_on_divergence() {
    let (_keep, bare, one, _) = pair();
    let (_child, child_remote, child, other) = pair();
    let parent_before = git(&bare, &["rev-parse", "main"]);
    add_local_child(&one, &child_remote);
    let (code, doc) = data(&one.path, &["push"], "");
    assert_ne!(code, 0, "{doc}");
    assert!(doc.to_string().contains("gitlink"), "{doc}");
    assert_eq!(git(&bare, &["rev-parse", "main"]), parent_before);
    let (code, doc) = data(&one.path, &["push", "--all", "--plan"], "");
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["repositories"][0]["repository"], "child");
    assert_eq!(git(&bare, &["rev-parse", "main"]), parent_before);
    assert_eq!(
        git(&child_remote, &["rev-parse", "main"]),
        git(&child.path, &["rev-parse", "main"])
    );
    git(&other, &["commit", "--allow-empty", "-qm", "diverged"]);
    git(&other, &["push", "-q", "origin", "main"]);
    let (code, doc) = data(&one.path, &["push", "--all"], "");
    assert_ne!(code, 0, "{doc}");
    assert_eq!(git(&bare, &["rev-parse", "main"]), parent_before);
    assert_eq!(
        git(&child_remote, &["rev-parse", "main"]),
        git(&other, &["rev-parse", "main"])
    );
}

#[test]
fn push_all_sends_children_before_their_parents_and_public_records_in_both() {
    let (_keep, bare, one, _) = pair();
    let (_child, child_remote, child, _) = pair();
    let sub = one.path.join("child");
    std::fs::rename(&child.path, &sub).unwrap();
    git(
        &one.path,
        &[
            "config",
            "-f",
            ".gitmodules",
            "submodule.child.path",
            "child",
        ],
    );
    git(
        &one.path,
        &[
            "config",
            "-f",
            ".gitmodules",
            "submodule.child.url",
            child_remote.to_str().unwrap(),
        ],
    );
    git(&sub, &["commit", "--allow-empty", "-qm", "child change"]);
    git(&one.path, &["add", ".gitmodules", "child"]);
    git(&one.path, &["commit", "-qm", "raise child"]);
    for dir in [&one.path, &sub] {
        let (code, doc) = data(dir, &["append", "decisions", "D-1"], "{}");
        assert_eq!(code, 0, "{doc}");
    }
    let (code, doc) = data(&one.path, &["push", "--all", "--data"], "");
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["writes"], json!(["remote-refs"]));
    assert_eq!(doc["repositories"][0]["branch_sent"], true);
    assert_eq!(
        doc["repositories"][0]["records_sent"],
        json!(["decisions/D-1"])
    );
    assert_eq!(doc["repositories"][1]["branch_sent"], true);
    for (dir, origin) in [(&one.path, &bare), (&sub, &child_remote)] {
        assert_eq!(
            git(origin, &["rev-parse", "main"]),
            git(dir, &["rev-parse", "main"])
        );
        assert_eq!(remote_refs(origin), "refs/stw/data/decisions/D-1");
    }
}

#[test]
fn removed_record_push_points_to_the_new_command() {
    let (_keep, bare, one, _) = pair();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&one.path)
        .args(["data", "push", "--remote", "origin", "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("stw push --data"),
        "{out:?}"
    );
    assert_eq!(remote_refs(&bare), "");
}

#[test]
fn push_after_landing_recognises_the_reviewed_head() {
    let (_keep, _, one, _) = pair();
    let (cid, _, head) = super::status_land_blockers::cleared(&one);
    super::change::json(&one.path, &["land", &cid], 0);
    let (code, plan) = data(&one.path, &["push", "--plan"], "");
    assert_eq!(code, 0, "{plan}");
    assert_eq!(plan["repositories"][0]["commits"][0]["id"], head);
    assert_eq!(
        plan["repositories"][0]["commits"][0]["clear"], true,
        "{plan}"
    );
}

#[test]
fn push_refuses_a_second_destination_and_a_rewritten_push_url() {
    let (_keep, bare, one, _) = pair();
    let (_other, destination, _, _) = pair();
    let before = git(&bare, &["rev-parse", "main"]);
    let second = git(&destination, &["rev-parse", "main"]);
    git(&one.path, &["commit", "--allow-empty", "-qm", "next"]);
    git(
        &one.path,
        &[
            "remote",
            "set-url",
            "--push",
            "origin",
            destination.to_str().unwrap(),
        ],
    );
    let (code, doc) = data(&one.path, &["push"], "");
    assert_eq!(code, 2, "{doc}");
    assert!(doc.to_string().contains("push URL"), "{doc}");
    assert_eq!(git(&bare, &["rev-parse", "main"]), before);
    assert_eq!(git(&destination, &["rev-parse", "main"]), second);
    git(
        &one.path,
        &[
            "remote",
            "set-url",
            "--add",
            "--push",
            "origin",
            bare.to_str().unwrap(),
        ],
    );
    assert_ne!(data(&one.path, &["push", "--plan"], "").0, 0);
}

#[test]
fn push_skips_a_branch_behind_origin_and_accepts_a_release_gitlink() {
    let (_keep, bare, one, _) = pair();
    let (_child, child_remote, child, other) = pair();
    let sub = one.path.join("child");
    std::fs::rename(&child.path, &sub).unwrap();
    git(
        &one.path,
        &[
            "config",
            "-f",
            ".gitmodules",
            "submodule.another-name.path",
            "child",
        ],
    );
    git(
        &one.path,
        &[
            "config",
            "-f",
            ".gitmodules",
            "submodule.another-name.url",
            child_remote.to_str().unwrap(),
        ],
    );
    git(&other, &["commit", "--allow-empty", "-qm", "ahead"]);
    git(&other, &["push", "-q", "origin", "main"]);
    git(&sub, &["fetch", "-q", "origin"]);
    git(&sub, &["checkout", "-q", "--detach", "origin/main"]);
    git(&one.path, &["add", ".gitmodules", "child"]);
    git(&one.path, &["commit", "-qm", "child on remote"]);
    let (code, doc) = data(&one.path, &["push", "--all"], "");
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["repositories"][0]["commits"], json!([]));
    assert_eq!(
        git(&bare, &["rev-parse", "main"]),
        git(&one.path, &["rev-parse", "HEAD"])
    );
    git(&sub, &["commit", "--allow-empty", "-qm", "release"]);
    git(&sub, &["push", "-q", "origin", "HEAD:refs/heads/release"]);
    git(&one.path, &["add", "child"]);
    git(&one.path, &["commit", "-qm", "on release"]);
    let linked = one.path.parent().unwrap().join("linked");
    git(
        &one.path,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.to_str().unwrap(),
        ],
    );
    let (code, doc) = data(&linked, &["push", "--plan"], "");
    assert_eq!(code, 0, "{doc}");
    git(&one.path, &["rm", "-qf", "child"]);
    assert!(one.path.join(".git/modules/another-name").is_dir());
    git(&one.path, &["commit", "-qm", "remove child"]);
    let (code, doc) = data(&one.path, &["push", "--all"], "");
    assert_eq!(code, 0, "{doc}");
}

#[test]
fn private_events_are_not_sent_and_a_failed_record_send_reports_the_branch() {
    let (_keep, bare, one, other) = pair();
    data(
        &one.path,
        &["append", "debt-ledger", "hidden"],
        r#"{"private":true}"#,
    );
    data(&one.path, &["append", "decisions", "X"], r#"{"n":1}"#);
    data(&other, &["append", "decisions", "X"], r#"{"n":2}"#);
    assert_eq!(data(&other, &["push", "--data"], "").0, 0);
    git(
        &one.path,
        &["commit", "--allow-empty", "-qm", "branch first"],
    );
    let (code, plan) = data(&one.path, &["push", "--plan", "--data"], "");
    assert_eq!(code, 0, "{plan}");
    assert_eq!(plan["repositories"][0]["records"], json!([]));
    assert_eq!(
        plan["repositories"][0]["blocked_records"],
        json!(["decisions/X"])
    );
    let (code, doc) = data(&one.path, &["push", "--data"], "");
    assert_eq!(code, 1, "{doc}");
    assert_eq!(doc["writes"], json!(["remote-refs"]), "{doc}");
    assert_eq!(doc["repositories"][0]["branch_sent"], true, "{doc}");
    assert_eq!(
        git(&bare, &["rev-parse", "main"]),
        git(&one.path, &["rev-parse", "main"])
    );
    assert_eq!(remote_refs(&bare), "refs/stw/data/decisions/X");
}

#[test]
fn push_names_withheld_records_without_printing_event_text() {
    let (_keep, bare, one, _) = pair();
    for key in ["sensitive-id-1", "sensitive-id-2"] {
        let (code, doc) = data(
            &one.path,
            &["append", "debt-ledger", key],
            r#"{"private":true,"text":"sensitive-detail"}"#,
        );
        assert_eq!(code, 0, "{doc}");
    }
    for flag in [Some("--plan"), None] {
        let mut args = vec!["push", "--data"];
        args.extend(flag);
        let (code, doc) = data(&one.path, &args, "");
        assert_eq!(code, 0, "{doc}");
        let withheld = &doc["repositories"][0]["withheld_records"];
        assert_eq!(withheld["count"], 2, "{doc}");
        assert_eq!(withheld["reason"], "private records", "{doc}");
        assert_eq!(withheld["option"], "--workspace-settings", "{doc}");
        assert_eq!(
            withheld["ids"],
            json!(["debt-ledger/sensitive-id-1", "debt-ledger/sensitive-id-2"]),
            "{doc}"
        );
        assert!(!doc.to_string().contains("sensitive-detail"), "{doc}");
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&one.path)
            .args(&args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let text = String::from_utf8_lossy(&result.stdout);
        assert!(
            text.contains("withheld: 2 private records")
                && text.contains("--workspace-settings")
                && text.contains("debt-ledger/sensitive-id-1")
                && text.contains("debt-ledger/sensitive-id-2"),
            "{text}"
        );
        assert!(!text.contains("sensitive-detail"), "{text}");
        assert_eq!(remote_refs(&bare), "");
    }
}

#[test]
fn push_private_data_requires_an_external_workspace_declaration_for_the_exact_target() {
    let (keep, bare, one, _) = pair();
    let (_other, other, _, _) = pair();
    let source = one.path.canonicalize().unwrap();
    let settings = keep.path().join("workspace-settings.json");
    let policy = |visibility: &str, url: &Path| {
        json!({"repositories":[{"path":source,"origin":url,"visibility":visibility}]}).to_string()
    };
    let (code, doc) = data(
        &one.path,
        &["append", "debt-ledger", "hidden"],
        r#"{"private":true,"text":"sensitive-detail"}"#,
    );
    assert_eq!(code, 0, "{doc}");
    let (_code, _) = data(
        &one.path,
        &["append", "debt-ledger", "hidden"],
        r#"{"state":"updated"}"#,
    );
    let local = one.path.join("workspace-settings.json");
    std::fs::write(&local, policy("private", &bare)).unwrap();
    let (code, doc) = data(&one.path, &["push", "--data"], "");
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["repositories"][0]["withheld_records"]["count"], 1);
    assert_eq!(remote_refs(&bare), "");
    let run = |file: &Path, plan: bool| {
        let mut args = vec![
            "push",
            "--data",
            "--workspace-settings",
            file.to_str().unwrap(),
        ];
        if plan {
            args.push("--dry-run")
        }
        data(&one.path, &args, "")
    };
    let (code, doc) = run(&local, false);
    assert_ne!(code, 0, "{doc}");
    assert_eq!(remote_refs(&bare), "");
    for content in [
        json!({"repositories":[]}).to_string(),
        policy("public", &bare),
        policy("private", &other),
    ] {
        std::fs::write(&settings, content).unwrap();
        let (code, doc) = run(&settings, false);
        assert_eq!(code, 0, "{doc}");
        assert_eq!(
            doc["repositories"][0]["withheld_records"]["count"], 1,
            "{doc}"
        );
        assert_eq!(
            doc["repositories"][0]["withheld_records"]["ids"],
            json!(["debt-ledger/hidden"])
        );
        assert!(!doc.to_string().contains("sensitive-detail"), "{doc}");
        assert_eq!(remote_refs(&bare), "");
    }
    std::fs::write(&settings, policy("private", &bare)).unwrap();
    let (code, doc) = run(&settings, true);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["repositories"][0]["withheld_records"]["count"], 0);
    assert_eq!(
        doc["repositories"][0]["records"],
        json!(["debt-ledger/hidden"])
    );
    assert_eq!(remote_refs(&bare), "");
    let (code, doc) = run(&settings, false);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(remote_refs(&bare), "refs/stw/data/debt-ledger/hidden");
}

#[test]
fn push_holds_private_records_back_in_every_public_category() {
    let (_keep, bare, one, _) = pair();
    let (code, doc) = data(
        &one.path,
        &["append", "decisions", "X"],
        r#"{"private":true,"text":"secret-event"}"#,
    );
    assert_eq!(code, 0, "{doc}");
    for category in ["changes", "backlog", "debt-ledger", "logbook"] {
        git(
            &one.path,
            &[
                "update-ref",
                &format!("refs/stw/data/{category}/X"),
                "refs/stw/data/decisions/X",
            ],
        );
    }
    for flag in [Some("--plan"), None] {
        let mut args = vec!["push", "--data"];
        args.extend(flag);
        let (code, doc) = data(&one.path, &args, "");
        assert_eq!(code, 0, "{doc}");
        let report = &doc["repositories"][0];
        assert_eq!(report["records"], json!([]), "{doc}");
        assert_eq!(report["withheld_records"]["count"], 5, "{doc}");
        assert_eq!(
            report["withheld_records"]["ids"],
            json!([
                "backlog/X",
                "changes/X",
                "debt-ledger/X",
                "decisions/X",
                "logbook/X"
            ])
        );
        assert!(!doc.to_string().contains("secret-event"));
        assert_eq!(remote_refs(&bare), "");
    }
}

#[test]
fn push_looks_for_a_private_event_in_every_parent_of_a_replaced_tree() {
    let (_keep, bare, one, _) = pair();
    let record = "refs/stw/data/debt-ledger/history";
    let (code, doc) = data(
        &one.path,
        &["append", "debt-ledger", "history"],
        r#"{"private":true,"text":"historical-secret"}"#,
    );
    assert_eq!(code, 0, "{doc}");
    let hidden = git(&one.path, &["rev-parse", record]);
    let (code, doc) = data(&one.path, &["append", "decisions", "public"], "{}");
    assert_eq!(code, 0, "{doc}");
    let tree = git(
        &one.path,
        &["rev-parse", "refs/stw/data/decisions/public^{tree}"],
    );
    let head = git(
        &one.path,
        &["commit-tree", &tree, "-p", &hidden, "-m", "replace tree"],
    );
    git(&one.path, &["update-ref", record, &head]);
    let (code, doc) = data(&one.path, &["push", "--data"], "");
    assert_eq!(code, 0, "{doc}");
    assert_eq!(remote_refs(&bare), "refs/stw/data/decisions/public");
    assert_eq!(
        doc["repositories"][0]["withheld_records"]["ids"],
        json!(["debt-ledger/history"])
    );
    assert!(!doc.to_string().contains("historical-secret"));
}

#[test]
fn push_rejects_settings_from_a_sibling_worktree_even_in_a_subdirectory() {
    let (keep, bare, one, _) = pair();
    data(
        &one.path,
        &["append", "debt-ledger", "hidden"],
        r#"{"private":true}"#,
    );
    let sibling = keep.path().join("sibling");
    git(
        &one.path,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            sibling.to_str().unwrap(),
        ],
    );
    let nested = sibling.join("policies");
    std::fs::create_dir(&nested).unwrap();
    let policy = nested.join("settings.json");
    std::fs::write(&policy,json!({"repositories":[{"path":one.path.canonicalize().unwrap(),"origin":bare,"visibility":"private"}]}).to_string()).unwrap();
    let (code, doc) = data(
        &one.path,
        &[
            "push",
            "--data",
            "--workspace-settings",
            policy.to_str().unwrap(),
        ],
        "",
    );
    assert_ne!(code, 0, "{doc}");
    assert!(doc.to_string().contains("outside"), "{doc}");
    assert_eq!(remote_refs(&bare), "");
}

#[test]
fn push_discovers_workspace_settings_in_isolated_xdg_and_home_with_explicit_override() {
    let (keep, bare, one, _) = pair();
    let home = keep.path().join("throwaway-home");
    let xdg = keep.path().join("xdg");
    let fallback = home.join(".config/stw/workspace.json");
    let configured = xdg.join("stw/workspace.json");
    let selected = keep.path().join("override.json");
    let declaration = |visibility: &str| {
        json!({"repositories":[{"path":one.path.canonicalize().unwrap(),"origin":bare,"visibility":visibility}]}).to_string()
    };
    for dir in [fallback.parent().unwrap(), configured.parent().unwrap()] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let (code, doc) = data(
        &one.path,
        &["append", "backlog", "hidden"],
        r#"{"private":true,"text":"not-for-output"}"#,
    );
    assert_eq!(code, 0, "{doc}");
    let run = |xdg: Option<&Path>, file: Option<&Path>, plan: bool| {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_stw"));
        cmd.current_dir(&one.path)
            .args(["push", "--json", "--data"])
            .env("HOME", &home)
            .env_remove("XDG_CONFIG_HOME");
        if let Some(path) = xdg {
            cmd.env("XDG_CONFIG_HOME", path);
        }
        if let Some(path) = file {
            cmd.arg("--workspace-settings").arg(path);
        }
        if plan {
            cmd.arg("--plan");
        }
        let result = cmd.output().unwrap();
        let doc: serde_json::Value =
            serde_json::from_slice(&result.stdout).unwrap_or_else(|e| panic!("{e}: {result:?}"));
        assert!(!doc.to_string().contains("not-for-output"));
        (result.status.success(), doc)
    };
    let count = |xdg: Option<&Path>, file: Option<&Path>| {
        let (ok, doc) = run(xdg, file, true);
        assert!(ok, "{doc}");
        doc["repositories"][0]["withheld_records"]["count"]
            .as_u64()
            .unwrap()
    };
    assert_eq!(count(None, None), 1);
    std::fs::write(&fallback, declaration("private")).unwrap();
    assert_eq!(count(None, None), 0);
    assert_eq!(count(Some(&xdg), None), 1);
    std::fs::write(&configured, declaration("public")).unwrap();
    assert_eq!(count(Some(&xdg), None), 1);
    std::fs::write(&configured, declaration("private")).unwrap();
    assert_eq!(count(Some(&xdg), None), 0);
    std::fs::write(&selected, declaration("public")).unwrap();
    assert_eq!(count(Some(&xdg), Some(&selected)), 1);
    let sibling = keep.path().join("sibling-config");
    git(
        &one.path,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            sibling.to_str().unwrap(),
        ],
    );
    std::fs::create_dir_all(sibling.join("stw")).unwrap();
    std::fs::write(sibling.join("stw/workspace.json"), declaration("private")).unwrap();
    let (ok, doc) = run(Some(&sibling), None, false);
    assert!(!ok && doc.to_string().contains("outside"), "{doc}");
    assert_eq!(remote_refs(&bare), "");
    let (ok, doc) = run(Some(&xdg), None, false);
    assert!(ok, "{doc}");
    assert_eq!(remote_refs(&bare), "refs/stw/data/backlog/hidden");
}

#[test]
fn push_checks_actual_record_commits_under_replacement_refs() {
    let (_keep, bare, one, _) = pair();
    let (code, doc) = data(
        &one.path,
        &["append", "backlog", "hidden"],
        r#"{"private":true,"text":"replacement-secret"}"#,
    );
    assert_eq!(code, 0, "{doc}");
    let (code, doc) = data(&one.path, &["append", "decisions", "ordinary"], "{}");
    assert_eq!(code, 0, "{doc}");
    git(
        &one.path,
        &[
            "replace",
            "refs/stw/data/backlog/hidden",
            "refs/stw/data/decisions/ordinary",
        ],
    );
    for option in [Some("--plan"), None] {
        let mut args = vec!["push", "--data"];
        args.extend(option);
        let (code, doc) = data(&one.path, &args, "");
        assert_eq!(code, 0, "{doc}");
        assert_eq!(
            doc["repositories"][0]["withheld_records"]["ids"],
            json!(["backlog/hidden"]),
            "{doc}"
        );
        assert!(!doc.to_string().contains("replacement-secret"));
        if option.is_some() {
            assert_eq!(remote_refs(&bare), "");
        }
    }
    assert_eq!(remote_refs(&bare), "refs/stw/data/decisions/ordinary");
}

#[test]
fn push_identifies_the_selected_settings_file_in_diagnostics_and_withheld_reports() {
    let (keep, bare, one, _) = pair();
    let home = keep.path().join("throwaway-home");
    let config = keep.path().join("xdg");
    let default = config.join("stw/workspace.json");
    let override_file = keep.path().join("missing-workspace.json");
    std::fs::create_dir_all(default.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let (code, doc) = data(
        &one.path,
        &["append", "decisions", "private"],
        r#"{"private":true}"#,
    );
    assert_eq!(code, 0, "{doc}");
    let run = |selected: Option<&Path>, json: bool| {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_stw"));
        cmd.current_dir(&one.path)
            .args(["push", "--data", "--plan"])
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &config);
        if let Some(selected) = selected {
            cmd.arg("--workspace-settings").arg(selected);
        }
        if json {
            cmd.arg("--json");
        }
        cmd.output().unwrap()
    };
    for json in [true, false] {
        let result = run(None, json);
        let out = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success()
                && out.contains(default.to_str().unwrap())
                && out.contains("--workspace-settings"),
            "{result:?}"
        );
        let result = run(Some(&override_file), json);
        assert!(!result.status.success(), "{result:?}");
        let message = if json { &result.stdout } else { &result.stderr };
        assert!(
            String::from_utf8_lossy(message).contains(override_file.to_str().unwrap()),
            "{result:?}"
        );
        std::fs::write(&default, "not a JSON file").unwrap();
        let result = run(None, json);
        assert!(!result.status.success(), "{result:?}");
        let message = if json { &result.stdout } else { &result.stderr };
        assert!(
            String::from_utf8_lossy(message).contains(default.to_str().unwrap()),
            "{result:?}"
        );
        std::fs::write(&default, r#"{"repositories":[]}"#).unwrap();
    }
    assert_eq!(remote_refs(&bare), "");
}

#[test]
fn push_refuses_unsent_gitlink_before_writes() {
    let (_keep, bare, one, _) = pair();
    let (_child, child_remote, _child_checkout, _other) = pair();
    let parent_before = git(&bare, &["rev-parse", "main"]);
    add_local_child(&one, &child_remote);
    let (code, doc) = data(&one.path, &["push", "--dry-run"], "");
    assert_eq!(git(&bare, &["rev-parse", "main"]), parent_before);
    assert!(doc.to_string().contains("gitlink"), "{doc}");
    assert_eq!(code, 2, "{doc}");
}

#[test]
fn push_refuses_divergent_branch_before_writes() {
    let (_keep, bare, one, other) = pair();
    git(&other, &["commit", "--allow-empty", "-qm", "diverged"]);
    git(&other, &["push", "-q", "origin", "main"]);
    git(&one.path, &["fetch", "-q", "origin"]);
    git(&one.path, &["commit", "--allow-empty", "-qm", "own"]);
    let parent_before = git(&bare, &["rev-parse", "main"]);
    let (code, doc) = data(&one.path, &["push", "--dry-run"], "");
    assert_eq!(git(&bare, &["rev-parse", "main"]), parent_before);
    assert!(doc.to_string().contains("sync before pushing"), "{doc}");
    assert_eq!(code, 2, "{doc}");
}

#[test]
fn push_rejects_invalid_settings_before_fetch_but_reports_read_failures() {
    let (keep, bare, one, _) = pair();
    let local = one.path.join("settings.json");
    let invalid = keep.path().join("invalid.json");
    let missing = keep.path().join("missing.json");
    std::fs::write(&local, r#"{"repositories":[]}"#).unwrap();
    std::fs::write(
        &invalid,
        r#"{"repositories":[{"path":"relative","origin":"demo","visibility":"public"}]}"#,
    )
    .unwrap();
    for (file, expected) in [
        (local.as_path(), 2),
        (keep.path(), 2),
        (invalid.as_path(), 2),
        (missing.as_path(), 1),
    ] {
        for json in [false, true] {
            let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_stw"));
            cmd.current_dir(&one.path)
                .args(["push", "--dry-run", "--data", "--workspace-settings"])
                .arg(file);
            if json {
                cmd.arg("--json");
            }
            let out = cmd.output().unwrap();
            assert_eq!(out.status.code(), Some(expected), "{file:?} {out:?}");
            if json {
                let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
                assert_eq!(doc["writes"], json!([]), "{doc}");
            }
            assert_eq!(remote_refs(&bare), "");
        }
    }
}

#[test]
fn push_all_without_a_workspace_is_a_refusal_before_writes() {
    let dir = crate::common::tempdir();
    for json in [false, true] {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_stw"));
        command
            .current_dir(dir.path())
            .env_remove("STW_ROOT")
            .args(["push", "--all", "--dry-run"]);
        if json {
            command.arg("--json");
        }
        let out = command.output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        if json {
            let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(doc["outcome"], "refused", "{doc}");
            assert_eq!(doc["writes"], json!([]), "{doc}");
            let next = doc["error"]["next"].as_str().unwrap();
            assert_eq!(next, "stw push --all --root PATH --dry-run --json", "{doc}");
            assert_eq!(doc["next"][0]["command"], next, "{doc}");
            let (_keep, bare, one, _) = pair();
            let before = git(&bare, &["for-each-ref"]);
            let args = next
                .split_whitespace()
                .skip(1)
                .map(|part| {
                    if part == "PATH" {
                        one.path.to_str().unwrap()
                    } else {
                        part
                    }
                })
                .collect::<Vec<_>>();
            let retried = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
                .current_dir(dir.path())
                .env_remove("STW_ROOT")
                .args(&args)
                .output()
                .unwrap();
            assert_eq!(retried.status.code(), Some(0), "{retried:?}");
            assert_eq!(git(&bare, &["for-each-ref"]), before);
            assert!(
                doc["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("workspace root"),
                "{doc}"
            );
        } else {
            let text = String::from_utf8_lossy(&out.stderr);
            assert!(text.contains("workspace root"), "{out:?}");
            assert!(
                text.contains("stw push --all --root PATH --dry-run"),
                "{out:?}"
            );
        }
    }
}

#[test]
fn push_refuses_unfetched_remote_head_before_writes() {
    let (_keep, bare, one, other) = pair();
    git(&other, &["commit", "--allow-empty", "-qm", "remote ahead"]);
    git(&other, &["push", "-q", "origin", "main"]);
    let remote = git(&bare, &["rev-parse", "main"]);
    let root = one.path.to_str().unwrap();
    for args in [
        &["push", "--dry-run"][..],
        &["push", "--all", "--root", root, "--dry-run"][..],
    ] {
        let (rc, doc) = data(&one.path, args, "");
        assert_eq!(rc, 2, "{doc}");
        assert_eq!(doc["writes"], json!([]), "{doc}");
        assert!(
            doc["error"]["message"]
                .as_str()
                .unwrap()
                .contains("fetch origin before checking"),
            "{doc}"
        );
        assert_eq!(git(&bare, &["rev-parse", "main"]), remote);
    }
}

#[test]
#[cfg(unix)]
fn push_all_refuses_an_unsafe_gitlink_before_writes() {
    use std::os::unix::fs::symlink;
    let (_keep, bare, one, _) = pair();
    let (_child, child_remote, _, _) = pair();
    add_local_child(&one, &child_remote);
    let sub = one.path.join("child");
    let moved = one.path.join("child-moved");
    std::fs::rename(&sub, &moved).unwrap();
    symlink(&moved, &sub).unwrap();
    let before = git(&bare, &["rev-parse", "main"]);
    let (rc, doc) = data(&one.path, &["push", "--all", "--dry-run"], "");
    assert_eq!(rc, 2, "{doc}");
    assert_eq!(doc["writes"], json!([]), "{doc}");
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unavailable submodule"),
        "{doc}"
    );
    assert_eq!(git(&bare, &["rev-parse", "main"]), before);
}

#[test]
#[cfg(unix)]
fn unreadable_local_copy_of_the_remote_head_is_a_read_failure() {
    use std::os::unix::fs::PermissionsExt;
    let (_keep, bare, one, _other) = pair();
    let base = git(&bare, &["rev-parse", "refs/heads/main"]);
    git(
        &one.path,
        &["commit", "--allow-empty", "-qm", "local ahead"],
    );
    let path = one
        .path
        .join(".git/objects")
        .join(&base[..2])
        .join(&base[2..]);
    let perm = std::fs::metadata(&path).unwrap().permissions();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0)).unwrap();
    if std::fs::read(&path).is_ok() {
        std::fs::set_permissions(&path, perm).unwrap();
        return;
    }
    let (rc, doc) = data(&one.path, &["push", "--dry-run"], "");
    std::fs::set_permissions(&path, perm).unwrap();
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/main"]), base);
    assert_eq!(doc["writes"], json!([]), "{doc}");
    assert_eq!(rc, 1, "{doc}");
    assert_eq!(doc["outcome"], "failed", "{doc}");
    assert!(
        !doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("fetch origin before checking"),
        "{doc}"
    );
}

#[test]
#[cfg(unix)]
fn corrupt_local_copy_of_remote_head_is_a_read_failure() {
    let (_keep, bare, one, _other) = pair();
    let base = git(&bare, &["rev-parse", "refs/heads/main"]);
    git(
        &one.path,
        &["commit", "--allow-empty", "-qm", "local ahead"],
    );
    let object = one
        .path
        .join(".git/objects")
        .join(&base[..2])
        .join(&base[2..]);
    use std::os::unix::fs::PermissionsExt;
    let bytes = std::fs::read(&object).unwrap();
    let permissions = std::fs::metadata(&object).unwrap().permissions();
    std::fs::set_permissions(&object, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::write(&object, b"not a git object").unwrap();
    let (rc, doc) = data(&one.path, &["push", "--dry-run"], "");
    std::fs::write(&object, bytes).unwrap();
    std::fs::set_permissions(&object, permissions).unwrap();
    assert_eq!(rc, 1, "{doc}");
    assert_eq!(doc["outcome"], "failed", "{doc}");
    assert_eq!(doc["writes"], json!([]), "{doc}");
    assert!(
        !doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("fetch origin before checking"),
        "{doc}"
    );
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/main"]), base);
}

#[test]
fn no_root_retry_preserves_data_settings_and_quotes_the_path() {
    let dir = crate::common::tempdir();
    let (_keep, bare, one, _) = pair();
    let name = dir.path().join("settings ' dir");
    std::fs::create_dir(&name).unwrap();
    let settings = name.join("workspace config.json");
    std::fs::write(&settings, r#"{"repositories":[]}"#).unwrap();
    let before = git(&bare, &["for-each-ref"]);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir.path())
        .env_remove("STW_ROOT")
        .args([
            "push",
            "--all",
            "--dry-run",
            "--data",
            "--workspace-settings",
        ])
        .arg(&settings)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["writes"], json!([]), "{doc}");
    let next = doc["error"]["next"].as_str().unwrap();
    assert_eq!(doc["next"][0]["command"], next, "{doc}");
    assert!(
        next.contains(" --dry-run")
            && next.contains(" --data")
            && next.contains(" --workspace-settings=")
            && next.contains(" --json"),
        "{doc}"
    );
    let quote = |word: &str| format!("'{}'", word.replace('\'', "'\\''"));
    let next = next
        .replacen("stw ", &format!("{} ", quote(env!("CARGO_BIN_EXE_stw"))), 1)
        .replacen("PATH", &quote(one.path.to_str().unwrap()), 1);
    let retried = std::process::Command::new("sh")
        .current_dir(dir.path())
        .env_remove("STW_ROOT")
        .arg("-c")
        .arg(next)
        .output()
        .unwrap();
    assert_eq!(retried.status.code(), Some(0), "{retried:?}");
    let retried: serde_json::Value = serde_json::from_slice(&retried.stdout).unwrap();
    assert_eq!(retried["dry_run"], true, "{retried}");
    assert_eq!(retried["writes"], json!([]), "{retried}");
    assert_eq!(git(&bare, &["for-each-ref"]), before);
}

#[test]
fn retry_preserves_dash_leading_filename() {
    let dir = crate::common::tempdir();
    let (_keep, bare, one, _) = pair();
    let before = git(&bare, &["for-each-ref"]);
    std::fs::write(dir.path().join("-settings.json"), r#"{"repositories":[]}"#).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir.path())
        .env_remove("STW_ROOT")
        .args([
            "push",
            "--all",
            "--dry-run",
            "--data",
            "--workspace-settings=-settings.json",
            "--json",
        ])
        .output()
        .unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["outcome"], "refused", "{doc}");
    let next = doc["error"]["next"].as_str().unwrap();
    let args = next
        .split_whitespace()
        .skip(1)
        .map(|part| {
            if part == "PATH" {
                one.path.to_str().unwrap()
            } else {
                part
            }
        })
        .collect::<Vec<_>>();
    let retry = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir.path())
        .env_remove("STW_ROOT")
        .args(&args)
        .output()
        .unwrap();
    assert_eq!(git(&bare, &["for-each-ref"]), before);
    assert_eq!(
        retry.status.code(),
        Some(0),
        "{next} {}",
        String::from_utf8_lossy(&retry.stderr)
    );
}

#[test]
#[cfg(unix)]
fn retry_uses_a_placeholder_for_a_non_utf8_settings_path() {
    use std::os::unix::ffi::OsStringExt;
    let dir = crate::common::tempdir();
    let name = std::ffi::OsString::from_vec(b"settings-\xff.json".to_vec());
    // The missing workspace root is rejected before the settings path is read. Keep
    // this path virtual: macOS filesystems can reject non-UTF-8 file names.
    let settings = dir.path().join(name);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir.path())
        .env_remove("STW_ROOT")
        .args([
            "push",
            "--all",
            "--dry-run",
            "--data",
            "--workspace-settings",
        ])
        .arg(&settings)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let next = doc["error"]["next"].as_str().unwrap();
    assert_eq!(doc["next"][0]["command"], next, "{doc}");
    assert!(next.contains("--workspace-settings=SETTINGS_PATH"), "{doc}");
    assert!(!next.contains('\u{fffd}'), "{doc}");
}
