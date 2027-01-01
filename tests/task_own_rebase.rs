#[path = "common/isolate.rs"]
mod isolate;
use std::path::PathBuf;
use std::process::Command;

struct Scene {
    _root: tempfile::TempDir,
    main: PathBuf,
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
            main,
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
fn k2pq_rebase_onto_own_record_can_fixup_later_records() {
    let s = Scene::new();
    let mut first = String::new();
    for (name, body) in [("a", "one\n"), ("b", "two\n"), ("c", "three\n")] {
        std::fs::write(s.task_tree.join(name), body).unwrap();
        s.git(&s.task_tree, &["add", name]);
        let out = s.stw(&["commit", "-m", name]);
        assert!(out.status.success(), "{out:?}");
        if name == "a" {
            first = s.git(&s.task_tree, &["rev-parse", "HEAD"]);
        }
    }
    let out = Command::new("git")
        .current_dir(&s.task_tree)
        .env("GIT_SEQUENCE_EDITOR", "sed -i.bak 2s/^pick/fixup/")
        .args(["rebase", "-i", "--force-rebase", &first])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(s.git(&s.task_tree, &["rev-parse", "HEAD^"]), first);
    let out = s.stw(&["task", "finish"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(s.git(&s.task_tree, &["show", "HEAD:b"]), "two");
    assert_eq!(s.git(&s.task_tree, &["show", "HEAD:c"]), "three");
}

#[test]
fn k2pq_rebase_keeps_unchanged_own_start_record() {
    let s = Scene::new();
    let mut first = String::new();
    for (name, body) in [("a", "one\n"), ("b", "two\n")] {
        std::fs::write(s.task_tree.join(name), body).unwrap();
        s.git(&s.task_tree, &["add", name]);
        let out = s.stw(&["commit", "-m", name]);
        assert!(out.status.success(), "{out:?}");
        if name == "a" {
            first = s.git(&s.task_tree, &["rev-parse", "HEAD"]);
        }
    }
    let out = Command::new("git")
        .current_dir(&s.task_tree)
        .env("GIT_SEQUENCE_EDITOR", "true")
        .args(["rebase", "-i", "--force-rebase", &first])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(s.git(&s.task_tree, &["rev-parse", "HEAD^"]), first);
    let log = s.git(&s.task_tree, &["reflog", "show", "--format=%gs", "HEAD"]);
    assert!(log.contains("rebase (start): checkout"), "{log}");
    let out = s.stw(&["task", "finish"]);
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn k2pq_rebase_onto_foreign_record_is_refused() {
    let s = Scene::new();
    std::fs::write(s.task_tree.join("own"), "one\n").unwrap();
    s.git(&s.task_tree, &["add", "own"]);
    let out = s.stw(&["commit", "-m", "own"]);
    assert!(out.status.success(), "{out:?}");
    let first = s.git(&s.task_tree, &["rev-parse", "HEAD"]);
    std::fs::write(s.task_tree.join("second"), "two\n").unwrap();
    s.git(&s.task_tree, &["add", "second"]);
    let out = s.stw(&["commit", "-m", "second"]);
    assert!(out.status.success(), "{out:?}");
    s.git(&s.main, &["switch", "-c", "foreign"]);
    std::fs::write(s.main.join("foreign"), "foreign\n").unwrap();
    s.git(&s.main, &["add", "foreign"]);
    s.git(&s.main, &["commit", "-m", "foreign"]);
    let foreign = s.git(&s.main, &["rev-parse", "HEAD"]);
    s.git(&s.task_tree, &["rebase", "--onto", &foreign, &first]);
    let head = s.git(&s.task_tree, &["rev-parse", "HEAD"]);
    let state = s.git(&s.task_tree, &["rev-parse", "refs/stw/v2/state"]);
    let out = s.stw(&["task", "finish"]);
    assert!(!out.status.success(), "{out:?}");
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(
        error.contains(&format!("rebase target {foreign} is outside")),
        "{error}"
    );
    assert_eq!(s.git(&s.task_tree, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        s.git(&s.task_tree, &["rev-parse", "refs/stw/v2/state"]),
        state
    );
}
