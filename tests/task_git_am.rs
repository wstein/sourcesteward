#[path = "common/isolate.rs"]
mod isolate;
use std::path::PathBuf;
use std::process::Command;

struct Scene {
    _root: tempfile::TempDir,
    task: String,
    task_tree: PathBuf,
}
impl Scene {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let main = root.path().join("repo");
        std::fs::create_dir(&main).unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .current_dir(&main)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Example"]);
        git(&["config", "user.email", "example@example.test"]);
        git(&["commit", "--allow-empty", "-m", "base"]);
        let stw = |args: &[&str]| {
            let out = Command::new(env!("CARGO_BIN_EXE_stw"))
                .current_dir(&main)
                .env("STW_ACTOR", "starter")
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "stw {args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        stw(&["init"]);
        let task = stw(&["task", "create", "reflog test"]);
        let start: serde_json::Value =
            serde_json::from_str(&stw(&["task", "start", &task, "--json"])).unwrap();
        let task_tree = PathBuf::from(start["worktree"].as_str().unwrap());
        Self {
            _root: root,
            task,
            task_tree,
        }
    }
    fn git(&self, dir: &std::path::Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }
    fn stw(&self, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&self.task_tree)
            .env("STW_ACTOR", "starter")
            .args(args)
            .output()
            .unwrap()
    }
}

#[test]
fn y6p8_git_am_record_is_own_work() {
    let s = Scene::new();
    std::fs::write(s.task_tree.join("own"), "first\n").unwrap();
    s.git(&s.task_tree, &["add", "own"]);
    let out = s.stw(&["commit", "-m", "own"]);
    assert!(out.status.success(), "{out:?}");
    let saved = s.git(&s.task_tree, &["rev-parse", "HEAD"]);
    std::fs::write(s.task_tree.join("patch"), "patch\n").unwrap();
    s.git(&s.task_tree, &["add", "patch"]);
    s.git(&s.task_tree, &["commit", "-m", "patch"]);
    let original = s.git(&s.task_tree, &["rev-parse", "HEAD"]);
    let patch = Command::new("git")
        .current_dir(&s.task_tree)
        .args(["format-patch", "-1", "--stdout"])
        .output()
        .unwrap();
    assert!(patch.status.success(), "{patch:?}");
    let file = s._root.path().join("change.patch");
    std::fs::write(&file, patch.stdout).unwrap();
    s.git(&s.task_tree, &["checkout", "--detach", &saved]);
    std::fs::write(s.task_tree.join("bridge"), "bridge\n").unwrap();
    s.git(&s.task_tree, &["add", "bridge"]);
    s.git(&s.task_tree, &["commit", "-m", "bridge"]);
    let bridge = s.git(&s.task_tree, &["rev-parse", "HEAD"]);
    s.git(&s.task_tree, &["am", file.to_str().unwrap()]);
    let head = s.git(&s.task_tree, &["rev-parse", "HEAD"]);
    assert_ne!(head, original);
    let out = s.stw(&["task", "finish"]);
    assert!(out.status.success(), "{out:?}");
    let path = format!("refs/stw/v2/state:tasks/{}/{}.cbor", &s.task[..2], s.task);
    let stored = Command::new("git")
        .current_dir(&s.task_tree)
        .args(["show", &path])
        .output()
        .unwrap();
    assert!(stored.status.success(), "{stored:?}");
    let doc = stw::task_storage::Document::read(&stored.stdout).unwrap();
    let stw::task_storage::Entry::Task(task) = doc.entry().unwrap() else {
        panic!("expected Task")
    };
    let records: Vec<_> = task
        .records
        .as_ref()
        .unwrap()
        .iter()
        .map(|id| id.hex())
        .collect();
    assert_eq!(records, [saved, bridge, head]);
}
