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
    // The only State change remembers where the applied changes came from.
    let written = r.git(&[
        "diff-tree",
        "-r",
        "--name-only",
        &metadata,
        "refs/stw/v2/state",
    ]);
    assert!(
        written.starts_with("applied/") && written.ends_with(&format!("/{oid}.json")),
        "{written}"
    );
    assert_eq!(written.lines().count(), 1, "{written}");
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

fn copy_source(kind: &str) -> (Repo, String, String, std::path::PathBuf) {
    let mut r = Repo::new();
    r.file("base", "original");
    r.git(&["add", "base"]);
    r.git(&["commit", "-m", "base"]);
    let main = r.0.clone();
    let task = r.run(&["task", "create", "test"]);
    let doc: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &task, "--json"])).unwrap();
    if kind == "edit" {
        r.file("base", "remote");
        r.git(&["add", "base"]);
    } else if kind == "delete" {
        r.git(&["rm", "base"]);
    } else {
        r.file("source", "remote");
        r.git(&["add", "source"]);
    }
    r.git(&["commit", "-m", "source"]);
    let src = r.git(&["rev-parse", "HEAD"]);
    r.0 = doc["worktree"].as_str().unwrap().into();
    r.file("own", "my own parent");
    r.run(&["add", "own"]);
    r.run(&["commit", "-m", "own"]);
    (r, src, task, main)
}

#[test]
fn locked_state_refuses_before_copy_and_retry_keeps_origin() {
    let (r, src, task, main) = copy_source("add");
    let old = r.git(&["rev-parse", "HEAD"]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let lock = main.join(".git/refs/stw/v2/state.lock");
    std::fs::write(&lock, "held").unwrap();
    let out = r.cmd(&["record", "copy", &src, "--json"]).output().unwrap();
    assert!(!out.status.success());

    assert_eq!(r.git(&["rev-parse", "HEAD"]), old);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["writes"], serde_json::json!([]));
    assert!(!r.0.join("source").exists());
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
    std::fs::remove_file(lock).unwrap();
    r.run(&["record", "copy", &src]);
    let head = r.git(&["rev-parse", "HEAD"]);
    let edge = format!("refs/stw/v2/state:origins/{task}/{head}.json");
    assert!(r.git(&["show", &edge]).contains(&src));
}
#[test]
fn locked_head_refuses_before_read_tree() {
    let (r, src, _, _) = copy_source("add");
    let admin = std::path::PathBuf::from(r.git(&["rev-parse", "--absolute-git-dir"]));
    let old = r.git(&["rev-parse", "HEAD"]);
    let index = std::fs::read(admin.join("index")).unwrap();
    std::fs::write(admin.join("HEAD.lock"), "busy").unwrap();
    let out = r.cmd(&["record", "copy", &src, "--json"]).output().unwrap();
    assert!(!out.status.success());
    let same = index == std::fs::read(admin.join("index")).unwrap();
    assert_eq!(r.git(&["rev-parse", "HEAD"]), old);
    assert!(same && !r.0.join("source").exists());
}

#[test]
fn editable_copy_refuses_an_ignored_new_path() {
    let (r, src, _, main) = copy_source("add");
    std::fs::write(main.join(".git/info/exclude"), "source\n").unwrap();
    let out = r
        .cmd(&["record", "copy", &src, "--no-commit", "--json"])
        .output()
        .unwrap();
    let file = r.0.join("source").exists();
    let index = !r.git(&["ls-files", "source"]).is_empty();
    assert!(!out.status.success() && !file && !index);
}

#[test]
fn hidden_local_edits_survive_copy() {
    for kind in ["edit", "delete"] {
        for flag in ["--skip-worktree", "--assume-unchanged"] {
            let (r, src, _, _) = copy_source(kind);
            r.git(&["update-index", flag, "base"]);
            r.file("base", "local edit");
            let out = r.cmd(&["record", "copy", &src, "--json"]).output().unwrap();
            assert!(!out.status.success());
            let data = std::fs::read_to_string(r.0.join("base")).unwrap_or_default();
            assert_eq!(data, "local edit");
        }
    }
}

#[test]
fn locked_index_survives_copy() {
    let (r, src, _, _) = copy_source("add");
    let admin = std::path::PathBuf::from(r.git(&["rev-parse", "--absolute-git-dir"]));
    std::fs::write(admin.join("index.lock"), "held").unwrap();
    let out = r.cmd(&["record", "copy", &src, "--json"]).output().unwrap();
    assert!(!out.status.success());
    assert!(!r.0.join("source").exists());
    assert_eq!(std::fs::read(admin.join("index.lock")).unwrap(), b"held");
}

