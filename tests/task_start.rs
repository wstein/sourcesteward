#[path = "common/isolate.rs"]
mod isolate;
use std::process::{Command, Output};

struct Repo(tempfile::TempDir);
impl Repo {
    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(self.0.path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out);
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_stw"));
        cmd.current_dir(self.0.path())
            .env("STW_ACTOR", "starter")
            .args(args);
        cmd
    }
    fn run(&self, args: &[&str]) -> String {
        let out = self.cmd(args).output().unwrap();
        assert!(out.status.success(), "{:?}", out);
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
    fn new() -> Self {
        let r = Self(tempfile::tempdir().unwrap());
        r.git(&["init", "-b", "main"]);
        r.git(&["config", "user.name", "Example"]);
        r.git(&["config", "user.email", "example@example.test"]);
        r.git(&["commit", "--allow-empty", "-m", "first"]);
        r.run(&["init"]);
        r
    }
}
fn check(out: Output, repo: &Repo, id: &str) {
    assert!(out.status.success(), "{out:?}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["id"], id);
    let path = doc["worktree"].as_str().unwrap();
    assert_eq!(
        repo.git(&["-C", path, "rev-parse", "HEAD"]),
        repo.git(&["rev-parse", "main"])
    );
    assert_eq!(
        repo.git(&["-C", path, "rev-parse", "--abbrev-ref", "HEAD"]),
        "HEAD"
    );
    assert!(repo
        .git(&["-C", path, "status", "--porcelain", "--ignored"])
        .is_empty());
}
#[test]
fn one_starter_gets_a_fresh_detached_checkout_at_start_time() {
    let r = Repo::new();
    let id = r.run(&["task", "create", "planned"]);
    r.git(&["commit", "--allow-empty", "-m", "second"]);
    std::fs::write(r.0.path().join("artifact"), "old").unwrap();
    let args = ["task", "start", &id, "--json"];
    let a = r
        .cmd(&args)
        .env("STW_ACTOR", "other")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let b = r.cmd(&args).output().unwrap();
    let a = a.wait_with_output().unwrap();
    let (winner, loser) = if a.status.success() { (a, b) } else { (b, a) };
    check(winner, &r, &id);
    assert_eq!(loser.status.code(), Some(2));
    assert_eq!(
        r.git(&["worktree", "list", "--porcelain"])
            .matches("worktree ")
            .count(),
        2
    );
}
#[test]
fn combined_start() {
    let r = Repo::new();
    let out = r
        .cmd(&["task", "create", "combined", "--start", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    check(out, &r, doc["id"].as_str().unwrap());
}
#[test]
fn legacy_guard() {
    let r = Repo::new();
    let refused = r
        .cmd(&["change", "start", "--name", "legacy"])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("task create"));
}
