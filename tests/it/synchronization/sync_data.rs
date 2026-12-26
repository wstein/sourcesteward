//! `stw sync` fetches the public data records of `origin` (D-20261219-11); a plan writes nothing, and no sync
//! ever pushes. The remote is a local bare repository.
use std::path::Path;
use std::process::{Command, Stdio};

use crate::common::FixtureCommand as _;
use crate::synchronization::sync_flags::World;

/// `stw data ARGS` or `stw push --data` in `dir` with the environment of the world; the exit code.
fn data(w: &World, dir: &Path, args: &[&str], input: &str) -> i32 {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_stw"))
        .fixture_env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", w.p("home"))
        .current_dir(dir)
        .args((args.first() != Some(&"push")).then_some("data"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    out.status.code().unwrap()
}

fn world() -> (
    World,
    std::path::PathBuf,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let w = World::new();
    let seed = w.p("seed");
    std::fs::create_dir(&seed).unwrap();
    w.git(&seed, &["init", "-q"]);
    w.commit(&seed, "a.txt", "a\n");
    let origin = w.p("origin.git");
    w.git(&w.base, &["clone", "-q", "--bare", "seed", "origin.git"]);
    let ws = w.p("ws");
    w.git(&w.base, &["clone", "-q", "origin.git", "ws"]);
    let other = w.p("other");
    w.git(&w.base, &["clone", "-q", "origin.git", "other"]);
    for dir in [&ws, &other] {
        w.git(dir, &["config", "user.name", "T"]);
        w.git(dir, &["config", "user.email", "t@example.com"]);
    }
    (w, origin, ws, other)
}

#[test]
fn a_sync_fetches_public_records_and_a_plan_and_an_offline_run_do_not() {
    let (w, origin, ws, other) = world();
    data(
        &w,
        &other,
        &["append", "backlog", "K7M39QW2X4TB0"],
        r#"{"state":"landed"}"#,
    );
    data(&w, &other, &["append", "dayboard", "today"], "{}");
    data(&w, &other, &["push", "--data"], "");
    let records = |dir: &Path| {
        w.git(
            dir,
            &["for-each-ref", "--format=%(refname)", "refs/stw/data"],
        )
    };
    for flags in [vec!["--plan"], vec!["--offline"]] {
        let (code, _, err) = w.stw(&ws, &flags);
        assert_eq!(code, 0, "{flags:?}: {err}");
        assert_eq!(records(&ws), "", "{flags:?} must not write a record");
    }
    let (code, v, err) = w.stw(&ws, &[]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(records(&ws), "refs/stw/data/backlog/K7M39QW2X4TB0");
    assert!(
        v["repos"][0]["data"]
            .as_str()
            .is_some_and(|d| d.contains("backlog/K7M39QW2X4TB0")),
        "{v}"
    );
    assert_eq!(w.git(&ws, &["for-each-ref", "refs/stw/data-incoming"]), "");
    // a second run has nothing new to say
    let (_, v, _) = w.stw(&ws, &[]);
    assert!(v["repos"][0].get("data").is_none(), "{v}");
    // a sync never sends: a local event stays local
    data(
        &w,
        &ws,
        &["append", "backlog", "K7M39QW2X4TB0"],
        r#"{"n":2}"#,
    );
    w.stw(&ws, &[]);
    assert_eq!(
        w.git(
            &origin,
            &["rev-parse", "refs/stw/data/backlog/K7M39QW2X4TB0"]
        ),
        w.git(
            &other,
            &["rev-parse", "refs/stw/data/backlog/K7M39QW2X4TB0"]
        )
    );
}

#[test]
fn a_diverged_record_is_named_and_does_not_fail_the_sync() {
    let (w, _origin, ws, other) = world();
    data(
        &w,
        &other,
        &["append", "decisions", "D-1"],
        r#"{"who":"other"}"#,
    );
    data(&w, &ws, &["append", "decisions", "D-1"], r#"{"who":"ws"}"#);
    data(&w, &other, &["push", "--data"], "");
    let before = w.git(&ws, &["rev-parse", "refs/stw/data/decisions/D-1"]);
    let (code, v, err) = w.stw(&ws, &[]);
    assert_eq!(code, 0, "{err}");
    assert!(
        v["repos"][0]["data"]
            .as_str()
            .is_some_and(|d| d.contains("divergent-record")),
        "{v}"
    );
    assert_eq!(
        w.git(&ws, &["rev-parse", "refs/stw/data/decisions/D-1"]),
        before
    );
}

#[test]
fn a_submodule_move_keeps_the_data_and_prune_notes() {
    let (w, origin, _, other) = world();
    let holder = w.p("holder");
    std::fs::create_dir(&holder).unwrap();
    w.git(&holder, &["init", "-q"]);
    w.commit(&holder, "holder.txt", "holder\n");
    w.git(
        &holder,
        &["submodule", "add", "-q", origin.to_str().unwrap(), "child"],
    );
    w.git(&holder, &["commit", "-q", "-m", "add child"]);
    let child = holder.join("child");
    let first = w.git(&child, &["rev-parse", "HEAD"]);
    w.git(&child, &["checkout", "-q", "--detach", &first]);
    w.git(&child, &["update-ref", "refs/remotes/origin/old", &first]);
    let next = w.commit(&other, "b.txt", "b\n");
    w.git(&other, &["push", "-q", "origin", "main"]);
    data(
        &w,
        &other,
        &["append", "backlog", "K7M39QW2X4TB0"],
        r#"{"state":"landed"}"#,
    );
    data(&w, &other, &["push", "--data"], "");
    w.git(&child, &["fetch", "-q", "origin"]);
    w.git(
        &holder,
        &[
            "update-index",
            "--cacheinfo",
            &format!("160000,{next},child"),
        ],
    );
    let (code, v, err) = w.stw(&holder, &["--submodules", "--prune"]);
    assert_eq!(code, 0, "{err}: {v}");
    let child_record = v["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "child")
        .unwrap();
    assert_eq!(
        child_record["submodule"]["state"], "moved",
        "{child_record}"
    );
    let note = child_record["data"].as_str().expect("data fetched");
    assert!(note.contains("K7M39QW2X4TB0"), "{note}");
    let reason = child_record["reason"].as_str().unwrap();
    assert_eq!(reason.matches(note).count(), 1, "{reason}");
    assert_eq!(reason.matches("pruned").count(), 1, "{reason}");
    assert!(reason.contains("origin/old"), "{reason}");
    assert_eq!(w.git(&child, &["rev-parse", "HEAD"]), next);
}