#[test]
fn ignored_parent_file_survives_nested_record_additions() {
    for editable in [true, false] {
        let (r, _, _, main) = copy_source("add");
        std::fs::create_dir_all(main.join("p/q")).unwrap();
        std::fs::write(main.join("p/q/n"), "incoming").unwrap();
        for args in [vec!["add", "p/q/n"], vec!["commit", "-m", "nested"]] {
            assert!(Command::new("git")
                .current_dir(&main)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        let source = r.git(&["rev-parse", "main"]);
        std::fs::write(main.join(".git/info/exclude"), "p/q\n").unwrap();
        std::fs::create_dir(r.0.join("p")).unwrap();
        r.file("p/q", "private");
        let mut args = vec!["record", "copy", &source];
        if editable {
            args.push("--no-commit");
        }
        r.reject(&args);
        assert_eq!(std::fs::read(r.0.join("p/q")).unwrap(), b"private");
    }
}

#[test]
fn refused_replays_explain_the_specific_reason() {
    let (r, source, _, _) = copy_source("edit");
    let root = r.git(&["rev-list", "--max-parents=0", "HEAD"]);
    let reject = |oid: &str| {
        let out = r.cmd(&["record", "copy", oid, "--json"]).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["outcome"], "refused");
        assert_eq!(doc["writes"], serde_json::json!([]));
        doc["error"]["message"].as_str().unwrap().to_string()
    };
    assert!(reject(&root).contains("root"));
    let parent = r.git(&["rev-parse", "HEAD"]);
    let merge = r.git(&[
        "commit-tree",
        "HEAD^{tree}",
        "-p",
        &parent,
        "-p",
        &source,
        "-m",
        "merge",
    ]);
    assert!(reject(&merge).contains("merge"));
    r.file("base", "mine");
    r.run(&["commit", "-m", "own edit"]);
    let conflict = reject(&source);
    assert!(conflict.contains("base") && conflict.contains(&format!("git cherry-pick {source}")));
    let empty = reject(&r.git(&["rev-parse", "HEAD"]));
    assert!(empty.contains("already") && !empty.contains("conflict"));
}

#[test]
fn file_preview_checks_the_task_owner_without_repairing_the_index() {
    let r = Repo::active();
    r.file("own", "my file");
    r.run(&["add", "own"]);
    r.run(&["commit", "-m", "own"]);
    r.file("new", "new");
    for args in [
        vec!["rename", "own", "next"],
        vec!["copy", "own", "next"],
        vec!["add", "new"],
        vec!["forget", "own"],
        vec!["remove", "own"],
    ] {
        let out = r
            .cmd(&args)
            .arg("--dry-run")
            .env("STW_ACTOR", "other")
            .output()
            .unwrap();
        assert!(!out.status.success(), "{args:?}");
    }
}

#[test]
fn editable_copy_allows_later_edits_to_existing_files_and_keeps_removals() {
    let mut r = Repo::new();
    r.file("edit", "old");
    r.file("gone", "old");
    r.git(&["add", "edit", "gone"]);
    r.git(&["commit", "-m", "base"]);
    let id = r.run(&["task", "create", "apply"]);
    let started: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
    r.file("edit", "new");
    r.file("added", "fresh");
    r.git(&["rm", "gone"]);
    r.git(&["add", "edit", "added"]);
    r.git(&["commit", "-m", "source"]);
    let src = r.git(&["rev-parse", "HEAD"]);
    r.0 = started["worktree"].as_str().unwrap().into();
    r.run(&["record", "copy", &src, "--no-commit"]);
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "gone");
    r.file("edit", "further edit");
    r.run(&["commit", "-m", "independent"]);
    assert_eq!(r.git(&["show", "HEAD:edit"]), "further edit");
    assert_eq!(r.git(&["show", "HEAD:added"]), "fresh");
    assert!(r.git(&["ls-tree", "HEAD", "gone"]).is_empty());
}

