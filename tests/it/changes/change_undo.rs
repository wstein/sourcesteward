//! `stw undo` and `stw redo` in the worktree of a change: an unsaved `change commit` and `change absorb` move only the
//! detached HEAD back; a saved stand, another worktree and a moved HEAD are refused.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use super::change::{commit, fake_git, fixture, gcommit, git, json, run_with_path, start};
use crate::common::Fx;

fn top(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
    assert!(dir.is_absolute(), "unconfined");
    let mut c = Command::new(env!("CARGO_BIN_EXE_stw"));
    c.current_dir(dir).stdin(Stdio::null()).args(args);
    c.envs(env.iter().copied());
    c.output().unwrap()
}

/// `stw <args> --json` in `dir`; asserts the exit code.
fn run(dir: &Path, args: &[&str], exit: i32) -> Value {
    let mut a = args.to_vec();
    a.push("--json");
    let o = top(dir, &a, &[]);
    assert_eq!(o.status.code(), Some(exit), "{a:?}: {o:?}");
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{e}: {o:?}"))
}

fn head(ws: &Path) -> String {
    git(ws, &["rev-parse", "HEAD"])
}

/// A change with one saved commit.
fn saved() -> (Fx, String, PathBuf) {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "f", "one\ntwo\nthree\n", "feat: f");
    json(&fx.path, &["save", &id], 0);
    (fx, id, ws)
}

fn absorb(ws: &Path) -> Value {
    let plan = json(ws, &["absorb"], 0);
    let sum = plan["plan_sum"].as_str().unwrap().to_string();
    json(ws, &["absorb", "--apply", "--plan-sum", &sum], 0)
}

/// Stage a change of the second line of `f` and fold it.
fn fold(ws: &Path) -> Value {
    fs::write(ws.join("f"), "one\nTWO\nthree\n").unwrap();
    git(ws, &["add", "f"]);
    absorb(ws)
}

#[test]
fn after_undo_and_a_new_commit_land_sees_one_work_head() {
    for folded in [false, true] {
        let (fx, id, ws) = saved();
        if folded {
            fold(&ws);
        } else {
            commit(&ws, "g", "g\n", "feat: g");
        }
        run(&ws, &["undo"], 0);
        git(&ws, &["reset", "-q", "--hard"]);
        commit(&ws, "h", "h\n", "feat: h");
        json(&fx.path, &["save", &id], 0);
        let plan = json(&fx.path, &["land", &id, "--into", "main", "--dry-run"], 0);
        assert_eq!(
            plan["work_heads"],
            serde_json::json!([head(&ws)]),
            "{folded}: {plan}"
        );
    }
}
