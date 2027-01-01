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

fn forged(label: &str) {
    let s = Scene::new();
    std::fs::write(s.main.join("stream"), "stream\n").unwrap();
    s.git(&s.main, &["add", "stream"]);
    s.git(&s.main, &["commit", "-m", "stream"]);
    s.git(&s.main, &["switch", "-c", "foreign"]);
    std::fs::write(s.main.join("foreign"), "foreign\n").unwrap();
    s.git(&s.main, &["add", "foreign"]);
    s.git(&s.main, &["commit", "-m", "foreign"]);
    let foreign = s.git(&s.main, &["rev-parse", "HEAD"]);
    s.git(
        &s.task_tree,
        &["update-ref", "--no-deref", "-m", label, "HEAD", &foreign],
    );
    s.git(&s.task_tree, &["read-tree", "--reset", "-u", "HEAD"]);
    let state = s.git(&s.task_tree, &["rev-parse", "refs/stw/v2/state"]);
    let out = s.stw(&["task", "finish"]);
    assert!(!out.status.success(), "{label}: {out:?}");
    assert_eq!(s.git(&s.task_tree, &["rev-parse", "HEAD"]), foreign);
    assert_eq!(
        s.git(&s.task_tree, &["rev-parse", "refs/stw/v2/state"]),
        state
    );
}

#[test]
fn mg8v_nonparent_commit_is_not_owned() {
    forged("commit: forged");
}

#[test]
fn mg8v_amend_with_different_parents_is_not_owned() {
    forged("commit (amend): forged");
}

#[test]
fn mg8v_real_commit_and_amend_still_finish() {
    let s = Scene::new();
    std::fs::write(s.task_tree.join("own"), "first\n").unwrap();
    s.git(&s.task_tree, &["add", "own"]);
    s.git(&s.task_tree, &["commit", "-m", "own"]);
    std::fs::write(s.task_tree.join("own"), "second\n").unwrap();
    s.git(&s.task_tree, &["add", "own"]);
    s.git(&s.task_tree, &["commit", "--amend", "-m", "own amended"]);
    let out = s.stw(&["task", "finish"]);
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn mg8v_other_reflog_actions_cannot_claim_a_foreign_record() {
    for label in [
        "am: forged",
        "cherry-pick: forged",
        "revert: forged",
        "commit (initial): forged",
        "commit (merge): forged",
        "commit bogus",
        "rebase (pick): forged",
        "rebase (bogus): forged",
        "pull --rebase (pick): forged",
    ] {
        forged(label);
    }
}