fn pause_copy(r: &Repo, src: &str, point: &str) -> (std::process::Child, std::path::PathBuf) {
    let gate = r.1.path().join("release");
    let mut child = r
        .cmd(&["record", "copy", src, "--json"])
        .env("STW_UNDO_PAUSE_AT", point)
        .env("STW_UNDO_PAUSE_FILE", &gate)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while !gate.with_extension("reached").exists() {
        assert!(
            child.try_wait().unwrap().is_none(),
            "copy exited before {point}"
        );
        if start.elapsed() > std::time::Duration::from_secs(20) {
            let _ = child.kill();
            panic!("missing {point}");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    (child, gate)
}

#[test]
fn interrupted_copy_keeps_its_origin_on_the_next_commit() {
    let (r, src, task, _) = copy_source("add");
    let (mut child, _) = pause_copy(&r, &src, "copy-after-head");
    child.kill().unwrap();
    child.wait().unwrap();
    let copied = r.git(&["rev-parse", "HEAD"]);
    r.file("own", "later changes");
    r.run(&["commit", "-m", "later"]);
    assert_eq!(r.git(&["rev-parse", "HEAD^"]), copied);
    let path = format!("refs/stw/v2/state:origins/{task}/{copied}.json");
    assert!(r.git(&["show", &path]).contains(&src));
}

#[test]
fn late_state_failure_reports_the_files_tip_and_operation() {
    let (r, src, task, main) = copy_source("add");
    let (child, gate) = pause_copy(&r, &src, "copy-after-head");
    let lock = main.join(".git/refs/stw/v2/state.lock");
    std::fs::write(&lock, "held").unwrap();
    std::fs::write(gate, "resume").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(doc["operation"].is_string(), "{doc}");
    assert_eq!(
        doc["writes"],
        serde_json::json!(["worktree", "index", "HEAD"])
    );
    let copied = r.git(&["rev-parse", "HEAD"]);
    std::fs::remove_file(lock).unwrap();
    r.file("own", "unrelated work");
    r.run(&["commit", "-m", "next"]);
    let path = format!("refs/stw/v2/state:origins/{task}/{copied}.json");
    assert!(r.git(&["show", &path]).contains(&src));
    assert_eq!(r.git(&["show", "HEAD:own"]), "unrelated work");
}

#[test]
fn replacing_an_ignored_directory_never_deletes_its_children() {
    for editable in [false, true] {
        let (r, src, _, main) = copy_source("add");
        std::fs::write(main.join(".git/info/exclude"), "source/\n").unwrap();
        std::fs::create_dir(r.0.join("source")).unwrap();
        r.file("source/private", "only here");
        let mut args = vec!["record", "copy", &src];
        if editable {
            args.push("--no-commit");
        }
        r.reject(&args);
        assert_eq!(
            std::fs::read(r.0.join("source/private")).unwrap(),
            b"only here"
        );
    }
}

#[test]
fn a_late_head_lock_keeps_the_staged_copy_and_identifies_the_write() {
    let (r, src, _, _) = copy_source("add");
    let admin = std::path::PathBuf::from(r.git(&["rev-parse", "--absolute-git-dir"]));
    let before = r.git(&["rev-parse", "HEAD"]);
    let (child, gate) = pause_copy(&r, &src, "copy-before-head");
    std::fs::write(admin.join("HEAD.lock"), "busy").unwrap();
    std::fs::write(gate, "resume").unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(!result.status.success());
    let json: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(json["writes"], serde_json::json!(["worktree", "index"]));
    assert!(json["operation"].is_string());
    assert_eq!(r.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(r.git(&["show", ":source"]), "remote");
    assert_eq!(std::fs::read(admin.join("HEAD.lock")).unwrap(), b"busy");
    std::fs::remove_file(admin.join("HEAD.lock")).unwrap();
    r.file("own", "later edit");
    r.run(&["commit", "-m", "keep both"]);
    assert_eq!(r.git(&["show", "HEAD:own"]), "later edit");
    assert_eq!(r.git(&["show", "HEAD:source"]), "remote");
}

#[test]
fn copy_rechecks_ignored_destinations_immediately_before_checkout() {
    let (r, src, _, main) = copy_source("add");
    std::fs::write(main.join(".git/info/exclude"), "source\n").unwrap();
    let before = r.git(&["rev-parse", "HEAD"]);
    let (child, gate) = pause_copy(&r, &src, "copy-before-checkout");
    r.file("source", "local only");
    std::fs::write(gate, "resume").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(std::fs::read(r.0.join("source")).unwrap(), b"local only");
    assert!(!out.status.success());
    assert_eq!(r.git(&["rev-parse", "HEAD"]), before);
    assert!(r.git(&["ls-files", "source"]).is_empty());
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["writes"], serde_json::json!([]));
}

fn commit_on_main(main: &std::path::Path, files: &[&str]) {
    for args in [
        vec!["add", "-f", "--"]
            .into_iter()
            .chain(files.iter().copied())
            .collect::<Vec<_>>(),
        vec!["commit", "-m", "next"],
    ] {
        let out = Command::new("git")
            .current_dir(main)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
}

#[test]
fn editable_copy_keeps_intent_for_files_ignored_by_the_incoming_rules() {
    let (r, _, _, main) = copy_source("add");
    std::fs::write(main.join(".gitignore"), "extra\n").unwrap();
    std::fs::write(main.join("extra"), "tracked source").unwrap();
    commit_on_main(&main, &[".gitignore", "extra"]);
    let source = r.git(&["rev-parse", "main"]);
    r.run(&["record", "copy", &source, "--no-commit"]);
    assert_eq!(r.git(&["ls-files", "extra"]), "extra");
    assert!(r.git(&["diff", "--cached", "--name-only"]).is_empty());
    r.file("extra", "later edit");
    r.run(&["commit", "-m", "editable"]);
    assert_eq!(r.git(&["show", "HEAD:extra"]), "later edit");
}

#[test]
fn second_copy_uses_the_recovered_task_and_reports_a_repaired_refusal() {
    for retry_same in [false, true] {
        let (r, src, task, main) = copy_source("add");
        std::fs::write(main.join("next"), "another").unwrap();
        commit_on_main(&main, &["next"]);
        let next = r.git(&["rev-parse", "main"]);
        let (mut child, _) = pause_copy(&r, &src, "copy-after-head");
        child.kill().unwrap();
        child.wait().unwrap();
        let copied = r.git(&["rev-parse", "HEAD"]);
        let oid = if retry_same { &src } else { &next };
        let out = r.cmd(&["record", "copy", oid, "--json"]).output().unwrap();
        let path = format!("refs/stw/v2/state:origins/{task}/{copied}.json");
        assert!(r.git(&["show", &path]).contains(&src));
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        if retry_same {
            assert!(!out.status.success(), "{out:?}");
            assert_eq!(doc["writes"], serde_json::json!(["Task"]));
            assert_eq!(r.git(&["rev-parse", "HEAD"]), copied);
        } else {
            assert!(out.status.success(), "{out:?}");
            assert_eq!(r.git(&["rev-parse", "HEAD^"]), copied);
            let edge = format!(
                "refs/stw/v2/state:origins/{task}/{}.json",
                r.git(&["rev-parse", "HEAD"])
            );
            assert!(r.git(&["show", &edge]).contains(&next));
        }
    }
}

#[test]
fn copy_recovery_follows_a_plain_git_commit_after_the_tip_moved() {
    let (r, source, task, _) = copy_source("add");
    let (mut child, _) = pause_copy(&r, &source, "copy-after-head");
    child.kill().unwrap();
    child.wait().unwrap();
    let copied = r.git(&["rev-parse", "HEAD"]);
    r.file("own", "later record");
    r.git(&["commit", "-am", "later"]);
    let next = r.git(&["rev-parse", "HEAD"]);
    r.file("more", "unrelated");
    r.run(&["add", "more"]);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), next);
    let edge = format!("refs/stw/v2/state:origins/{task}/{copied}.json");
    assert!(r.git(&["show", &edge]).contains(&source));
    r.run(&["commit", "-m", "after recovery"]);
    assert_eq!(r.git(&["rev-parse", "HEAD^^"]), copied);
    assert_eq!(r.git(&["show", "HEAD:own"]), "later record");
}

#[test]
fn copy_recovery_leaves_files_alone_at_the_old_tip_or_after_abandonment() {
    for abandon in [false, true] {
        let (r, source, _, _) = copy_source("add");
        if abandon {
            // Moving back one step keeps all already saved Task Records.
            r.file("own", "later Git edit");
            r.git(&["commit", "-am", "later Git record"]);
        }
        let (mut child, _) = pause_copy(&r, &source, "copy-before-head");
        child.kill().unwrap();
        child.wait().unwrap();
        if abandon {
            r.git(&["reset", "--hard", "HEAD~1"]);
            r.file("source", "private");
        }
        let head = r.git(&["rev-parse", "HEAD"]);
        let bytes = std::fs::read(r.0.join("source")).unwrap();
        r.file("next", "fresh");
        let out = r.cmd(&["add", "next"]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let warning = String::from_utf8_lossy(&out.stderr);
        assert!(
            warning.contains(if abandon { "abandoned" } else { "interrupted" }),
            "{warning}"
        );
        assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(std::fs::read(r.0.join("source")).unwrap(), bytes);
        assert_eq!(r.git(&["ls-files", "next"]), "next");
    }
}

#[test]
fn abandoning_a_copy_does_not_override_the_separate_saved_history_check() {
    let (r, source, _, _) = copy_source("add");
    let (mut child, _) = pause_copy(&r, &source, "copy-before-head");
    child.kill().unwrap();
    child.wait().unwrap();
    r.git(&["reset", "--hard", "HEAD~1"]);
    let admin = std::path::PathBuf::from(r.git(&["rev-parse", "--absolute-git-dir"]));
    r.file("private", "later");
    let out = r.cmd(&["add", "private"]).output().unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("abandoned"),
        "{out:?}"
    );
    assert!(!admin.join("stw-copy-pending").exists());
    assert_eq!(std::fs::read(r.0.join("private")).unwrap(), b"later");
}

#[test]
fn copy_recovery_allows_git_commit_after_a_failed_checkout() {
    let (r, source, _, _) = copy_source("add");
    let admin = std::path::PathBuf::from(r.git(&["rev-parse", "--absolute-git-dir"]));
    let marker = admin.join("stw-copy-pending");
    // Make read-tree itself fail, after the initial lock check.
    let (child, gate) = pause_copy(&r, &source, "copy-before-checkout");
    let lock = admin.join("index.lock");
    std::fs::write(&lock, "busy").unwrap();
    std::fs::write(gate, "resume").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(std::fs::read(&lock).unwrap(), b"busy");
    std::fs::remove_file(lock).unwrap();
    assert!(marker.exists(), "{out:?}");
    r.git(&["reset", "--hard"]);
    r.file("own", "new record");
    r.git(&["commit", "-am", "later"]);
    r.file("fresh", "private");
    let out = r.cmd(&["add", "fresh"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("abandoned"));
    assert!(!marker.exists());
    assert_eq!(r.git(&["show", "HEAD:own"]), "new record");
}

#[test]
fn file_status_needs_no_task_lock_binding_or_actor() {
    let (mut r, src, _, main) = copy_source("add");
    r.file("local", "visible");
    let files = |repo: &Repo, explicit: bool| {
        let mut cmd = repo.cmd(&["status", "--json"]);
        if explicit {
            cmd.arg("--files");
        }
        let out = cmd.env("STW_ACTOR", "reviewer").output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["writes"], serde_json::json!([]));
        assert!(
            report["data"]["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["path"] == "local"),
            "{report}"
        );
    };
    files(&r, false);
    let admin = std::path::PathBuf::from(r.git(&["rev-parse", "--absolute-git-dir"]));
    std::fs::create_dir(admin.join("rebase-merge")).unwrap();
    files(&r, true);
    files(&r, false);
    std::fs::remove_dir(admin.join("rebase-merge")).unwrap();
    std::fs::remove_file(r.0.join("local")).unwrap();
    let (mut child, _) = pause_copy(&r, &src, "copy-after-head");
    child.kill().unwrap();
    child.wait().unwrap();
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    r.file("local", "visible");
    files(&r, false);
    assert!(admin.join("stw-copy-pending").exists());
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
    r.0 = main;
    r.file("local", "visible");
    files(&r, true);
}

fn shape_change(folder: bool) -> (Repo, String) {
    let mut r = Repo::new();
    if folder {
        std::fs::create_dir_all(r.0.join("shape/sub")).unwrap();
        r.file("shape/sub/child", "base");
    } else {
        r.file("shape", "base");
    }
    r.git(&["add", "shape"]);
    r.git(&["commit", "-m", "before"]);
    let task = r.run(&["task", "create", "shape"]);
    let doc: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &task, "--json"])).unwrap();
    r.git(&["rm", "-r", "shape"]);
    if folder {
        r.file("shape", "replacement");
    } else {
        std::fs::create_dir_all(r.0.join("shape/sub")).unwrap();
        r.file("shape/sub/child", "replacement");
    }
    r.git(&["add", "shape"]);
    r.git(&["commit", "-m", "change shape"]);
    let source = r.git(&["rev-parse", "HEAD"]);
    r.0 = doc["worktree"].as_str().unwrap().into();
    (r, source)
}

