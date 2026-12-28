//! The commands that change refs write their operation into the common journal before the change: record content,
//! hold refs, the operation id in the output (`sync`, `tidy`, `absorb`, `restack`).
use serde_json::Value;

use crate::absorption::absorb_fx::Fx;

fn records(fx: &Fx) -> Vec<Value> {
    let mut v: Vec<Value> = std::fs::read_dir(fx.r.join(".git/stw/journal"))
        .map(|d| {
            d.filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().ends_with(".json"))
                .map(|e| serde_json::from_slice(&std::fs::read(e.path()).unwrap()).unwrap())
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|r| r["started_us"].as_u64().unwrap());
    v
}

fn hold(fx: &Fx, id: &str, suffix: &str) -> String {
    fx.g(&["rev-parse", &format!("refs/stw/op/{id}/{suffix}")])
}

#[test]
fn absorb_writes_one_entry_that_moved_the_ref_only() {
    let fx = Fx::on_topic();
    let before = fx.commit1("a.txt", "one\n", "feat: one");
    fx.stage(&[("a.txt", Some("one\ntwo\n")), ("new.txt", Some("new\n"))]);
    let o = fx.stw(&["change", "absorb", "--json"]);
    let doc: Value = serde_json::from_str(&o.out).unwrap();
    let sum = doc["plan_sum"].as_str().unwrap().to_string();
    let o = fx.stw(&["change", "absorb", "--json", "--apply", "--plan-sum", &sum]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    let done: Value = serde_json::from_str(&o.out).unwrap();
    let after = fx.g(&["rev-parse", "HEAD"]);
    let recs = records(&fx);
    assert_eq!(recs.len(), 1);
    let r = &recs[0];
    assert_eq!(r["id"], done["operation"]);
    assert_eq!(r["command"], "absorb");
    assert_eq!(r["state"], "completed");
    assert_eq!(r["worktree"], fx.r.to_str().unwrap());
    let e = &r["refs"][0];
    assert_eq!(e["ref"], "refs/heads/topic");
    assert_eq!(
        (e["before"].as_str().unwrap(), e["after"].as_str().unwrap()),
        (before.as_str(), after.as_str())
    );
    assert_eq!(e["files"], "untouched");
    let id = r["id"].as_str().unwrap();
    assert_eq!(hold(&fx, id, "1"), before);
    assert_eq!(hold(&fx, id, "1-after"), after);
}

#[test]
fn restack_writes_one_entry_for_the_branch() {
    let fx = Fx::new();
    fx.commit1("base", "b\n", "base");
    fx.g(&["branch", "topic"]);
    fx.commit1("upstream", "u\n", "up");
    fx.g(&["checkout", "-q", "topic"]);
    fx.commit1("t.txt", "t\n", "feat: t");
    fx.g(&["checkout", "-q", "main"]);
    let old = fx.g(&["rev-parse", "topic"]);
    let plan = fx.s.join("plan");
    let o = fx.stw(&[
        "restack",
        "prepare",
        "topic",
        "--onto",
        "main",
        "--out",
        plan.to_str().unwrap(),
    ]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    let o = fx.stw(&[
        "restack",
        "apply",
        plan.to_str().unwrap(),
        "--yes",
        "--json",
    ]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    let done: Value = serde_json::from_str(&o.out).unwrap();
    let new = fx.g(&["rev-parse", "topic"]);
    let r = &records(&fx)[0];
    assert_eq!(r["id"], done["operation"]);
    assert_eq!(r["command"], "restack");
    let e = &r["refs"][0];
    assert_eq!(e["ref"], "refs/heads/topic");
    assert_eq!(
        (
            e["before"].as_str().unwrap(),
            e["after"].as_str().unwrap(),
            e["state"].as_str().unwrap()
        ),
        (old.as_str(), new.as_str(), "completed")
    );
    assert_eq!(hold(&fx, r["id"].as_str().unwrap(), "1"), old);
}

#[test]
fn tidy_writes_one_entry_per_deleted_branch_and_names_a_removed_worktree() {
    let fx = Fx::new();
    let c0 = fx.commit1("a.txt", "a\n", "c0");
    fx.g(&["remote", "add", "origin", "https://github.com/test/fixture"]);
    fx.publish(&c0);
    fx.g(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    fx.g(&["branch", "merged-a"]);
    fx.g(&["branch", "merged-b"]);
    let wt = fx.r.join(".worktrees/wt-a");
    fx.g(&["worktree", "add", "-q", wt.to_str().unwrap(), "merged-a"]);
    let md = fx.s.join("m");
    let o = fx.stw(&[
        "tidy",
        "apply",
        "--offline",
        "--json",
        "--root",
        fx.r.to_str().unwrap(),
        "--manifest-dir",
        md.to_str().unwrap(),
    ]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    let done: Value = serde_json::from_str(&o.out).unwrap();
    let r = &records(&fx)[0];
    assert_eq!(r["id"], done["repos"][0]["operation"]);
    assert_eq!(r["command"], "tidy");
    let mut names: Vec<&str> = r["refs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["ref"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["refs/heads/merged-a", "refs/heads/merged-b"]);
    for e in r["refs"].as_array().unwrap() {
        assert_eq!(e["before"], c0.as_str());
        assert!(e["after"].is_null());
        assert_eq!(e["state"], "completed");
    }
    let notes = r["notes"].to_string();
    assert!(
        notes.contains("wt-a") && notes.contains("ignored files are not restored"),
        "{notes}"
    );
    assert_eq!(hold(&fx, r["id"].as_str().unwrap(), "1"), c0);
}

#[test]
fn sync_writes_one_entry_for_the_checked_out_branch_that_moved_files_too() {
    let fx = Fx::new();
    let old = fx.commit1("a.txt", "one\n", "feat: one");
    let origin = fx.s.join("origin.git");
    fx.g_in(
        &fx.s,
        &["init", "-q", "--bare", origin.to_str().unwrap()],
        &[],
    );
    fx.g(&["remote", "add", "origin", origin.to_str().unwrap()]);
    fx.g(&["push", "-q", "origin", "main"]);
    fx.g(&["branch", "-q", "--set-upstream-to=origin/main", "main"]);
    let other = fx.s.join("work/other");
    fx.g_in(
        &fx.s,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
        &[],
    );
    std::fs::write(other.join("b.txt"), "b\n").unwrap();
    fx.g_in(&other, &["add", "b.txt"], &[]);
    fx.g_in(&other, &["commit", "-q", "-m", "feat: two"], &[]);
    fx.g_in(&other, &["push", "-q", "origin", "main"], &[]);
    fx.g(&["fetch", "-q", "origin"]);
    let new = fx.g(&["rev-parse", "origin/main"]);
    let o = fx.stw(&[
        "sync",
        "--apply",
        "--offline",
        "--json",
        "--root",
        fx.r.to_str().unwrap(),
    ]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    let r = &records(&fx)[0];
    assert_eq!(r["command"], "sync");
    assert_eq!(r["state"], "completed");
    let e = &r["refs"][0];
    assert_eq!(e["ref"], "refs/heads/main");
    assert_eq!(
        (e["before"].as_str().unwrap(), e["after"].as_str().unwrap()),
        (old.as_str(), new.as_str())
    );
    assert_eq!(e["files"], "moved");
    assert_eq!(hold(&fx, r["id"].as_str().unwrap(), "1"), old);
    assert_eq!(hold(&fx, r["id"].as_str().unwrap(), "1-after"), new);
}

#[test]
fn a_run_without_a_change_writes_no_record() {
    let fx = Fx::on_topic();
    fx.commit1("a.txt", "one\n", "feat: one");
    fx.stage1("a.txt", "one\ntwo\n");
    let o = fx.stw(&["change", "absorb", "--json"]);
    assert_eq!(o.rc, 0, "{}\n{}", o.out, o.err);
    assert!(records(&fx).is_empty(), "a plan writes no journal");
    assert!(!fx.r.join(".git/stw/journal").exists());
}

#[test]
fn the_journal_records_the_original_actor_and_old_records_stay_unknown() {
    let fx = Fx::on_topic();
    fx.commit1("a.txt", "old\n", "feat: base");
    fx.stage(&[("a.txt", Some("new\n"))]);
    let plan = fx.stw(&["change", "absorb", "--json"]);
    let doc: Value = serde_json::from_str(&plan.out).unwrap();
    let result = fx.stw_at(
        &fx.r,
        &[
            "change",
            "absorb",
            "--json",
            "--apply",
            "--plan-sum",
            doc["plan_sum"].as_str().unwrap(),
        ],
        &[("STW_ACTOR", "agent-a")],
    );
    assert_eq!(result.rc, 0, "{}", result.err);
    let mut raw = records(&fx).pop().unwrap();
    assert_eq!(raw["by"], "agent-a");
    let id = raw["id"].as_str().unwrap().to_owned();
    let parse = |raw: &Value| {
        stw::journal::Record::parse(&raw.to_string(), &id)
            .unwrap()
            .to_json()
    };
    assert_eq!(parse(&raw)["by"], "agent-a");
    raw.as_object_mut().unwrap().remove("by");
    assert_eq!(parse(&raw)["by"], Value::Null);
    raw["by"] = serde_json::json!("untrusted\nname");
    assert_eq!(parse(&raw)["by"], Value::Null);
}
