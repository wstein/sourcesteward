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
        let temp = tempfile::tempdir().unwrap();
        let r = Self(temp.path().join("repo"), temp);
        std::fs::create_dir(&r.0).unwrap();
        r.git(&["init", "-b", "main"]);
        r.git(&["config", "user.name", "Example"]);
        r.git(&["config", "user.email", "example@example.test"]);
        r.git(&["commit", "--allow-empty", "-m", "first"]);
        r.run(&["init"]);
        r
    }
}

#[test]
fn native_commit_keeps_external_parent_and_message() {
    let mut r = Repo::new();
    let id = r.run(&["task", "create", "planned"]);
    let started: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
    r.0 = started["worktree"].as_str().unwrap().into();
    r.git(&["commit", "--allow-empty", "-m", "external"]);
    let parent = r.git(&["rev-parse", "HEAD"]);
    std::fs::write(r.0.join("file"), "content").unwrap();
    r.git(&["add", "file"]);
    let args = ["commit", "-m", "native"];
    assert!(!r
        .cmd(&args)
        .env("STW_ACTOR", "other")
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(r.git(&["rev-parse", "HEAD"]), parent);
    let head = r.run(&args);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(r.git(&["rev-parse", "HEAD^"]), parent);
    assert_eq!(r.git(&["log", "-1", "--format=%B"]), "native");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    let path = format!("refs/stw/v2/state:tasks/{}/{id}.cbor", &id[..2]);
    let data = Command::new("git")
        .current_dir(&r.0)
        .args(["show", &path])
        .output()
        .unwrap()
        .stdout;
    for oid in [parent, head] {
        let bytes = gix::ObjectId::from_hex(oid.as_bytes()).unwrap();
        assert!(data.windows(20).any(|s| s == bytes.as_slice()));
    }
}

#[test]
fn undo_keeps_the_external_parent_and_the_work() {
    let mut r = Repo::new();
    let id = r.run(&["task", "create", "planned"]);
    let started: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
    r.0 = started["worktree"].as_str().unwrap().into();
    r.git(&["commit", "--allow-empty", "-m", "external"]);
    let parent = r.git(&["rev-parse", "HEAD"]);
    std::fs::write(r.0.join("file"), "content").unwrap();
    r.git(&["add", "file"]);
    let written: serde_json::Value =
        serde_json::from_str(&r.run(&["commit", "-m", "native", "--json"])).unwrap();
    r.run(&["undo", written["operation"].as_str().unwrap()]);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), parent);
    assert_eq!(std::fs::read(r.0.join("file")).unwrap(), b"content");
    r.git(&["add", "file"]);
    r.run(&["commit", "-m", "replacement"]);
    assert_eq!(r.git(&["rev-parse", "HEAD^"]), parent);
}

#[test]
fn preview_reads_an_amend_and_reset_needs_a_correction() {
    let mut r = Repo::new();
    let id = r.run(&["task", "create", "planned"]);
    let started: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
    r.0 = started["worktree"].as_str().unwrap().into();
    std::fs::write(r.0.join("file"), "first").unwrap();
    r.git(&["add", "file"]);
    r.run(&["commit", "-m", "first"]);
    r.git(&["commit", "--amend", "-m", "external edit"]);
    let amended = r.git(&["rev-parse", "HEAD"]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    std::fs::write(r.0.join("file"), "second").unwrap();
    r.run(&["commit", "--dry-run"]);
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
    r.run(&["commit", "-m", "second"]);
    assert_eq!(r.git(&["rev-parse", "HEAD^"]), amended);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    r.git(&["reset", "--soft", "HEAD^"]);
    let result = r.cmd(&["commit", "-m", "third"]).output().unwrap();
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("shortened"),
        "{result:?}"
    );
    assert_eq!(r.git(&["rev-parse", "HEAD"]), amended);
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn checking_out_another_tip_is_not_an_amend() {
    let mut r = Repo::new();
    let id = r.run(&["task", "create", "planned"]);
    let started: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
    r.0 = started["worktree"].as_str().unwrap().into();
    std::fs::write(r.0.join("file"), "first").unwrap();
    r.git(&["add", "file"]);
    r.run(&["commit", "-m", "first"]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    r.git(&["checkout", "--detach", "HEAD^"]);
    r.git(&["commit", "--allow-empty", "-m", "different history"]);
    std::fs::write(r.0.join("file"), "second").unwrap();
    r.git(&["add", "file"]);
    let result = r.cmd(&["commit", "-m", "third"]).output().unwrap();
    assert!(!result.status.success(), "{result:?}");
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
}