#[test]
fn copy_replaces_clean_tracked_files_and_directories_in_both_directions() {
    for folder in [true, false] {
        for editable in [false, true] {
            let (r, source) = shape_change(folder);
            let mut args = vec!["record", "copy", &source];
            if editable {
                args.push("--no-commit");
            }
            r.run(&args);
            let path = if folder { "shape" } else { "shape/sub/child" };
            assert_eq!(std::fs::read(r.0.join(path)).unwrap(), b"replacement");
            if editable {
                r.file(path, "later");
                r.run(&["commit", "-m", "new contents"]);
                assert_eq!(r.git(&["show", &format!("HEAD:{path}")]), "later");
            }
        }
    }
}

#[test]
fn copy_keeps_private_children_and_edited_parent_files() {
    for folder in [true, false] {
        let (r, source) = shape_change(folder);
        let path = if folder { "shape/private" } else { "shape" };
        let admin = std::path::PathBuf::from(r.git(&["rev-parse", "--git-common-dir"]));
        std::fs::write(admin.join("info/exclude"), "shape/private\n").unwrap();
        r.file(path, "local only");
        r.reject(&["record", "copy", &source]);
        assert_eq!(std::fs::read(r.0.join(path)).unwrap(), b"local only");
    }
}

#[test]
fn copy_accepts_unrelated_hidden_index_entries() {
    for flag in ["--skip-worktree", "--assume-unchanged"] {
        let (r, src, _, _) = copy_source("add");
        r.git(&["update-index", flag, "base"]);
        r.file("base", "private");
        let marker = r.git(&["ls-files", "-v", "base"]);
        r.run(&["record", "copy", &src]);
        assert_eq!(r.git(&["ls-files", "-v", "base"]), marker);
        assert_eq!(std::fs::read(r.0.join("base")).unwrap(), b"private");
        assert_eq!(r.git(&["show", "HEAD:source"]), "remote");
    }
}
#[test]
fn j9wb_copy_already_in_stream_is_dropped_after_rebase() {
    let (mut r, source, task, main) = copy_source("add");
    let own = r.git(&["rev-parse", "HEAD"]);
    r.run(&["record", "copy", &source]);
    let copied = r.git(&["rev-parse", "HEAD"]);
    assert_ne!(copied, source);
    let edge = format!("refs/stw/v2/state:origins/{task}/{copied}.json");
    let origin: serde_json::Value = serde_json::from_str(&r.git(&["show", &edge])).unwrap();
    assert_eq!(origin["source"], source);
    let worktree = r.0.clone();
    r.0 = main;
    r.file("later-stream", "other work");
    r.git(&["add", "later-stream"]);
    r.git(&["commit", "-m", "later stream work"]);
    let stream = r.git(&["rev-parse", "HEAD"]);
    r.0 = worktree;
    r.git(&["rebase", "main"]);
    assert_eq!(r.git(&["rev-parse", "HEAD^"]), stream);
    assert_ne!(r.git(&["rev-parse", "HEAD"]), own);
    r.file("after-rebase", "new work");
    r.run(&["add", "after-rebase"]);
    r.run(&["commit", "-m", "continue after rebase"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    r.run(&["task", "finish"]);
    let path = format!("refs/stw/v2/state:tasks/{}/{task}.cbor", &task[..2]);
    let raw = Command::new("git")
        .current_dir(&r.0)
        .args(["show", &path])
        .output()
        .unwrap();
    assert!(raw.status.success());
    let doc = stw::task_storage::Document::read(&raw.stdout).unwrap();
    let stw::task_storage::Entry::Task(saved) = doc.entry().unwrap() else {
        panic!("expected Task")
    };
    let records: Vec<_> = saved
        .records
        .as_ref()
        .unwrap()
        .iter()
        .map(|oid| oid.hex())
        .collect();
    assert_eq!(records.len(), 2);
    assert_eq!(records.last().unwrap(), &head);
    assert!(!records.contains(&copied));
    assert!(!records.contains(&source));
}

#[test]
fn j9wb_plain_cherry_pick_already_in_stream_is_dropped_after_rebase() {
    let (mut r, source, task, main) = copy_source("add");
    r.git(&["cherry-pick", &source]);
    let copied = r.git(&["rev-parse", "HEAD"]);
    assert_ne!(copied, source);
    r.file("after-pick", "own work");
    r.run(&["add", "after-pick"]);
    r.run(&["commit", "-m", "own after cherry-pick"]);
    let worktree = r.0.clone();
    r.0 = main;
    r.file("later-stream", "other work");
    r.git(&["add", "later-stream"]);
    r.git(&["commit", "-m", "later stream work"]);
    r.0 = worktree;
    r.git(&["rebase", "main"]);
    r.file("after-rebase", "new work");
    r.run(&["add", "after-rebase"]);
    r.run(&["commit", "-m", "continue after rebase"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    r.run(&["task", "finish"]);
    let path = format!("refs/stw/v2/state:tasks/{}/{task}.cbor", &task[..2]);
    let raw = Command::new("git")
        .current_dir(&r.0)
        .args(["show", &path])
        .output()
        .unwrap();
    assert!(raw.status.success());
    let doc = stw::task_storage::Document::read(&raw.stdout).unwrap();
    let stw::task_storage::Entry::Task(saved) = doc.entry().unwrap() else {
        panic!("expected Task")
    };
    let records: Vec<_> = saved
        .records
        .as_ref()
        .unwrap()
        .iter()
        .map(|oid| oid.hex())
        .collect();
    assert_eq!(records.len(), 3);
    assert_eq!(records.last().unwrap(), &head);
    assert!(!records.contains(&copied));
    assert!(!records.contains(&source));
}

#[test]
fn j9wb_same_patch_from_outside_stream_does_not_prove_a_copy() {
    check_copy_origin(false);
}

#[test]
fn j9wb_different_patch_on_stream_does_not_prove_a_copy() {
    check_copy_origin(true);
}

fn check_copy_origin(different_patch: bool) {
    use std::io::Write;
    use std::process::Stdio;
    let (mut r, source, task, main) = copy_source("add");
    r.run(&["record", "copy", &source]);
    let copied = r.git(&["rev-parse", "HEAD"]);
    let tree = r.git(&["rev-parse", &format!("{source}^{{tree}}")]);
    let parent = r.git(&["rev-parse", &format!("{source}^")]);
    let outside = r.git(&[
        "commit-tree",
        &tree,
        "-p",
        &parent,
        "-m",
        "same patch elsewhere",
    ]);
    assert_ne!(outside, source);
    let origin = if different_patch {
        let worktree = r.0.clone();
        r.0 = main.clone();
        r.file("unrelated", "different patch");
        r.git(&["add", "unrelated"]);
        r.git(&["commit", "-m", "different source"]);
        let id = r.git(&["rev-parse", "HEAD"]);
        r.0 = worktree;
        id
    } else {
        outside
    };
    let old = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let bytes =
        serde_json::to_vec(&serde_json::json!({"kind":"copied from", "source":origin})).unwrap();
    let mut child = Command::new("git")
        .current_dir(&r.0)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&bytes).unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    let blob = String::from_utf8(result.stdout).unwrap().trim().to_owned();
    let index = r.1.path().join("j9wb-origin-index");
    let git_index = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&r.0)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git_index(&["read-tree", &old]);
    git_index(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},origins/{task}/{copied}.json"),
    ]);
    let tree = git_index(&["write-tree"]);
    let tampered = r.git(&["commit-tree", &tree, "-p", &old, "-m", "synthetic origin"]);
    r.git(&["update-ref", "refs/stw/v2/state", &tampered, &old]);
    let worktree = r.0.clone();
    r.0 = main;
    r.file("later-stream", "other work");
    r.git(&["add", "later-stream"]);
    r.git(&["commit", "-m", "later stream work"]);
    r.0 = worktree;
    r.git(&["rebase", "main"]);
    r.file("after-rebase", "keep me");
    let before_head = r.git(&["rev-parse", "HEAD"]);
    let before_status = r.git(&["status", "--porcelain"]);
    let result = r.cmd(&["add", "after-rebase"]).output().unwrap();
    assert!(!result.status.success(), "{result:?}");
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(
        error.contains("missing or its replacement is ambiguous"),
        "{error}"
    );
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), tampered);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), before_head);
    assert_eq!(r.git(&["status", "--porcelain"]), before_status);
    assert_eq!(
        std::fs::read_to_string(r.0.join("after-rebase")).unwrap(),
        "keep me"
    );
}

