//! File intent and editable Record copies in native detached Task worktrees.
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
        let temp = crate::common::tempdir();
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
    assert_eq!(r.run(&["status", "--json"]), result);
    assert_eq!(r.run(&["st", "--json"]), result);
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

    r.file("copied", "changed");
    r.run(&["commit", "-m", "independent"]);
    assert_eq!(r.git(&["show", "HEAD:copied"]), "changed");
}

#[test]
fn preview_and_rejected_names_leave_disk_and_index_untouched() {
    let r = Repo::active();
    r.file("one", "original");
    r.run(&["add", "one"]);
    r.run(&["commit", "-m", "original"]);
    let index = std::path::PathBuf::from(r.git(&["rev-parse", "--absolute-git-dir"])).join("index");
    let bytes = std::fs::read(&index).unwrap();
    let preview = r.run(&["move", "--dry-run", "one", "two", "--json"]);
    let doc: serde_json::Value = serde_json::from_str(&preview).unwrap();
    assert!(doc["writes"].as_array().unwrap().is_empty());
    assert_eq!(std::fs::read(&index).unwrap(), bytes);
    assert!(!r.0.join("two").exists());
    r.reject(&["rename", "one", "../escape"]);
    r.reject(&["rename", "one", ".git/HEAD"]);
    r.reject(&["copy", "one", "one"]);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(r.1.path(), r.0.join("outside")).unwrap();
        r.reject(&["rename", "one", "outside/escape"]);
        assert!(!r.1.path().join("escape").exists());
    }
    assert_eq!(std::fs::read(r.0.join("one")).unwrap(), b"original");
}

#[test]
fn ignored_destination_and_locked_index_keep_the_source() {
    let r = Repo::active();
    r.file("one", "current");
    r.run(&["add", "one"]);
    r.file(".gitignore", "hidden\n");
    r.reject(&["mv", "one", "hidden"]);
    assert!(!r.0.join("hidden").exists());
    let index = std::path::PathBuf::from(r.git(&["rev-parse", "--absolute-git-dir"]));
    std::fs::write(index.join("index.lock"), "busy").unwrap();
    r.reject(&["mv", "one", "moved"]);
    assert!(!r.0.join("moved").exists());
    assert_eq!(std::fs::read(r.0.join("one")).unwrap(), b"current");
    assert_eq!(std::fs::read(index.join("index.lock")).unwrap(), b"busy");
}

