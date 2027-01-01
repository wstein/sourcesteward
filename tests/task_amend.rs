#[path = "common/isolate.rs"]
mod isolate;

use std::path::PathBuf;
use std::process::Command;

struct Scene {
    root: tempfile::TempDir,
    main: PathBuf,
    tree: PathBuf,
    task: String,
}

impl Scene {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let main = root.path().join("repo");
        std::fs::create_dir(&main).unwrap();
        let mut s = Self {
            root,
            main: main.clone(),
            tree: main,
            task: String::new(),
        };
        s.git(&["init", "-b", "main"]);
        s.git(&["config", "user.name", "Example"]);
        s.git(&["config", "user.email", "example@example.test"]);
        s.git(&["commit", "--allow-empty", "-m", "base"]);
        s.stw(&["init"]);
        s.task = s.stw(&["task", "create", "amend test"]);
        let started: serde_json::Value =
            serde_json::from_str(&s.stw(&["task", "start", &s.task, "--json"])).unwrap();
        s.tree = PathBuf::from(started["worktree"].as_str().unwrap());
        s
    }
    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(&self.tree)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_stw"));
        cmd.current_dir(&self.tree)
            .env("STW_ACTOR", "starter")
            .args(args);
        cmd
    }
    fn stw(&self, args: &[&str]) -> String {
        let out = self.cmd(args).output().unwrap();
        assert!(out.status.success(), "stw {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }
    fn file(&self, path: &str, content: &str) {
        std::fs::write(self.tree.join(path), content).unwrap();
    }
    fn first(&self) -> String {
        self.file("file", "one\n");
        self.git(&["add", "file"]);
        self.stw(&["commit", "-m", "first"]);
        self.git(&["rev-parse", "HEAD"])
    }
    fn records(&self) -> Vec<String> {
        let path = format!(
            "refs/stw/v2/state:tasks/{}/{}.cbor",
            &self.task[..2],
            self.task
        );
        let out = Command::new("git")
            .current_dir(&self.tree)
            .args(["show", &path])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let doc = stw::task_storage::Document::read(&out.stdout).unwrap();
        let stw::task_storage::Entry::Task(task) = doc.entry().unwrap() else {
            panic!("expected Task")
        };
        task.records
            .as_ref()
            .unwrap()
            .iter()
            .map(|id| id.hex())
            .collect()
    }
    fn facts(&self, rev: &str) -> String {
        self.git(&["show", "-s", "--format=%T%n%P%n%an%n%ae%n%at", rev])
    }
    fn message_bytes(&self, rev: &str) -> Vec<u8> {
        let out = Command::new("git")
            .current_dir(&self.tree)
            .args(["cat-file", "commit", rev])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let start = out
            .stdout
            .windows(2)
            .position(|bytes| bytes == b"\n\n")
            .unwrap()
            + 2;
        out.stdout[start..].to_vec()
    }
    fn index(&self) -> Vec<u8> {
        let admin = self.git(&["rev-parse", "--absolute-git-dir"]);
        std::fs::read(PathBuf::from(admin).join("index")).unwrap()
    }
}

#[test]
fn a01_amend_replaces_only_the_last_own_record() {
    let s = Scene::new();
    let before = s.first();
    let parent = s.git(&["rev-parse", "HEAD^"]);
    let author = s.git(&["show", "-s", "--format=%an <%ae> %at", "HEAD"]);
    s.file("file", "two\n");
    s.stw(&["amend", "--tracked"]);
    let after = s.git(&["rev-parse", "HEAD"]);
    assert_ne!(before, after);
    assert_eq!(s.git(&["rev-parse", "HEAD^"]), parent);
    assert_eq!(
        s.git(&["show", "-s", "--format=%an <%ae> %at", "HEAD"]),
        author
    );
    assert_eq!(s.git(&["show", "HEAD:file"]), "two");
    assert_eq!(s.records(), [after]);
}

#[test]
fn a03_amend_without_message_keeps_existing_bytes() {
    let s = Scene::new();
    s.file("file", "one\n");
    s.git(&["add", "file"]);
    s.stw(&["commit", "-m", "Subject\n\nRefs-Nit: N1"]);
    let message = s.message_bytes("HEAD");
    s.file("file", "two\n");
    s.stw(&["amend", "--tracked"]);
    assert_eq!(s.message_bytes("HEAD"), message);
    assert!(!String::from_utf8_lossy(&message).contains("Stw-Id:"));
}

#[test]
fn a04_amend_selected_file_leaves_other_work() {
    let s = Scene::new();
    s.first();
    s.file("other", "old\n");
    s.git(&["add", "other"]);
    s.stw(&["commit", "-m", "other"]);
    s.file("file", "local\n");
    s.file("other", "updated\n");
    s.stw(&["amend", "other"]);
    assert_eq!(s.git(&["show", "HEAD:other"]), "updated");
    assert_eq!(s.git(&["show", "HEAD:file"]), "one");
    assert_eq!(
        std::fs::read_to_string(s.tree.join("file")).unwrap(),
        "local\n"
    );
}

#[test]
fn selection_unchanged_commit_is_refused_without_writes() {
    let s = Scene::new();
    let before = s.first();
    let index = s.index();
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = s
        .cmd(&["commit", "-m", "another", "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "nothing-to-commit", "{doc}");
    assert_eq!(s.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(s.index(), index);
}

#[test]
fn selection_message_only_amend_replaces_the_record() {
    let s = Scene::new();
    let before = s.first();
    let facts = s.facts("HEAD");
    s.stw(&["amend", "-m", "new message"]);
    let after = s.git(&["rev-parse", "HEAD"]);
    assert_ne!(after, before);
    assert_eq!(s.facts("HEAD"), facts);
    assert_eq!(s.message_bytes("HEAD"), b"new message\n");
    assert_eq!(s.records(), [after]);
}

#[test]
fn selection_commit_allow_empty_is_not_a_supported_option() {
    let s = Scene::new();
    let before = s.first();
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let index = s.index();
    let out = s
        .cmd(&["commit", "--allow-empty", "-m", "new"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(
        error.contains("--allow-empty") && error.contains("unexpected argument"),
        "{error}"
    );
    assert_eq!(s.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(s.index(), index);
}

#[test]
fn a05_reword_changes_message_and_keeps_record_facts() {
    let s = Scene::new();
    let old = s.first();
    let facts = s.facts("HEAD");
    s.stw(&["record", "reword", "-m", "new message"]);
    let head = s.git(&["rev-parse", "HEAD"]);
    assert_ne!(old, head);
    assert_eq!(s.facts("HEAD"), facts);
    assert_eq!(s.message_bytes("HEAD"), b"new message\n");
    assert_eq!(s.records(), [head]);
}

#[test]
fn a06_reword_preserves_index_and_staged_and_unstaged_files() {
    let s = Scene::new();
    s.first();
    s.file("file", "staged\n");
    s.git(&["add", "file"]);
    s.file("file", "unstaged\n");
    s.file("untracked", "mine\n");
    let index = s.index();
    s.stw(&["reword", "-m", "new"]);
    assert_eq!(s.index(), index);
    assert_eq!(s.git(&["show", ":file"]), "staged");
    assert_eq!(
        std::fs::read_to_string(s.tree.join("file")).unwrap(),
        "unstaged\n"
    );
    assert_eq!(
        std::fs::read_to_string(s.tree.join("untracked")).unwrap(),
        "mine\n"
    );
}

#[test]
fn a07_commit_amend_and_reword_need_no_intermediate_save() {
    let s = Scene::new();
    s.first();
    s.file("file", "two\n");
    s.stw(&["amend", "--tracked"]);
    s.stw(&["reword", "-m", "final"]);
    assert_eq!(s.git(&["show", "HEAD:file"]), "two");
    assert_eq!(s.git(&["show", "-s", "--format=%s", "HEAD"]), "final");
    assert_eq!(s.records(), [s.git(&["rev-parse", "HEAD"])]);
}

#[test]
fn a08_message_sources_keep_paragraphs_and_unicode() {
    let s = Scene::new();
    s.first();
    s.stw(&["reword", "-m", "Grüße", "-m", "次の段落"]);
    assert_eq!(
        s.git(&["show", "-s", "--format=%B", "HEAD"]),
        "Grüße\n\n次の段落"
    );
    let message = s.root.path().join("message");
    std::fs::write(&message, "from file\n\nbody\n").unwrap();
    s.stw(&["reword", "-F", message.to_str().unwrap()]);
    assert_eq!(
        s.git(&["show", "-s", "--format=%B", "HEAD"]),
        "from file\n\nbody"
    );
    use std::io::Write;
    let mut child = s
        .cmd(&["reword", "-F", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"from stdin\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(s.git(&["show", "-s", "--format=%B", "HEAD"]), "from stdin");
}

#[test]
fn a09_unchanged_amend_and_reword_are_noops() {
    let s = Scene::new();
    let before = s.first();
    let index = s.index();
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let reflog = s.git(&["reflog", "show", "--format=%H", "HEAD"]);
    s.stw(&["amend", "--tracked"]);
    s.stw(&["reword", "-m", "first"]);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(s.index(), index);
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(s.git(&["reflog", "show", "--format=%H", "HEAD"]), reflog);
}

#[test]
fn a10_external_git_record_is_taken_over_with_amend() {
    let s = Scene::new();
    s.file("file", "one\n");
    s.git(&["add", "file"]);
    s.git(&["commit", "-m", "plain"]);
    s.file("file", "two\n");
    s.stw(&["amend", "--tracked"]);
    assert_eq!(s.git(&["show", "HEAD:file"]), "two");
    assert_eq!(s.records(), [s.git(&["rev-parse", "HEAD"])]);
}

#[test]
fn a16_reword_does_not_invent_or_change_historical_trailers() {
    let s = Scene::new();
    s.file("file", "one\n");
    s.git(&["add", "file"]);
    s.stw(&["commit", "-m", "old\n\nRefs-Nit: N1"]);
    let old = s.git(&["rev-parse", "HEAD"]);
    s.stw(&["reword", "-m", "new"]);
    assert_eq!(s.git(&["show", "-s", "--format=%B", "HEAD"]), "new");
    assert_eq!(
        s.git(&["show", "-s", "--format=%B", &old]),
        "old\n\nRefs-Nit: N1"
    );
}

#[test]
fn reword_keeps_an_empty_record() {
    let s = Scene::new();
    let first = s.first();
    s.git(&["commit", "--allow-empty", "-m", "empty"]);
    s.stw(&["reword", "-m", "renamed"]);
    let renamed = s.git(&["rev-parse", "HEAD"]);
    assert_eq!(s.records(), [first, renamed]);
    assert_eq!(s.git(&["log", "-1", "--format=%s"]), "renamed");
    assert_eq!(
        s.git(&["rev-parse", "HEAD^{tree}"]),
        s.git(&["rev-parse", "HEAD^^{tree}"])
    );
}

#[test]
fn a11_rebase_then_native_amend_keeps_stream_outside_the_task() {
    let mut s = Scene::new();
    s.first();
    let tree = s.tree.clone();
    s.tree = s.main.clone();
    s.file("stream", "stream\n");
    s.git(&["add", "stream"]);
    s.git(&["commit", "-m", "stream"]);
    let stream = s.git(&["rev-parse", "HEAD"]);
    s.tree = tree;
    s.git(&["rebase", "main"]);
    s.file("file", "two\n");
    s.stw(&["amend", "--tracked"]);
    assert_eq!(s.git(&["rev-parse", "HEAD^"]), stream);
    assert_eq!(s.records(), [s.git(&["rev-parse", "HEAD"])]);
}

#[test]
fn a12_own_interactive_fixup_can_be_followed_by_reword() {
    let s = Scene::new();
    s.first();
    s.file("file", "two\n");
    s.stw(&["commit", "-m", "second"]);
    let out = Command::new("git")
        .current_dir(&s.tree)
        .env("GIT_SEQUENCE_EDITOR", "sed -i.bak 2s/^pick/fixup/")
        .args(["rebase", "-i", "HEAD~2"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    s.stw(&["reword", "-m", "combined"]);
    assert_eq!(s.git(&["show", "HEAD:file"]), "two");
    assert_eq!(s.records(), [s.git(&["rev-parse", "HEAD"])]);
}

#[test]
fn a13_git_am_record_can_be_amended() {
    let s = Scene::new();
    s.first();
    s.file("new", "patch\n");
    s.git(&["add", "new"]);
    s.git(&["commit", "-m", "patch"]);
    let original = s.git(&["rev-parse", "HEAD"]);
    let patch = Command::new("git")
        .current_dir(&s.tree)
        .args(["format-patch", "-1", "--stdout"])
        .output()
        .unwrap();
    assert!(patch.status.success(), "{patch:?}");
    let path = s.root.path().join("change.patch");
    std::fs::write(&path, patch.stdout).unwrap();
    s.git(&["reset", "--hard", "HEAD^"]);
    s.file("bridge", "bridge\n");
    s.git(&["add", "bridge"]);
    s.git(&["commit", "-m", "bridge"]);
    s.git(&["am", path.to_str().unwrap()]);
    assert_ne!(s.git(&["rev-parse", "HEAD"]), original);
    s.file("new", "amended\n");
    s.stw(&["amend", "--tracked"]);
    assert_eq!(s.git(&["show", "HEAD:new"]), "amended");
    assert_eq!(s.records().last(), Some(&s.git(&["rev-parse", "HEAD"])));
}

#[test]
fn a14_reword_supports_current_undo_and_redo() {
    let s = Scene::new();
    let before = s.first();
    s.stw(&["reword", "-m", "second"]);
    let after = s.git(&["rev-parse", "HEAD"]);
    s.stw(&["undo"]);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), before);
    s.stw(&["redo"]);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), after);
}

/// Amends the last Record with new content, walks back and forth, and writes on both stands.
fn undo_and_redo_of_an_amend(second: bool, new_file: bool) {
    let s = Scene::new();
    let mut below = Vec::new();
    if second {
        below.push(s.first());
        s.file("other", "base\n");
        s.git(&["add", "other"]);
        s.stw(&["commit", "-m", "second"]);
    } else {
        s.first();
    }
    let old = s.git(&["rev-parse", "HEAD"]);
    let changed = if new_file { "added" } else { "file" };
    s.file(changed, "amended\n");
    if new_file {
        s.git(&["add", changed]);
    }
    s.stw(&["amend", "--tracked"]);
    let new = s.git(&["rev-parse", "HEAD"]);
    for _ in 0..2 {
        s.stw(&["undo"]);
        assert_eq!(s.git(&["rev-parse", "HEAD"]), old);
        let undone = format!("Record {new} (absent from HEAD) (undone)");
        let status = s.stw(&["status"]);
        assert!(status.contains(&undone), "{status}");
        s.stw(&["redo"]);
        assert_eq!(s.git(&["rev-parse", "HEAD"]), new);
    }
    s.stw(&["undo"]);
    // The old Record is the last one again, for an amend and for a commit on top of it.
    s.stw(&["amend", "--tracked", "-m", "again"]);
    let again = s.git(&["rev-parse", "HEAD"]);
    assert_eq!(s.records(), [below.as_slice(), &[again.clone()]].concat());
    s.stw(&["undo"]);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), old);
    s.stw(&["reword", "-m", "renamed"]);
    let renamed = s.git(&["rev-parse", "HEAD"]);
    assert_eq!(s.records(), [below.as_slice(), &[renamed.clone()]].concat());
    s.stw(&["undo"]);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), old);
    s.file("later", "later\n");
    s.git(&["add", "later"]);
    s.stw(&["commit", "-m", "later"]);
    let later = s.git(&["rev-parse", "HEAD"]);
    assert_eq!(s.records(), [below.as_slice(), &[old, later]].concat());
}

#[test]
fn undo_and_redo_of_an_amend_of_the_first_record() {
    undo_and_redo_of_an_amend(false, false);
}

#[test]
fn undo_and_redo_of_an_amend_of_the_second_record() {
    undo_and_redo_of_an_amend(true, false);
}

#[test]
fn undo_and_redo_of_an_amend_that_adds_a_file() {
    undo_and_redo_of_an_amend(false, true);
}

#[test]
fn undo_takes_back_two_amends_one_after_the_other() {
    let s = Scene::new();
    let first = s.first();
    s.file("file", "two\n");
    s.stw(&["amend", "--tracked"]);
    let second = s.git(&["rev-parse", "HEAD"]);
    s.file("file", "three\n");
    s.stw(&["amend", "--tracked"]);
    s.stw(&["undo"]);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), second);
    s.stw(&["undo"]);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), first);
    s.stw(&["reword", "-m", "renamed"]);
    assert_eq!(s.records(), [s.git(&["rev-parse", "HEAD"])]);
}