#[test]
fn j9wb_same_patch_in_stream_does_not_discard_an_own_record() {
    let (mut r, _, _, main) = copy_source("add");
    let own = r.git(&["rev-parse", "HEAD"]);
    r.file("own-tail", "more own work");
    r.run(&["add", "own-tail"]);
    r.run(&["commit", "-m", "more own work"]);
    let worktree = r.0.clone();
    r.0 = main;
    r.git(&["cherry-pick", &own]);
    r.file("later-stream", "other work");
    r.git(&["add", "later-stream"]);
    r.git(&["commit", "-m", "later stream work"]);
    r.0 = worktree;
    r.git(&["rebase", "main"]);
    r.file("after-rebase", "keep me");
    let before_head = r.git(&["rev-parse", "HEAD"]);
    let before_state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let before_status = r.git(&["status", "--porcelain"]);
    let result = r.cmd(&["add", "after-rebase"]).output().unwrap();
    assert!(!result.status.success(), "{result:?}");
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(
        error.contains("not represented") || error.contains("missing"),
        "{error}"
    );
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), before_state);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), before_head);
    assert_eq!(r.git(&["status", "--porcelain"]), before_status);
    assert_eq!(
        std::fs::read_to_string(r.0.join("after-rebase")).unwrap(),
        "keep me"
    );
}

