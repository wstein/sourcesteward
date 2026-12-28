use crate::common::{FixtureCommand as _, Fx};
use serde_json::Value;
use std::process::Command;

fn evolog(fx: &Fx) -> Value {
    let home = crate::common::tempdir();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .fixture_env_clear()
        .env("PATH", "/nonexistent")
        .env("HOME", home.path())
        .current_dir(&fx.path)
        .args(["oplog", "evolog", "side", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let mut report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["outcome"], "listed");
    report["data"].take()
}

#[test]
fn update_refs_side_branch_rewrites_are_compared_with_the_hook_pairs() {
    let fx = Fx::new();
    let a = fx.commit(None, &[("f", Some("a\n"))], "old side");
    let b = fx.commit(Some(a), &[("f", Some("b\n"))], "first rewritten side");
    let c = fx.commit(Some(b), &[("f", Some("c\n"))], "second rewritten side");
    fx.branch("side", c);
    // The exact message is emitted by Git rebase --update-refs for a side branch.
    fx.write(".git/logs/refs/heads/side", &format!(
        "{a} {b} T <t@example.com> 1800000100 +0000\trewritten during rebase\n{b} {c} T <t@example.com> 1800000200 +0000\trewritten during rebase\n{c} {c} T <t@example.com> 1800000300 +0000\tcommit: mentions rewritten during rebase\n"));
    fx.write(
        ".git/stw/oplog/events.log",
        "2026-01-01T00:00:00Z\tinstall\n",
    );
    let missing = evolog(&fx);
    assert_eq!(missing["gaps"]["uncovered_rewrites"], 2, "{missing}");
    fx.write(
        ".git/stw/oplog/rewrites.log",
        &format!("2027-01-15T08:03:20Z\trebase\t{b}\t{c}\t\tmain\n"),
    );
    let recorded = evolog(&fx);
    assert_eq!(recorded["gaps"]["uncovered_rewrites"], 1, "{recorded}");
    assert_eq!(recorded["nodes"][1]["commit"], b.to_string(), "{recorded}");
}