#[test]
fn an_undo_of_another_worktree_does_not_bring_a_replaced_record_back() {
    let s = Scene::new();
    s.first();
    s.file("file", "two\n");
    s.stw(&["amend", "--tracked"]);
    let records = s.records();
    s.stw(&["undo"]);
    let here = s.tree.to_str().unwrap();
    let mut rewritten = 0;
    for entry in std::fs::read_dir(s.main.join(".git/stw/journal")).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        if text.contains(here) {
            std::fs::write(&path, text.replace(here, "/elsewhere")).unwrap();
            rewritten += 1;
        }
    }
    assert!(rewritten > 0);
    let out = s.cmd(&["reword", "-m", "renamed"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(s.records(), records);
}

#[test]
fn a_git_commit_after_undo_and_redo_of_an_amend_is_taken_over() {
    let s = Scene::new();
    s.first();
    s.file("file", "two\n");
    s.stw(&["amend", "--tracked"]);
    let amended = s.git(&["rev-parse", "HEAD"]);
    s.stw(&["undo"]);
    s.stw(&["redo"]);
    // Without the reflog of the amend, only the journal could say that it was undone.
    s.git(&["reflog", "expire", "--expire=now", "HEAD"]);
    s.git(&["commit", "--allow-empty", "-m", "by git"]);
    let by_git = s.git(&["rev-parse", "HEAD"]);
    s.file("file", "three\n");
    s.stw(&["commit", "--tracked", "-m", "by stw"]);
    assert_eq!(
        s.records(),
        [amended, by_git, s.git(&["rev-parse", "HEAD"])]
    );
}

#[test]
fn a15_reword_respects_configured_ssh_signing() {
    let s = Scene::new();
    s.first();
    let key = s.root.path().join("signing-key");
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    s.git(&["config", "gpg.format", "ssh"]);
    s.git(&["config", "user.signingkey", key.to_str().unwrap()]);
    s.git(&["config", "commit.gpgsign", "true"]);
    s.stw(&["reword", "-m", "signed"]);
    assert!(s.git(&["cat-file", "-p", "HEAD"]).contains("\ngpgsig "));
}

#[test]
fn n01_foreign_actor_cannot_reword_an_active_task() {
    let s = Scene::new();
    let head = s.first();
    let index = s.index();
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = s
        .cmd(&["reword", "-m", "other"])
        .env("STW_ACTOR", "other")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(s.index(), index);
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn n02_base_is_not_an_own_record_to_amend() {
    let s = Scene::new();
    let head = s.git(&["rev-parse", "HEAD"]);
    s.file("file", "work\n");
    s.git(&["add", "file"]);
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = s.cmd(&["amend", "--tracked"]).output().unwrap();
    assert!(!out.status.success());
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn n03_reword_rejects_an_older_explicit_oid() {
    let s = Scene::new();
    let old = s.first();
    s.file("file", "two\n");
    s.stw(&["commit", "-m", "second"]);
    let head = s.git(&["rev-parse", "HEAD"]);
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = s.cmd(&["reword", &old, "-m", "wrong"]).output().unwrap();
    assert!(!out.status.success());
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn n05_amend_refuses_conflicting_staged_content_and_keeps_it() {
    let s = Scene::new();
    let head = s.first();
    s.file("file", "staged\n");
    s.git(&["add", "file"]);
    s.file("file", "worktree\n");
    let index = s.index();
    let out = s.cmd(&["amend", "--tracked"]).output().unwrap();
    assert!(!out.status.success());
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(s.index(), index);
    assert_eq!(
        std::fs::read_to_string(s.tree.join("file")).unwrap(),
        "worktree\n"
    );
}

#[test]
fn n06_reword_refuses_empty_or_missing_message_without_writes() {
    let s = Scene::new();
    let head = s.first();
    let index = s.index();
    for args in [
        vec!["reword", "-m", ""],
        vec!["reword", "-F", "/no/such/message"],
    ] {
        let out = s.cmd(&args).output().unwrap();
        assert!(!out.status.success());
        assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(s.index(), index);
    }
    let out = s.cmd(&["amend", "-m", ""]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("stw amend --help"), "{said}");
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
}

#[test]
fn n07_reword_runs_a_rejecting_commit_message_hook() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scene::new();
    let head = s.first();
    let index = s.index();
    let hook = s.main.join(".git/hooks/commit-msg");
    std::fs::write(&hook, "#!/bin/sh\necho message-refused >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("message-refused"));
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(s.index(), index);
}

#[test]
fn reword_runs_pure_precommit_and_commit_message_hooks() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scene::new();
    s.first();
    let tree = s.git(&["rev-parse", "HEAD^{tree}"]);
    s.file("file", "local work\n");
    let index = s.index();
    let pre_marker = s.root.path().join("precommit-ran");
    let msg_marker = s.root.path().join("commit-msg-ran");
    let shell_path =
        |path: &std::path::Path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"));
    let hooks = s.main.join(".git/hooks");
    for (name, body) in [
        (
            "pre-commit",
            format!(
                "#!/bin/sh\ngit diff --cached --quiet || exit $?\nprintf pre > {}\n",
                shell_path(&pre_marker)
            ),
        ),
        (
            "commit-msg",
            format!(
                "#!/bin/sh\ntest -s \"$1\" || exit $?\nprintf msg > {}\n",
                shell_path(&msg_marker)
            ),
        ),
    ] {
        let hook = hooks.join(name);
        std::fs::write(&hook, body).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    s.stw(&["reword", "-m", "new"]);
    assert_eq!(std::fs::read_to_string(pre_marker).unwrap(), "pre");
    assert_eq!(std::fs::read_to_string(msg_marker).unwrap(), "msg");
    assert_eq!(s.git(&["rev-parse", "HEAD^{tree}"]), tree);
    assert_eq!(s.index(), index);
    assert_eq!(
        std::fs::read_to_string(s.tree.join("file")).unwrap(),
        "local work\n"
    );
}

#[test]
fn reword_cannot_include_content_added_by_a_precommit_hook() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scene::new();
    let before = s.first();
    let tree = s.git(&["rev-parse", "HEAD^{tree}"]);
    s.file("file", "local work\n");
    let index = s.index();
    let hook = s.main.join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\ngit add file\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    if out.status.success() {
        assert_eq!(s.git(&["rev-parse", "HEAD^{tree}"]), tree);
    } else {
        assert_eq!(s.git(&["rev-parse", "HEAD"]), before);
    }
    assert_eq!(s.index(), index);
    assert_eq!(
        std::fs::read_to_string(s.tree.join("file")).unwrap(),
        "local work\n"
    );
}

#[test]
fn n09_unique_nonempty_patch_proves_external_replacement_without_reflog() {
    let s = Scene::new();
    let old = s.first();
    s.git(&["commit", "--amend", "-m", "external"]);
    let head = s.git(&["rev-parse", "HEAD"]);
    s.git(&["reflog", "expire", "--expire=now", "HEAD"]);
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let replaced = s.git(&["rev-parse", "HEAD"]);
    assert_ne!(replaced, head);
    assert_eq!(s.records(), [replaced]);
    assert_eq!(s.git(&["show", &format!("{old}:file")]), "one");
}

#[test]
fn n09_ambiguous_patch_without_reflog_is_not_claimed() {
    let s = Scene::new();
    let old = s.first();
    let base = s.git(&["rev-parse", "HEAD^"]);
    s.git(&["checkout", "--detach", &base]);
    s.file("file", "one\n");
    s.git(&["add", "file"]);
    s.git(&["commit", "-m", "first candidate"]);
    std::fs::remove_file(s.tree.join("file")).unwrap();
    s.git(&["add", "-A"]);
    s.git(&["commit", "-m", "reverse"]);
    s.file("file", "one\n");
    s.git(&["add", "file"]);
    s.git(&["commit", "-m", "second candidate"]);
    let head = s.git(&["rev-parse", "HEAD"]);
    s.git(&["reflog", "expire", "--expire=now", "HEAD"]);
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let index = s.index();
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(s.index(), index);
    assert_eq!(s.records(), [old]);
}

#[test]
fn n10_dropped_own_record_is_named_after_rebase() {
    let s = Scene::new();
    let first = s.first();
    s.file("second", "two\n");
    s.git(&["add", "second"]);
    s.stw(&["commit", "-m", "second"]);
    s.git(&["rebase", "--onto", "HEAD~2", "HEAD~1"]);
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let head = s.git(&["rev-parse", "HEAD"]);
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success());
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(text.contains(&first), "{text}");
    assert!(!text.contains("git reset --hard"), "{text}");
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn n11_forged_commit_reflog_with_nonparent_is_not_owned() {
    let mut s = Scene::new();
    let tree = s.tree.clone();
    s.tree = s.main.clone();
    s.file("foreign1", "one\n");
    s.git(&["add", "foreign1"]);
    s.git(&["commit", "-m", "foreign1"]);
    s.file("foreign2", "two\n");
    s.git(&["add", "foreign2"]);
    s.git(&["commit", "-m", "foreign2"]);
    let foreign = s.git(&["rev-parse", "HEAD"]);
    s.tree = tree;
    s.git(&[
        "update-ref",
        "--no-deref",
        "-m",
        "commit: forged",
        "HEAD",
        &foreign,
    ]);
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = s.cmd(&["task", "finish"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), foreign);
}

#[test]
fn n12_unreadable_reflog_has_a_safe_next_step() {
    use std::io::Write;
    let s = Scene::new();
    s.first();
    s.git(&["commit", "--allow-empty", "-m", "external"]);
    let admin = s.git(&["rev-parse", "--absolute-git-dir"]);
    let log = PathBuf::from(admin).join("logs/HEAD");
    std::fs::OpenOptions::new()
        .append(true)
        .open(log)
        .unwrap()
        .write_all(b"bad reflog line\n")
        .unwrap();
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success());
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("git reflog"), "{text}");
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn n15_finished_task_mentions_future_reopen() {
    let s = Scene::new();
    let head = s.first();
    s.stw(&["task", "finish"]);
    for args in [vec!["amend", "--tracked"], vec!["reword", "-m", "new"]] {
        let out = s.cmd(&args).output().unwrap();
        assert!(!out.status.success());
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(text.contains("task reopen"), "{text}");
        assert!(!text.contains("stw commit"), "{text}");
        assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    }
}

#[test]
fn n04_reword_refuses_a_stale_preview_after_head_moves() {
    let s = Scene::new();
    s.first();
    let plan: serde_json::Value =
        serde_json::from_str(&s.stw(&["reword", "-m", "new", "--dry-run", "--json"])).unwrap();
    let sum = plan["plan_sum"]
        .as_str()
        .expect("preview plan sum")
        .to_owned();
    s.git(&["commit", "--amend", "-m", "external"]);
    let head = s.git(&["rev-parse", "HEAD"]);
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = s
        .cmd(&["reword", "-m", "new", "--plan-sum", &sum])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn n08_reword_does_not_replace_a_merge_with_foreign_work() {
    let mut s = Scene::new();
    s.first();
    let tree = s.tree.clone();
    s.tree = s.main.clone();
    s.git(&["switch", "-c", "side"]);
    s.file("foreign", "foreign\n");
    s.git(&["add", "foreign"]);
    s.git(&["commit", "-m", "foreign"]);
    s.tree = tree;
    s.git(&["merge", "--no-ff", "side", "-m", "merge"]);
    let head = s.git(&["rev-parse", "HEAD"]);
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success());
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn n13_empty_replayed_record_without_reflog_is_not_guessed() {
    let mut s = Scene::new();
    s.git(&["commit", "--allow-empty", "-m", "empty"]);
    s.file("file", "one\n");
    s.git(&["add", "file"]);
    s.stw(&["commit", "-m", "own"]);
    let before = s.records();
    let tree = s.tree.clone();
    s.tree = s.main.clone();
    s.file("stream", "stream\n");
    s.git(&["add", "stream"]);
    s.git(&["commit", "-m", "stream"]);
    s.tree = tree;
    s.git(&["rebase", "main"]);
    let head = s.git(&["rev-parse", "HEAD"]);
    s.git(&["reflog", "expire", "--expire=now", "HEAD"]);
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success());
    assert_eq!(s.records(), before);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn n14_landed_record_cannot_be_reworded() {
    let mut s = Scene::new();
    let head = s.first();
    s.stw(&["task", "finish"]);
    let tree = s.tree.clone();
    s.tree = s.main.clone();
    s.git(&["merge", "--ff-only", &head]);
    s.tree = tree;
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success());
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn n14_undo_cannot_remove_a_landed_reword() {
    let mut s = Scene::new();
    s.first();
    s.stw(&["reword", "-m", "new"]);
    let head = s.git(&["rev-parse", "HEAD"]);
    let tree = s.tree.clone();
    s.tree = s.main.clone();
    s.git(&["merge", "--ff-only", &head]);
    s.tree = tree;
    let index = s.index();
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let stream = s.git(&["rev-parse", "refs/heads/main"]);
    let out = s.cmd(&["undo"]).output().unwrap();
    let after_head = s.git(&["rev-parse", "HEAD"]);
    let after_state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let after_stream = s.git(&["rev-parse", "refs/heads/main"]);
    let after_index = s.index();
    assert_eq!(after_stream, stream, "{out:?}");
    assert_eq!(after_index, index, "{out:?}");
    assert_eq!(after_state, state, "{out:?}");
    assert!(!out.status.success(), "{out:?}, HEAD={after_head}");
    assert_eq!(after_head, head);
}

#[test]
fn p01_reword_preview_shows_both_messages_and_writes_nothing() {
    let s = Scene::new();
    let head = s.first();
    let index = s.index();
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let plan: serde_json::Value =
        serde_json::from_str(&s.stw(&["reword", "-m", "new", "--dry-run", "--json"])).unwrap();
    assert_eq!(plan["old_message"], "first\n");
    assert_eq!(plan["new_message"], "new\n");
    let text = s.stw(&["reword", "-m", "new", "--dry-run"]);
    assert!(text.contains("first\n"), "{text}");
    assert!(text.contains("new"), "{text}");
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(s.index(), index);
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn p03_killed_reword_recovers_before_and_after_git_commit() {
    use std::os::unix::fs::PermissionsExt;
    for after_commit in [false, true] {
        let s = Scene::new();
        let before = s.first();
        s.file("file", "local work\n");
        let index = s.index();
        let bin = tempfile::tempdir().unwrap();
        let real_git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join("git"))
            .find(|path| path.is_file())
            .unwrap();
        let body = if after_commit {
            format!("'{}' \"$@\"; kill -9 $PPID; exit 1", real_git.display())
        } else {
            "kill -9 $PPID; exit 1".to_owned()
        };
        let git = bin.path().join("git");
        std::fs::write(
            &git,
            format!(
                "#!/bin/sh\ncase \"$*\" in *' commit '*) {body};; esac\nexec '{}' \"$@\"\n",
                real_git.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!(
            "{}:{}",
            bin.path().display(),
            std::env::var("PATH").unwrap()
        );
        let out = s
            .cmd(&["reword", "-m", "interrupted"])
            .env("PATH", path)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{out:?}");
        let interrupted = s.git(&["rev-parse", "HEAD"]);
        assert_eq!(interrupted != before, after_commit);
        assert_eq!(s.index(), index);
        assert_eq!(
            std::fs::read_to_string(s.tree.join("file")).unwrap(),
            "local work\n"
        );
        s.stw(&["reword", "-m", "recovered"]);
        let final_head = s.git(&["rev-parse", "HEAD"]);
        assert_eq!(s.records(), [final_head]);
        assert_eq!(s.git(&["show", "HEAD:file"]), "one");
        assert_eq!(s.index(), index);
        assert_eq!(
            std::fs::read_to_string(s.tree.join("file")).unwrap(),
            "local work\n"
        );
    }
}

#[test]
fn p04_git_work_after_a_kill_and_removed_lock_is_preserved() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scene::new();
    s.first();
    s.file("file", "local work\n");
    let bin = tempfile::tempdir().unwrap();
    let real_git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .unwrap();
    let git = bin.path().join("git");
    std::fs::write(&git, format!("#!/bin/sh\ncase \"$*\" in *' commit '*) '{}' \"$@\"; kill -9 $PPID; exit 1;; esac\nexec '{}' \"$@\"\n", real_git.display(), real_git.display())).unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap()
    );
    let out = s
        .cmd(&["reword", "-m", "interrupted"])
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    let admin = s.git(&["rev-parse", "--absolute-git-dir"]);
    std::fs::remove_file(PathBuf::from(admin).join("index.lock")).unwrap();
    s.git(&["add", "file"]);
    s.git(&["commit", "-m", "later git work"]);
    let head = s.git(&["rev-parse", "HEAD"]);
    let index = s.index();
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = s.cmd(&["reword", "-m", "after recovery"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(s.index(), index);
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(s.git(&["show", "HEAD:file"]), "local work");
}

#[test]
fn p03_killed_amend_while_preparing_index_recovers() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scene::new();
    let before = s.first();
    s.file("file", "local work\n");
    let index = s.index();
    let bin = tempfile::tempdir().unwrap();
    let real_git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .unwrap();
    let git = bin.path().join("git");
    std::fs::write(&git, format!("#!/bin/sh\ncase \"$*\" in *' update-index --add'*) kill -9 $PPID; exit 1;; esac\nexec '{}' \"$@\"\n", real_git.display())).unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap()
    );
    let out = s
        .cmd(&["amend", "--tracked"])
        .env("PATH", path)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(s.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(s.index(), index);
    assert_eq!(
        std::fs::read_to_string(s.tree.join("file")).unwrap(),
        "local work\n"
    );
    s.stw(&["amend", "--tracked"]);
    let after = s.git(&["rev-parse", "HEAD"]);
    assert_ne!(after, before);
    assert_eq!(s.records(), [after]);
    assert_eq!(s.git(&["show", "HEAD:file"]), "local work");
}

#[test]
fn p06_git_commit_after_selected_amend_keeps_unselected_work() {
    let s = Scene::new();
    s.first();
    s.file("other", "old\n");
    s.git(&["add", "other"]);
    s.stw(&["commit", "-m", "other"]);
    s.file("file", "not selected\n");
    s.file("other", "selected\n");
    s.stw(&["amend", "other"]);
    s.git(&["add", "file"]);
    s.git(&["commit", "-m", "later"]);
    assert_eq!(s.git(&["show", "HEAD:other"]), "selected");
    assert_eq!(s.git(&["show", "HEAD:file"]), "not selected");
}

#[test]
fn p05_foreign_index_lock_is_left_alone() {
    let s = Scene::new();
    let head = s.first();
    let index = s.index();
    let admin = s.git(&["rev-parse", "--absolute-git-dir"]);
    let lock = PathBuf::from(admin).join("index.lock");
    std::fs::write(&lock, b"someone else").unwrap();
    let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(std::fs::read(lock).unwrap(), b"someone else");
    assert_eq!(s.index(), index);
    assert_eq!(s.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn p08_reword_preserves_old_object_until_explicit_save() {
    let s = Scene::new();
    let old = s.first();
    let old_message = s.message_bytes(&old);
    let before = s.git(&["rev-parse", "refs/stw/v2/state"]);
    let path = format!("revisions/{}", s.task);
    let revisions = s.git(&["ls-tree", "-r", "--name-only", "refs/stw/v2/state", &path]);
    s.stw(&["reword", "-m", "new"]);
    let new = s.git(&["rev-parse", "HEAD"]);
    assert_ne!(old, new);
    assert_eq!(s.message_bytes(&old), old_message);
    assert_ne!(s.git(&["rev-parse", "refs/stw/v2/state"]), before);
    assert_eq!(
        s.git(&["ls-tree", "-r", "--name-only", "refs/stw/v2/state", &path]),
        revisions
    );
    assert_eq!(
        s.stw(&["task", "finish", "--save"]),
        format!("{}/1", s.task)
    );
    assert_eq!(s.message_bytes(&old), old_message);
    assert_eq!(s.records(), [new]);
}

#[test]
fn p07_amend_file_replaced_by_directory_does_not_take_ignored_content() {
    let s = Scene::new();
    s.first();
    s.file(".gitignore", "*.key\n");
    s.file("other", "owned\n");
    s.git(&["add", ".gitignore", "other"]);
    s.stw(&["commit", "-m", "other"]);
    std::fs::remove_file(s.tree.join("file")).unwrap();
    std::fs::create_dir(s.tree.join("file")).unwrap();
    std::fs::write(s.tree.join("file/hidden.key"), "not committed\n").unwrap();
    let plan: serde_json::Value =
        serde_json::from_str(&s.stw(&["amend", "--tracked", "--dry-run", "--json"])).unwrap();
    assert_eq!(plan["items"], serde_json::json!(["file"]));
    s.stw(&["amend", "--tracked"]);
    assert_eq!(
        s.git(&["ls-tree", "-r", "--name-only", "HEAD"]),
        ".gitignore\nother"
    );
    assert_eq!(
        std::fs::read_to_string(s.tree.join("file/hidden.key")).unwrap(),
        "not committed\n"
    );
}

#[test]
fn reword_refuses_when_hook_stages_tracked_file_and_can_be_retried() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scene::new();
    let before = s.first();
    let records = s.records();
    s.file("file", "work from hook\n");
    let index = s.index();
    let hook = s.main.join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\ngit add file\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(s.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(s.records(), records);
    assert_eq!(s.index(), index);
    assert_eq!(
        std::fs::read_to_string(s.tree.join("file")).unwrap(),
        "work from hook\n"
    );
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text.contains("file") && text.contains("index") && text.contains("stw amend"),
        "{text}"
    );
    std::fs::remove_file(hook).unwrap();
    s.stw(&["reword", "-m", "new"]);
    assert_ne!(s.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(s.git(&["show", "HEAD:file"]), "one");
    assert_eq!(
        std::fs::read_to_string(s.tree.join("file")).unwrap(),
        "work from hook\n"
    );
}

#[test]
fn reword_refuses_when_hook_stages_a_new_file() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scene::new();
    let before = s.first();
    let records = s.records();
    let index = s.index();
    let hook = s.main.join(".git/hooks/pre-commit");
    std::fs::write(
        &hook,
        "#!/bin/sh\nprintf 'new from hook\\n' > extra\ngit add extra\n",
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(s.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(s.records(), records);
    assert_eq!(s.index(), index);
    assert_eq!(
        std::fs::read_to_string(s.tree.join("extra")).unwrap(),
        "new from hook\n"
    );
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text.contains("extra") && text.contains("index") && text.contains("stw amend"),
        "{text}"
    );
}

#[test]
fn reword_preserves_worktree_edits_from_a_hook_that_does_not_stage() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scene::new();
    let before = s.first();
    let tree = s.git(&["rev-parse", "HEAD^{tree}"]);
    let index = s.index();
    let hook = s.main.join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\nprintf 'hook work\\n' > file\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    s.stw(&["reword", "-m", "new"]);
    assert_ne!(s.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(s.git(&["rev-parse", "HEAD^{tree}"]), tree);
    assert_eq!(s.index(), index);
    assert_eq!(
        std::fs::read_to_string(s.tree.join("file")).unwrap(),
        "hook work\n"
    );
}

#[test]
fn aborted_reword_hook_keeps_its_worktree_changes() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scene::new();
    let before = s.first();
    let records = s.records();
    let index = s.index();
    let hook = s.main.join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\nprintf 'hook work\\n' > file\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(s.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(s.records(), records);
    assert_eq!(s.index(), index);
    assert_eq!(
        std::fs::read_to_string(s.tree.join("file")).unwrap(),
        "hook work\n"
    );
}

fn copy_origin_stays_with_predecessor(amend: bool) {
    let mut s = Scene::new();
    let tree = s.tree.clone();
    s.tree = s.main.clone();
    s.file("source", "external\n");
    s.git(&["add", "source"]);
    s.git(&["commit", "-m", "source"]);
    let source = s.git(&["rev-parse", "HEAD"]);
    s.tree = tree;
    s.first();
    s.stw(&["record", "copy", &source]);
    let copied = s.git(&["rev-parse", "HEAD"]);
    let old = format!("refs/stw/v2/state:origins/{}/{copied}.json", s.task);
    let origin = s.git(&["show", &old]);
    let edge: serde_json::Value = serde_json::from_str(&origin).unwrap();
    assert_eq!(edge["kind"], "copied from");
    assert_eq!(edge["source"], source);
    if amend {
        s.file("source", "external and edited\n");
        s.stw(&["amend", "--tracked"]);
    } else {
        s.stw(&["reword", "-m", "new message"]);
    }
    let head = s.git(&["rev-parse", "HEAD"]);
    assert_ne!(head, copied);
    assert_eq!(s.records().last(), Some(&head));
    assert_eq!(s.git(&["show", &old]), origin);
    let new = format!("refs/stw/v2/state:origins/{}/{head}.json", s.task);
    let out = Command::new("git")
        .current_dir(&s.tree)
        .args(["show", &new])
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "successor must not claim unproved copy origin: {out:?}"
    );
}

#[test]
fn copy_then_reword_keeps_proof_only_on_predecessor() {
    copy_origin_stays_with_predecessor(false);
}

#[test]
fn copy_then_amend_keeps_proof_only_on_predecessor() {
    copy_origin_stays_with_predecessor(true);
}

#[test]
fn reword_never_moves_head_when_the_precommit_hook_stages() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scene::new();
    s.first();
    let head_log = s.git(&["reflog", "show", "--format=%H %gs", "HEAD"]);
    let ran = s.root.path().join("post-commit-ran");
    let hooks = s.main.join(".git/hooks");
    for (name, body) in [
        ("pre-commit", "echo new > extra\ngit add extra\n".to_owned()),
        ("post-commit", format!("echo x > '{}'\n", ran.display())),
    ] {
        let hook = hooks.join(name);
        std::fs::write(&hook, format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out = s.cmd(&["reword", "-m", "new", "--json"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["error"]["code"], "reword-hook-tree", "{report}");
    assert_eq!(
        s.git(&["reflog", "show", "--format=%H %gs", "HEAD"]),
        head_log
    );
    assert!(!ran.exists());
}

#[test]
fn aborted_reword_reports_non_utf8_hook_index_path_without_loss() {
    use std::os::unix::fs::PermissionsExt;
    let s = Scene::new();
    let before = s.first();
    let original = s.index();
    let hook = s.main.join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\nname=$(printf 'f\\377')\noid=$(printf 'index only\\n' | git hash-object -w --stdin)\ngit update-index --add --cacheinfo 100644 \"$oid\" \"$name\"\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = s.cmd(&["reword", "-m", "new", "--json"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let message = report["error"]["message"].as_str().unwrap();
    assert!(message.contains("f\\xff"), "{message}");
    assert!(!message.contains('\u{fffd}'), "{message}");
    assert!(message.contains("The hook also failed"), "{message}");
    assert_eq!(s.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(s.index(), original);
    // The named copy holds what the hook staged.
    let kept = message
        .split("A copy of that index is kept at ")
        .nth(1)
        .and_then(|rest| rest.split(". The Record").next())
        .unwrap();
    let staged = Command::new("git")
        .current_dir(&s.tree)
        .env("GIT_INDEX_FILE", kept)
        .args(["ls-files", "-z"])
        .output()
        .unwrap();
    assert!(
        staged.stdout.split(|b| *b == 0).any(|n| n == b"f\xff"),
        "{staged:?}"
    );
}

/// Installs an executable hook in the repository of the scene.
fn hook(s: &Scene, name: &str, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    let hook = s.main.join(".git/hooks").join(name);
    std::fs::write(&hook, format!("#!/bin/sh\n{body}")).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A pre-commit hook that does nothing the first time and `then` the second time.
fn second_time(s: &Scene, then: &str) -> PathBuf {
    let count = s.root.path().join("count");
    let body = format!(
        "echo x >> '{0}'\n[ $(wc -l < '{0}') -lt 2 ] && exit 0\n{then}",
        count.display()
    );
    hook(s, "pre-commit", &body);
    count
}

#[test]
fn reword_is_taken_back_when_a_hook_changes_content_only_the_second_time() {
    let s = Scene::new();
    let before = s.first();
    let records = s.records();
    let index = s.index();
    let count = second_time(&s, "echo late > extra\ngit add extra\n");
    let out = s.cmd(&["reword", "-m", "new", "--json"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(std::fs::read_to_string(&count).unwrap(), "x\nx\n");
    assert_eq!(s.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(s.records(), records);
    assert_eq!(s.index(), index);
    assert_eq!(
        std::fs::read_to_string(s.tree.join("extra")).unwrap(),
        "late\n"
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["error"]["code"], "reword-hook-tree", "{report}");
    let written = s.git(&["rev-parse", "HEAD@{1}"]);
    let message = report["error"]["message"].as_str().unwrap();
    assert!(
        message.contains(&written) && message.contains("extra"),
        "{message}"
    );
    std::fs::remove_file(s.main.join(".git/hooks/pre-commit")).unwrap();
    s.stw(&["reword", "-m", "new"]);
    assert_eq!(s.git(&["show", "--format=", "--name-only", "HEAD"]), "file");
    assert_eq!(s.records(), [s.git(&["rev-parse", "HEAD"])]);
}

#[test]
fn reword_names_what_a_hook_stages_before_it_fails_the_second_time() {
    let s = Scene::new();
    let before = s.first();
    let index = s.index();
    second_time(&s, "echo late > extra\ngit add extra\nexit 1\n");
    let out = s.cmd(&["reword", "-m", "new", "--json"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(s.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(s.index(), index);
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["error"]["code"], "reword-hook-tree", "{report}");
    let message = report["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("extra") && message.contains("index is kept at"),
        "{message}"
    );
}

#[test]
fn a_reword_killed_before_the_take_back_is_not_taken_over() {
    let s = Scene::new();
    s.first();
    let records = s.records();
    second_time(&s, "echo late > extra\ngit add extra\n");
    // The parent of the hook is git, whose parent is stw.
    hook(&s, "post-commit", "kill -9 $(ps -o ppid= -p $PPID)\n");
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    std::thread::sleep(std::time::Duration::from_secs(1));
    for name in ["pre-commit", "post-commit"] {
        std::fs::remove_file(s.main.join(".git/hooks").join(name)).unwrap();
    }
    let out = s.cmd(&["reword", "-m", "next", "--json"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["error"]["code"], "commit-interrupted", "{report}");
    assert_eq!(s.records(), records);
}

#[test]
fn reword_does_not_take_back_a_head_that_moved_while_git_failed() {
    let s = Scene::new();
    s.first();
    let blob = s.git(&["rev-parse", "HEAD:file"]);
    s.file("other", "one\n");
    s.git(&["add", "other"]);
    let tree = s.git(&["write-tree"]);
    s.git(&["rm", "-q", "-f", "other"]);
    let other = s.git(&["commit-tree", &tree, "-p", "HEAD^", "-m", "other"]);
    assert_eq!(s.git(&["rev-parse", "HEAD:file"]), blob);
    hook(
        &s,
        "commit-msg",
        &format!("git update-ref --no-deref HEAD {other}\n"),
    );
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(s.git(&["rev-parse", "HEAD"]), other);
}

#[test]
fn reword_does_not_take_back_a_commit_that_a_hook_puts_on_top() {
    let s = Scene::new();
    let before = s.first();
    let done = s.root.path().join("done");
    hook(
        &s,
        "post-commit",
        &format!(
            "[ -e '{0}' ] && exit 0\ntouch '{0}'\necho top > top\ngit add top\ngit commit -q --no-verify -m top\n",
            done.display()
        ),
    );
    let records = s.records();
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(s.git(&["log", "-1", "--format=%s"]), "top");
    assert_eq!(s.git(&["log", "-1", "--format=%s", "HEAD^"]), "new");
    assert_ne!(s.git(&["rev-parse", "HEAD^"]), before);
    assert_eq!(s.records(), records);
    let said = String::from_utf8_lossy(&out.stderr);
    let way_back = format!("git reset --soft {before}");
    assert!(said.contains(&way_back), "{said}");
    let changed = format!("changed the content: see git diff {before} ");
    assert!(said.contains(&changed), "{said}");
    // The named way leads back to the Record as it was.
    s.git(&["reset", "--soft", &before]);
    s.stw(&["reword", "-m", "next"]);
    assert_eq!(s.records(), [s.git(&["rev-parse", "HEAD"])]);
}

#[test]
fn reword_copies_notes_between_post_commit_and_post_rewrite() {
    let s = Scene::new();
    let before = s.first();
    s.git(&["config", "notes.rewriteRef", "refs/notes/commits"]);
    s.git(&["notes", "add", "-m", "note", &before]);
    let log = s.root.path().join("hooks.log");
    let seen = |name: &str| {
        format!(
            "git notes show HEAD >/dev/null 2>&1 && echo {name}-has-note >> '{0}' || echo {name}-no-note >> '{0}'\n",
            log.display()
        )
    };
    hook(&s, "post-commit", &seen("post-commit"));
    hook(
        &s,
        "post-rewrite",
        &format!("[ \"$1\" = amend ] || exit 1\n{}", seen("post-rewrite")),
    );
    s.stw(&["reword", "-m", "new"]);
    assert_ne!(s.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(s.git(&["notes", "show", "HEAD"]), "note");
    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "post-commit-no-note\npost-rewrite-has-note\n"
    );
}

#[test]
fn next_write_takes_over_a_record_written_while_the_state_was_locked() {
    let s = Scene::new();
    s.first();
    let lock = s.main.join(".git/refs/stw/v2/state.lock");
    std::fs::write(&lock, "held").unwrap();
    s.file("file", "two\n");
    let out = s.cmd(&["amend", "--tracked"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        said.contains("the next stw command that writes the Task takes this Record over"),
        "{said}"
    );
    std::fs::remove_file(lock).unwrap();
    s.stw(&["reword", "-m", "new"]);
    assert_eq!(s.records(), [s.git(&["rev-parse", "HEAD"])]);
    assert_eq!(s.git(&["show", "HEAD:file"]), "two");
}

#[test]
fn next_write_takes_over_a_commit_that_post_commit_put_on_a_reword() {
    let s = Scene::new();
    s.first();
    hook(
        &s,
        "post-commit",
        "[ -e top ] && exit 0\necho top > top\ngit add top\ngit commit -q --no-verify -m top\n",
    );
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    let top = s.git(&["rev-parse", "HEAD"]);
    let reworded = s.git(&["rev-parse", "HEAD^"]);
    s.stw(&["reword", "-m", "next"]);
    assert_ne!(s.git(&["rev-parse", "HEAD"]), top);
    assert_eq!(s.records(), [reworded, s.git(&["rev-parse", "HEAD"])]);
}

#[test]
fn an_undone_step_does_not_replace_a_record_that_sits_on_another_one() {
    let s = Scene::new();
    s.first();
    hook(
        &s,
        "post-commit",
        "[ -e top ] && exit 0\necho top > top\ngit add top\ngit commit -q --no-verify -m top\n",
    );
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    let top = s.git(&["rev-parse", "HEAD"]);
    let reworded = s.git(&["rev-parse", "HEAD^"]);
    s.file("more", "more\n");
    s.git(&["add", "more"]);
    s.stw(&["commit", "-m", "more"]);
    // Back over the commit, then over the reword that left `top` on another commit.
    s.stw(&["undo"]);
    s.stw(&["undo"]);
    s.git(&["reset", "--soft", &top]);
    s.git(&["commit", "--allow-empty", "-m", "by git"]);
    let by_git = s.git(&["rev-parse", "HEAD"]);
    s.file("more", "again\n");
    s.stw(&["commit", "--tracked", "-m", "by stw"]);
    assert_eq!(
        s.records(),
        [reworded, top, by_git, s.git(&["rev-parse", "HEAD"])]
    );
}

#[test]
fn a_failed_reword_with_the_same_content_does_not_report_a_change() {
    let s = Scene::new();
    s.first();
    hook(
        &s,
        "post-commit",
        "[ -e \"$GIT_DIR/done\" ] && exit 0\ntouch \"$GIT_DIR/done\"\ngit commit -q --no-verify --allow-empty -m top\n",
    );
    let out = s.cmd(&["reword", "-m", "new"]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(s.git(&["log", "-1", "--format=%s"]), "top");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!said.contains("changed the content"), "{said}");
}