#[test]
fn j9wb_duplicate_stream_patches_do_not_prove_a_plain_cherry_pick_source() {
    let (mut r, source, _, main) = copy_source("add");
    r.git(&["cherry-pick", &source]);
    r.file("after-pick", "own work");
    r.run(&["add", "after-pick"]);
    r.run(&["commit", "-m", "own after cherry-pick"]);
    let worktree = r.0.clone();
    r.0 = main;
    r.git(&["revert", "--no-edit", &source]);
    r.git(&["cherry-pick", &source]);
    r.file("later-stream", "other work");
    r.git(&["add", "later-stream"]);
    r.git(&["commit", "-m", "later stream work"]);
    r.0 = worktree;
    r.git(&["rebase", "main"]);
    r.file("after-rebase", "keep me");
    let before_head = r.git(&["rev-parse", "HEAD"]);
    let before_state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let before_status = r.git(&["status", "--porcelain"]);
    let result = r.cmd(&["add", "after-rebase"]).output().unwrap();
    assert!(!result.status.success(), "{result:?}");
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(
        error.contains("missing or its replacement is ambiguous"),
        "{error}"
    );
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), before_state);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), before_head);
    assert_eq!(r.git(&["status", "--porcelain"]), before_status);
    assert_eq!(
        std::fs::read_to_string(r.0.join("after-rebase")).unwrap(),
        "keep me"
    );
}

