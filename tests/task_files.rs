#[path = "common/isolate.rs"]
mod isolate;
use std::process::Command;

struct Repo(std::path::PathBuf, #[allow(dead_code)] tempfile::TempDir);
impl Repo {
    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(self.0.as_path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out);
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_stw"));
        cmd.current_dir(self.0.as_path())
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
        let r = Self::uninitialized();
        r.run(&["init"]);
        r
    }
    fn uninitialized() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let r = Self(temp.path().join("repo"), temp);
        std::fs::create_dir(&r.0).unwrap();
        r.git(&["init", "-b", "main"]);
        r.git(&["config", "user.name", "Example"]);
        r.git(&["config", "user.email", "example@example.test"]);
        r.git(&["commit", "--allow-empty", "-m", "first"]);
        r
    }
}
impl Repo {
    fn active() -> Self {
        let mut r = Repo::new();
        let id = r.run(&["task", "create", "files"]);
        let doc: serde_json::Value =
            serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
        r.0 = doc["worktree"].as_str().unwrap().into();
        r
    }
    fn reject(&self, args: &[&str]) {
        let before = self.git(&["status", "--porcelain", "--ignored"]);
        let out = self.cmd(args).output().unwrap();
        assert!(!out.status.success(), "{out:?}");
        assert_eq!(self.git(&["status", "--porcelain", "--ignored"]), before);
    }
    fn file(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
    }
}

#[test]
fn file_actions_use_current_contents_and_preserve_unselected_work() {
    let r = Repo::active();
    r.file("one", "initial");
    r.run(&["add", "one"]);
    r.file("one", "edited");
    r.run(&["commit", "-m", "first"]);
    assert_eq!(r.git(&["show", "HEAD:one"]), "edited");
    r.file("one", "changed");
    r.run(&["rename", "one", "two"]);
    r.run(&["copy", "two", "third"]);
    r.file("two", "later");
    r.run(&["commit", "-m", "moved"]);
    assert_eq!(r.git(&["show", "HEAD:two"]), "later");
    assert_eq!(r.git(&["show", "HEAD:third"]), "changed");
    assert_eq!(r.git(&["ls-files"]), "third\ntwo");
    r.run(&["mv", "two", "next"]);
    r.run(&["forget", "third"]);
    r.run(&["rm", "--after", "two"]);
    assert_eq!(std::fs::read(r.0.join("third")).unwrap(), b"changed");
    let result = r.run(&["status", "--files", "--json"]);
    let doc: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert!(doc["writes"].as_array().unwrap().is_empty());
    assert!(
        result.contains("next") && result.contains("third"),
        "{result}"
    );
}

#[test]
fn file_actions_refuse_lost_index_content_and_existing_targets() {
    let r = Repo::active();
    r.file("one", "work");
    r.git(&["add", "one"]);
    r.run(&["commit", "-m", "first"]);
    r.file("taken", "foreign");
    r.reject(&["mv", "one", "taken"]);
    r.reject(&["copy", "one", "taken"]);
    assert_eq!(std::fs::read(r.0.join("taken")).unwrap(), b"foreign");
    r.file("one", "staged");
    r.git(&["add", "one"]);
    r.file("one", "local");
    r.reject(&["rename", "one", "new"]);
    r.reject(&["rm", "one"]);
    assert_eq!(r.git(&["show", ":one"]), "staged");
    assert_eq!(std::fs::read(r.0.join("one")).unwrap(), b"local");
}

#[test]
fn foreign_actor_cannot_edit_file_tracking() {
    let r = Repo::active();
    r.file("one", "local");
    let out = r
        .cmd(&["add", "one"])
        .env("STW_ACTOR", "other")
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(r.git(&["ls-files"]).is_empty());
}

#[test]
fn record_copy_without_commit_applies_changes_but_never_moves_head_or_task() {
    let r = Repo::active();
    let source = r.0.join("source");
    let main = r.git(&["rev-parse", "--git-common-dir"]);
    let main = std::path::Path::new(&main).parent().unwrap();
    let upstream = Command::new("git")
        .current_dir(main)
        .args(["commit", "--allow-empty", "-m", "source"])
        .output()
        .unwrap();
    assert!(upstream.status.success(), "{upstream:?}");
    std::fs::write(main.join("copied"), "first").unwrap();
    for args in [vec!["add", "copied"], vec!["commit", "-m", "copy source"]] {
        assert!(Command::new("git")
            .current_dir(main)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    let old = r.git(&["rev-parse", "HEAD"]);
    let metadata = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let oid = r.git(&["rev-parse", "main"]);
    r.run(&["record", "copy", &oid, "--no-commit"]);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), old);
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), metadata);
    assert_eq!(std::fs::read(r.0.join("copied")).unwrap(), b"first");
    assert!(!source.exists());
    r.file("copied", "changed");
    r.run(&["commit", "-m", "independent"]);
    assert_eq!(r.git(&["show", "HEAD:copied"]), "changed");
}