#[test]
fn copy_refuses_unselected_local_edits_and_ignored_collisions() {
    let mut r = Repo::new();
    let main = r.0.clone();
    let id = r.run(&["task", "create", "planned"]);
    let started: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
    r.file("copied", "from stream");
    r.git(&["add", "copied"]);
    r.git(&["commit", "-m", "stream work"]);
    let source = r.git(&["rev-parse", "HEAD"]);
    r.0 = started["worktree"].as_str().unwrap().into();
    let before = r.git(&["rev-parse", "HEAD"]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    r.file("other", "local");
    r.reject(&["record", "copy", &source, "--no-commit"]);
    assert!(!r.0.join("copied").exists());
    assert_eq!(std::fs::read(r.0.join("other")).unwrap(), b"local");
    std::fs::remove_file(r.0.join("other")).unwrap();
    let ignore = main.join(".git/info/exclude");
    std::fs::write(&ignore, "copied\n").unwrap();
    r.file("copied", "secret");
    r.reject(&["record", "copy", &source, "--no-commit"]);
    assert_eq!(std::fs::read(r.0.join("copied")).unwrap(), b"secret");
    assert_eq!(r.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn a_bound_worktree_never_falls_back_to_plain_git_after_metadata_loss() {
    let r = Repo::active();
    r.file("local", "edited");
    r.git(&["update-ref", "-d", "refs/stw/v2/state"]);
    r.reject(&["add", "local"]);
    assert!(r.git(&["ls-files"]).is_empty());
}

#[test]
fn edited_source_cannot_be_moved_past_an_ignored_destination_in_preview() {
    let r = Repo::active();
    r.file("tracked", "one");
    r.run(&["add", "tracked"]);
    r.run(&["commit", "-m", "first"]);
    r.file(".gitignore", "hidden\n");
    r.file("tracked", "changed");
    r.reject(&["mv", "--dry-run", "tracked", "hidden"]);
    assert_eq!(std::fs::read(r.0.join("tracked")).unwrap(), b"changed");
}

#[test]
fn refused_pairs_and_record_copies_return_one_document_with_json() {
    let r = Repo::active();
    for args in [
        &["mv", "unknown", "dest", "--json"][..],
        &["copy", "unknown", "dest", "--json"][..],
        &["record", "copy", "bad", "--no-commit", "--json"][..],
    ] {
        let out = r.cmd(args).output().unwrap();
        assert!(!out.status.success());
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(doc["error"]["message"].is_string(), "{doc:?}");
        assert_eq!(doc["writes"], serde_json::json!([]));
    }
}

#[test]
fn record_copy_reuses_identical_objects_and_replays_onto_another_parent() {
    for replay in [false, true] {
        let r = Repo::active();
        let base = r.git(&["rev-parse", "HEAD"]);
        let common = r.git(&["rev-parse", "--git-common-dir"]);
        let repository = std::path::Path::new(&common).parent().unwrap();
        std::fs::write(repository.join("from-source"), "external work").unwrap();
        for args in [
            vec!["add", "from-source"],
            vec!["commit", "-m", "external source"],
        ] {
            let out = Command::new("git")
                .current_dir(repository)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        let source = r.git(&["rev-parse", "main"]);
        if replay {
            r.file("task", "own");
            r.git(&["add", "task"]);
            r.run(&["commit", "-m", "own"]);
        }
        let old = r.git(&["rev-parse", "HEAD"]);
        let result = r.run(&["record", "copy", &source, "--json"]);
        let doc: serde_json::Value = serde_json::from_str(&result).unwrap();
        let new = r.git(&["rev-parse", "HEAD"]);
        assert_eq!(doc["data"]["source"], source);
        assert_eq!(doc["data"]["head"], new);
        assert_eq!(new == source, !replay);
        assert_eq!(r.git(&["rev-parse", "HEAD^"]), old);
        assert_eq!(r.git(&["log", "-1", "--format=%B"]), "external source");
        assert!(r.git(&["status", "--porcelain"]).is_empty());
        assert_eq!(r.git(&["show", "HEAD:from-source"]), "external work");
        if replay {
            assert_eq!(r.git(&["show", "HEAD:task"]), "own");
        } else {
            assert_eq!(old, base);
        }
    }
}

#[test]
fn a_copy_of_a_copy_names_its_immediate_source_across_tasks() {
    let root = Repo::new();
    let start = |title: &str| {
        let id = root.run(&["task", "create", title]);
        let started: serde_json::Value =
            serde_json::from_str(&root.run(&["task", "start", &id, "--json"])).unwrap();
        (
            id,
            std::path::PathBuf::from(started["worktree"].as_str().unwrap()),
        )
    };
    let (a, first) = start("first");
    let (b, second) = start("second");
    let mut r = root;
    r.file("source", "external");
    r.git(&["add", "source"]);
    r.git(&["commit", "-m", "original"]);
    let original = r.git(&["rev-parse", "HEAD"]);
    let mut source = original.clone();
    for (task, dir) in [(a, first), (b, second)] {
        r.0 = dir;
        r.file(&task, "distinct parent");
        r.run(&["add", &task]);
        r.run(&["commit", "-m", &task]);
        r.run(&["record", "copy", &source]);
        let result = r.git(&["rev-parse", "HEAD"]);
        assert_ne!(result, source);
        assert_ne!(result, original);
        let path = format!("refs/stw/v2/state:origins/{task}/{result}.json");
        let edge: serde_json::Value = serde_json::from_str(&r.git(&["show", &path])).unwrap();
        assert_eq!(edge["kind"], "copied from");
        assert_eq!(edge["source"], source);
        assert_eq!(r.git(&["log", "-1", "--format=%B"]), "original");
        source = result;
    }
}

#[test]
fn copying_an_object_owned_by_another_task_refuses_before_changing_files() {
    let mut r = Repo::new();
    let start = |title: &str| {
        let id = r.run(&["task", "create", title]);
        let started: serde_json::Value =
            serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
        std::path::PathBuf::from(started["worktree"].as_str().unwrap())
    };
    let first = start("owner");
    let second = start("recipient");
    r.0 = first;
    r.file("foreign", "external");
    r.run(&["add", "foreign"]);
    r.run(&["commit", "-m", "original"]);
    let source = r.git(&["rev-parse", "HEAD"]);
    r.0 = second;
    let before = r.git(&["rev-parse", "HEAD"]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    r.reject(&["record", "copy", &source]);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert!(!r.0.join("foreign").exists());
}