#[test]
fn j9wb_copy_at_stream_tip_is_not_reclaimed_as_task_work() {
    let (r, source, task, _) = copy_source("add");
    r.run(&["record", "copy", &source]);
    let copied = r.git(&["rev-parse", "HEAD"]);
    r.git(&["rebase", "main"]);
    assert_eq!(r.git(&["rev-parse", "HEAD^"]), source);
    r.file("after-rebase", "new work");
    r.run(&["add", "after-rebase"]);
    r.run(&["commit", "-m", "continue after rebase"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    r.run(&["task", "finish"]);
    let path = format!("refs/stw/v2/state:tasks/{}/{task}.cbor", &task[..2]);
    let raw = Command::new("git")
        .current_dir(&r.0)
        .args(["show", &path])
        .output()
        .unwrap();
    assert!(raw.status.success());
    let doc = stw::task_storage::Document::read(&raw.stdout).unwrap();
    let stw::task_storage::Entry::Task(saved) = doc.entry().unwrap() else {
        panic!("expected Task")
    };
    let records: Vec<_> = saved
        .records
        .as_ref()
        .unwrap()
        .iter()
        .map(|oid| oid.hex())
        .collect();
    assert_eq!(records.len(), 2);
    assert_eq!(records.last().unwrap(), &head);
    assert!(!records.contains(&copied));
    assert!(!records.contains(&source));
}

#[test]
fn j9wb_reverted_stream_copy_is_not_silently_discarded() {
    let (mut r, source, _, main) = copy_source("add");
    let own = r.git(&["rev-parse", "HEAD"]);
    r.run(&["record", "copy", &source]);
    let worktree = r.0.clone();
    r.0 = main;
    r.git(&["revert", "--no-edit", &source]);
    r.file("later-stream", "other work");
    r.git(&["add", "later-stream"]);
    r.git(&["commit", "-m", "later stream work"]);
    r.0 = worktree;
    r.git(&["checkout", "--detach", "main"]);
    r.git(&["cherry-pick", &own]);
    assert!(!r.0.join("source").exists());
    r.file("after-replay", "keep me");
    let before_head = r.git(&["rev-parse", "HEAD"]);
    let before_state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let before_status = r.git(&["status", "--porcelain"]);
    let result = r.cmd(&["add", "after-replay"]).output().unwrap();
    assert!(!result.status.success(), "{result:?}");
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(
        error.contains("missing or its replacement is ambiguous"),
        "{error}"
    );
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), before_state);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), before_head);
    assert_eq!(r.git(&["status", "--porcelain"]), before_status);
    assert_eq!(
        std::fs::read_to_string(r.0.join("after-replay")).unwrap(),
        "keep me"
    );
}

#[test]
fn j9wb_same_patch_with_different_source_does_not_prove_a_plain_cherry_pick() {
    let (mut r, source, _, main) = copy_source("add");
    let tree = r.git(&["rev-parse", &format!("{source}^{{tree}}")]);
    let parent = r.git(&["rev-parse", &format!("{source}^")]);
    let outside = r.git(&[
        "commit-tree",
        &tree,
        "-p",
        &parent,
        "-m",
        "different source",
    ]);
    assert_ne!(outside, source);
    r.git(&["cherry-pick", &outside]);
    r.file("after-pick", "own work");
    r.run(&["add", "after-pick"]);
    r.run(&["commit", "-m", "own after cherry-pick"]);
    let worktree = r.0.clone();
    r.0 = main;
    r.file("later-stream", "other work");
    r.git(&["add", "later-stream"]);
    r.git(&["commit", "-m", "later stream work"]);
    r.0 = worktree;
    r.git(&["rebase", "main"]);
    r.file("after-rebase", "keep me");
    let before_head = r.git(&["rev-parse", "HEAD"]);
    let before_state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let before_status = r.git(&["status", "--porcelain"]);
    let result = r.cmd(&["add", "after-rebase"]).output().unwrap();
    assert!(!result.status.success(), "{result:?}");
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(
        error.contains("missing or its replacement is ambiguous"),
        "{error}"
    );
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), before_state);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), before_head);
    assert_eq!(r.git(&["status", "--porcelain"]), before_status);
    assert_eq!(
        std::fs::read_to_string(r.0.join("after-rebase")).unwrap(),
        "keep me"
    );
}

fn continue_after_only_copy(bridge: bool) {
    let mut r = Repo::new();
    r.file("base", "base");
    r.git(&["add", "base"]);
    r.git(&["commit", "-m", "base"]);
    let main = r.0.clone();
    let task = r.run(&["task", "create", "only copy"]);
    let doc: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &task, "--json"])).unwrap();
    if bridge {
        r.file("bridge", "bridge");
        r.git(&["add", "bridge"]);
        r.git(&["commit", "-m", "bridge"]);
    }
    r.file("source", "source");
    r.git(&["add", "source"]);
    r.git(&["commit", "-m", "source"]);
    let source = r.git(&["rev-parse", "HEAD"]);
    r.0 = doc["worktree"].as_str().unwrap().into();
    r.run(&["record", "copy", &source]);
    let copied = r.git(&["rev-parse", "HEAD"]);
    if bridge {
        assert_ne!(copied, source);
    }
    let worktree = r.0.clone();
    r.0 = main;
    r.file("later", "later");
    r.git(&["add", "later"]);
    r.git(&["commit", "-m", "later"]);
    let tip = r.git(&["rev-parse", "HEAD"]);
    r.0 = worktree;
    r.git(&["rebase", "main"]);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), tip);
    r.file("new", "new");
    r.run(&["add", "new"]);
    r.run(&["commit", "-m", "new"]);
    assert_eq!(r.git(&["rev-parse", "HEAD^"]), tip);
    r.run(&["task", "finish"]);
    assert_eq!(r.git(&["rev-list", "--count", "main..HEAD"]), "1");
}

#[test]
fn j9wb_only_copy_directly_above_the_base() {
    continue_after_only_copy(false);
}

#[test]
fn j9wb_only_copy_with_a_different_parent() {
    continue_after_only_copy(true);
}
