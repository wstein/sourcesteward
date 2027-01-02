#[path = "common/isolate.rs"]
mod isolate;

use std::path::{Path, PathBuf};
use std::process::Command;

fn id_key(id: stw::task_storage::Id) -> String {
    let mut bytes = [0; 16];
    bytes[3..].copy_from_slice(&id.0);
    let bits = u128::from_be_bytes(bytes) | (1 << 104);
    let alphabet = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    (0..21)
        .rev()
        .map(|n| alphabet[((bits >> (n * 5)) & 31) as usize] as char)
        .collect()
}

struct Fixture {
    root: PathBuf,
    author: PathBuf,
    revision: String,
    head: String,
    claim: String,
    binding: Vec<u8>,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn review_ref(&self) -> String {
        format!(
            "refs/stw/v2/private-review/{}",
            self.revision.split('/').next().unwrap()
        )
    }

    fn event(&self, sequence: usize) -> stw::task_storage::ReviewEvent {
        self.event_for(self.revision.split('/').next().unwrap(), sequence)
    }

    fn event_for(&self, task: &str, sequence: usize) -> stw::task_storage::ReviewEvent {
        let path = format!("refs/stw/v2/private-review/{task}:events/{sequence:020}.cbor");
        let output = Command::new("git")
            .current_dir(&self.root)
            .args(["show", &path])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let stw::task_storage::Document::Known(stw::task_storage::Entry::ReviewEvent(event)) =
            stw::task_storage::Document::read(&output.stdout).unwrap()
        else {
            panic!("expected review event")
        };
        event
    }
    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn stw(&self, dir: &Path, actor: &str, args: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(dir)
            .env("STW_ACTOR", actor)
            .env("STW_TASK_WORKTREES", self.root.join("worktrees"))
            .args(args)
            .output()
            .unwrap()
    }

    fn run(&self, dir: &Path, actor: &str, args: &[&str]) -> String {
        let output = self.stw(dir, actor, args);
        assert!(output.status.success(), "stw {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn saved() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let mut f = Self {
            root,
            author: PathBuf::new(),
            revision: String::new(),
            head: String::new(),
            claim: String::new(),
            binding: Vec::new(),
            _dir: dir,
        };
        f.git(&f.root, &["init", "-b", "main"]);
        f.git(&f.root, &["config", "user.name", "Example"]);
        f.git(&f.root, &["config", "user.email", "example@example.test"]);
        std::fs::write(f.root.join("README.md"), "before\n").unwrap();
        f.git(&f.root, &["add", "README.md"]);
        f.git(&f.root, &["commit", "-m", "initial"]);
        f.run(&f.root, "author", &["init"]);
        let started: serde_json::Value = serde_json::from_str(&f.run(
            &f.root,
            "author",
            &["task", "create", "review example", "--start", "--json"],
        ))
        .unwrap();
        f.author = PathBuf::from(started["worktree"].as_str().unwrap());
        std::fs::write(f.author.join("README.md"), "after\n").unwrap();
        f.run(&f.author, "author", &["commit", "-m", "work"]);
        f.head = f.git(&f.author, &["rev-parse", "HEAD"]);
        let task = started["id"].as_str().unwrap();
        f.claim = f.git(
            &f.root,
            &[
                "rev-parse",
                &format!("refs/stw/v2/state:claims/{task}.json"),
            ],
        );
        let admin = f.git(&f.author, &["rev-parse", "--absolute-git-dir"]);
        f.binding = std::fs::read(PathBuf::from(admin).join("stw-task-binding")).unwrap();
        let finished: serde_json::Value = serde_json::from_str(&f.run(
            &f.author,
            "author",
            &["task", "finish", "--save", "--json"],
        ))
        .unwrap();
        f.revision = finished["result"].as_str().unwrap().to_owned();
        f
    }
}

#[test]
fn s01_start_pins_saved_revision_in_a_separate_worktree() {
    let f = Fixture::saved();
    let before = f.git(&f.root, &["rev-parse", "main"]);
    let output = f.stw(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    );
    assert!(output.status.success(), "{output:?}");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["revision"], f.revision);
    let review = PathBuf::from(result["worktree"].as_str().expect("review worktree"));
    assert_ne!(review, f.author);
    assert_eq!(f.git(&review, &["rev-parse", "HEAD"]), f.head);
    assert_eq!(f.git(&f.root, &["rev-parse", "main"]), before);
}

#[test]
fn s07a_start_from_author_worktree_preserves_its_files() {
    let f = Fixture::saved();
    let sentinel = f.author.join("user-notes.txt");
    std::fs::write(&sentinel, "keep this file\n").unwrap();
    let before_head = f.git(&f.author, &["rev-parse", "HEAD"]);
    let result: serde_json::Value = serde_json::from_str(&f.run(
        &f.author,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    let checkout = PathBuf::from(result["worktree"].as_str().expect("review worktree"));
    assert_ne!(checkout, f.author);
    assert_eq!(f.git(&checkout, &["rev-parse", "HEAD"]), f.head);
    assert_eq!(f.git(&f.author, &["rev-parse", "HEAD"]), before_head);
    assert_eq!(
        std::fs::read_to_string(sentinel).unwrap(),
        "keep this file\n"
    );
}

#[test]
fn s02_start_without_worktree_pins_the_same_revision() {
    let f = Fixture::saved();
    let before = f.git(&f.root, &["worktree", "list", "--porcelain"]);
    let output = f.stw(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree", "--json"],
    );
    assert!(output.status.success(), "{output:?}");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["revision"], f.revision);
    assert!(result["session"].as_str().is_some());
    assert!(result["worktree"].is_null());
    assert_eq!(f.git(&f.root, &["worktree", "list", "--porcelain"]), before);
}

#[test]
fn s03a_moved_target_warns_without_changing_reviewed_head() {
    let f = Fixture::saved();
    std::fs::write(f.root.join("new.txt"), "new target\n").unwrap();
    f.git(&f.root, &["add", "new.txt"]);
    f.git(&f.root, &["commit", "-m", "move target"]);
    let target = f.git(&f.root, &["rev-parse", "HEAD"]);
    let result: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    assert_eq!(result["revision"], f.revision);
    assert!(
        result["warnings"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row
                .as_str()
                .is_some_and(|text| text.contains("refs/heads/main") && text.contains("moved")))),
        "{result}"
    );
    let checkout = PathBuf::from(result["worktree"].as_str().expect("review worktree"));
    assert_eq!(f.git(&checkout, &["rev-parse", "HEAD"]), f.head);
    assert_eq!(f.git(&f.root, &["rev-parse", "main"]), target);
}

#[test]
fn s03_newer_unsaved_task_records_warn_without_claim_transfer() {
    let f = Fixture::saved();
    let task = f.revision.split('/').next().unwrap();
    // Restore only the original claim of this fixture, without the rest of a reopen.
    let current = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let index = f._dir.path().join("reopened-index");
    let git_index = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git_index(&["read-tree", &current]);
    git_index(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{},claims/{task}.json", f.claim),
    ]);
    let tree = git_index(&["write-tree"]);
    let reopened = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &current,
            "-m",
            "synthetic reopened task",
        ],
    );
    f.git(
        &f.root,
        &["update-ref", "refs/stw/v2/state", &reopened, &current],
    );
    let admin = f.git(&f.author, &["rev-parse", "--absolute-git-dir"]);
    std::fs::write(PathBuf::from(admin).join("stw-task-binding"), &f.binding).unwrap();
    let author = f.author.clone();
    std::fs::write(author.join("README.md"), "newer work\n").unwrap();
    f.run(&author, "author", &["commit", "-m", "newer work"]);
    let newer = f.git(&author, &["rev-parse", "HEAD"]);
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let result: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    assert!(
        result["warnings"].as_array().is_some_and(|rows| rows
            .iter()
            .any(|row| row.as_str().is_some_and(|text| text.contains("unsaved")))),
        "{result}"
    );
    let checkout = PathBuf::from(result["worktree"].as_str().unwrap());
    assert_eq!(f.git(&checkout, &["rev-parse", "HEAD"]), f.head);
    assert_eq!(f.git(&author, &["rev-parse", "HEAD"]), newer);
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
}

fn save_second_revision(f: &Fixture) -> String {
    let task = f.revision.split('/').next().unwrap();
    // Restore the claim and binding of this fixture only, without the rest of a reopen.
    let current = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let index = f._dir.path().join("second-revision-index");
    let git_index = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git_index(&["read-tree", &current]);
    git_index(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{},claims/{task}.json", f.claim),
    ]);
    let tree = git_index(&["write-tree"]);
    let reopened = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &current,
            "-m",
            "synthetic reopened task",
        ],
    );
    f.git(
        &f.root,
        &["update-ref", "refs/stw/v2/state", &reopened, &current],
    );
    let admin = f.git(&f.author, &["rev-parse", "--absolute-git-dir"]);
    std::fs::write(PathBuf::from(admin).join("stw-task-binding"), &f.binding).unwrap();
    std::fs::write(f.author.join("README.md"), "second revision\n").unwrap();
    f.run(&f.author, "author", &["commit", "-m", "second revision"]);
    let result: serde_json::Value =
        serde_json::from_str(&f.run(&f.author, "author", &["task", "finish", "--save", "--json"]))
            .unwrap();
    result["result"].as_str().unwrap().to_owned()
}

#[test]
fn s08_delta_review_pins_the_earlier_occurrence_and_current_revision() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "first-reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let first = f.event(1);
    let second_revision = save_second_revision(&f);
    assert_ne!(second_revision, f.revision);
    let result: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "start",
            &second_revision,
            "--base",
            &f.revision,
            "--no-worktree",
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(result["revision"], second_revision);
    let second = f.event(2);
    assert_ne!(first.occurrence, second.occurrence);
    assert!(
        matches!(second.payload, stw::task_storage::ReviewPayload::Start { delta: Some(id), .. } if id == first.occurrence)
    );
}

#[test]
fn s08a_full_review_of_second_revision_has_no_delta_base() {
    let f = Fixture::saved();
    let second_revision = save_second_revision(&f);
    assert!(second_revision.ends_with("/2"), "{second_revision}");
    let result: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "start",
            &second_revision,
            "--no-worktree",
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(result["revision"], second_revision);
    let event = f.event(1);
    assert_eq!(event.number, 2);
    assert!(matches!(
        event.payload,
        stw::task_storage::ReviewPayload::Start { delta: None, .. }
    ));
}

fn assert_delta_refused_without_history(f: &Fixture, revision: &str, base: &str, message: &str) {
    let before = f.git(
        &f.root,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            &f.review_ref(),
        ],
    );
    let result = f.stw(
        &f.root,
        "reviewer",
        &[
            "review",
            "start",
            revision,
            "--base",
            base,
            "--no-worktree",
            "--json",
        ],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains(message),
        "{error}"
    );
    assert_eq!(
        f.git(
            &f.root,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                &f.review_ref()
            ]
        ),
        before
    );
}

#[test]
fn s09_delta_requires_an_existing_base() {
    let f = Fixture::saved();
    let second = save_second_revision(&f);
    let task = f.revision.split('/').next().unwrap();
    assert_delta_refused_without_history(&f, &second, &format!("{task}/999"), "no saved Revision");
}

#[test]
fn s09a_delta_cannot_compare_a_revision_with_itself() {
    let f = Fixture::saved();
    assert_delta_refused_without_history(&f, &f.revision, &f.revision, "earlier saved Revision");
}

#[test]
fn s09b_delta_cannot_compare_against_a_newer_revision() {
    let f = Fixture::saved();
    let second = save_second_revision(&f);
    assert_delta_refused_without_history(&f, &f.revision, &second, "earlier saved Revision");
}

#[test]
fn s09c_delta_base_cannot_belong_to_another_task() {
    let f = Fixture::saved();
    let second = save_second_revision(&f);
    let other: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "author",
        &["task", "create", "other task", "--start", "--json"],
    ))
    .unwrap();
    let other_worktree = PathBuf::from(other["worktree"].as_str().unwrap());
    std::fs::write(other_worktree.join("other.txt"), "other task\n").unwrap();
    f.run(&other_worktree, "author", &["add", "--", "other.txt"]);
    f.run(
        &other_worktree,
        "author",
        &["commit", "-m", "other task work"],
    );
    let other_saved: serde_json::Value = serde_json::from_str(&f.run(
        &other_worktree,
        "author",
        &["task", "finish", "--save", "--json"],
    ))
    .unwrap();
    let other_revision = other_saved["result"].as_str().unwrap();
    assert!(other_revision.ends_with("/1"));
    assert_delta_refused_without_history(&f, &second, other_revision, "same Task");
}

#[test]
fn s04_a_moving_branch_is_not_a_saved_revision() {
    let f = Fixture::saved();
    let before = f.git(
        &f.root,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            &f.review_ref(),
        ],
    );
    let worktrees = f.git(&f.root, &["worktree", "list", "--porcelain"]);
    let output = f.stw(&f.root, "reviewer", &["review", "start", "main", "--json"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(error["code"], "not-a-change");
    assert!(
        error["message"].as_str().unwrap().contains("in no change"),
        "{error}"
    );
    let native = f.stw(
        &f.root,
        "reviewer",
        &["review", "start", "main", "--no-worktree", "--json"],
    );
    assert_eq!(native.status.code(), Some(2), "{native:?}");
    let error: serde_json::Value = serde_json::from_slice(&native.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("saved Task Revision"),
        "{error}"
    );
    assert_eq!(
        f.git(
            &f.root,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                &f.review_ref()
            ]
        ),
        before
    );
    assert_eq!(
        f.git(&f.root, &["worktree", "list", "--porcelain"]),
        worktrees
    );
}

#[test]
fn s04a_finished_unsaved_task_names_the_save_command() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let f = Fixture {
        root,
        author: PathBuf::new(),
        revision: String::new(),
        head: String::new(),
        claim: String::new(),
        binding: Vec::new(),
        _dir: dir,
    };
    f.git(&f.root, &["init", "-b", "main"]);
    f.git(&f.root, &["config", "user.name", "Example"]);
    f.git(&f.root, &["config", "user.email", "example@example.test"]);
    std::fs::write(f.root.join("README.md"), "before\n").unwrap();
    f.git(&f.root, &["add", "README.md"]);
    f.git(&f.root, &["commit", "-m", "initial"]);
    f.run(&f.root, "author", &["init"]);
    let started: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "author",
        &["task", "create", "unsaved task", "--start", "--json"],
    ))
    .unwrap();
    let task = started["id"].as_str().unwrap();
    let worktree = PathBuf::from(started["worktree"].as_str().unwrap());
    std::fs::write(worktree.join("README.md"), "finished\n").unwrap();
    f.run(&worktree, "author", &["commit", "-m", "finish work"]);
    f.run(&worktree, "author", &["task", "finish"]);
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let saved_paths = f.git(
        &f.root,
        &[
            "ls-tree",
            "-r",
            "--name-only",
            &state,
            &format!("revisions/{task}"),
        ],
    );
    assert!(saved_paths.is_empty(), "{saved_paths}");
    let revision = format!("{task}/1");
    let output = f.stw(
        &f.root,
        "reviewer",
        &["review", "start", &revision, "--no-worktree", "--json"],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains(&format!("stw task save {task}")),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    assert!(f
        .git(
            &f.root,
            &["for-each-ref", "--format=%(refname)", &f.review_ref()]
        )
        .is_empty());
}

#[test]
fn s04b_missing_revision_number_is_not_replaced() {
    let f = Fixture::saved();
    let task = f.revision.split('/').next().unwrap();
    let before = f.git(
        &f.root,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            &f.review_ref(),
        ],
    );
    let output = f.stw(
        &f.root,
        "reviewer",
        &[
            "review",
            "start",
            &format!("{task}/999"),
            "--no-worktree",
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("no saved Revision"),
        "{error}"
    );
    assert_eq!(
        f.git(
            &f.root,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                &f.review_ref()
            ]
        ),
        before
    );
}

#[test]
fn s04c_ambiguous_task_prefix_requires_a_unique_reference() {
    let f = Fixture::saved();
    let task = f.revision.split('/').next().unwrap();
    let prefix = &task[..4];
    let other = format!("{prefix}{}", "Z".repeat(17));
    assert!(other.as_str() > task);
    let original = format!("tasks/{}/{}.cbor", &task[..2], task);
    let duplicate = format!("tasks/{}/{}.cbor", &task[..2], other);
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let blob = f.git(&f.root, &["rev-parse", &format!("{state}:{original}")]);
    let index = f._dir.path().join("ambiguous-task-index");
    let indexed = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    indexed(&["read-tree", &state]);
    indexed(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},{duplicate}"),
    ]);
    let tree = indexed(&["write-tree"]);
    let ambiguous = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &state,
            "-m",
            "synthetic ambiguous task prefix",
        ],
    );
    f.git(
        &f.root,
        &["update-ref", "refs/stw/v2/state", &ambiguous, &state],
    );
    f.run(
        &f.root,
        "reviewer-a",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let output = f.stw(
        &f.root,
        "reviewer-b",
        &[
            "review",
            "start",
            &format!("{prefix}/1"),
            "--no-worktree",
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("ambiguous"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn s06_reviewers_have_separate_sessions() {
    let f = Fixture::saved();
    let before = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let args = ["review", "start", &f.revision, "--json"];
    let a: serde_json::Value = serde_json::from_str(&f.run(&f.root, "reviewer-a", &args)).unwrap();
    let b: serde_json::Value = serde_json::from_str(&f.run(&f.root, "reviewer-b", &args)).unwrap();
    assert_ne!(a["session"], b["session"]);
    assert_eq!(a["revision"], b["revision"]);
    let first = PathBuf::from(a["worktree"].as_str().unwrap());
    let second = PathBuf::from(b["worktree"].as_str().unwrap());
    assert_ne!(first, second);
    assert_ne!(first, f.author);
    assert_ne!(second, f.author);
    assert_eq!(f.git(&first, &["rev-parse", "HEAD"]), f.head);
    assert_eq!(f.git(&second, &["rev-parse", "HEAD"]), f.head);
    std::fs::write(first.join("not-author.txt"), "not author work\n").unwrap();
    let denied = f.stw(&first, "reviewer-a", &["commit", "-m", "not author"]);
    assert!(!denied.status.success(), "{denied:?}");
    assert_eq!(f.git(&first, &["rev-parse", "HEAD"]), f.head);
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), before);
}

#[test]
fn s10_saved_newer_revision_warns_but_finishes_the_original() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let start = f.event(1);
    let second = save_second_revision(&f);
    assert!(second.ends_with("/2"));
    let vote: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "finish",
            "--vote",
            "+1",
            "-m",
            "Reviewed original",
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(vote["revision"], f.revision);
    assert!(
        vote["warnings"].as_array().is_some_and(|rows| rows
            .iter()
            .any(|row| row.as_str().is_some_and(|text| text.contains("newer")))),
        "{vote}"
    );
    let event = f.event(2);
    assert_eq!(event.occurrence, start.occurrence);
    assert_eq!(event.number, 1);
    assert!(matches!(
        event.payload,
        stw::task_storage::ReviewPayload::Vote { value: 1, .. }
    ));
    f.run(
        &f.root,
        "reviewer-b",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let text = f.stw(
        &f.root,
        "reviewer-b",
        &[
            "review",
            "finish",
            "--vote",
            "+1",
            "-m",
            "Reviewed original",
        ],
    );
    assert!(text.status.success(), "{text:?}");
    assert!(
        String::from_utf8_lossy(&text.stderr).contains("newer"),
        "{text:?}"
    );
    assert_eq!(f.event(4).occurrence, start.occurrence);
}

fn add_identical_occurrence(
    f: &Fixture,
    number_index: u64,
    previous: stw::task_storage::Id,
) -> String {
    use std::io::Write;
    use std::process::Stdio;
    let first = f.event(1);
    let task = f.revision.split('/').next().unwrap();
    let path = format!("revisions/{task}/numbers/1.cbor");
    let number = Command::new("git")
        .current_dir(&f.root)
        .args(["show", &format!("refs/stw/v2/state:{path}")])
        .output()
        .unwrap();
    assert!(number.status.success(), "{number:?}");
    let stw::task_storage::Document::Known(stw::task_storage::Entry::Number(mut number)) =
        stw::task_storage::Document::read(&number.stdout).unwrap()
    else {
        panic!("expected number")
    };
    let first_key = first.occurrence;
    assert_eq!(number.occurrence, first_key);
    let old_name = id_key(first_key);
    let old_path = format!("revisions/{task}/occurrences/{old_name}.cbor");
    let occurrence = Command::new("git")
        .current_dir(&f.root)
        .args(["show", &format!("refs/stw/v2/state:{old_path}")])
        .output()
        .unwrap();
    assert!(occurrence.status.success(), "{occurrence:?}");
    let stw::task_storage::Document::Known(stw::task_storage::Entry::Occurrence(mut occurrence)) =
        stw::task_storage::Document::read(&occurrence.stdout).unwrap()
    else {
        panic!("expected occurrence")
    };
    let second_id = stw::task_storage::Id([number_index as u8; 13]);
    assert_ne!(second_id, first_key);
    occurrence.id = second_id;
    occurrence.previous = Some(previous);
    number.number = number_index;
    number.occurrence = second_id;
    let hash_blob = |bytes: Vec<u8>| {
        let mut child = Command::new("git")
            .current_dir(&f.root)
            .args(["hash-object", "-w", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&bytes).unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success());
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    let occurrence_blob = hash_blob(
        stw::task_storage::Entry::Occurrence(occurrence)
            .bytes()
            .unwrap(),
    );
    let number_blob = hash_blob(stw::task_storage::Entry::Number(number).bytes().unwrap());
    let tip = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let index = f
        ._dir
        .path()
        .join(format!("identical-occurrence-index-{number_index}"));
    let indexed = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    indexed(&["read-tree", &tip]);
    indexed(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!(
            "100644,{occurrence_blob},revisions/{task}/occurrences/{}.cbor",
            id_key(second_id)
        ),
    ]);
    indexed(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{number_blob},revisions/{task}/numbers/{number_index}.cbor"),
    ]);
    let tree = indexed(&["write-tree"]);
    let next = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &tip,
            "-m",
            "synthetic later occurrence",
        ],
    );
    f.git(&f.root, &["update-ref", "refs/stw/v2/state", &next, &tip]);
    format!("{task}/{number_index}")
}

#[test]
fn s05_same_head_in_two_tasks_keeps_their_occurrences_separate() {
    use std::io::Write;
    use std::process::Stdio;
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let first = f.event(1);
    let task = f.revision.split('/').next().unwrap();
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let read = |path: &str| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .args(["show", &format!("{state}:{path}")])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        match stw::task_storage::Document::read(&output.stdout).unwrap() {
            stw::task_storage::Document::Known(entry) => entry,
            _ => panic!("expected known entry"),
        }
    };
    let stw::task_storage::Entry::Task(mut other_task) =
        read(&format!("tasks/{}/{task}.cbor", &task[..2]))
    else {
        panic!("expected Task")
    };
    let digest: String = first
        .revision
        .digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let stw::task_storage::Entry::Manifest(mut other_manifest) =
        read(&format!("revisions/{task}/manifests/{digest}.cbor"))
    else {
        panic!("expected manifest")
    };
    let stw::task_storage::Entry::Occurrence(mut other_occurrence) = read(&format!(
        "revisions/{task}/occurrences/{}.cbor",
        id_key(first.occurrence)
    )) else {
        panic!("expected occurrence")
    };
    let stw::task_storage::Entry::Number(mut other_number) =
        read(&format!("revisions/{task}/numbers/1.cbor"))
    else {
        panic!("expected number")
    };
    let other_id = stw::task_storage::Id([3; 13]);
    let other_occurrence_id = stw::task_storage::Id([4; 13]);
    assert_ne!(other_id, first.task);
    other_task.id = other_id;
    other_manifest.task = other_id;
    let other_revision = other_manifest.revision().unwrap();
    other_occurrence.id = other_occurrence_id;
    other_occurrence.task = other_id;
    other_occurrence.revision = other_revision.clone();
    other_occurrence.previous = None;
    other_number.task = other_id;
    other_number.occurrence = other_occurrence_id;
    let hash_blob = |bytes: Vec<u8>| {
        let mut child = Command::new("git")
            .current_dir(&f.root)
            .args(["hash-object", "-w", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&bytes).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let other_name = id_key(other_id);
    let other_digest: String = other_revision
        .digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let blobs = [
        (
            format!("tasks/{}/{other_name}.cbor", &other_name[..2]),
            hash_blob(stw::task_storage::Entry::Task(other_task).bytes().unwrap()),
        ),
        (
            format!("revisions/{other_name}/manifests/{other_digest}.cbor"),
            hash_blob(
                stw::task_storage::Entry::Manifest(other_manifest)
                    .bytes()
                    .unwrap(),
            ),
        ),
        (
            format!(
                "revisions/{other_name}/occurrences/{}.cbor",
                id_key(other_occurrence_id)
            ),
            hash_blob(
                stw::task_storage::Entry::Occurrence(other_occurrence)
                    .bytes()
                    .unwrap(),
            ),
        ),
        (
            format!("revisions/{other_name}/numbers/1.cbor"),
            hash_blob(
                stw::task_storage::Entry::Number(other_number)
                    .bytes()
                    .unwrap(),
            ),
        ),
    ];
    let index = f._dir.path().join("same-head-other-task-index");
    let indexed = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    indexed(&["read-tree", &state]);
    for (path, blob) in blobs {
        indexed(&[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{blob},{path}"),
        ]);
    }
    let tree = indexed(&["write-tree"]);
    let next = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &state,
            "-m",
            "synthetic Task with same head",
        ],
    );
    f.git(&f.root, &["update-ref", "refs/stw/v2/state", &next, &state]);
    let reference = format!("{other_name}/1");
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &reference, "--no-worktree"],
    );
    let second = f.event_for(&other_name, 1);
    assert_ne!(first.task, second.task);
    assert_ne!(first.occurrence, second.occurrence);
    assert!(
        matches!((&first.payload, &second.payload), (stw::task_storage::ReviewPayload::Start { head: a, .. }, stw::task_storage::ReviewPayload::Start { head: b, .. }) if a == b)
    );
    let status: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "observer",
        &["review", "status", &reference, "--json"],
    ))
    .unwrap();
    assert_eq!(status["events"].as_array().unwrap().len(), 1);
    assert_eq!(status["events"][0]["revision"], reference);
}

#[test]
fn s05a_same_manifest_occurrences_have_separate_review_histories() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer-a",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let first = f.event(1);
    add_identical_occurrence(&f, 2, first.occurrence);
    let third = add_identical_occurrence(&f, 3, stw::task_storage::Id([2; 13]));
    f.run(
        &f.root,
        "reviewer-b",
        &["review", "start", &third, "--no-worktree"],
    );
    let third_start = f.event(2);
    assert_eq!(first.revision, third_start.revision);
    assert_ne!(first.occurrence, third_start.occurrence);
    assert_eq!(third_start.number, 3);
    f.run(
        &f.root,
        "reviewer-b",
        &[
            "review",
            "comment",
            "--file",
            "README.md",
            "--line",
            "1",
            "Third occurrence",
        ],
    );
    let finding = f.event(3);
    assert_eq!(finding.occurrence, third_start.occurrence);
    assert_eq!(finding.number, 3);
    assert_ne!(finding.occurrence, first.occurrence);
}

#[test]
fn s10a_new_occurrence_with_same_manifest_still_warns_on_finish() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let first = f.event(1);
    let second = add_identical_occurrence(&f, 2, first.occurrence);
    f.run(
        &f.root,
        "other-reviewer",
        &["review", "start", &second, "--no-worktree"],
    );
    let second_event = f.event(2);
    assert_eq!(second_event.revision, first.revision);
    assert_ne!(second_event.occurrence, first.occurrence);
    let result: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "finish",
            "--vote",
            "+1",
            "-m",
            "Reviewed first",
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(result["revision"], f.revision);
    assert!(
        result["warnings"].as_array().is_some_and(|rows| rows
            .iter()
            .any(|row| row.as_str().is_some_and(|text| text.contains("newer")))),
        "{result}"
    );
    assert_eq!(f.event(3).occurrence, first.occurrence);
}

#[test]
fn s06a_explicit_revision_selects_only_its_open_session() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let first = f.event(1);
    let second = save_second_revision(&f);
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &second, "--no-worktree"],
    );
    let second_start = f.event(2);
    let finding: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "comment",
            "--revision",
            &second,
            "--file",
            "README.md",
            "--line",
            "1",
            "Second session",
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(finding["revision"], second);
    assert_eq!(f.event(3).session, second_start.session);
    assert_ne!(f.event(3).session, first.session);
    let vote: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "finish",
            "--revision",
            &second,
            "--vote",
            "+1",
            "-m",
            "Reviewed second",
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(vote["revision"], second);
    assert_eq!(f.event(4).session, second_start.session);
}

#[test]
fn s06b_ambiguous_session_requires_explicit_revision() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let second = save_second_revision(&f);
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &second, "--no-worktree"],
    );
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let comment = f.stw(
        &f.root,
        "reviewer",
        &["review", "comment", "No selection", "--json"],
    );
    let finish = f.stw(
        &f.root,
        "reviewer",
        &[
            "review",
            "finish",
            "--vote",
            "+1",
            "-m",
            "No selection",
            "--json",
        ],
    );
    assert_eq!(
        (comment.status.code(), finish.status.code()),
        (Some(2), Some(2)),
        "comment={comment:?}; finish={finish:?}"
    );
    let error: serde_json::Value = serde_json::from_slice(&comment.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("multiple review sessions"),
        "{error}"
    );

    let error: serde_json::Value = serde_json::from_slice(&finish.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("multiple review sessions"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn s07_another_actor_cannot_finish_the_reviewers_session() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer-a",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let result = f.stw(
        &f.root,
        "reviewer-b",
        &[
            "review",
            "finish",
            "--changes",
            "-m",
            "Not my session",
            "--json",
        ],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("start a review session"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn s10a_finish_refuses_when_the_bound_manifest_is_missing() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let task = f.revision.split('/').next().unwrap();
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let paths = f.git(
        &f.root,
        &[
            "ls-tree",
            "-r",
            "--name-only",
            &state,
            &format!("revisions/{task}/manifests"),
        ],
    );
    assert_eq!(paths.lines().count(), 1, "{paths}");
    let index = f._dir.path().join("missing-manifest-index");
    let indexed = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    indexed(&["read-tree", &state]);
    indexed(&["update-index", "--force-remove", "--", paths.trim()]);
    let tree = indexed(&["write-tree"]);
    let damaged = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &state,
            "-m",
            "synthetic missing saved manifest",
        ],
    );
    f.git(
        &f.root,
        &["update-ref", "refs/stw/v2/state", &damaged, &state],
    );
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let head = f.git(&f.author, &["rev-parse", "HEAD"]);
    let output = f.stw(
        &f.root,
        "reviewer",
        &[
            "review", "finish", "--vote", "+1", "-m", "Reviewed", "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("Revision"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
    assert_eq!(f.git(&f.author, &["rev-parse", "HEAD"]), head);
}

#[test]
fn s11_start_resumes_the_same_open_session() {
    let f = Fixture::saved();
    let args = ["review", "start", &f.revision, "--json"];
    let a = f.run(&f.root, "reviewer", &args);
    let after_first = f.git(&f.root, &["worktree", "list", "--porcelain"]);
    let b = f.run(&f.root, "reviewer", &args);
    assert_eq!(a, b);
    assert_eq!(
        f.git(&f.root, &["worktree", "list", "--porcelain"]),
        after_first
    );
    assert_eq!(
        f.git(&f.root, &["rev-list", "--count", &f.review_ref()]),
        "1"
    );
}

fn finding_fixture(kind: Option<&str>) -> (Fixture, serde_json::Value) {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree", "--json"],
    );
    let mut args = vec![
        "review",
        "comment",
        "--file",
        "README.md",
        "--line",
        "1",
        "--json",
    ];
    if let Some(kind) = kind {
        args.push(kind);
    }
    args.push("Check this line");
    let result = serde_json::from_str(&f.run(&f.root, "reviewer", &args)).unwrap();
    (f, result)
}

fn append_synthetic_review_event(f: &Fixture, event: stw::task_storage::ReviewEvent) {
    append_synthetic_review_event_with_parents(f, event, &[]);
}

fn append_synthetic_review_event_with_parents(
    f: &Fixture,
    event: stw::task_storage::ReviewEvent,
    additional_parents: &[&str],
) {
    use std::io::Write;
    use std::process::Stdio;
    let bytes = stw::task_storage::Entry::ReviewEvent(event)
        .bytes()
        .unwrap();
    let mut child = Command::new("git")
        .current_dir(&f.root)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&bytes).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let blob = String::from_utf8(output.stdout).unwrap().trim().to_owned();
    let tip = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let index = f._dir.path().join("synthetic-event-index");
    let indexed = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    indexed(&["read-tree", &tip]);
    let count = f
        .git(
            &f.root,
            &["ls-tree", "--name-only", &format!("{tip}:events")],
        )
        .lines()
        .count();
    indexed(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},events/{:020}.cbor", count + 1),
    ]);
    let tree = indexed(&["write-tree"]);
    let mut args = vec!["commit-tree", tree.as_str(), "-p", tip.as_str()];
    for &parent in additional_parents {
        args.extend(["-p", parent]);
    }
    args.extend(["-m", "synthetic review event"]);
    let next = f.git(&f.root, &args);
    f.git(&f.root, &["update-ref", &f.review_ref(), &next, &tip]);
}

fn address_with_state(f: &Fixture, state: &str) -> stw::task_storage::ReviewEvent {
    let mut event = synthetic_address(f);
    let id = gix::ObjectId::from_hex(state.as_bytes()).unwrap();
    let oid = stw::task_storage::Oid::Sha1(id.as_slice().try_into().unwrap());
    let stw::task_storage::ReviewPayload::Address { state, .. } = &mut event.payload else {
        unreachable!()
    };
    *state = Some(oid);
    event
}

#[test]
fn address_history_retains_pinned_state_without_a_state_parent() {
    let (f, _) = finding_fixture(Some("--blocking"));
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    append_synthetic_review_event(&f, address_with_state(&f, &state));
    let history: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "observer",
        &["review", "status", &f.revision, "--json"],
    ))
    .unwrap();
    let event = history["events"].as_array().unwrap().last().unwrap();
    assert_eq!(event["state"], state);
    assert_eq!(event["provenance"], "unknown");
}

fn synthetic_address(f: &Fixture) -> stw::task_storage::ReviewEvent {
    let mut event = f.event(2);
    let finding = event.id;
    let stw::task_storage::ReviewPayload::Start { head, .. } = f.event(1).payload else {
        panic!("expected review start")
    };
    event.id = stw::task_storage::Id([81; 13]);
    event.actor = stw::task_storage::Actor::Declared("author".into());
    event.payload = stw::task_storage::ReviewPayload::Address {
        finding,
        fix_task: event.task,
        record: head,
        state: None,
    };
    event
}

#[test]
fn address_history_retains_unknown_provenance_without_closing_the_finding() {
    let (f, finding) = finding_fixture(Some("--blocking"));
    append_synthetic_review_event(&f, synthetic_address(&f));
    let history: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "observer",
        &["review", "status", &f.revision, "--json"],
    ))
    .unwrap();
    let event = history["events"].as_array().unwrap().last().unwrap();
    assert_eq!(event["kind"], "address");
    assert_eq!(event["finding"], finding["id"]);
    assert_eq!(event["provenance"], "unknown");
    let result = f.stw(
        &f.root,
        "reviewer",
        &["review", "finish", "--clear", "-m", "reviewed", "--json"],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("blocking"),
        "{error}"
    );
}

#[test]
fn address_history_rejects_an_unknown_finding() {
    let (f, _) = finding_fixture(Some("--blocking"));
    let mut event = synthetic_address(&f);
    let stw::task_storage::ReviewPayload::Address {
        ref mut finding, ..
    } = event.payload
    else {
        unreachable!()
    };
    *finding = stw::task_storage::Id([82; 13]);
    append_synthetic_review_event(&f, event);
    let result = f.stw(
        &f.root,
        "observer",
        &["review", "status", &f.revision, "--json"],
    );
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("no original finding"),
        "{error}"
    );
}

#[test]
fn address_history_rejects_an_unrelated_session() {
    let (f, _) = finding_fixture(Some("--blocking"));
    let mut event = synthetic_address(&f);
    event.session = stw::task_storage::Id([84; 13]);
    append_synthetic_review_event(&f, event);
    let result = f.stw(
        &f.root,
        "observer",
        &["review", "status", &f.revision, "--json"],
    );
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("does not match an open finding"),
        "{error}"
    );
}

#[test]
fn address_history_rejects_a_withdrawn_finding() {
    let (f, finding) = finding_fixture(Some("--blocking"));
    f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "resolve",
            finding["id"].as_str().unwrap(),
            "--withdrawn",
            "--note",
            "obsolete",
        ],
    );
    append_synthetic_review_event(&f, synthetic_address(&f));
    let result = f.stw(
        &f.root,
        "observer",
        &["review", "status", &f.revision, "--json"],
    );
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("does not match an open finding"),
        "{error}"
    );
}

#[test]
fn confirmation_without_a_proven_binding_cannot_close_a_finding() {
    let (f, _) = finding_fixture(Some("--blocking"));
    let address = synthetic_address(&f);
    append_synthetic_review_event(&f, address.clone());
    let mut event = f.event(2);
    event.id = stw::task_storage::Id([83; 13]);
    let stw::task_storage::ReviewPayload::Address {
        finding, record, ..
    } = address.payload
    else {
        unreachable!()
    };
    event.payload = stw::task_storage::ReviewPayload::Confirmation {
        finding,
        address: address.id,
        record,
        foreign_origins: Vec::new(),
        reason: None,
    };
    append_synthetic_review_event(&f, event);
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let result = f.stw(
        &f.root,
        "reviewer",
        &["review", "finish", "--clear", "-m", "reviewed", "--json"],
    );
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("cannot verify finding confirmation"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

fn assert_unverified_confirmation_is_refused(case: &str) {
    let (f, finding, _) = f04_active_fix();
    f.run(
        &f.author,
        "author",
        &["review", "address", &finding, "--commit", "HEAD"],
    );
    let address = f.event(3);
    let saved: serde_json::Value =
        serde_json::from_str(&f.run(&f.author, "author", &["task", "finish", "--save", "--json"]))
            .unwrap();
    let next = saved["result"].as_str().unwrap();
    assert_ne!(next, f.revision);
    let start = match case {
        "old-session" => f.event(1),
        "author" | "closed-session" => {
            let actor = if case == "author" {
                "author"
            } else {
                "reviewer-next"
            };
            f.run(&f.root, actor, &["review", "start", next, "--no-worktree"]);
            let start = f.event(4);
            if case == "closed-session" {
                f.run(
                    &f.root,
                    actor,
                    &["review", "finish", "--changes", "-m", "needs work"],
                );
            }
            start
        }
        _ => panic!("unknown case"),
    };
    let stw::task_storage::ReviewPayload::Address {
        finding, record, ..
    } = address.payload
    else {
        unreachable!()
    };
    let mut confirmation = start;
    confirmation.id = stw::task_storage::Id([84; 13]);
    confirmation.payload = stw::task_storage::ReviewPayload::Confirmation {
        finding,
        address: address.id,
        record,
        foreign_origins: Vec::new(),
        reason: None,
    };
    append_synthetic_review_event(&f, confirmation);
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let result = f.stw(&f.root, "observer", &["review", "status", next, "--json"]);
    if case == "author" {
        assert!(result.status.success(), "{result:?}");
        let history: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        let events = history["events"].as_array().unwrap();
        let confirmation = events
            .iter()
            .find(|row| row["kind"] == "confirmation")
            .unwrap();
        assert_eq!(confirmation["independent"], false, "{history}");
        assert!(!confirmation["independence_reason"]
            .as_str()
            .unwrap()
            .is_empty());
        let text = f.run(&f.root, "observer", &["review", "status", next]);
        assert!(
            text.contains("confirmation by author is not independent"),
            "{text}"
        );
        assert_eq!(
            events
                .iter()
                .find(|row| row["id"] == id_key(finding))
                .unwrap()["open"],
            true,
            "{history}"
        );
        assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
        f.run(
            &f.root,
            "reviewer-proof",
            &["review", "start", next, "--no-worktree"],
        );
        let refused = f.stw(
            &f.root,
            "reviewer-proof",
            &[
                "review",
                "finish",
                "--revision",
                next,
                "--clear",
                "-m",
                "Reviewed",
                "--json",
            ],
        );
        assert!(
            !refused.status.success(),
            "the author's recorded confirmation cannot grant CLEAR: {refused:?}"
        );
        assert!(
            String::from_utf8_lossy(&refused.stdout).contains("blocking"),
            "{refused:?}"
        );
        return;
    }
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("cannot verify finding confirmation"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn f08_author_confirmation_is_not_trusted_without_independence_evidence() {
    assert_unverified_confirmation_is_refused("author");
}

#[test]
fn f08a_confirmation_from_old_revision_is_not_trusted() {
    assert_unverified_confirmation_is_refused("old-session");
}

#[test]
fn f08b_confirmation_after_session_end_is_not_trusted() {
    assert_unverified_confirmation_is_refused("closed-session");
}

#[test]
fn f01_comment_defaults_to_info_on_pinned_line() {
    let (f, finding) = finding_fixture(None);
    assert_eq!(finding["classification"], "info");
    assert!(finding["id"].as_str().is_some());
    assert_eq!(finding["revision"], f.revision);
    assert_eq!(finding["location"]["file"], "README.md");
    assert_eq!(finding["location"]["line"], 1);
    assert!(
        matches!(f.event(2).payload, stw::task_storage::ReviewPayload::Finding {
        classification: 1, ref text, ref file, line: Some(1),
    } if text == "Check this line" && file.as_deref() == Some("README.md"))
    );
    assert_eq!(
        f.git(&f.root, &["rev-list", "--count", &f.review_ref()]),
        "2"
    );
}

#[test]
fn f01a_nit_is_recorded_as_nit() {
    let (f, finding) = finding_fixture(Some("--nit"));
    assert_eq!(finding["classification"], "nit");
    assert!(finding["id"].as_str().is_some());
    assert!(matches!(
        f.event(2).payload,
        stw::task_storage::ReviewPayload::Finding {
            classification: 2,
            ..
        }
    ));
}

#[test]
fn f01b_blocking_finding_is_recorded_without_a_vote() {
    let (f, finding) = finding_fixture(Some("--blocking"));
    assert_eq!(finding["classification"], "blocking");
    assert!(finding["id"].as_str().is_some());
    assert!(matches!(
        f.event(2).payload,
        stw::task_storage::ReviewPayload::Finding {
            classification: 3,
            ..
        }
    ));
    assert_eq!(
        f.git(&f.root, &["rev-list", "--count", &f.review_ref()]),
        "2"
    );
}

#[test]
fn f02_empty_finding_is_refused_without_an_event() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let output = f.stw(&f.root, "reviewer", &["review", "comment", " ", "--json"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("finding"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn f02a_conflicting_finding_classes_are_refused_without_an_event() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let output = f.stw(
        &f.root,
        "reviewer",
        &[
            "review",
            "comment",
            "--nit",
            "--blocking",
            "Contradiction",
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(
        text.contains("--nit") && text.contains("--blocking"),
        "{output:?}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn f02b_nonexistent_finding_line_is_refused_without_an_event() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let output = f.stw(
        &f.root,
        "reviewer",
        &[
            "review",
            "comment",
            "--file",
            "README.md",
            "--line",
            "999",
            "Out of range",
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("line is absent"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn f02c_finding_cannot_embed_a_review_protocol_line() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    for text in [
        "Ordinary note\nReview: CLEAR head=pretend",
        "  Carried-over: forged",
    ] {
        let result = f.stw(&f.root, "reviewer", &["review", "comment", text, "--json"]);
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert!(
            error["error"].as_str().unwrap().contains("protocol"),
            "{error}"
        );
    }
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
    f.run(
        &f.root,
        "reviewer",
        &["review", "comment", "The word Review: is quoted here"],
    );
}

#[test]
fn f03_author_replies_to_the_original_finding() {
    let (f, finding) = finding_fixture(Some("--nit"));
    let id = finding["id"].as_str().unwrap();
    let reply: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "author",
        &[
            "review",
            "comment",
            "--reply-to",
            id,
            "Investigating",
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(reply["kind"], "reply");
    assert_eq!(reply["finding"], id);
    assert_eq!(reply["actor"], "author");
    assert_eq!(reply["revision"], f.revision);
    let parent = f.event(2);
    let event = f.event(3);
    assert_eq!(
        event.actor,
        stw::task_storage::Actor::Declared("author".into())
    );
    assert_eq!(event.occurrence, parent.occurrence);
    assert!(
        matches!(event.payload, stw::task_storage::ReviewPayload::Reply { finding, ref text } if finding == parent.id && text == "Investigating")
    );
    assert_eq!(
        f.git(&f.root, &["rev-list", "--count", &f.review_ref()]),
        "3"
    );
}

#[test]
fn f03a_reply_to_unknown_finding_is_refused_without_an_event() {
    let (f, _) = finding_fixture(Some("--nit"));
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let output = f.stw(
        &f.root,
        "author",
        &[
            "review",
            "comment",
            "--reply-to",
            "ZZZZZZZZZZZZZZZZZZZZZ",
            "Unknown",
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("no finding"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn f09a_another_actor_cannot_withdraw_the_finding() {
    let (f, finding) = finding_fixture(Some("--blocking"));
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let output = f.stw(
        &f.root,
        "other-reviewer",
        &[
            "review",
            "resolve",
            finding["id"].as_str().unwrap(),
            "--withdrawn",
            "--note",
            "Not mine",
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("only the finder"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn f09c_finding_withdrawal_requires_a_reason() {
    let (f, finding) = finding_fixture(Some("--blocking"));
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let output = f.stw(
        &f.root,
        "reviewer",
        &[
            "review",
            "resolve",
            finding["id"].as_str().unwrap(),
            "--withdrawn",
            "--note",
            " ",
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("withdrawal reason"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn f09_finder_withdraws_own_finding_with_reason() {
    let (f, finding) = finding_fixture(Some("--blocking"));
    let id = finding["id"].as_str().unwrap();
    let result: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "resolve",
            id,
            "--withdrawn",
            "--note",
            "not reproducible",
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(result["finding"], id);
    assert_eq!(result["state"], "withdrawn");
    let finding_event = f.event(2);
    let withdrawal_event = f.event(3);
    assert_eq!(
        withdrawal_event.actor,
        stw::task_storage::Actor::Declared("reviewer".into())
    );
    assert!(
        matches!(withdrawal_event.payload, stw::task_storage::ReviewPayload::WithdrawFinding { finding, ref reason } if finding == finding_event.id && reason == "not reproducible")
    );
    assert_eq!(
        f.git(&f.root, &["rev-list", "--count", &f.review_ref()]),
        "3"
    );
}

#[test]
fn f09b_withdrawn_finding_cannot_be_withdrawn_again() {
    let (f, finding) = finding_fixture(Some("--blocking"));
    let id = finding["id"].as_str().unwrap();
    f.run(
        &f.root,
        "reviewer",
        &["review", "resolve", id, "--withdrawn", "--note", "First"],
    );
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let output = f.stw(
        &f.root,
        "reviewer",
        &[
            "review",
            "resolve",
            id,
            "--withdrawn",
            "--note",
            "Again",
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("already withdrawn"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn f10_a_second_finding_is_a_separate_event() {
    let (f, first) = finding_fixture(Some("--blocking"));
    f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "finish",
            "--changes",
            "-m",
            "Needs work",
            "--json",
        ],
    );
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree", "--json"],
    );
    let second: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "comment", "Another problem", "--json"],
    ))
    .unwrap();
    assert_ne!(first["id"], second["id"]);
    let one = f.event(2);
    let two = f.event(5);
    assert_ne!(one.id, two.id);
    assert_ne!(one.session, two.session);
    assert_eq!(one.occurrence, two.occurrence);
    assert!(
        matches!(two.payload, stw::task_storage::ReviewPayload::Finding { ref text, .. } if text == "Another problem")
    );
}

fn finish_fixture(args: &[&str]) -> (Fixture, serde_json::Value) {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree", "--json"],
    );
    let mut command = vec!["review", "finish"];
    command.extend_from_slice(args);
    command.extend_from_slice(&["-m", "Reviewed this Revision", "--json"]);
    let result = serde_json::from_str(&f.run(&f.root, "reviewer", &command)).unwrap();
    (f, result)
}

fn open_review_fixture() -> Fixture {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    f
}

#[test]
fn v04_missing_vote_has_no_implicit_verdict() {
    let f = open_review_fixture();
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let result = f.stw(
        &f.root,
        "reviewer",
        &["review", "finish", "-m", "Reviewed", "--json"],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("select a vote"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn v04a_conflicting_vote_options_are_refused() {
    let f = open_review_fixture();
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let result = f.stw(
        &f.root,
        "reviewer",
        &[
            "review",
            "finish",
            "--clear",
            "--changes",
            "-m",
            "Reviewed",
            "--json",
        ],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let text = String::from_utf8_lossy(&result.stderr);
    assert!(
        text.contains("--clear") && text.contains("--changes"),
        "{result:?}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn v04b_vote_outside_the_scale_is_refused() {
    let f = open_review_fixture();
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let result = f.stw(
        &f.root,
        "reviewer",
        &[
            "review", "finish", "--vote", "+3", "-m", "Reviewed", "--json",
        ],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("vote from -2 to +2"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn v04c_abstention_requires_a_reason() {
    let f = open_review_fixture();
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let result = f.stw(
        &f.root,
        "reviewer",
        &["review", "finish", "--abstain", "--json"],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("--message"),
        "{result:?}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn v05_unresolved_earlier_blocker_still_prevents_a_positive_two() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "finder",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    f.run(
        &f.root,
        "finder",
        &["review", "comment", "--blocking", "Still unresolved"],
    );
    let second = save_second_revision(&f);
    f.run(
        &f.root,
        "voter",
        &["review", "start", &second, "--no-worktree"],
    );
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let result = f.stw(
        &f.root,
        "voter",
        &[
            "review",
            "finish",
            "--revision",
            &second,
            "--clear",
            "-m",
            "Reviewed",
            "--json",
        ],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("blocking finding"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn a_later_blocker_does_not_change_the_earlier_reviewed_occurrence() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "voter",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let first = f.event(1);
    let second = save_second_revision(&f);
    f.run(
        &f.root,
        "finder",
        &["review", "start", &second, "--no-worktree"],
    );
    f.run(
        &f.root,
        "finder",
        &["review", "comment", "--blocking", "Later blocker"],
    );
    let result: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "voter",
        &[
            "review",
            "finish",
            "--revision",
            &f.revision,
            "--clear",
            "-m",
            "Reviewed first",
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(result["revision"], f.revision);
    assert_eq!(result["vote"], 2);
    assert_eq!(f.event(4).occurrence, first.occurrence);
}

#[cfg(unix)]
#[test]
fn v05a_concurrent_blocker_is_rechecked_before_a_positive_two_vote() {
    use std::process::{Child, Stdio};
    use std::time::{Duration, Instant};
    struct Paused(Option<Child>);
    impl Drop for Paused {
        fn drop(&mut self) {
            if let Some(child) = self.0.as_mut() {
                // Only this test's own child is resumed and reaped on failure.
                unsafe {
                    libc::kill(child.id() as i32, libc::SIGCONT);
                }
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
    let f = Fixture::saved();
    f.run(
        &f.root,
        "voter",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    f.run(
        &f.root,
        "finder",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let lock = f.root.join(format!(".git/{}.lock", f.review_ref()));
    let held = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock)
        .unwrap();
    let count = || {
        f.git(&f.root, &["count-objects"])
            .split_whitespace()
            .next()
            .unwrap()
            .parse::<usize>()
            .unwrap()
    };
    let before = count();
    let child = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&f.root)
        .env("STW_ACTOR", "voter")
        .args(["review", "finish", "--clear", "-m", "Reviewed", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut paused = Paused(Some(child));
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut ready = false;
    while Instant::now() < deadline {
        if count() >= before + 4 {
            ready = true;
            break;
        }
        if paused.0.as_mut().unwrap().try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut stopped = false;
    if ready {
        let pid = paused.0.as_ref().unwrap().id() as i32;
        assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let mut status = 0;
            let waited =
                unsafe { libc::waitpid(pid, &mut status, libc::WUNTRACED | libc::WNOHANG) };
            if waited == pid {
                stopped = libc::WIFSTOPPED(status);
                break;
            }
            if waited < 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    drop(held);
    std::fs::remove_file(&lock).unwrap();
    assert!(ready && stopped, "vote did not stop at its ref update");
    f.run(
        &f.root,
        "finder",
        &["review", "comment", "--blocking", "Concurrent blocker"],
    );
    let after_blocker = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    assert_eq!(
        unsafe { libc::kill(paused.0.as_ref().unwrap().id() as i32, libc::SIGCONT) },
        0
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut exited = false;
    while Instant::now() < deadline {
        if paused.0.as_mut().unwrap().try_wait().unwrap().is_some() {
            exited = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if !exited {
        let _ = paused.0.as_mut().unwrap().kill();
    }
    let child = paused.0.take().unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(exited, "vote timed out: {result:?}");
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("blocking finding"),
        "{error}"
    );
    assert_eq!(
        f.git(&f.root, &["rev-parse", &f.review_ref()]),
        after_blocker
    );
    assert!(matches!(
        f.event(3).payload,
        stw::task_storage::ReviewPayload::Finding {
            classification: 3,
            ..
        }
    ));
}

#[test]
fn v06_three_nits_without_a_project_limit_allow_a_positive_two_vote() {
    let (f, _) = finding_fixture(Some("--nit"));
    for text in ["Second nit", "Third nit"] {
        f.run(
            &f.root,
            "reviewer",
            &[
                "review",
                "comment",
                "--file",
                "README.md",
                "--line",
                "1",
                "--nit",
                text,
            ],
        );
    }
    let vote: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--clear", "-m", "Reviewed", "--json"],
    ))
    .unwrap();
    assert_eq!(vote["vote"], 2);
    for index in 2..=4 {
        assert!(matches!(
            f.event(index).payload,
            stw::task_storage::ReviewPayload::Finding {
                classification: 2,
                ..
            }
        ));
    }
    assert!(matches!(
        f.event(5).payload,
        stw::task_storage::ReviewPayload::Vote { value: 2, .. }
    ));
}

#[test]
fn v02_positive_one_is_not_clear() {
    let (f, vote) = finish_fixture(&["--vote", "+1"]);
    assert_eq!(vote["vote"], 1);
    assert_eq!(vote["revision"], f.revision);
    assert_eq!(vote["clear"], false);
    assert!(
        matches!(f.event(2).payload, stw::task_storage::ReviewPayload::Vote { value: 1, ref reason, independent: Some(true), .. } if reason == "Reviewed this Revision")
    );
}

#[test]
fn v02a_abstention_is_zero() {
    let (f, vote) = finish_fixture(&["--abstain"]);
    assert_eq!(vote["vote"], 0);
    assert_eq!(vote["revision"], f.revision);
    assert_eq!(vote["clear"], false);
    assert!(matches!(
        f.event(2).payload,
        stw::task_storage::ReviewPayload::Vote { value: 0, .. }
    ));
}

#[test]
fn v03_changes_records_negative_one() {
    let (f, vote) = finish_fixture(&["--changes"]);
    assert_eq!(vote["vote"], -1);
    assert_eq!(vote["revision"], f.revision);
    assert_eq!(vote["clear"], false);
    assert!(matches!(
        f.event(2).payload,
        stw::task_storage::ReviewPayload::Vote { value: -1, .. }
    ));
}

#[test]
fn v03a_negative_two_is_preserved() {
    let (f, vote) = finish_fixture(&["--vote=-2"]);
    assert_eq!(vote["vote"], -2);
    assert_eq!(vote["revision"], f.revision);
    assert_eq!(vote["clear"], false);
    assert!(matches!(
        f.event(2).payload,
        stw::task_storage::ReviewPayload::Vote { value: -2, .. }
    ));
}

fn mark_fixture_state_shallow(f: &Fixture) {
    let tip = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    std::fs::write(f.root.join(".git/shallow"), format!("{tip}\n")).unwrap();
}

#[test]
fn v01_complete_saved_history_proves_an_independent_clear() {
    let (f, vote) = finish_fixture(&["--clear"]);
    assert_eq!(vote["vote"], 2);
    assert_eq!(vote["independent"], true, "{vote}");
    assert_eq!(vote["clear"], true, "{vote}");
    assert!(matches!(
        f.event(2).payload,
        stw::task_storage::ReviewPayload::Vote {
            value: 2,
            independent: Some(true),
            ..
        }
    ));
}

fn fixture_transfer_claim(f: &Fixture, actor: &str) {
    let task = f.revision.split('/').next().unwrap();
    let old = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let raw = f.git(&f.root, &["show", &format!("{old}:claims/{task}.json")]);
    let mut claim: serde_json::Value = serde_json::from_str(&raw).unwrap();
    claim["actor"] = actor.into();
    let file = f._dir.path().join("transfer-claim.json");
    std::fs::write(&file, serde_json::to_vec(&claim).unwrap()).unwrap();
    let blob = f.git(&f.root, &["hash-object", "-w", file.to_str().unwrap()]);
    let index = f._dir.path().join("transfer-claim-index");
    let indexed = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    indexed(&["read-tree", &old]);
    indexed(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},claims/{task}.json"),
    ]);
    let tree = indexed(&["write-tree"]);
    let next = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &old,
            "-m",
            "claim handoff fixture",
        ],
    );
    f.git(&f.root, &["update-ref", "refs/stw/v2/state", &next, &old]);
}

fn v07_saved_after_handoff(author_work_on_second_revision: bool) {
    let f = Fixture::saved();
    let actor = if author_work_on_second_revision {
        "author"
    } else {
        "successor"
    };
    reopen_review_task_as(&f, actor);
    std::fs::write(f.author.join("README.md"), "next revision\n").unwrap();
    f.run(&f.author, actor, &["commit", "-m", "next revision"]);
    if author_work_on_second_revision {
        fixture_transfer_claim(&f, "successor");
    }
    let finished: serde_json::Value = serde_json::from_str(&f.run(
        &f.author,
        "successor",
        &["task", "finish", "--save", "--json"],
    ))
    .unwrap();
    let next = finished["result"].as_str().unwrap();
    assert_ne!(next, f.revision);
    f.run(
        &f.root,
        "author",
        &["review", "start", next, "--no-worktree"],
    );
    let vote: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "author",
        &["review", "finish", "--clear", "-m", "own work", "--json"],
    ))
    .unwrap();
    assert_eq!(vote["independent"], false, "{vote}");
    assert_eq!(vote["clear"], false, "{vote}");
}

#[test]
fn v07_previous_holder_is_not_independent_after_handoff() {
    v07_saved_after_handoff(true);
}

#[test]
fn v07_prior_revision_holder_is_not_independent_after_handoff() {
    v07_saved_after_handoff(false);
}

#[test]
fn v07_author_vote_is_informative_not_independent_clear() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "author",
        &["review", "start", &f.revision, "--no-worktree", "--json"],
    );
    let vote: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "author",
        &["review", "finish", "--clear", "-m", "Own work", "--json"],
    ))
    .unwrap();
    assert_eq!(vote["vote"], 2);
    assert_eq!(vote["independent"], false);
    assert_eq!(vote["clear"], false);
    assert!(
        vote["warnings"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row
                .as_str()
                .is_some_and(|text| text.contains("reviewer")
                    && text.contains("not independent")
                    && text.contains("informational")))),
        "{vote}"
    );
    assert!(matches!(
        f.event(2).payload,
        stw::task_storage::ReviewPayload::Vote {
            value: 2,
            independent: Some(false),
            ..
        }
    ));
}

#[test]
fn v01_incomplete_authorship_keeps_positive_vote_informational() {
    let f = open_review_fixture();
    mark_fixture_state_shallow(&f);
    let vote: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--clear", "-m", "Reviewed", "--json"],
    ))
    .unwrap();
    assert_eq!(vote["vote"], 2);
    assert!(vote["independent"].is_null());
    assert_eq!(vote["clear"], false);
    assert!(
        vote["warnings"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row
                .as_str()
                .is_some_and(|text| text.contains("authorship")
                    && text.contains("unknown")
                    && text.contains("informational")))),
        "{vote}"
    );
    assert!(matches!(
        f.event(2).payload,
        stw::task_storage::ReviewPayload::Vote {
            value: 2,
            independent: None,
            ..
        }
    ));
}

#[test]
fn v01_text_explains_why_positive_vote_is_informational() {
    let f = open_review_fixture();
    mark_fixture_state_shallow(&f);
    let output = f.stw(
        &f.root,
        "reviewer",
        &["review", "finish", "--clear", "-m", "Reviewed"],
    );
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(
        text.contains("authorship") && text.contains("unknown") && text.contains("informational"),
        "{text}"
    );
    assert!(matches!(
        f.event(2).payload,
        stw::task_storage::ReviewPayload::Vote {
            value: 2,
            independent: None,
            ..
        }
    ));
}

#[test]
fn v01_retry_preserves_unknown_independence_and_its_explanation() {
    let f = Fixture::saved();
    let start: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    mark_fixture_state_shallow(&f);
    let checkout = PathBuf::from(start["worktree"].as_str().unwrap());
    let admin = PathBuf::from(f.git(&checkout, &["rev-parse", "--absolute-git-dir"]));
    let binding = admin.join("stw-task-binding");
    let lock = f.root.join(".git/stw-task-worktree.flock");
    let backup = f.root.join(".git/stw-task-worktree.flock.fixture");
    std::fs::rename(&lock, &backup).unwrap();
    std::fs::create_dir(&lock).unwrap();
    let first: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--clear", "-m", "Reviewed", "--json"],
    ))
    .unwrap();
    assert!(binding.is_file());
    std::fs::remove_dir(&lock).unwrap();
    std::fs::rename(&backup, &lock).unwrap();
    let retry: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--clear", "-m", "Reviewed", "--json"],
    ))
    .unwrap();
    assert_eq!(retry["id"], first["id"]);
    for result in [&first, &retry] {
        assert!(result["independent"].is_null());
        assert_eq!(result["clear"], false);
        assert!(
            result["warnings"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|row| row
                    .as_str()
                    .is_some_and(|text| text.contains("authorship")
                        && text.contains("unknown")
                        && text.contains("informational")))),
            "{result}"
        );
    }
    assert!(!binding.exists());
    assert!(matches!(
        f.event(2).payload,
        stw::task_storage::ReviewPayload::Vote {
            value: 2,
            independent: None,
            ..
        }
    ));
}

#[test]
fn v08_two_reviewers_record_distinct_votes_and_actors() {
    let f = Fixture::saved();
    for actor in ["reviewer-a", "reviewer-b"] {
        f.run(
            &f.root,
            actor,
            &["review", "start", &f.revision, "--no-worktree", "--json"],
        );
    }
    let a: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer-a",
        &["review", "finish", "--vote", "+1", "-m", "A", "--json"],
    ))
    .unwrap();
    let b: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer-b",
        &["review", "finish", "--changes", "-m", "B", "--json"],
    ))
    .unwrap();
    assert_ne!(a["id"], b["id"]);
    assert_eq!(a["actor"], "reviewer-a");
    assert_eq!(b["actor"], "reviewer-b");
    assert_eq!(a["vote"], 1);
    assert_eq!(b["vote"], -1);
    assert_eq!(a["revision"], f.revision);
    assert_eq!(b["revision"], f.revision);
    let first = f.event(3);
    let second = f.event(4);
    assert_eq!(
        first.actor,
        stw::task_storage::Actor::Declared("reviewer-a".into())
    );
    assert_eq!(
        second.actor,
        stw::task_storage::Actor::Declared("reviewer-b".into())
    );
    assert!(matches!(
        first.payload,
        stw::task_storage::ReviewPayload::Vote { value: 1, .. }
    ));
    assert!(matches!(
        second.payload,
        stw::task_storage::ReviewPayload::Vote { value: -1, .. }
    ));
}

#[test]
fn v08a_third_actor_cannot_claim_another_reviewers_voice() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer-a",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let result = f.stw(
        &f.root,
        "reviewer-b",
        &[
            "review",
            "finish",
            "--revision",
            &f.revision,
            "--vote",
            "+1",
            "-m",
            "Not my review",
            "--json",
        ],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("start a review session"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn v10_preserves_vote_and_foreign_worktree_files() {
    let f = Fixture::saved();
    let start: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    let checkout = PathBuf::from(start["worktree"].as_str().unwrap());
    std::fs::write(checkout.join("user-file.txt"), "keep this file\n").unwrap();
    let finish: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Reviewed", "--json"],
    ))
    .unwrap();
    assert_eq!(finish["vote"], -1);
    assert!(matches!(
        f.event(2).payload,
        stw::task_storage::ReviewPayload::Vote { value: -1, .. }
    ));
    assert!(
        finish["warnings"]
            .as_array()
            .is_some_and(
                |rows| rows.iter().any(|row| row
                    .as_str()
                    .is_some_and(|text| text.contains("worktree")
                        && text.contains(checkout.to_str().unwrap())))
            ),
        "{finish}"
    );
    assert_eq!(
        std::fs::read(checkout.join("user-file.txt")).unwrap(),
        b"keep this file\n"
    );
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let _retry = f.stw(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Reviewed", "--json"],
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
    assert_eq!(
        std::fs::read(checkout.join("user-file.txt")).unwrap(),
        b"keep this file\n"
    );
}

#[test]
fn v10_clean_review_checkout_is_preserved_and_binding_released() {
    let f = Fixture::saved();
    let start: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    let checkout = PathBuf::from(start["worktree"].as_str().unwrap());
    let finish: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Reviewed", "--json"],
    ))
    .unwrap();
    assert_eq!(finish["vote"], -1);
    assert!(matches!(
        f.event(2).payload,
        stw::task_storage::ReviewPayload::Vote { value: -1, .. }
    ));
    assert!(checkout.is_dir());
    let admin = f.git(&checkout, &["rev-parse", "--absolute-git-dir"]);
    assert!(!Path::new(&admin).join("stw-task-binding").exists());
    assert!(f
        .git(&f.root, &["worktree", "list", "--porcelain"])
        .contains(checkout.to_str().unwrap()));
    assert!(
        finish["warnings"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row
                .as_str()
                .is_some_and(|text| text.contains(checkout.to_str().unwrap())
                    && text.contains("git worktree")))),
        "{finish}"
    );
}

#[test]
fn v10_ignored_user_file_survives_binding_release() {
    let f = Fixture::saved();
    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(f.root.join(".git/info/exclude"))
        .unwrap()
        .write_all(b"\nartifact.cache\n")
        .unwrap();
    let start: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    let checkout = PathBuf::from(start["worktree"].as_str().unwrap());
    std::fs::write(checkout.join("artifact.cache"), "keep ignored content\n").unwrap();
    let finish: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Reviewed", "--json"],
    ))
    .unwrap();
    assert_eq!(finish["vote"], -1);
    assert!(
        finish["warnings"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row
                .as_str()
                .is_some_and(|text| text.contains(checkout.to_str().unwrap())))),
        "{finish}"
    );
    assert_eq!(
        std::fs::read(checkout.join("artifact.cache")).unwrap(),
        b"keep ignored content\n"
    );
}

#[test]
fn v10_changed_checkout_head_survives_binding_release() {
    let f = Fixture::saved();
    let start: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    let checkout = PathBuf::from(start["worktree"].as_str().unwrap());
    f.git(
        &checkout,
        &["commit", "--allow-empty", "-m", "reviewer work"],
    );
    let changed = f.git(&checkout, &["rev-parse", "HEAD"]);
    let finish: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Reviewed", "--json"],
    ))
    .unwrap();
    assert_eq!(finish["vote"], -1);
    assert!(
        finish["warnings"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row
                .as_str()
                .is_some_and(|text| text.contains(checkout.to_str().unwrap())))),
        "{finish}"
    );
    assert_eq!(f.git(&checkout, &["rev-parse", "HEAD"]), changed);
}

#[test]
fn v10_text_names_the_preserved_checkout_and_safe_cleanup() {
    let f = Fixture::saved();
    let start: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    let checkout = PathBuf::from(start["worktree"].as_str().unwrap());
    let out = f.stw(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Reviewed"],
    );
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(
        text.contains(checkout.to_str().unwrap())
            && text.contains("preserve")
            && text.contains("ignored")
            && text.contains("git worktree remove"),
        "{text}"
    );
    assert!(checkout.is_dir());
}

#[test]
fn v10_releases_only_the_reviewers_own_binding() {
    let f = Fixture::saved();
    let mut checkouts = Vec::new();
    for actor in ["reviewer-a", "reviewer-b"] {
        let start: serde_json::Value = serde_json::from_str(&f.run(
            &f.root,
            actor,
            &["review", "start", &f.revision, "--json"],
        ))
        .unwrap();
        let checkout = PathBuf::from(start["worktree"].as_str().unwrap());
        let admin = PathBuf::from(f.git(&checkout, &["rev-parse", "--absolute-git-dir"]));
        checkouts.push((checkout, admin.join("stw-task-binding")));
    }
    let other = std::fs::read(&checkouts[1].1).unwrap();
    f.run(
        &f.root,
        "reviewer-a",
        &["review", "finish", "--changes", "-m", "Reviewed", "--json"],
    );
    assert!(!checkouts[0].1.exists());
    assert_eq!(std::fs::read(&checkouts[1].1).unwrap(), other);
    assert!(checkouts.iter().all(|(path, _)| path.is_dir()));
}

#[test]
fn v10_does_not_remove_a_replaced_binding() {
    let f = Fixture::saved();
    let start: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    let checkout = PathBuf::from(start["worktree"].as_str().unwrap());
    let admin = PathBuf::from(f.git(&checkout, &["rev-parse", "--absolute-git-dir"]));
    let binding = admin.join("stw-task-binding");
    std::fs::write(&binding, "another binding").unwrap();
    let finish: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Reviewed", "--json"],
    ))
    .unwrap();
    assert_eq!(finish["vote"], -1);
    assert!(
        finish["warnings"]
            .as_array()
            .is_some_and(
                |rows| rows.iter().any(|row| row
                    .as_str()
                    .is_some_and(|text| text.contains(checkout.to_str().unwrap())
                        && text.contains("binding")))
            ),
        "{finish}"
    );
    assert_eq!(std::fs::read(&binding).unwrap(), b"another binding");
    assert!(checkout.is_dir());
}

#[test]
fn v10_lock_open_failure_names_checkout_and_retries_without_another_vote() {
    let f = Fixture::saved();
    let start: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    let checkout = PathBuf::from(start["worktree"].as_str().unwrap());
    let admin = PathBuf::from(f.git(&checkout, &["rev-parse", "--absolute-git-dir"]));
    let binding = admin.join("stw-task-binding");
    let lock = f.root.join(".git/stw-task-worktree.flock");
    let backup = f.root.join(".git/stw-task-worktree.flock.fixture");
    std::fs::rename(&lock, &backup).unwrap();
    std::fs::create_dir(&lock).unwrap();
    let first: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Reviewed", "--json"],
    ))
    .unwrap();
    let tip = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    assert!(
        first["warnings"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row
                .as_str()
                .is_some_and(|text| text.contains(checkout.to_str().unwrap())
                    && text.contains("binding")
                    && text.contains("retry")))),
        "{first}"
    );
    assert!(binding.is_file());
    std::fs::remove_dir(&lock).unwrap();
    std::fs::rename(&backup, &lock).unwrap();
    let retry: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Reviewed", "--json"],
    ))
    .unwrap();
    assert_eq!(retry["id"], first["id"]);
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), tip);
    assert!(!binding.exists());
    assert!(checkout.is_dir());
}

#[test]
fn v10_retry_releases_only_the_binding_after_a_failed_release() {
    let f = Fixture::saved();
    let start: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    let checkout = PathBuf::from(start["worktree"].as_str().unwrap());
    let admin = PathBuf::from(f.git(&checkout, &["rev-parse", "--absolute-git-dir"]));
    let binding = admin.join("stw-task-binding");
    let backup = admin.join("stw-task-binding.fixture");
    std::fs::write(checkout.join("user-file.txt"), "keep this file\n").unwrap();
    std::fs::rename(&binding, &backup).unwrap();
    std::fs::create_dir(&binding).unwrap();
    let first: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Reviewed", "--json"],
    ))
    .unwrap();
    assert!(matches!(
        f.event(2).payload,
        stw::task_storage::ReviewPayload::Vote { value: -1, .. }
    ));
    assert!(
        first["warnings"]
            .as_array()
            .is_some_and(
                |rows| rows.iter().any(|row| row
                    .as_str()
                    .is_some_and(|text| text.contains(checkout.to_str().unwrap())
                        && text.contains("binding")))
            ),
        "{first}"
    );
    assert!(binding.is_dir());
    let newer: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    let newer_checkout = PathBuf::from(newer["worktree"].as_str().unwrap());
    let newer_admin = PathBuf::from(f.git(&newer_checkout, &["rev-parse", "--absolute-git-dir"]));
    let newer_binding = newer_admin.join("stw-task-binding");
    let newer_before = std::fs::read(&newer_binding).unwrap();
    let tip = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let still_pending: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Reviewed", "--json"],
    ))
    .unwrap();
    assert_eq!(still_pending["id"], first["id"]);
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), tip);
    assert!(binding.is_dir());
    assert_eq!(std::fs::read(&newer_binding).unwrap(), newer_before);
    std::fs::remove_dir(&binding).unwrap();
    std::fs::rename(&backup, &binding).unwrap();
    let retry: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Reviewed", "--json"],
    ))
    .unwrap();
    assert_eq!(retry["id"], first["id"]);
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), tip);
    assert!(!binding.exists());
    assert_eq!(
        std::fs::read(checkout.join("user-file.txt")).unwrap(),
        b"keep this file\n"
    );
    assert!(checkout.is_dir());
}

#[cfg(unix)]
#[test]
fn v10_concurrent_retry_cannot_vote_in_a_new_session() {
    use std::process::{Child, Stdio};
    use std::time::{Duration, Instant};
    struct Paused(Option<Child>);
    impl Drop for Paused {
        fn drop(&mut self) {
            if let Some(child) = self.0.as_mut() {
                unsafe {
                    libc::kill(child.id() as i32, libc::SIGCONT);
                }
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let lock = f.root.join(format!(".git/{}.lock", f.review_ref()));
    let held = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock)
        .unwrap();
    let count = || {
        f.git(&f.root, &["count-objects"])
            .split_whitespace()
            .next()
            .unwrap()
            .parse::<usize>()
            .unwrap()
    };
    let before = count();
    let child = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&f.root)
        .env("STW_ACTOR", "reviewer")
        .args(["review", "finish", "--changes", "-m", "Reviewed", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut paused = Paused(Some(child));
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut ready = false;
    while Instant::now() < deadline {
        if count() >= before + 4 {
            ready = true;
            break;
        }
        if paused.0.as_mut().unwrap().try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut stopped = false;
    if ready {
        let pid = paused.0.as_ref().unwrap().id() as i32;
        assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let mut status = 0;
            let waited =
                unsafe { libc::waitpid(pid, &mut status, libc::WUNTRACED | libc::WNOHANG) };
            if waited == pid {
                stopped = libc::WIFSTOPPED(status);
                break;
            }
            if waited < 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    drop(held);
    std::fs::remove_file(&lock).unwrap();
    assert!(ready && stopped, "vote did not stop at its ref update");
    let first: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Reviewed", "--json"],
    ))
    .unwrap();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let before_retry = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    assert_eq!(
        unsafe { libc::kill(paused.0.as_ref().unwrap().id() as i32, libc::SIGCONT) },
        0
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut exited = false;
    while Instant::now() < deadline {
        if paused.0.as_mut().unwrap().try_wait().unwrap().is_some() {
            exited = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if !exited {
        let _ = paused.0.as_mut().unwrap().kill();
    }
    let result = paused.0.take().unwrap().wait_with_output().unwrap();
    assert!(exited, "vote timed out: {result:?}");
    if result.status.success() {
        let retry: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(retry["id"], first["id"]);
    } else {
        assert_eq!(result.status.code(), Some(2), "{result:?}");
    }
    assert_eq!(
        f.git(&f.root, &["rev-parse", &f.review_ref()]),
        before_retry
    );
}

#[test]
fn v10a_failed_vote_append_keeps_the_review_checkout() {
    let f = Fixture::saved();
    let start: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    let checkout = PathBuf::from(start["worktree"].as_str().unwrap());
    let admin = PathBuf::from(f.git(&checkout, &["rev-parse", "--absolute-git-dir"]));
    let binding = admin.join("stw-task-binding");
    let binding_before = std::fs::read(&binding).unwrap();
    std::fs::write(checkout.join("user-file.txt"), "keep this file\n").unwrap();
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let worktrees = f.git(&f.root, &["worktree", "list", "--porcelain"]);
    let lock = f.root.join(format!(".git/{}.lock", f.review_ref()));
    std::fs::write(&lock, "held by the fixture\n").unwrap();
    let result = f.stw(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Reviewed", "--json"],
    );
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        report["error"]
            .as_str()
            .is_some_and(|error| error.contains("review history is locked")
                && error.contains(&f.review_ref())),
        "{report}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
    assert_eq!(
        f.git(&f.root, &["worktree", "list", "--porcelain"]),
        worktrees
    );
    assert_eq!(
        std::fs::read(checkout.join("user-file.txt")).unwrap(),
        b"keep this file\n"
    );
    assert_eq!(std::fs::read(&lock).unwrap(), b"held by the fixture\n");
    assert_eq!(std::fs::read(&binding).unwrap(), binding_before);
}

#[test]
fn v09_reviewer_withdraws_only_their_original_vote_with_reason() {
    let f = Fixture::saved();
    let mut votes = Vec::new();
    for (actor, value) in [("reviewer-a", "+1"), ("reviewer-b", "-1")] {
        f.run(
            &f.root,
            actor,
            &["review", "start", &f.revision, "--no-worktree"],
        );
        let vote: serde_json::Value = serde_json::from_str(&f.run(
            &f.root,
            actor,
            &[
                "review", "finish", "--vote", value, "-m", "Reviewed", "--json",
            ],
        ))
        .unwrap();
        votes.push(vote["id"].as_str().unwrap().to_owned());
    }
    let one = f.event(2);
    let two = f.event(4);
    let result: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer-a",
        &[
            "review",
            "withdraw",
            &votes[0],
            "-m",
            "New evidence",
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(result["vote"], votes[0]);
    assert_eq!(result["revision"], f.revision);
    assert!(result["id"].as_str().is_some());
    assert_eq!(f.event(2), one);
    assert_eq!(f.event(4), two);
    assert!(
        matches!(f.event(5).payload, stw::task_storage::ReviewPayload::WithdrawVote { vote, ref reason } if vote == one.id && reason == "New evidence")
    );
    assert_eq!(
        f.git(&f.root, &["rev-list", "--count", &f.review_ref()]),
        "5"
    );
}

#[test]
fn v09b_another_actor_cannot_withdraw_the_vote() {
    let (f, vote) = finish_fixture(&["--vote", "+1"]);
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let result = f.stw(
        &f.root,
        "reviewer-b",
        &[
            "review",
            "withdraw",
            vote["id"].as_str().unwrap(),
            "-m",
            "No",
            "--json",
        ],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("only the reviewer"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn v09c_vote_cannot_be_withdrawn_twice() {
    let (f, vote) = finish_fixture(&["--vote", "+1"]);
    let id = vote["id"].as_str().unwrap();
    f.run(
        &f.root,
        "reviewer",
        &["review", "withdraw", id, "-m", "First"],
    );
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let result = f.stw(
        &f.root,
        "reviewer",
        &["review", "withdraw", id, "-m", "Again", "--json"],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("already withdrawn"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn v09d_vote_withdrawal_requires_a_reason() {
    let (f, vote) = finish_fixture(&["--vote", "+1"]);
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let result = f.stw(
        &f.root,
        "reviewer",
        &[
            "review",
            "withdraw",
            vote["id"].as_str().unwrap(),
            "-m",
            " ",
            "--json",
        ],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let error: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("withdrawal reason"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn v09a_same_reviewer_can_vote_in_a_new_session() {
    let (f, first) = finish_fixture(&["--vote", "+1"]);
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree", "--json"],
    );
    let second: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "finish",
            "--changes",
            "-m",
            "New review",
            "--json",
        ],
    ))
    .unwrap();
    assert_ne!(first["id"], second["id"]);
    let one = f.event(2);
    let two = f.event(4);
    assert_ne!(one.session, two.session);
    assert_eq!(one.occurrence, two.occurrence);
    assert!(matches!(
        one.payload,
        stw::task_storage::ReviewPayload::Vote { value: 1, .. }
    ));
    assert!(matches!(
        two.payload,
        stw::task_storage::ReviewPayload::Vote { value: -1, .. }
    ));
}

#[test]
fn a_blocker_from_another_reviewer_cannot_be_bypassed() {
    let (f, _) = finding_fixture(Some("--blocking"));
    f.run(
        &f.root,
        "reviewer-b",
        &["review", "start", &f.revision, "--no-worktree", "--json"],
    );
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let result = f.stw(
        &f.root,
        "reviewer-b",
        &["review", "finish", "--clear", "-m", "Reviewed", "--json"],
    );
    assert!(!result.status.success(), "{result:?}");
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

fn local_origin(f: &Fixture) {
    let remote = f._dir.path().join("remote.git");
    f.git(
        &f.root,
        &["init", "--bare", "-b", "main", remote.to_str().unwrap()],
    );
    f.git(
        &f.root,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
}

#[test]
fn p01_private_history_reports_ordered_events_and_manifest_reference() {
    let (f, finding) = finding_fixture(Some("--nit"));
    let finding_id = finding["id"].as_str().unwrap();
    f.run(
        &f.root,
        "author",
        &[
            "review",
            "comment",
            "--reply-to",
            finding_id,
            "Will investigate",
        ],
    );
    let vote: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &[
            "review", "finish", "--vote", "+1", "-m", "Reviewed", "--json",
        ],
    ))
    .unwrap();
    let vote_id = vote["id"].as_str().unwrap();
    f.run(
        &f.root,
        "reviewer",
        &["review", "withdraw", vote_id, "-m", "New evidence"],
    );
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let result: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "observer",
        &["review", "status", &f.revision, "--json"],
    ))
    .unwrap();
    assert_eq!(result["revision"], f.revision);
    assert_eq!(result["manifest"].as_str().unwrap().len(), 64);
    let rows = result["events"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(
        rows.iter()
            .map(|row| row["kind"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["start", "finding", "reply", "vote", "vote-withdrawal"]
    );
    for (index, row) in rows.iter().enumerate() {
        let event = f.event(index + 1);
        assert_eq!(row["id"].as_str().unwrap().len(), 21);
        assert_eq!(row["revision"], f.revision);
        assert_eq!(row["number"], 1);
        assert_eq!(row["time"], event.recorded_at);
        assert_eq!(row["manifest"], result["manifest"]);
        assert!(row["occurrence"].as_str().is_some());
    }
    assert_eq!(rows[1]["classification"], "nit");
    assert_eq!(rows[1]["text"], "Check this line");
    assert_eq!(rows[2]["actor"], "author");
    assert_eq!(rows[2]["finding"], finding_id);
    assert_eq!(rows[3]["value"], 1);
    assert_eq!(rows[3]["id"], vote_id);
    assert_eq!(rows[4]["vote"], vote_id);
    assert_eq!(rows[4]["reason"], "New evidence");
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
}

#[test]
fn p03_corrupt_history_is_unknown_and_never_treated_as_empty() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let tip = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let ordinary_tree = f.git(&f.root, &["rev-parse", "HEAD^{tree}"]);
    let corrupt = f.git(
        &f.root,
        &[
            "commit-tree",
            &ordinary_tree,
            "-p",
            &tip,
            "-m",
            "synthetic corrupt review tree",
        ],
    );
    f.git(&f.root, &["update-ref", &f.review_ref(), &corrupt, &tip]);
    let status = f.stw(
        &f.root,
        "observer",
        &["review", "status", &f.revision, "--json"],
    );
    assert_eq!(status.status.code(), Some(1), "{status:?}");
    let error: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("invalid private review history tree"),
        "{error}"
    );
    let comment = f.stw(
        &f.root,
        "reviewer",
        &["review", "comment", "Must not be written", "--json"],
    );
    assert_eq!(comment.status.code(), Some(1), "{comment:?}");
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), corrupt);
}

fn replace_first_private_event(f: &Fixture, bytes: &[u8], name: &str) -> String {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new("git")
        .current_dir(&f.root)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let blob = String::from_utf8(output.stdout).unwrap().trim().to_owned();
    let tip = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let index = f._dir.path().join(format!("corrupt-{name}-index"));
    let indexed = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    indexed(&["read-tree", &tip]);
    indexed(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},events/00000000000000000001.cbor"),
    ]);
    let tree = indexed(&["write-tree"]);
    let corrupt = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &tip,
            "-m",
            "synthetic corrupt review event",
        ],
    );
    f.git(&f.root, &["update-ref", &f.review_ref(), &corrupt, &tip]);
    corrupt
}

#[test]
fn p03a_oversized_review_event_is_not_an_empty_history() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let corrupt = replace_first_private_event(&f, &vec![0; 16 * 1024 + 1], "oversized");
    let status = f.stw(
        &f.root,
        "observer",
        &["review", "status", &f.revision, "--json"],
    );
    assert_eq!(status.status.code(), Some(1), "{status:?}");
    let error: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("oversized private review event"),
        "{error}"
    );
    let comment = f.stw(
        &f.root,
        "reviewer",
        &["review", "comment", "Must not be written", "--json"],
    );
    assert_eq!(comment.status.code(), Some(1), "{comment:?}");
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), corrupt);
}

#[test]
fn p03b_duplicate_event_key_is_not_an_empty_history() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let mut bytes = stw::task_storage::Entry::ReviewEvent(f.event(1))
        .bytes()
        .unwrap();
    bytes[0] += 1;
    bytes.extend([0, 1]);
    let corrupt = replace_first_private_event(&f, &bytes, "duplicate");
    let status = f.stw(
        &f.root,
        "observer",
        &["review", "status", &f.revision, "--json"],
    );
    assert_eq!(status.status.code(), Some(1), "{status:?}");
    let error: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("duplicate or unordered map key"),
        "{error}"
    );
    let comment = f.stw(
        &f.root,
        "reviewer",
        &["review", "comment", "Must not be written", "--json"],
    );
    assert_eq!(comment.status.code(), Some(1), "{comment:?}");
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), corrupt);
}

#[test]
fn p03c_history_with_a_foreign_repository_binding_is_unknown() {
    use std::io::Write;
    use std::process::Stdio;
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let mut event = f.event(1);
    event.repository = stw::task_storage::Id([99; 13]);
    let bytes = stw::task_storage::Entry::ReviewEvent(event)
        .bytes()
        .unwrap();
    let mut hash = Command::new("git")
        .current_dir(&f.root)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    hash.stdin.take().unwrap().write_all(&bytes).unwrap();
    let hash = hash.wait_with_output().unwrap();
    assert!(hash.status.success(), "{hash:?}");
    let blob = String::from_utf8(hash.stdout).unwrap().trim().to_owned();
    let tip = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let index = f._dir.path().join("corrupt-review-index");
    let indexed = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    indexed(&["read-tree", &tip]);
    indexed(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},events/00000000000000000001.cbor"),
    ]);
    let tree = indexed(&["write-tree"]);
    let corrupt = f.git(
        &f.root,
        &["commit-tree", &tree, "-m", "synthetic corrupt binding"],
    );
    f.git(&f.root, &["update-ref", &f.review_ref(), &corrupt, &tip]);
    let output = f.stw(
        &f.root,
        "observer",
        &["review", "status", &f.revision, "--json"],
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("repository"),
        "{error}"
    );
    let finish = f.stw(
        &f.root,
        "reviewer",
        &["review", "finish", "--clear", "-m", "Reviewed", "--json"],
    );
    assert_eq!(finish.status.code(), Some(1), "{finish:?}");
    let error: serde_json::Value = serde_json::from_slice(&finish.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("repository"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), corrupt);
}

#[test]
fn p03c_unknown_delta_base_cannot_be_used_as_valid_history() {
    use std::io::Write;
    use std::process::Stdio;
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer-a",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let second = save_second_revision(&f);
    f.run(
        &f.root,
        "reviewer-b",
        &[
            "review",
            "start",
            &second,
            "--base",
            &f.revision,
            "--no-worktree",
        ],
    );
    let mut event = f.event(2);
    let stw::task_storage::ReviewPayload::Start { ref mut delta, .. } = event.payload else {
        panic!("expected start")
    };
    *delta = Some(stw::task_storage::Id([99; 13]));
    let bytes = stw::task_storage::Entry::ReviewEvent(event)
        .bytes()
        .unwrap();
    let mut child = Command::new("git")
        .current_dir(&f.root)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&bytes).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let blob = String::from_utf8(output.stdout).unwrap().trim().to_owned();
    let tip = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let previous = f.git(&f.root, &["rev-parse", &format!("{tip}^1")]);
    let index = f._dir.path().join("unknown-delta-index");
    let indexed = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    indexed(&["read-tree", &tip]);
    indexed(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},events/00000000000000000002.cbor"),
    ]);
    let tree = indexed(&["write-tree"]);
    let corrupt = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &previous,
            "-m",
            "synthetic unknown delta",
        ],
    );
    f.git(&f.root, &["update-ref", &f.review_ref(), &corrupt, &tip]);
    let status = f.stw(
        &f.root,
        "observer",
        &["review", "status", &second, "--json"],
    );
    assert_eq!(status.status.code(), Some(1), "{status:?}");
    let error: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("delta"),
        "{error}"
    );
    let finish = f.stw(
        &f.root,
        "reviewer-b",
        &[
            "review", "finish", "--vote", "+1", "-m", "Reviewed", "--json",
        ],
    );
    assert_eq!(finish.status.code(), Some(1), "{finish:?}");
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), corrupt);
}

#[test]
fn p03c_corrupt_other_occurrence_cannot_be_bypassed_by_a_vote() {
    use std::io::Write;
    use std::process::Stdio;
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    f.run(
        &f.root,
        "reviewer-b",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let mut event = f.event(1);
    event.occurrence = stw::task_storage::Id([99; 13]);
    let bytes = stw::task_storage::Entry::ReviewEvent(event)
        .bytes()
        .unwrap();
    let mut hash = Command::new("git")
        .current_dir(&f.root)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    hash.stdin.take().unwrap().write_all(&bytes).unwrap();
    let hash = hash.wait_with_output().unwrap();
    assert!(hash.status.success(), "{hash:?}");
    let blob = String::from_utf8(hash.stdout).unwrap().trim().to_owned();
    let tip = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let index = f._dir.path().join("corrupt-review-index");
    let indexed = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    indexed(&["read-tree", &tip]);
    indexed(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},events/00000000000000000001.cbor"),
    ]);
    let tree = indexed(&["write-tree"]);
    indexed(&["read-tree", &format!("{tip}^1")]);
    indexed(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},events/00000000000000000001.cbor"),
    ]);
    let first_tree = indexed(&["write-tree"]);
    let first_commit = f.git(
        &f.root,
        &["commit-tree", &first_tree, "-m", "synthetic corrupt root"],
    );
    let corrupt = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &first_commit,
            "-m",
            "synthetic corrupt binding",
        ],
    );
    f.git(&f.root, &["update-ref", &f.review_ref(), &corrupt, &tip]);
    let finish = f.stw(
        &f.root,
        "reviewer-b",
        &["review", "finish", "--clear", "-m", "Reviewed", "--json"],
    );
    assert_eq!(finish.status.code(), Some(1), "{finish:?}");
    let error: serde_json::Value = serde_json::from_slice(&finish.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("Revision"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), corrupt);
}

fn isolated_visibility_child(test: &str, marker: &str) -> bool {
    if std::env::var_os(marker).is_some() {
        return true;
    }
    let home = tempfile::tempdir().unwrap();
    let sentinel = home.path().join(".stw-test-isolated");
    std::fs::write(&sentinel, "").unwrap();
    std::fs::write(home.path().join(".gitconfig"), "").unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact"])
        .env(marker, "1")
        .env(isolate::MARK, &sentinel)
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("GIT_CONFIG_GLOBAL", home.path().join(".gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GNUPGHOME", home.path().join("gnupg"))
        .env("SSH_AUTH_SOCK", home.path().join("no-agent"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    false
}

#[test]
fn p04_public_repository_allows_a_private_local_review() {
    if !isolated_visibility_child(
        "p04_public_repository_allows_a_private_local_review",
        "STW_P04_CHILD",
    ) {
        return;
    }
    let f = Fixture::saved();
    local_origin(&f);
    let remote = f._dir.path().join("remote.git");
    let config =
        PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap()).join("stw/workspace.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, serde_json::to_vec(&serde_json::json!({"repositories":[{"path":f.root.canonicalize().unwrap(),"origin":remote,"visibility":"public"}]})).unwrap()).unwrap();
    let before = f.git(
        &remote,
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    );
    let data_before = f.git(
        &f.root,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/stw/data",
        ],
    );
    let result: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree", "--json"],
    ))
    .unwrap();
    assert_eq!(result["revision"], f.revision);
    assert!(matches!(
        f.event(1).payload,
        stw::task_storage::ReviewPayload::Start { .. }
    ));
    assert_eq!(
        f.git(
            &remote,
            &["for-each-ref", "--format=%(refname) %(objectname)"]
        ),
        before
    );
    assert_eq!(
        f.git(
            &f.root,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/stw/data"
            ]
        ),
        data_before
    );
}

#[test]
fn p04a_unknown_remote_visibility_allows_a_private_local_review() {
    if !isolated_visibility_child(
        "p04a_unknown_remote_visibility_allows_a_private_local_review",
        "STW_P04A_CHILD",
    ) {
        return;
    }
    let f = Fixture::saved();
    local_origin(&f);
    let config =
        PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap()).join("stw/workspace.json");
    assert!(!config.exists());
    let remote = f._dir.path().join("remote.git");
    let before = f.git(
        &remote,
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    );
    let result: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree", "--json"],
    ))
    .unwrap();
    assert_eq!(result["revision"], f.revision);
    assert!(matches!(
        f.event(1).payload,
        stw::task_storage::ReviewPayload::Start { .. }
    ));
    assert_eq!(
        f.git(
            &remote,
            &["for-each-ref", "--format=%(refname) %(objectname)"]
        ),
        before
    );
}

#[test]
fn p04b_security_finding_stays_in_private_local_history() {
    let f = Fixture::saved();
    local_origin(&f);
    let remote = f._dir.path().join("remote.git");
    let before = f.git(
        &remote,
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    );
    let public = f.git(
        &f.root,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/stw/data",
        ],
    );
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "comment",
            "--file",
            "README.md",
            "--line",
            "1",
            "--blocking",
            "Synthetic security finding",
        ],
    );
    assert!(
        matches!(f.event(2).payload, stw::task_storage::ReviewPayload::Finding { classification: 3, ref text, .. } if text == "Synthetic security finding")
    );
    assert_eq!(
        f.git(
            &remote,
            &["for-each-ref", "--format=%(refname) %(objectname)"]
        ),
        before
    );
    assert_eq!(
        f.git(
            &f.root,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/stw/data"
            ]
        ),
        public
    );
}

#[test]
fn p05_rejects_private_review_commit_in_outgoing_branch_history() {
    let (f, _) = finding_fixture(Some("--blocking"));
    local_origin(&f);
    let old = f.git(&f.root, &["rev-parse", "refs/heads/main"]);
    let tree = f.git(&f.root, &["rev-parse", "HEAD^{tree}"]);
    let private = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let outgoing = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &old,
            "-p",
            &private,
            "-m",
            "synthetic merge",
        ],
    );
    f.git(&f.root, &["update-ref", "refs/heads/main", &outgoing, &old]);
    let result = f.stw(&f.root, "author", &["push", "--dry-run", "--json"]);
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["outcome"], "refused");
    assert_eq!(report["writes"], serde_json::json!([]));
    assert!(!String::from_utf8_lossy(&result.stdout).contains("Check this line"));
}

#[test]
fn p05_replacement_ref_cannot_hide_private_outgoing_history() {
    let (f, _) = finding_fixture(Some("--blocking"));
    local_origin(&f);
    let old = f.git(&f.root, &["rev-parse", "refs/heads/main"]);
    let tree = f.git(&f.root, &["rev-parse", "HEAD^{tree}"]);
    let private = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let outgoing = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &old,
            "-p",
            &private,
            "-m",
            "synthetic merge",
        ],
    );
    f.git(&f.root, &["update-ref", "refs/heads/main", &outgoing, &old]);
    f.git(&f.root, &["replace", &outgoing, &old]);
    assert_eq!(
        f.git(&f.root, &["rev-parse", &format!("refs/replace/{outgoing}")]),
        old
    );
    let result = f.stw(&f.root, "author", &["push", "--dry-run", "--json"]);
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["outcome"], "refused");
    assert_eq!(report["writes"], serde_json::json!([]));
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/heads/main"]), outgoing);
}

#[test]
fn p05a_rejects_private_event_blob_in_outgoing_branch_tree() {
    let (f, _) = finding_fixture(Some("--nit"));
    local_origin(&f);
    let object = Command::new("git")
        .current_dir(&f.root)
        .args([
            "show",
            &format!("{}:events/00000000000000000002.cbor", f.review_ref()),
        ])
        .output()
        .unwrap();
    assert!(object.status.success(), "{object:?}");
    std::fs::write(f.root.join("copied-event.cbor"), object.stdout).unwrap();
    f.git(&f.root, &["add", "copied-event.cbor"]);
    f.git(&f.root, &["commit", "-m", "synthetic copied event"]);
    let result = f.stw(&f.root, "author", &["push", "--dry-run", "--json"]);
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["outcome"], "refused");
    assert_eq!(report["writes"], serde_json::json!([]));
    assert!(!String::from_utf8_lossy(&result.stdout).contains("Check this line"));
}

#[test]
fn p05_clean_outgoing_branch_is_not_blocked() {
    let (f, _) = finding_fixture(Some("--nit"));
    local_origin(&f);
    let result = f.stw(&f.root, "author", &["push", "--dry-run", "--json"]);
    assert!(result.status.success(), "{result:?}");
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["outcome"], "done");
    assert_eq!(report["writes"], serde_json::json!([]));
}

#[test]
fn p05_verified_private_destination_is_permitted() {
    let (f, _) = finding_fixture(Some("--nit"));
    local_origin(&f);
    let old = f.git(&f.root, &["rev-parse", "refs/heads/main"]);
    let tree = f.git(&f.root, &["rev-parse", "HEAD^{tree}"]);
    let private = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let outgoing = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &old,
            "-p",
            &private,
            "-m",
            "synthetic merge",
        ],
    );
    f.git(&f.root, &["update-ref", "refs/heads/main", &outgoing, &old]);
    let settings = f._dir.path().join("settings.json");
    let origin = f._dir.path().join("remote.git");
    std::fs::write(
        &settings,
        serde_json::to_vec(&serde_json::json!({"repositories":[{
            "path": f.root.canonicalize().unwrap(), "origin": origin, "visibility":"private"
        }]}))
        .unwrap(),
    )
    .unwrap();
    let result = f.stw(
        &f.root,
        "author",
        &[
            "push",
            "--data",
            "--workspace-settings",
            settings.to_str().unwrap(),
            "--dry-run",
            "--json",
        ],
    );
    assert!(result.status.success(), "{result:?}");
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["outcome"], "done");
    assert_eq!(report["writes"], serde_json::json!([]));
}

#[cfg(unix)]
fn fake_push_fixture() -> (
    Fixture,
    std::path::PathBuf,
    stw::git_runner::Runner,
    stw::git_runner::Hex40,
) {
    use std::os::unix::fs::PermissionsExt;
    let (f, _) = finding_fixture(Some("--blocking"));
    let private = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let marker = f._dir.path().join("fake-push-called");
    let bin = f._dir.path().join("fake-bin");
    std::fs::create_dir(&bin).unwrap();
    let git = bin.join("git");
    std::fs::write(&git, format!("#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'git version 2.45.0'; exit 0; fi\nprintf called > '{}'\nexit 0\n", marker.display())).unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let runner = stw::git_runner::Runner::from_env(vec![("PATH".into(), bin.into_os_string())]);
    (
        f,
        marker,
        runner,
        stw::git_runner::Hex40::parse(&private).unwrap(),
    )
}

#[cfg(unix)]
fn fake_delegating_git(f: &Fixture, push_exit: u8) -> (std::ffi::OsString, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let marker = f._dir.path().join("fake-push-called");
    let bin = f._dir.path().join("delegating-bin");
    std::fs::create_dir(&bin).unwrap();
    let git = bin.join("git");
    std::fs::write(&git, format!("#!/bin/sh\nfor arg do if [ \"$arg\" = push ]; then printf called > '{}'; exit {push_exit}; fi; done\nexec /usr/bin/git \"$@\"\n", marker.display())).unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    (path, marker)
}

#[cfg(unix)]
#[test]
fn p05_boundary_public_records_remain_pushable_after_address_but_private_objects_do_not() {
    use stw::git_runner::{BranchRef, GitError, Hex40, Op, RemoteName, Runner};
    let (f, finding, _) = f04_active_fix();
    f.run(
        &f.author,
        "author",
        &["review", "address", &finding, "--commit", "HEAD"],
    );
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let main = f.git(&f.root, &["rev-parse", "refs/heads/main"]);
    let (path, marker) = fake_delegating_git(&f, 0);
    let runner = Runner::from_env(vec![("PATH".into(), path)]);
    let push = |oid: &str| {
        runner.run(
            &f.root,
            Op::PushFastForward {
                remote: RemoteName::parse("origin").unwrap(),
                branch: BranchRef::parse("refs/heads/main").unwrap(),
                new: Hex40::parse(oid).unwrap(),
            },
        )
    };
    let review_parent = f.git(&f.root, &["rev-parse", &format!("{review}^1")]);
    let state_parent = f.git(&f.root, &["rev-parse", &format!("{state}^1")]);
    let mut private_objects = vec![review.clone(), state.clone(), review_parent, state_parent];
    for commit in [&review, &state] {
        let tree = f.git(&f.root, &["rev-parse", &format!("{commit}^{{tree}}")]);
        let leaves = f.git(&f.root, &["ls-tree", "-r", "--object-only", commit]);
        private_objects.push(tree);
        private_objects.push(
            leaves
                .lines()
                .next()
                .expect("metadata has a blob")
                .to_owned(),
        );
    }
    for private in private_objects {
        let result = push(&private);
        assert!(
            matches!(result, Err(GitError::PrivateReview)),
            "{private}: {result:?}"
        );
        assert!(
            !marker.exists(),
            "private object reached transport: {private}"
        );
    }
    let result = push(&main);
    assert!(result.is_ok(), "public main rejected: {result:?}");
    assert!(marker.exists(), "fake transport was not reached");
}

#[cfg(unix)]
#[test]
fn p05_boundary_disjoint_historical_metadata_stays_private() {
    use std::io::Write;
    use std::process::Stdio;
    use stw::git_runner::{BranchRef, GitError, Hex40, Op, RemoteName, Runner};
    let f = Fixture::saved();
    let make_commit = |name: &str, parent: Option<&str>| {
        let file = f._dir.path().join(name);
        std::fs::write(&file, format!("unique private fixture {name}\n")).unwrap();
        let blob = f.git(&f.root, &["hash-object", "-w", file.to_str().unwrap()]);
        let mut mktree = Command::new("git")
            .current_dir(&f.root)
            .arg("mktree")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        write!(mktree.stdin.take().unwrap(), "100644 blob {blob}\t{name}\n").unwrap();
        let out = mktree.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let tree = String::from_utf8(out.stdout).unwrap().trim().to_owned();
        let mut args = vec!["commit-tree", tree.as_str(), "-m", name];
        if let Some(parent) = parent {
            args.extend(["-p", parent]);
        }
        let commit = f.git(&f.root, &args);
        (commit, tree, blob)
    };
    let state_old = make_commit("old-state", None);
    let state_new = make_commit("new-state", Some(&state_old.0));
    let review_old = make_commit("old-review", None);
    let review_new = make_commit("new-review", Some(&review_old.0));
    f.git(&f.root, &["update-ref", "refs/stw/v2/state", &state_new.0]);
    f.git(&f.root, &["update-ref", &f.review_ref(), &review_new.0]);
    let (path, marker) = fake_delegating_git(&f, 0);
    let runner = Runner::from_env(vec![("PATH".into(), path)]);
    for private in [
        state_old.0,
        state_old.1,
        state_old.2,
        review_old.0,
        review_old.1,
        review_old.2,
    ] {
        let result = runner.run(
            &f.root,
            Op::PushFastForward {
                remote: RemoteName::parse("origin").unwrap(),
                branch: BranchRef::parse("refs/heads/main").unwrap(),
                new: Hex40::parse(&private).unwrap(),
            },
        );
        assert!(
            matches!(result, Err(GitError::PrivateReview)),
            "{private}: {result:?}"
        );
        assert!(
            !marker.exists(),
            "historical metadata reached transport: {private}"
        );
    }
}

#[cfg(unix)]
#[test]
fn p05_boundary_unreadable_private_history_prevents_transport() {
    use stw::git_runner::{BranchRef, GitError, Hex40, Op, RemoteName, Runner};
    let f = Fixture::saved();
    let reference = f.root.join(".git").join(f.review_ref());
    std::fs::create_dir_all(reference.parent().unwrap()).unwrap();
    std::fs::write(&reference, "1111111111111111111111111111111111111111\n").unwrap();
    let main = f.git(&f.root, &["rev-parse", "refs/heads/main"]);
    let (path, marker) = fake_delegating_git(&f, 0);
    let runner = Runner::from_env(vec![("PATH".into(), path)]);
    let result = runner.run(
        &f.root,
        Op::PushFastForward {
            remote: RemoteName::parse("origin").unwrap(),
            branch: BranchRef::parse("refs/heads/main").unwrap(),
            new: Hex40::parse(&main).unwrap(),
        },
    );
    assert!(matches!(result, Err(GitError::Repo(_))), "{result:?}");
    assert!(
        !marker.exists(),
        "unreadable private history reached transport"
    );
}

#[cfg(unix)]
#[test]
fn p05_boundary_state_is_private_even_without_an_address_event() {
    use stw::git_runner::{BranchRef, GitError, Hex40, Op, RemoteName, Runner};
    let f = Fixture::saved();
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let (path, marker) = fake_delegating_git(&f, 0);
    let runner = Runner::from_env(vec![("PATH".into(), path)]);
    let result = runner.run(
        &f.root,
        Op::PushFastForward {
            remote: RemoteName::parse("origin").unwrap(),
            branch: BranchRef::parse("refs/heads/main").unwrap(),
            new: Hex40::parse(&state).unwrap(),
        },
    );
    assert!(matches!(result, Err(GitError::PrivateReview)), "{result:?}");
    assert!(!marker.exists(), "private State reached transport");
}

#[cfg(unix)]
#[test]
fn p05_all_checks_every_repository_before_any_transport() {
    if !isolated_visibility_child(
        "p05_all_checks_every_repository_before_any_transport",
        "STW_P05_ALL_CHILD",
    ) {
        return;
    }
    let (f, _) = finding_fixture(Some("--blocking"));
    local_origin(&f);
    let child = f.root.join("child");
    std::fs::create_dir(&child).unwrap();
    f.git(&child, &["init", "-b", "main"]);
    f.git(&child, &["config", "user.name", "Example"]);
    f.git(&child, &["config", "user.email", "example@example.test"]);
    std::fs::write(child.join("file"), "child\n").unwrap();
    f.git(&child, &["add", "file"]);
    f.git(&child, &["commit", "-m", "child"]);
    let child_remote = f._dir.path().join("child-remote.git");
    f.git(
        &child,
        &[
            "init",
            "--bare",
            "-b",
            "main",
            child_remote.to_str().unwrap(),
        ],
    );
    f.git(
        &child,
        &["remote", "add", "origin", child_remote.to_str().unwrap()],
    );
    f.git(&f.root, &["add", "child"]);
    f.git(&f.root, &["commit", "-m", "add child"]);
    let discovered = stw::repo::list_repos_checked(&f.root).unwrap();
    assert_eq!(discovered.len(), 2, "child must participate in --all");
    assert!(discovered.iter().any(|repo| repo.path == child));
    let old = f.git(&f.root, &["rev-parse", "refs/heads/main"]);
    let tree = f.git(&f.root, &["rev-parse", "HEAD^{tree}"]);
    let private = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let outgoing = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &old,
            "-p",
            &private,
            "-m",
            "synthetic merge",
        ],
    );
    f.git(&f.root, &["update-ref", "refs/heads/main", &outgoing, &old]);
    let (path, marker) = fake_delegating_git(&f, 0);
    let result = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&f.root)
        .env("STW_ACTOR", "author")
        .env("PATH", path)
        .args([
            "push",
            "--all",
            "--root",
            f.root.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["outcome"], "refused");
    assert_eq!(report["writes"], serde_json::json!([]));
    assert!(
        !marker.exists(),
        "a child transfer started before the root refusal"
    );
    for remote in [f._dir.path().join("remote.git"), child_remote] {
        assert!(f.git(&remote, &["for-each-ref"]).is_empty());
    }
}

#[cfg(unix)]
#[test]
fn p05_all_checks_private_state_without_review_before_any_transport() {
    if !isolated_visibility_child(
        "p05_all_checks_private_state_without_review_before_any_transport",
        "STW_P05_ALL_STATE_CHILD",
    ) {
        return;
    }
    let f = Fixture::saved();
    local_origin(&f);
    let child = f.root.join("child");
    std::fs::create_dir(&child).unwrap();
    f.git(&child, &["init", "-b", "main"]);
    f.git(&child, &["config", "user.name", "Example"]);
    f.git(&child, &["config", "user.email", "example@example.test"]);
    std::fs::write(child.join("file"), "child\n").unwrap();
    f.git(&child, &["add", "file"]);
    f.git(&child, &["commit", "-m", "child"]);
    let child_remote = f._dir.path().join("child-remote.git");
    f.git(
        &child,
        &[
            "init",
            "--bare",
            "-b",
            "main",
            child_remote.to_str().unwrap(),
        ],
    );
    f.git(
        &child,
        &["remote", "add", "origin", child_remote.to_str().unwrap()],
    );
    f.git(&f.root, &["add", "child"]);
    f.git(&f.root, &["commit", "-m", "add child"]);
    let discovered = stw::repo::list_repos_checked(&f.root).unwrap();
    assert_eq!(discovered.len(), 2, "child must participate in --all");
    assert!(discovered.iter().any(|repo| repo.path == child));
    let old = f.git(&f.root, &["rev-parse", "refs/heads/main"]);
    let tree = f.git(&f.root, &["rev-parse", "HEAD^{tree}"]);
    let private = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let outgoing = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &old,
            "-p",
            &private,
            "-m",
            "synthetic merge",
        ],
    );
    f.git(&f.root, &["update-ref", "refs/heads/main", &outgoing, &old]);
    let (path, marker) = fake_delegating_git(&f, 0);
    let result = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&f.root)
        .env("STW_ACTOR", "author")
        .env("PATH", path)
        .args([
            "push",
            "--all",
            "--root",
            f.root.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["outcome"], "refused");
    assert_eq!(report["writes"], serde_json::json!([]));
    assert!(
        !marker.exists(),
        "a child transfer started before the root refusal"
    );
    for remote in [f._dir.path().join("remote.git"), child_remote] {
        assert!(f.git(&remote, &["for-each-ref"]).is_empty());
    }
}

#[cfg(unix)]
#[test]
fn p05_runner_refuses_private_history_for_fast_forward_transport() {
    use stw::git_runner::{BranchRef, Op, RemoteName};
    let (f, marker, runner, private) = fake_push_fixture();
    let result = runner.run(
        &f.root,
        Op::PushFastForward {
            remote: RemoteName::parse("origin").unwrap(),
            branch: BranchRef::parse("refs/heads/main").unwrap(),
            new: private,
        },
    );
    assert!(
        matches!(&result, Err(stw::git_runner::GitError::PrivateReview)),
        "{result:?}"
    );
    assert!(!marker.exists(), "git push was invoked");
}

#[cfg(unix)]
#[test]
fn p05_runner_refuses_private_history_for_publish_transport() {
    use stw::git_runner::{BranchRef, Op, RemoteName};
    let (f, marker, runner, private) = fake_push_fixture();
    let result = runner.run(
        &f.root,
        Op::PublishBranch {
            remote: RemoteName::parse("origin").unwrap(),
            branch: BranchRef::parse("refs/heads/topic").unwrap(),
            new: private,
            expected: None,
        },
    );
    assert!(
        matches!(&result, Err(stw::git_runner::GitError::PrivateReview)),
        "{result:?}"
    );
    assert!(!marker.exists(), "git push was invoked");
}

#[cfg(unix)]
#[test]
fn p05_runner_refuses_private_history_for_record_transport() {
    use stw::git_runner::{DataRef, Op, RemoteName};
    let (f, marker, runner, private) = fake_push_fixture();
    let result = runner.run(
        &f.root,
        Op::DataPush {
            remote: RemoteName::parse("origin").unwrap(),
            refs: vec![(
                DataRef::parse("refs/stw/data/decisions/TEST").unwrap(),
                private,
            )],
        },
    );
    assert!(
        matches!(&result, Err(stw::git_runner::GitError::PrivateReview)),
        "{result:?}"
    );
    assert!(!marker.exists(), "git push was invoked");
}

#[cfg(unix)]
#[test]
fn p05_verified_named_private_remote_is_permitted() {
    use stw::git_runner::{BranchRef, Op, RemoteName};
    if std::env::var_os("STW_TEST_PRIVATE_REMOTE_CHILD").is_none() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(".stw-test-isolated"), "").unwrap();
        std::fs::write(home.path().join(".gitconfig"), "").unwrap();
        let result = Command::new(std::env::current_exe().unwrap())
            .args(["p05_verified_named_private_remote_is_permitted", "--exact"])
            .env("STW_TEST_PRIVATE_REMOTE_CHILD", "1")
            .env(isolate::MARK, home.path().join(".stw-test-isolated"))
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .env("GIT_CONFIG_GLOBAL", home.path().join(".gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GNUPGHOME", home.path().join("gnupg"))
            .env("SSH_AUTH_SOCK", home.path().join("no-agent"))
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        return;
    }
    let (f, marker, runner, private) = fake_push_fixture();
    local_origin(&f);
    let origin = f._dir.path().join("remote.git");
    f.git(
        &f.root,
        &["remote", "add", "backup", origin.to_str().unwrap()],
    );
    let config = PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap()).join("stw");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("workspace.json"),
        serde_json::to_vec(&serde_json::json!({"repositories":[{
            "path": f.root.canonicalize().unwrap(), "origin": origin, "visibility":"private"
        }]}))
        .unwrap(),
    )
    .unwrap();
    let result = runner.run(
        &f.root,
        Op::PublishBranch {
            remote: RemoteName::parse("backup").unwrap(),
            branch: BranchRef::parse("refs/heads/topic").unwrap(),
            new: private,
            expected: None,
        },
    );
    assert!(result.is_ok(), "{result:?}");
    assert!(
        marker.exists(),
        "verified private remote did not reach fake Git"
    );
}

#[cfg(unix)]
#[test]
fn p05_verified_private_destination_reaches_only_fake_transport() {
    let (f, _) = finding_fixture(Some("--nit"));
    local_origin(&f);
    let old = f.git(&f.root, &["rev-parse", "refs/heads/main"]);
    let tree = f.git(&f.root, &["rev-parse", "HEAD^{tree}"]);
    let private = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let outgoing = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &old,
            "-p",
            &private,
            "-m",
            "synthetic merge",
        ],
    );
    f.git(&f.root, &["update-ref", "refs/heads/main", &outgoing, &old]);
    let settings = f._dir.path().join("settings.json");
    let origin = f._dir.path().join("remote.git");
    std::fs::write(
        &settings,
        serde_json::to_vec(&serde_json::json!({"repositories":[{
            "path": f.root.canonicalize().unwrap(), "origin": origin, "visibility":"private"
        }]}))
        .unwrap(),
    )
    .unwrap();
    let (runner_dir, marker) = fake_delegating_git(&f, 0);
    let result = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&f.root)
        .env("STW_ACTOR", "author")
        .env("PATH", runner_dir)
        .args([
            "push",
            "--data",
            "--workspace-settings",
            settings.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(
        marker.exists(),
        "verified private destination did not reach the fake transport"
    );
    assert!(f
        .git(
            &f.root,
            &["--git-dir", origin.to_str().unwrap(), "for-each-ref"]
        )
        .is_empty());
}
#[cfg(unix)]
#[test]
fn p05_publish_refuses_private_unsaved_head_before_autosave() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let f = Fixture {
        root,
        author: PathBuf::new(),
        revision: String::new(),
        head: String::new(),
        claim: String::new(),
        binding: Vec::new(),
        _dir: dir,
    };
    f.git(&f.root, &["init", "-b", "main"]);
    f.git(&f.root, &["config", "user.name", "Example"]);
    f.git(&f.root, &["config", "user.email", "example@example.test"]);
    std::fs::write(f.root.join("README.md"), "before\n").unwrap();
    f.git(&f.root, &["add", "README.md"]);
    f.git(&f.root, &["commit", "-m", "initial"]);
    local_origin(&f);
    let created: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "author",
        &["change", "start", "--name", "publish probe", "--json"],
    ))
    .unwrap();
    let change = created["change"]["id"].as_str().unwrap();
    let ws = PathBuf::from(created["change"]["worktree"].as_str().unwrap());
    std::fs::write(ws.join("work.txt"), "first\n").unwrap();
    f.git(&ws, &["add", "work.txt"]);
    f.git(&ws, &["commit", "-m", "first"]);
    f.run(&ws, "author", &["change", "save", change, "--json"]);
    f.run(&f.root, "author", &["review", "start", change, "--json"]);
    let head = f.git(&ws, &["rev-parse", "HEAD"]);
    let why = f._dir.path().join("review-reason.txt");
    std::fs::write(&why, "Reviewed original head\n").unwrap();
    f.run(
        &f.root,
        "reviewer-b",
        &[
            "review",
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            why.to_str().unwrap(),
            "--json",
        ],
    );
    // Install a genuine synthetic Review event in this isolated V1 repository.
    // `stw init` itself refuses while the V1 Change is open.
    let (review_fixture, _) = finding_fixture(Some("--nit"));
    let private = stw::task_storage::Entry::ReviewEvent(review_fixture.event(2))
        .bytes()
        .unwrap();
    let object_file = f._dir.path().join("private-event.cbor");
    std::fs::write(&object_file, &private).unwrap();
    let blob = f.git(
        &f.root,
        &["hash-object", "-w", object_file.to_str().unwrap()],
    );
    let index = f._dir.path().join("private-index");
    let git_index = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git_index(&["read-tree", "--empty"]);
    git_index(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},events/00000000000000000001.cbor"),
    ]);
    let tree = git_index(&["write-tree"]);
    let private_tip = f.git(
        &f.root,
        &["commit-tree", &tree, "-m", "private review fixture"],
    );
    f.git(
        &f.root,
        &["update-ref", &review_fixture.review_ref(), &private_tip],
    );
    std::fs::write(ws.join("private.cbor"), private).unwrap();
    f.git(&ws, &["add", "private.cbor"]);
    f.git(&ws, &["commit", "-m", "unsaved private object"]);
    let refs = f.git(
        &f.root,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/stw/",
        ],
    );
    let (runner_dir, marker) = fake_delegating_git(&f, 1);
    let result = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&f.root)
        .env("STW_ACTOR", "author")
        .env("PATH", runner_dir)
        .args([
            "change",
            "publish",
            change,
            "--branch",
            "publish-probe",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    assert!(!marker.exists(), "git push was invoked");
    assert_eq!(
        f.git(
            &f.root,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/stw/"
            ]
        ),
        refs
    );
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["outcome"], "refused");
    assert_eq!(report["writes"], serde_json::json!([]));
    assert!(report["error"]["message"]
        .as_str()
        .unwrap()
        .contains("private review"));
}

#[test]
fn p05_topic_refuses_private_head_before_fetch() {
    let (f, _) = finding_fixture(Some("--nit"));
    let head = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let refs = f.git(
        &f.root,
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    );
    let plan = serde_json::json!({"blocked":false,"state":{
        "repo":f.root, "topic":"probe", "github":"example/repo", "pr":{"number":7},
        "topic_head_local":head, "target_ref":"refs/heads/main"
    },"steps":[]});
    let client = stw::github::Client::with_base(
        "fixture".into(),
        stw::auth::TokenSource::Env,
        "http://127.0.0.1:1".into(),
    );
    let stop = match stw::topic_apply::apply(
        &client,
        plan,
        Path::new("/tmp/fixture-plan.json"),
        stw::topic_apply::Mode::DryRun,
        false,
    ) {
        Err(stop) => stop,
        Ok(_) => panic!("private topic was accepted"),
    };
    assert_eq!(stop.exit, 2, "{stop:?}");
    assert!(stop.message.contains("private review"), "{stop:?}");
    assert!(stop.writes.is_empty());
    assert_eq!(
        f.git(
            &f.root,
            &["for-each-ref", "--format=%(refname) %(objectname)"]
        ),
        refs
    );
}
#[test]
fn p02_two_concurrent_comments_are_each_recorded_once() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let f = Fixture::saved();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree", "--json"],
    );
    let lock = f.root.join(format!(".git/{}.lock", f.review_ref()));
    let held = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock)
        .unwrap();
    let count = || {
        f.git(&f.root, &["count-objects"])
            .split_whitespace()
            .next()
            .unwrap()
            .parse::<usize>()
            .unwrap()
    };
    let before = count();
    let spawn = |text| {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&f.root)
            .env("STW_ACTOR", "reviewer")
            .args(["review", "comment", text, "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let mut a = spawn("Comment A");
    let mut b = spawn("Comment B");
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut ready = false;
    while Instant::now() < deadline {
        if count() >= before + 8 {
            ready = true;
            break;
        }
        if a.try_wait().unwrap().is_some() || b.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(held);
    std::fs::remove_file(&lock).unwrap();
    if !ready {
        let _ = a.kill();
        let _ = b.kill();
    }
    let first = a.wait_with_output().unwrap();
    let second = b.wait_with_output().unwrap();
    assert!(
        ready,
        "both writers did not reach the held ref: {first:?} {second:?}"
    );
    assert!(
        first.status.success() && second.status.success(),
        "{first:?} {second:?}"
    );
    assert_eq!(
        f.git(&f.root, &["rev-list", "--count", &f.review_ref()]),
        "3"
    );
    let mut texts = [f.event(2), f.event(3)]
        .into_iter()
        .map(|event| match event.payload {
            stw::task_storage::ReviewPayload::Finding { text, .. } => text,
            _ => panic!("expected a finding"),
        })
        .collect::<Vec<_>>();
    texts.sort();
    assert_eq!(texts, ["Comment A", "Comment B"]);
}

fn two_saved_review_tasks() -> (Fixture, String) {
    let f = Fixture::saved();
    let started: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "other-author",
        &["task", "create", "other task", "--start", "--json"],
    ))
    .unwrap();
    let other_checkout = PathBuf::from(started["worktree"].as_str().unwrap());
    std::fs::write(other_checkout.join("other.txt"), "other task\n").unwrap();
    f.run(&other_checkout, "other-author", &["add", "--", "other.txt"]);
    f.run(
        &other_checkout,
        "other-author",
        &["commit", "-m", "other work"],
    );
    let finished: serde_json::Value = serde_json::from_str(&f.run(
        &other_checkout,
        "other-author",
        &["task", "finish", "--save", "--json"],
    ))
    .unwrap();
    let second_revision = finished["result"].as_str().unwrap().to_owned();
    (f, second_revision)
}

#[test]
fn private_review_task_histories_are_isolated_from_corrupt_other_tasks() {
    let (f, second_revision) = two_saved_review_tasks();
    let second_revision = second_revision.as_str();
    let first_task = f.revision.split('/').next().unwrap();
    let second_task = second_revision.split('/').next().unwrap();
    assert_ne!(first_task, second_task);
    f.run(
        &f.root,
        "reviewer-a",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let first_ref = format!("refs/stw/v2/private-review/{first_task}");
    let first_tip = f.git(&f.root, &["rev-parse", "--verify", &first_ref]);
    let bad_path = f._dir.path().join("corrupt-review");
    std::fs::write(&bad_path, b"not a review commit").unwrap();
    let bad = f.git(&f.root, &["hash-object", "-w", bad_path.to_str().unwrap()]);
    f.git(&f.root, &["update-ref", &first_ref, &bad, &first_tip]);
    let first = f.stw(
        &f.root,
        "observer",
        &["review", "status", &f.revision, "--json"],
    );
    assert!(
        !first.status.success(),
        "corrupt first Task was accepted: {first:?}"
    );
    let started: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer-b",
        &[
            "review",
            "start",
            second_revision,
            "--no-worktree",
            "--json",
        ],
    ))
    .unwrap();
    let session = started["session"].as_str().unwrap();
    assert_eq!(session.len(), 21);
    let second_ref = format!("refs/stw/v2/private-review/{second_task}");
    let second_tip = f.git(&f.root, &["rev-parse", "--verify", &second_ref]);
    assert_ne!(second_tip, bad);
    assert_eq!(f.git(&f.root, &["rev-parse", "--verify", &first_ref]), bad);
    f.run(
        &f.root,
        "reviewer-b",
        &["review", "status", second_revision, "--json"],
    );
    let finding: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer-b",
        &[
            "review",
            "comment",
            "--revision",
            second_revision,
            "a finding",
            "--json",
        ],
    ))
    .unwrap();
    let id = finding["id"].as_str().unwrap();
    assert_eq!(id.len(), 21);
    let reply = f.stw(
        &f.root,
        "author",
        &["review", "comment", "--reply-to", id, "reply", "--json"],
    );
    assert!(reply.status.success(), "{reply:?}");
    assert!(
        String::from_utf8_lossy(&reply.stderr).contains(first_task),
        "{reply:?}"
    );
    let before = f.git(&f.root, &["rev-parse", "--verify", &second_ref]);
    let prefix = f.stw(
        &f.root,
        "author",
        &[
            "review",
            "comment",
            "--reply-to",
            &id[..4],
            "prefix",
            "--json",
        ],
    );
    assert!(
        !prefix.status.success(),
        "unreadable Task was ignored: {prefix:?}"
    );
    let error = String::from_utf8_lossy(&prefix.stdout);
    assert!(
        error.contains(first_task) && error.contains("full ID"),
        "{prefix:?}"
    );
    let absent = f.stw(
        &f.root,
        "author",
        &[
            "review",
            "comment",
            "--reply-to",
            "GGGGGGGGGGGGGGGGGGGGG",
            "missing",
            "--json",
        ],
    );
    assert!(!absent.status.success(), "{absent:?}");
    assert!(
        String::from_utf8_lossy(&absent.stdout).contains(first_task),
        "{absent:?}"
    );
    assert_eq!(
        f.git(&f.root, &["rev-parse", "--verify", &second_ref]),
        before
    );
    let scoped = f.stw(
        &f.root,
        "author",
        &[
            "review",
            "comment",
            "--revision",
            second_revision,
            "--reply-to",
            &id[..4],
            "scoped",
            "--json",
        ],
    );
    assert!(scoped.status.success(), "{scoped:?}");
    assert!(
        !String::from_utf8_lossy(&scoped.stderr).contains(first_task),
        "{scoped:?}"
    );
    let by_session = f.stw(
        &f.root,
        "reviewer-b",
        &[
            "review",
            "comment",
            "--session",
            session,
            "session finding",
            "--json",
        ],
    );
    assert!(by_session.status.success(), "{by_session:?}");
    assert!(
        String::from_utf8_lossy(&by_session.stderr).contains(first_task),
        "{by_session:?}"
    );
    let before = f.git(&f.root, &["rev-parse", "--verify", &second_ref]);
    let short_session = f.stw(
        &f.root,
        "reviewer-b",
        &[
            "review",
            "comment",
            "--session",
            &session[..4],
            "prefix",
            "--json",
        ],
    );
    assert!(!short_session.status.success(), "{short_session:?}");
    assert!(
        String::from_utf8_lossy(&short_session.stdout).contains(first_task),
        "{short_session:?}"
    );
    let foreign = f.stw(
        &f.root,
        "other-reviewer",
        &[
            "review",
            "comment",
            "--session",
            session,
            "foreign",
            "--json",
        ],
    );
    assert!(!foreign.status.success(), "{foreign:?}");
    assert_eq!(
        f.git(&f.root, &["rev-parse", "--verify", &second_ref]),
        before
    );
    let finished = f.stw(
        &f.root,
        "reviewer-b",
        &[
            "review",
            "finish",
            "--session",
            session,
            "--changes",
            "-m",
            "reviewed",
            "--json",
        ],
    );
    assert!(finished.status.success(), "{finished:?}");
    assert!(
        String::from_utf8_lossy(&finished.stderr).contains(first_task),
        "{finished:?}"
    );
    let vote: serde_json::Value = serde_json::from_slice(&finished.stdout).unwrap();
    let vote_id = vote["id"].as_str().unwrap();
    let withdrawn = f.stw(
        &f.root,
        "reviewer-b",
        &[
            "review",
            "withdraw",
            &vote_id[..4],
            "--task",
            second_task,
            "-m",
            "reconsider",
            "--json",
        ],
    );
    assert!(withdrawn.status.success(), "{withdrawn:?}");
    assert!(
        !String::from_utf8_lossy(&withdrawn.stderr).contains(first_task),
        "{withdrawn:?}"
    );
    let finding_withdrawn = f.stw(
        &f.root,
        "reviewer-b",
        &[
            "review",
            "resolve",
            &id[..4],
            "--withdrawn",
            "--note",
            "obsolete",
            "--task",
            second_task,
            "--json",
        ],
    );
    assert!(finding_withdrawn.status.success(), "{finding_withdrawn:?}");
    assert!(
        !String::from_utf8_lossy(&finding_withdrawn.stderr).contains(first_task),
        "{finding_withdrawn:?}"
    );
}

#[test]
fn private_review_duplicate_full_id_names_both_tasks() {
    let (f, second_revision) = two_saved_review_tasks();
    let first_task = f.revision.split('/').next().unwrap();
    let second_task = second_revision.split('/').next().unwrap();
    f.run(
        &f.root,
        "reviewer-a",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let finding: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer-a",
        &["review", "comment", "first", "--json"],
    ))
    .unwrap();
    let id = finding["id"].as_str().unwrap();
    let first_event = f.event(2);
    f.run(
        &f.root,
        "reviewer-b",
        &["review", "start", &second_revision, "--no-worktree"],
    );
    f.run(
        &f.root,
        "reviewer-b",
        &["review", "comment", "second", "--json"],
    );
    let second_ref = format!("refs/stw/v2/private-review/{second_task}");
    let old = f.git(&f.root, &["rev-parse", &second_ref]);
    let object = Command::new("git")
        .current_dir(&f.root)
        .args([
            "show",
            &format!("{second_ref}:events/00000000000000000002.cbor"),
        ])
        .output()
        .unwrap();
    assert!(object.status.success(), "{object:?}");
    let stw::task_storage::Document::Known(stw::task_storage::Entry::ReviewEvent(mut event)) =
        stw::task_storage::Document::read(&object.stdout).unwrap()
    else {
        panic!("expected review event")
    };
    event.id = first_event.id;
    let data = stw::task_storage::Entry::ReviewEvent(event)
        .bytes()
        .unwrap();
    let path = f._dir.path().join("duplicate-event.cbor");
    std::fs::write(&path, data).unwrap();
    let blob = f.git(&f.root, &["hash-object", "-w", path.to_str().unwrap()]);
    let index = f._dir.path().join("duplicate-index");
    let indexed = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    indexed(&["read-tree", &old]);
    indexed(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},events/00000000000000000002.cbor"),
    ]);
    let tree = indexed(&["write-tree"]);
    let changed = f.git(
        &f.root,
        &["commit-tree", &tree, "-p", &old, "-m", "duplicate fixture"],
    );
    f.git(&f.root, &["update-ref", &second_ref, &changed, &old]);
    let result = f.stw(
        &f.root,
        "author",
        &["review", "comment", "--reply-to", id, "reply", "--json"],
    );
    assert!(!result.status.success(), "duplicate accepted: {result:?}");
    let error = String::from_utf8_lossy(&result.stdout);
    assert!(
        error.contains(first_task) && error.contains(second_task),
        "{result:?}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &second_ref]), changed);
}

#[test]
fn private_review_legacy_ref_is_preserved_without_migration() {
    let f = Fixture::saved();
    let legacy = "refs/stw/v2/private-review";
    let old = f.git(&f.root, &["rev-parse", "main"]);
    f.git(&f.root, &["update-ref", legacy, &old]);
    let result = f.stw(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree", "--json"],
    );
    assert!(
        !result.status.success(),
        "legacy ref was accepted: {result:?}"
    );
    assert!(
        String::from_utf8_lossy(&result.stdout).contains("legacy private review"),
        "{result:?}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", legacy]), old);
    let refs = f.git(
        &f.root,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/stw/v2/private-review/",
        ],
    );
    assert!(refs.is_empty(), "{refs}");
}

// The claim is written into the State directly, which also gives it to another actor; no
// command does that.
fn reopen_review_task(f: &Fixture) {
    reopen_review_task_as(f, "author");
}

fn reopen_review_task_as(f: &Fixture, actor: &str) {
    let task = f.revision.split('/').next().unwrap();
    let current = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let claim = if actor == "author" {
        f.claim.clone()
    } else {
        let raw = f.git(&f.root, &["cat-file", "blob", &f.claim]);
        let mut claim: serde_json::Value = serde_json::from_str(&raw).unwrap();
        claim["actor"] = actor.into();
        let path = f._dir.path().join("reopened-claim.json");
        std::fs::write(&path, serde_json::to_vec(&claim).unwrap()).unwrap();
        f.git(&f.root, &["hash-object", "-w", path.to_str().unwrap()])
    };
    let index = f._dir.path().join("f04-index");
    let git_index = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git_index(&["read-tree", &current]);
    git_index(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{claim},claims/{task}.json"),
    ]);
    let tree = git_index(&["write-tree"]);
    let reopened = f.git(
        &f.root,
        &["commit-tree", &tree, "-p", &current, "-m", "fixture claim"],
    );
    f.git(
        &f.root,
        &["update-ref", "refs/stw/v2/state", &reopened, &current],
    );
    let admin = f.git(&f.author, &["rev-parse", "--absolute-git-dir"]);
    std::fs::write(PathBuf::from(admin).join("stw-task-binding"), &f.binding).unwrap();
}

fn f04_active_fix() -> (Fixture, String, String) {
    let (f, finding) = finding_fixture(Some("--blocking"));
    reopen_review_task(&f);
    std::fs::write(f.author.join("README.md"), "addressed\n").unwrap();
    f.run(&f.author, "author", &["commit", "-m", "address finding"]);
    let fix = f.git(&f.author, &["rev-parse", "HEAD"]);
    (f, finding["id"].as_str().unwrap().to_owned(), fix)
}

#[test]
fn f04_address_does_not_lock_state_or_add_a_state_parent() {
    let (f, finding, fix) = f04_active_fix();
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let previous = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let lock = f.root.join(".git/refs/stw/v2/state.lock");
    std::fs::write(&lock, "held by fixture\n").unwrap();
    let output = f.stw(
        &f.author,
        "author",
        &["review", "address", &finding, "--commit", &fix, "--json"],
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), "held by fixture\n");
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    let line = f.git(
        &f.root,
        &["rev-list", "--parents", "-n", "1", &f.review_ref()],
    );
    let parents: Vec<_> = line.split_whitespace().collect();
    assert_eq!(parents.len(), 2, "{line}");
    assert_eq!(parents[1], previous);
    assert!(
        matches!(f.event(3).payload, stw::task_storage::ReviewPayload::Address { state: Some(ref bound), .. } if bound.hex() == state)
    );
}

#[test]
fn end_to_end_finding_fix_and_independent_clear() {
    let f = Fixture::saved();
    let start: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    assert!(start["worktree"].as_str().is_some(), "{start}");
    let finding: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "comment", "--blocking", "Needs a fix", "--json"],
    ))
    .unwrap();
    let id = finding["id"].as_str().unwrap();
    f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Needs work"],
    );
    reopen_review_task(&f);
    std::fs::write(f.author.join("README.md"), "fixed\n").unwrap();
    f.run(&f.author, "author", &["commit", "-m", "fix finding"]);
    f.run(
        &f.author,
        "author",
        &["review", "address", id, "--commit", "HEAD"],
    );
    let saved: serde_json::Value =
        serde_json::from_str(&f.run(&f.author, "author", &["task", "finish", "--save", "--json"]))
            .unwrap();
    let next = saved["result"].as_str().unwrap();
    let delta: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer-next",
        &["review", "start", next, "--base", &f.revision, "--json"],
    ))
    .unwrap();
    assert_eq!(delta["revision"], next);
    let confirmation = f.stw(
        &f.root,
        "reviewer-next",
        &["review", "resolve", id, "--json"],
    );
    assert!(
        confirmation.status.success(),
        "F07a confirmation: {confirmation:?}"
    );
    assert_eq!(
        f.event(2).actor,
        stw::task_storage::Actor::Declared("reviewer".into())
    );
    assert_eq!(
        f.event(6).actor,
        stw::task_storage::Actor::Declared("reviewer-next".into())
    );
    let clear: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer-next",
        &["review", "finish", "--clear", "-m", "Fix checked", "--json"],
    ))
    .unwrap();
    assert_eq!(clear["clear"], true, "{clear}");
}

#[test]
fn f04_address_records_owned_fix_without_saving_or_closing_finding() {
    let (f, finding, fix) = f04_active_fix();
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    f.run(
        &f.author,
        "author",
        &["review", "address", &finding, "--commit", "HEAD", "--json"],
    );
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    let event = f.event(3);
    assert!(
        matches!(event.payload, stw::task_storage::ReviewPayload::Address { ref record, state: Some(ref bound), .. } if record.hex() == fix && bound.hex() == state)
    );
    let history: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "status", &f.revision, "--json"],
    ))
    .unwrap();
    assert!(history.to_string().contains(&finding));
    let clear = f.stw(
        &f.root,
        "reviewer",
        &["review", "finish", "--clear", "-m", "reviewed", "--json"],
    );
    assert_eq!(clear.status.code(), Some(2), "{clear:?}");
    let error: serde_json::Value = serde_json::from_slice(&clear.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("blocking"),
        "{error}"
    );
}

fn f04_finished_fix_without_worktree() -> (Fixture, String, String) {
    let (f, finding, fix) = f04_active_fix();
    f.run(&f.author, "author", &["task", "finish", "--save", "--json"]);
    f.git(&f.root, &["worktree", "remove", f.author.to_str().unwrap()]);
    assert!(!f.author.exists(), "finished Task has no worktree");
    (f, finding, fix)
}

#[test]
fn f05_previous_task_holder_can_address_finished_fix_without_worktree() {
    let (f, finding, fix) = f04_active_fix();
    fixture_transfer_claim(&f, "successor");
    f.run(
        &f.author,
        "successor",
        &["task", "finish", "--save", "--json"],
    );
    f.git(&f.root, &["worktree", "remove", f.author.to_str().unwrap()]);
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    f.run(
        &f.root,
        "author",
        &["review", "address", &finding, "--commit", &fix, "--json"],
    );
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    assert!(
        matches!(f.event(3).payload, stw::task_storage::ReviewPayload::Address { ref record, state: Some(ref bound), .. } if record.hex() == fix && bound.hex() == state)
    );
}

#[test]
fn f08_author_cannot_confirm_own_fix() {
    let (f, finding, fix) = f04_active_fix();
    f.run(
        &f.author,
        "author",
        &["review", "address", &finding, "--commit", &fix],
    );
    let saved: serde_json::Value =
        serde_json::from_str(&f.run(&f.author, "author", &["task", "finish", "--save", "--json"]))
            .unwrap();
    let revision = saved["result"].as_str().unwrap();
    f.run(
        &f.root,
        "author",
        &["review", "start", revision, "--no-worktree"],
    );
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let result = f.stw(
        &f.root,
        "author",
        &["review", "resolve", &finding, "--json"],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stdout).contains("independent"),
        "{result:?}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn f04_finished_saved_fix_can_be_addressed_without_a_worktree() {
    let (f, finding, fix) = f04_finished_fix_without_worktree();
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    f.run(
        &f.root,
        "author",
        &["review", "address", &finding, "--commit", &fix, "--json"],
    );
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    assert!(
        matches!(f.event(3).payload, stw::task_storage::ReviewPayload::Address { ref record, state: Some(ref bound), .. } if record.hex() == fix && bound.hex() == state)
    );
    let history: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "status", &f.revision, "--json"],
    ))
    .unwrap();
    assert!(history.to_string().contains(&finding));
}

#[test]
fn f04_finished_unsaved_fix_can_be_addressed_without_a_worktree() {
    let (f, finding, fix) = f04_active_fix();
    f.run(&f.author, "author", &["task", "finish", "--json"]);
    f.git(&f.root, &["worktree", "remove", f.author.to_str().unwrap()]);
    assert!(!f.author.exists());
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    f.run(
        &f.root,
        "author",
        &["review", "address", &finding, "--commit", &fix, "--json"],
    );
    assert!(
        matches!(f.event(3).payload, stw::task_storage::ReviewPayload::Address { ref record, state: Some(ref bound), .. } if record.hex() == fix && bound.hex() == state)
    );
}

#[test]
fn f04_finished_fix_refuses_an_unrecorded_commit() {
    let (f, finding, _) = f04_finished_fix_without_worktree();
    let foreign = f.git(&f.root, &["rev-parse", "refs/heads/main"]);
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let output = f.stw(
        &f.root,
        "author",
        &[
            "review", "address", &finding, "--commit", &foreign, "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
}

#[test]
fn f04_finished_fix_refuses_multiple_matching_tasks() {
    use std::io::Write;
    use std::process::Stdio;
    let (f, finding, fix) = f04_finished_fix_without_worktree();
    let old = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let task = f.revision.split('/').next().unwrap();
    let path = format!("tasks/{}/{task}.cbor", &task[..2]);
    let raw = Command::new("git")
        .current_dir(&f.root)
        .args(["show", &format!("{old}:{path}")])
        .output()
        .unwrap();
    assert!(raw.status.success(), "{raw:?}");
    let stw::task_storage::Document::Known(stw::task_storage::Entry::Task(mut other)) =
        stw::task_storage::Document::read(&raw.stdout).unwrap()
    else {
        panic!("expected Task")
    };
    other.id = stw::task_storage::Id([3; 13]);
    let other_name = id_key(other.id);
    assert_ne!(other_name, task);
    let data = stw::task_storage::Entry::Task(other).bytes().unwrap();
    let mut hash = Command::new("git")
        .current_dir(&f.root)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    hash.stdin.take().unwrap().write_all(&data).unwrap();
    let hash = hash.wait_with_output().unwrap();
    assert!(hash.status.success(), "{hash:?}");
    let blob = String::from_utf8(hash.stdout).unwrap().trim().to_owned();
    let index = f._dir.path().join("duplicate-task-index");
    let indexed = |args: &[&str]| {
        let result = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    indexed(&["read-tree", &old]);
    indexed(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},tasks/{}/{other_name}.cbor", &other_name[..2]),
    ]);
    let tree = indexed(&["write-tree"]);
    let state = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &old,
            "-m",
            "duplicate record fixture",
        ],
    );
    f.git(&f.root, &["update-ref", "refs/stw/v2/state", &state, &old]);
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let output = f.stw(
        &f.root,
        "author",
        &["review", "address", &finding, "--commit", &fix, "--json"],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("multiple Tasks"),
        "{output:?}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
}

#[test]
fn f04_finished_fix_cannot_be_attributed_to_another_actor() {
    let (f, finding, fix) = f04_finished_fix_without_worktree();
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let output = f.stw(
        &f.root,
        "intruder",
        &["review", "address", &finding, "--commit", &fix, "--json"],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
}

#[test]
fn f06_foreign_actor_cannot_address_an_owned_fix() {
    let (f, finding, _fix) = f04_active_fix();
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let objects = f.git(&f.root, &["count-objects", "-v"]);
    let output = f.stw(
        &f.author,
        "intruder",
        &["review", "address", &finding, "--commit", "HEAD", "--json"],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(f.git(&f.root, &["count-objects", "-v"]), objects);
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("is held by author"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
}

#[test]
fn f06b_unrecorded_git_commit_cannot_be_attributed_to_the_task() {
    let (f, finding, _fix) = f04_active_fix();
    std::fs::write(f.author.join("README.md"), "unrecorded\n").unwrap();
    f.git(&f.author, &["add", "README.md"]);
    f.git(&f.author, &["commit", "-m", "ordinary Git commit"]);
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let objects = f.git(&f.root, &["count-objects", "-v"]);
    let output = f.stw(
        &f.author,
        "author",
        &["review", "address", &finding, "--commit", "HEAD", "--json"],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(f.git(&f.root, &["count-objects", "-v"]), objects);
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("not recorded"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
}

#[test]
fn f06c_foreign_record_is_rejected_without_writing_review_or_state() {
    let (f, finding, _fix) = f04_active_fix();
    let created: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "outsider",
        &["task", "create", "other task", "--start", "--json"],
    ))
    .unwrap();
    let foreign_worktree = PathBuf::from(created["worktree"].as_str().unwrap());
    std::fs::write(foreign_worktree.join("other.txt"), "foreign Task work\n").unwrap();
    f.run(&foreign_worktree, "outsider", &["add", "--", "other.txt"]);
    f.run(
        &foreign_worktree,
        "outsider",
        &["commit", "-m", "foreign Record"],
    );
    let foreign = f.git(&foreign_worktree, &["rev-parse", "HEAD"]);
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let objects = f.git(&f.root, &["count-objects", "-v"]);
    let output = f.stw(
        &f.author,
        "author",
        &[
            "review", "address", &finding, "--commit", &foreign, "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert_eq!(f.git(&f.root, &["count-objects", "-v"]), objects);
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("active Task"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
}

#[test]
fn f06d_undone_record_cannot_be_attributed_to_the_current_task() {
    let (f, finding, fix) = f04_active_fix();
    f.run(&f.author, "author", &["undo"]);
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let objects = f.git(&f.root, &["count-objects", "-v"]);
    let output = f.stw(
        &f.author,
        "author",
        &["review", "address", &finding, "--commit", &fix, "--json"],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("active Task"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["count-objects", "-v"]), objects);
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
}

#[test]
fn f05_new_claim_owner_can_address_an_existing_task_record() {
    let (f, finding, fix) = f04_active_fix();
    let task = f.revision.split('/').next().unwrap();
    let old = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let raw = f.git(
        &f.root,
        &["show", &format!("refs/stw/v2/state:claims/{task}.json")],
    );
    let mut claim: serde_json::Value = serde_json::from_str(&raw).unwrap();
    claim["actor"] = "successor".into();
    let claim_path = f._dir.path().join("f05-claim.json");
    std::fs::write(&claim_path, serde_json::to_vec(&claim).unwrap()).unwrap();
    let blob = f.git(
        &f.root,
        &["hash-object", "-w", claim_path.to_str().unwrap()],
    );
    let index = f._dir.path().join("f05-index");
    let git_index = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git_index(&["read-tree", &old]);
    git_index(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},claims/{task}.json"),
    ]);
    let tree = git_index(&["write-tree"]);
    let state = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &old,
            "-m",
            "fixture actor transition",
        ],
    );
    f.git(&f.root, &["update-ref", "refs/stw/v2/state", &state, &old]);
    f.run(
        &f.author,
        "successor",
        &["review", "address", &finding, "--commit", &fix, "--json"],
    );
    let event = f.event(3);
    assert_eq!(
        event.actor,
        stw::task_storage::Actor::Declared("successor".into())
    );
    assert!(
        matches!(event.payload, stw::task_storage::ReviewPayload::Address { ref record, state: Some(ref bound), .. } if record.hex() == fix && bound.hex() == state)
    );
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn v07a_claim_transition_does_not_upgrade_an_earlier_vote() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "author",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    f.run(
        &f.root,
        "author",
        &["review", "finish", "--clear", "-m", "Own work"],
    );
    let vote = f.event(2);
    assert!(matches!(
        vote.payload,
        stw::task_storage::ReviewPayload::Vote {
            value: 2,
            independent: Some(false),
            ..
        }
    ));
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    reopen_review_task(&f);
    let before: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "observer",
        &["review", "status", &f.revision, "--json"],
    ))
    .unwrap();
    assert!(
        before["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["kind"] == "vote")
            .unwrap()["independent"]
            == false
    );
    let task = f.revision.split('/').next().unwrap();
    let old = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let raw = f.git(
        &f.root,
        &["show", &format!("refs/stw/v2/state:claims/{task}.json")],
    );
    let mut claim: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(claim["actor"], "author");
    claim["actor"] = "successor".into();
    let claim_path = f._dir.path().join("v07a-claim.json");
    std::fs::write(&claim_path, serde_json::to_vec(&claim).unwrap()).unwrap();
    let blob = f.git(
        &f.root,
        &["hash-object", "-w", claim_path.to_str().unwrap()],
    );
    let index = f._dir.path().join("v07a-index");
    let indexed = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    indexed(&["read-tree", &old]);
    indexed(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},claims/{task}.json"),
    ]);
    let tree = indexed(&["write-tree"]);
    let state = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &old,
            "-m",
            "fixture actor transition",
        ],
    );
    f.git(&f.root, &["update-ref", "refs/stw/v2/state", &state, &old]);
    let updated = f.git(
        &f.root,
        &["show", &format!("refs/stw/v2/state:claims/{task}.json")],
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&updated).unwrap()["actor"],
        "successor"
    );
    let history: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "observer",
        &["review", "status", &f.revision, "--json"],
    ))
    .unwrap();
    let actual = history["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "vote")
        .unwrap();
    assert_eq!(actual["actor"], "author");
    assert_eq!(actual["value"], 2);
    assert!(actual["independent"] == false, "{history}");
    assert_eq!(f.event(2), vote);
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
}

#[test]
fn f06a_record_made_before_the_finding_can_still_address_it() {
    let f = Fixture::saved();
    reopen_review_task(&f);
    std::fs::write(f.author.join("README.md"), "earlier fix\n").unwrap();
    f.run(&f.author, "author", &["commit", "-m", "fix before finding"]);
    let fix = f.git(&f.author, &["rev-parse", "HEAD"]);
    let committed_at: i64 = f
        .git(&f.author, &["show", "-s", "--format=%ct", &fix])
        .parse()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree", "--json"],
    );
    let finding: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "comment",
            "--file",
            "README.md",
            "--line",
            "1",
            "--blocking",
            "Review this",
            "--json",
        ],
    ))
    .unwrap();
    let finding_event = f.event(2);
    assert!(
        finding_event.recorded_at > committed_at,
        "finding must be later than the Record"
    );
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    f.run(
        &f.author,
        "author",
        &[
            "review",
            "address",
            finding["id"].as_str().unwrap(),
            "--commit",
            &fix,
            "--json",
        ],
    );
    let event = f.event(3);
    assert!(
        matches!(event.payload, stw::task_storage::ReviewPayload::Address { ref record, state: Some(ref bound), .. } if record.hex() == fix && bound.hex() == state)
    );
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn f06f_reply_id_is_not_a_finding_id() {
    let (f, finding, fix) = f04_active_fix();
    let reply: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "author",
        &[
            "review",
            "comment",
            "--reply-to",
            &finding,
            "Reply",
            "--json",
        ],
    ))
    .unwrap();
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let objects = f.git(&f.root, &["count-objects", "-v"]);
    let output = f.stw(
        &f.author,
        "author",
        &[
            "review",
            "address",
            reply["id"].as_str().unwrap(),
            "--commit",
            &fix,
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("no finding"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["count-objects", "-v"]), objects);
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
}
// A predecessor is installed only in this isolated repository; no follow-up CLI exists yet.
fn set_fixture_predecessor(
    f: &Fixture,
    successor: &str,
    predecessor: stw::task_storage::Id,
    repository: stw::task_storage::Id,
    abandoned: bool,
) -> String {
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let path = format!("tasks/{}/{successor}.cbor", &successor[..2]);
    let output = Command::new("git")
        .current_dir(&f.root)
        .args(["show", &format!("{state}:{path}")])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stw::task_storage::Document::Known(stw::task_storage::Entry::Task(mut task)) =
        stw::task_storage::Document::read(&output.stdout).unwrap()
    else {
        panic!("expected Task")
    };
    task.predecessor = Some(stw::task_storage::TaskRef {
        repository,
        task: predecessor,
    });
    if abandoned {
        task.lifecycle = stw::task_storage::Lifecycle::Abandoned;
    }
    let task_path = f._dir.path().join("f05a-task.cbor");
    std::fs::write(
        &task_path,
        stw::task_storage::Entry::Task(task).bytes().unwrap(),
    )
    .unwrap();
    let blob = f.git(&f.root, &["hash-object", "-w", task_path.to_str().unwrap()]);
    let index = f._dir.path().join("f05a-index");
    let git_index = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git_index(&["read-tree", &state]);
    git_index(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},{path}"),
    ]);
    let tree = git_index(&["write-tree"]);
    let new = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &state,
            "-m",
            "fixture follow-up",
        ],
    );
    f.git(&f.root, &["update-ref", "refs/stw/v2/state", &new, &state]);
    new
}

fn follow_up_fixture() -> (
    Fixture,
    String,
    stw::task_storage::ReviewEvent,
    String,
    PathBuf,
    String,
) {
    let (f, finding, _) = f04_active_fix();
    let original = f.event(2);
    let started: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "successor",
        &["task", "create", "follow-up", "--start", "--json"],
    ))
    .unwrap();
    let task = started["id"].as_str().unwrap().to_owned();
    let worktree = PathBuf::from(started["worktree"].as_str().unwrap());
    std::fs::write(worktree.join("fix.txt"), "follow-up fix\n").unwrap();
    f.run(&worktree, "successor", &["add", "--", "fix.txt"]);
    f.run(
        &worktree,
        "successor",
        &["commit", "-m", "fix in follow-up"],
    );
    let fix = f.git(&worktree, &["rev-parse", "HEAD"]);
    (f, finding, original, task, worktree, fix)
}

#[test]
fn f05a_fix_from_an_explicit_follow_up_task_is_preserved() {
    let (f, finding, original, task, worktree, fix) = follow_up_fixture();
    let state = set_fixture_predecessor(&f, &task, original.task, original.repository, false);
    f.run(
        &worktree,
        "successor",
        &["review", "address", &finding, "--commit", "HEAD", "--json"],
    );
    let event = f.event(3);
    assert_eq!(event.task, original.task);
    assert_eq!(
        event.actor,
        stw::task_storage::Actor::Declared("successor".into())
    );
    assert!(
        matches!(event.payload, stw::task_storage::ReviewPayload::Address { fix_task, ref record, state: Some(ref bound), .. } if id_key(fix_task) == task && record.hex() == fix && bound.hex() == state)
    );
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
}

fn assert_unrelated_follow_up_is_refused(f: &Fixture, finding: &str, worktree: &Path) {
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let objects = f.git(&f.root, &["count-objects", "-v"]);
    let output = f.stw(
        worktree,
        "successor",
        &["review", "address", finding, "--commit", "HEAD", "--json"],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("finding Task"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["count-objects", "-v"]), objects);
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
}

#[test]
fn f06c_unrelated_task_cannot_address_the_finding() {
    let (f, finding, _, _, worktree, _) = follow_up_fixture();
    assert_unrelated_follow_up_is_refused(&f, &finding, &worktree);
}

#[test]
fn f06c_follow_up_of_another_repository_cannot_address_the_finding() {
    let (f, finding, original, task, worktree, _) = follow_up_fixture();
    let mut other_repository = original.repository;
    other_repository.0[0] ^= 1;
    set_fixture_predecessor(&f, &task, original.task, other_repository, false);
    assert_unrelated_follow_up_is_refused(&f, &finding, &worktree);
}

#[test]
fn f06d_abandoned_follow_up_cannot_address_the_finding() {
    let (f, finding, original, task, worktree, _) = follow_up_fixture();
    let state = set_fixture_predecessor(&f, &task, original.task, original.repository, true);
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let objects = f.git(&f.root, &["count-objects", "-v"]);
    let output = f.stw(
        &worktree,
        "successor",
        &["review", "address", &finding, "--commit", "HEAD", "--json"],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        error["error"],
        format!("Task {task} is abandoned; to go on with it run stw task reopen {task}")
    );
    assert_eq!(f.git(&f.root, &["count-objects", "-v"]), objects);
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
}

fn assert_ambiguous_fix_is_refused(f: &Fixture, finding: &str, revision: &str) {
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let objects = f.git(&f.root, &["count-objects", "-v"]);
    let output = f.stw(
        &f.author,
        "author",
        &["review", "address", finding, "--commit", revision, "--json"],
    );
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("ambiguous"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["count-objects", "-v"]), objects);
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
}

#[test]
fn f06e_ambiguous_fix_name_is_not_guessed() {
    let (f, finding, fix) = f04_active_fix();
    f.git(&f.root, &["branch", "ambiguous-fix", &fix]);
    f.git(&f.root, &["tag", "ambiguous-fix", &f.head]);
    assert_ambiguous_fix_is_refused(&f, &finding, "ambiguous-fix");
    assert_ambiguous_fix_is_refused(&f, &finding, "ambiguous-fix^0");
    f.run(
        &f.author,
        "author",
        &[
            "review",
            "address",
            &finding,
            "--commit",
            "refs/heads/ambiguous-fix",
            "--json",
        ],
    );
    assert!(
        matches!(f.event(3).payload, stw::task_storage::ReviewPayload::Address { ref record, .. } if record.hex() == fix)
    );
}

#[test]
fn f06e_fix_ref_that_matches_an_object_prefix_is_not_guessed() {
    let (f, finding, fix) = f04_active_fix();
    let prefix = &fix[..8];
    f.git(&f.root, &["branch", prefix, &f.head]);
    assert_ambiguous_fix_is_refused(&f, &finding, prefix);
}

#[test]
#[cfg(unix)]
fn f06b_unreadable_commit_is_not_used_as_a_fix() {
    use std::os::unix::fs::PermissionsExt;
    let (f, finding, _) = f04_active_fix();
    let tree = f.git(&f.root, &["rev-parse", "HEAD^{tree}"]);
    let corrupt = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &f.head,
            "-m",
            "unreadable fixture",
        ],
    );
    let object = f
        .root
        .join(".git/objects")
        .join(&corrupt[..2])
        .join(&corrupt[2..]);
    assert!(object.is_file(), "fixture needs a loose object");
    std::fs::set_permissions(&object, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::write(&object, b"invalid compressed object").unwrap();
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let objects = f.git(&f.root, &["count-objects", "-v"]);
    let output = f.stw(
        &f.author,
        "author",
        &[
            "review", "address", &finding, "--commit", &corrupt, "--json",
        ],
    );
    assert!(!output.status.success(), "{output:?}");
    let error: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("readable Record"),
        "{error}"
    );
    assert_eq!(f.git(&f.root, &["count-objects", "-v"]), objects);
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
}
#[test]
fn private_review_empty_other_ref_allows_full_id_but_refuses_prefix() {
    let (f, second) = two_saved_review_tasks();
    let first_task = f.revision.split('/').next().unwrap();
    f.run(
        &f.root,
        "reviewer-a",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    f.run(
        &f.root,
        "reviewer-b",
        &["review", "start", &second, "--no-worktree"],
    );
    let finding: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer-b",
        &[
            "review",
            "comment",
            "--revision",
            &second,
            "finding",
            "--json",
        ],
    ))
    .unwrap();
    let id = finding["id"].as_str().unwrap();
    let first = f
        .root
        .join(".git/refs/stw/v2/private-review")
        .join(first_task);
    std::fs::write(&first, "").unwrap();
    let result = f.stw(
        &f.root,
        "author",
        &["review", "comment", "--reply-to", id, "reply", "--json"],
    );
    assert!(result.status.success(), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains(first_task),
        "{result:?}"
    );
    let prefix = f.stw(
        &f.root,
        "author",
        &[
            "review",
            "comment",
            "--reply-to",
            &id[..4],
            "prefix",
            "--json",
        ],
    );
    assert!(!prefix.status.success(), "{prefix:?}");
    let text = String::from_utf8_lossy(&prefix.stdout);
    assert!(
        text.contains(first_task) && text.contains("full ID"),
        "{prefix:?}"
    );
    let absent = f.stw(
        &f.root,
        "author",
        &[
            "review",
            "comment",
            "--reply-to",
            "GGGGGGGGGGGGGGGGGGGGG",
            "missing",
            "--json",
        ],
    );
    assert!(!absent.status.success(), "{absent:?}");
    assert!(
        String::from_utf8_lossy(&absent.stdout).contains(first_task),
        "{absent:?}"
    );
    let scoped = f.stw(
        &f.root,
        "author",
        &[
            "review",
            "comment",
            "--revision",
            &second,
            "--reply-to",
            &id[..4],
            "scoped",
            "--json",
        ],
    );
    assert!(scoped.status.success(), "{scoped:?}");
    std::fs::write(&first, "not-a-ref\n").unwrap();
    let corrupt = f.stw(
        &f.root,
        "author",
        &["review", "comment", "--reply-to", id, "reply", "--json"],
    );
    assert!(corrupt.status.success(), "{corrupt:?}");
    assert!(
        String::from_utf8_lossy(&corrupt.stderr).contains(first_task),
        "{corrupt:?}"
    );
    #[cfg(unix)]
    {
        use stw::git_runner::{BranchRef, GitError, Hex40, Op, RemoteName, Runner};
        let main = f.git(&f.root, &["rev-parse", "refs/heads/main"]);
        let (path, marker) = fake_delegating_git(&f, 0);
        let runner = Runner::from_env(vec![("PATH".into(), path)]);
        let result = runner.run(
            &f.root,
            Op::PushFastForward {
                remote: RemoteName::parse("origin").unwrap(),
                branch: BranchRef::parse("refs/heads/main").unwrap(),
                new: Hex40::parse(&main).unwrap(),
            },
        );
        assert!(matches!(result, Err(GitError::Repo(_))), "{result:?}");
        assert!(!marker.exists(), "unreadable private ref reached transport");
    }
}

#[test]
fn private_review_comment_selects_the_only_readable_session_with_warning() {
    let (f, second) = two_saved_review_tasks();
    let first_task = f.revision.split('/').next().unwrap();
    f.run(
        &f.root,
        "reviewer-a",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    f.run(
        &f.root,
        "reviewer-b",
        &["review", "start", &second, "--no-worktree"],
    );
    let bad_path = f._dir.path().join("corrupt-comment-review");
    std::fs::write(&bad_path, b"not a review commit").unwrap();
    let bad = f.git(&f.root, &["hash-object", "-w", bad_path.to_str().unwrap()]);
    let first_ref = format!("refs/stw/v2/private-review/{first_task}");
    f.git(&f.root, &["update-ref", &first_ref, &bad]);
    let output = f.stw(
        &f.root,
        "reviewer-b",
        &["review", "comment", "one session", "--json"],
    );
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(first_task),
        "{output:?}"
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["revision"], second);
}

#[test]
fn v07_copy_source_task_holder_is_not_independent() {
    let f = Fixture::saved();
    let started: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "successor",
        &["task", "create", "copy recipient", "--start", "--json"],
    ))
    .unwrap();
    let task = started["id"].as_str().unwrap();
    let worktree = PathBuf::from(started["worktree"].as_str().unwrap());
    std::fs::write(worktree.join("recipient.txt"), "recipient work\n").unwrap();
    f.run(&worktree, "successor", &["add", "--", "recipient.txt"]);
    f.run(&worktree, "successor", &["commit", "-m", "recipient work"]);
    f.run(&worktree, "successor", &["record", "copy", &f.head]);
    let copied = f.git(&worktree, &["rev-parse", "HEAD"]);
    assert_ne!(copied, f.head);
    let source_author = f.git(&f.root, &["show", "-s", "--format=%an <%ae>", &f.head]);
    assert_eq!(
        f.git(&f.root, &["show", "-s", "--format=%an <%ae>", &copied]),
        source_author
    );
    let edge = f.git(
        &f.root,
        &[
            "show",
            &format!("refs/stw/v2/state:origins/{task}/{copied}.json"),
        ],
    );
    let edge: serde_json::Value = serde_json::from_str(&edge).unwrap();
    assert_eq!(edge["source"], f.head);
    let saved: serde_json::Value = serde_json::from_str(&f.run(
        &worktree,
        "successor",
        &["task", "finish", "--save", "--json"],
    ))
    .unwrap();
    let revision = saved["result"].as_str().unwrap();
    for (actor, independent) in [("author", false), ("unrelated-reviewer", true)] {
        f.run(
            &f.root,
            actor,
            &["review", "start", revision, "--no-worktree"],
        );
        let vote: serde_json::Value = serde_json::from_str(&f.run(
            &f.root,
            actor,
            &["review", "finish", "--clear", "-m", "reviewed", "--json"],
        ))
        .unwrap();
        assert_eq!(vote["independent"], independent, "{vote}");
        assert_eq!(vote["clear"], independent, "{vote}");
    }
}
#[test]
fn f08b_closed_session_cannot_confirm_a_fix() {
    let (f, finding, fix) = f04_active_fix();
    f.run(
        &f.author,
        "author",
        &["review", "address", &finding, "--commit", &fix],
    );
    let saved: serde_json::Value =
        serde_json::from_str(&f.run(&f.author, "author", &["task", "finish", "--save", "--json"]))
            .unwrap();
    let revision = saved["result"].as_str().unwrap();
    f.run(
        &f.root,
        "reviewer-next",
        &["review", "start", revision, "--no-worktree"],
    );
    f.run(
        &f.root,
        "reviewer-next",
        &["review", "finish", "--changes", "-m", "needs work"],
    );
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let result = f.stw(
        &f.root,
        "reviewer-next",
        &["review", "resolve", &finding, "--json"],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stdout).contains("session"),
        "{result:?}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
}
#[test]
fn f08c_changed_fix_stays_open_and_names_the_new_address() {
    let (f, finding, fix) = f04_active_fix();
    f.run(
        &f.author,
        "author",
        &["review", "address", &finding, "--commit", &fix],
    );
    std::fs::write(f.author.join("README.md"), "amended fix\n").unwrap();
    f.git(&f.author, &["add", "--", "README.md"]);
    f.git(&f.author, &["commit", "--amend", "--no-edit"]);
    let next_fix = f.git(&f.author, &["rev-parse", "HEAD"]);
    assert_ne!(next_fix, fix);
    let saved: serde_json::Value =
        serde_json::from_str(&f.run(&f.author, "author", &["task", "finish", "--save", "--json"]))
            .unwrap();
    let revision = saved["result"].as_str().unwrap();
    f.run(
        &f.root,
        "reviewer-next",
        &["review", "start", revision, "--no-worktree"],
    );
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let result = f.stw(
        &f.root,
        "reviewer-next",
        &["review", "resolve", &finding, "--json"],
    );
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    let output = String::from_utf8_lossy(&result.stdout);
    assert!(
        output.contains("review address")
            && output.contains(&finding)
            && output.contains(&next_fix),
        "{result:?}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
}

struct UnprovenCopy {
    f: Fixture,
    source_tree: PathBuf,
    source_oid: String,
    revision: String,
    target_id: String,
}

fn unproven_copy() -> UnprovenCopy {
    let f = Fixture::saved();
    let source: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "source-holder",
        &["task", "create", "source", "--start", "--json"],
    ))
    .unwrap();
    let source_id = source["id"].as_str().unwrap();
    let source_tree = PathBuf::from(source["worktree"].as_str().unwrap());
    std::fs::write(source_tree.join("unregistered.txt"), "source work\n").unwrap();
    f.git(&source_tree, &["add", "--", "unregistered.txt"]);
    f.git(&source_tree, &["commit", "-m", "ordinary git"]);
    let source_oid = f.git(&source_tree, &["rev-parse", "HEAD"]);
    let task_path = format!(
        "refs/stw/v2/state:tasks/{}/{source_id}.cbor",
        &source_id[..2]
    );
    let raw = Command::new("git")
        .current_dir(&f.root)
        .args(["show", &task_path])
        .output()
        .unwrap();
    assert!(raw.status.success(), "{raw:?}");
    let document = stw::task_storage::Document::read(&raw.stdout).unwrap();
    let stw::task_storage::Entry::Task(task) = document.entry().unwrap() else {
        panic!("expected Task")
    };
    assert!(!task
        .records
        .as_ref()
        .is_some_and(|records| records.iter().any(|record| record.hex() == source_oid)));
    let target: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "target-holder",
        &["task", "create", "target", "--start", "--json"],
    ))
    .unwrap();
    let target_id = target["id"].as_str().unwrap().to_owned();
    let target_tree = PathBuf::from(target["worktree"].as_str().unwrap());
    std::fs::write(target_tree.join("target.txt"), "target work\n").unwrap();
    f.run(&target_tree, "target-holder", &["add", "--", "target.txt"]);
    f.run(
        &target_tree,
        "target-holder",
        &["commit", "-m", "target work"],
    );
    f.run(
        &target_tree,
        "target-holder",
        &["record", "copy", &source_oid],
    );
    let target_oid = f.git(&target_tree, &["rev-parse", "HEAD"]);
    assert_ne!(target_oid, source_oid);
    let edge = f.git(
        &f.root,
        &[
            "show",
            &format!("refs/stw/v2/state:origins/{target_id}/{target_oid}.json"),
        ],
    );
    let edge: serde_json::Value = serde_json::from_str(&edge).unwrap();
    assert_eq!(edge["source"], source_oid);
    let saved: serde_json::Value = serde_json::from_str(&f.run(
        &target_tree,
        "target-holder",
        &["task", "finish", "--save", "--json"],
    ))
    .unwrap();
    UnprovenCopy {
        f,
        source_tree,
        source_oid,
        revision: saved["result"].as_str().unwrap().to_owned(),
        target_id,
    }
}

#[test]
fn wdzz_unproven_copy_reports_source_oid() {
    let UnprovenCopy {
        f,
        source_oid,
        revision,
        ..
    } = unproven_copy();
    f.run(
        &f.root,
        "source-holder",
        &["review", "start", &revision, "--no-worktree"],
    );
    let vote: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "source-holder",
        &["review", "finish", "--clear", "-m", "reviewed", "--json"],
    ))
    .unwrap();
    assert!(vote["independent"].is_null(), "{vote}");
    assert_eq!(vote["clear"], false, "{vote}");
    assert!(vote["warnings"].to_string().contains("unknown"), "{vote}");
    assert!(vote["warnings"].to_string().contains(&source_oid), "{vote}");
}

#[test]
fn wdzz_later_source_rederives_existing_vote() {
    let UnprovenCopy {
        f,
        source_tree,
        source_oid,
        revision,
        target_id,
    } = unproven_copy();
    f.run(
        &f.root,
        "source-holder",
        &["review", "start", &revision, "--no-worktree"],
    );
    let vote: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "source-holder",
        &["review", "finish", "--clear", "-m", "reviewed", "--json"],
    ))
    .unwrap();
    assert!(vote["independent"].is_null(), "{vote}");
    assert_eq!(vote["clear"], false, "{vote}");
    let review_ref = format!("refs/stw/v2/private-review/{target_id}");
    let review_before = f.git(&f.root, &["rev-parse", &review_ref]);
    f.run(
        &source_tree,
        "source-holder",
        &["task", "finish", "--save", "--json"],
    );
    let history: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "observer",
        &["review", "status", &revision, "--json"],
    ))
    .unwrap();
    let event = history["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["kind"] == "vote" && event["actor"] == "source-holder")
        .unwrap();
    assert_eq!(event["independent"], false, "{history}");
    assert_eq!(f.git(&f.root, &["rev-parse", &review_ref]), review_before);
    assert!(vote["warnings"].to_string().contains(&source_oid), "{vote}");
    f.run(
        &f.root,
        "independent",
        &["review", "start", &revision, "--no-worktree"],
    );
    let clear: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "independent",
        &["review", "finish", "--clear", "-m", "reviewed", "--json"],
    ))
    .unwrap();
    assert_eq!(clear["independent"], true, "{clear}");
    assert_eq!(clear["clear"], true, "{clear}");
}

#[test]
fn wdzz_ordinary_rebase_does_not_make_authorship_unknown() {
    let f = Fixture::saved();
    reopen_review_task(&f);
    std::fs::write(f.root.join("stream.txt"), "stream work\n").unwrap();
    f.git(&f.root, &["add", "--", "stream.txt"]);
    f.git(&f.root, &["commit", "-m", "advance stream"]);
    f.git(&f.author, &["rebase", "main"]);
    let saved: serde_json::Value =
        serde_json::from_str(&f.run(&f.author, "author", &["task", "finish", "--save", "--json"]))
            .unwrap();
    let revision = saved["result"].as_str().unwrap();
    f.run(
        &f.root,
        "independent",
        &["review", "start", revision, "--no-worktree"],
    );
    let vote: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "independent",
        &["review", "finish", "--clear", "-m", "reviewed", "--json"],
    ))
    .unwrap();
    assert_eq!(vote["independent"], true, "{vote}");
    assert_eq!(vote["clear"], true, "{vote}");
    assert!(!vote["warnings"].to_string().contains("unknown"), "{vote}");
}

#[test]
fn wdzz_later_copy_adopter_is_not_source_evidence() {
    let f = Fixture::saved();
    let create = |actor: &str, title: &str| -> (String, PathBuf) {
        let value: serde_json::Value = serde_json::from_str(&f.run(
            &f.root,
            actor,
            &["task", "create", title, "--start", "--json"],
        ))
        .unwrap();
        (
            value["id"].as_str().unwrap().to_owned(),
            PathBuf::from(value["worktree"].as_str().unwrap()),
        )
    };
    let (_, source_tree) = create("source-holder", "unrecorded source");
    std::fs::write(source_tree.join("source.txt"), "source work\n").unwrap();
    f.git(&source_tree, &["add", "--", "source.txt"]);
    f.git(&source_tree, &["commit", "-m", "ordinary git"]);
    let source = f.git(&source_tree, &["rev-parse", "HEAD"]);
    let (_, target_tree) = create("target-holder", "copy target");
    std::fs::write(target_tree.join("target.txt"), "target work\n").unwrap();
    f.run(&target_tree, "target-holder", &["add", "--", "target.txt"]);
    f.run(
        &target_tree,
        "target-holder",
        &["commit", "-m", "target work"],
    );
    f.run(&target_tree, "target-holder", &["record", "copy", &source]);
    assert_ne!(f.git(&target_tree, &["rev-parse", "HEAD"]), source);
    let saved: serde_json::Value = serde_json::from_str(&f.run(
        &target_tree,
        "target-holder",
        &["task", "finish", "--save", "--json"],
    ))
    .unwrap();
    let revision = saved["result"].as_str().unwrap();
    let (adopter_id, adopter_tree) = create("later-adopter", "later copy");
    f.run(&adopter_tree, "later-adopter", &["record", "copy", &source]);
    let copied = f.git(&adopter_tree, &["rev-parse", "HEAD"]);
    let edge = f.git(
        &f.root,
        &[
            "show",
            &format!("refs/stw/v2/state:origins/{adopter_id}/{copied}.json"),
        ],
    );
    let edge: serde_json::Value = serde_json::from_str(&edge).unwrap();
    assert_eq!(edge["source"], source);
    f.run(
        &adopter_tree,
        "later-adopter",
        &["task", "finish", "--save", "--json"],
    );
    f.run(
        &f.root,
        "source-holder",
        &["review", "start", revision, "--no-worktree"],
    );
    let vote: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "source-holder",
        &["review", "finish", "--clear", "-m", "reviewed", "--json"],
    ))
    .unwrap();
    assert!(vote["independent"].is_null(), "{vote}");
    assert_eq!(vote["clear"], false, "{vote}");
    assert!(vote["warnings"].to_string().contains(&source), "{vote}");
}

fn wdzz_copied_source_authors(amend: bool) {
    let f = Fixture::saved();
    let started: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "successor",
        &["task", "create", "copy recipient", "--start", "--json"],
    ))
    .unwrap();
    let task = started["id"].as_str().unwrap();
    let worktree = PathBuf::from(started["worktree"].as_str().unwrap());
    std::fs::write(worktree.join("recipient.txt"), "recipient work\n").unwrap();
    f.run(&worktree, "successor", &["add", "--", "recipient.txt"]);
    f.run(&worktree, "successor", &["commit", "-m", "recipient work"]);
    f.run(&worktree, "successor", &["record", "copy", &f.head]);
    let copied = f.git(&worktree, &["rev-parse", "HEAD"]);
    assert_ne!(copied, f.head);
    let source_author = f.git(&f.root, &["show", "-s", "--format=%an <%ae>", &f.head]);
    assert_eq!(
        f.git(&f.root, &["show", "-s", "--format=%an <%ae>", &copied]),
        source_author
    );
    let edge = f.git(
        &f.root,
        &[
            "show",
            &format!("refs/stw/v2/state:origins/{task}/{copied}.json"),
        ],
    );
    let edge: serde_json::Value = serde_json::from_str(&edge).unwrap();
    assert_eq!(edge["source"], f.head);
    if amend {
        std::fs::write(worktree.join("README.md"), "amended copy\n").unwrap();
        f.git(&worktree, &["add", "--", "README.md"]);
        f.git(&worktree, &["commit", "--amend", "--no-edit"]);
        assert_ne!(f.git(&worktree, &["rev-parse", "HEAD"]), copied);
    }
    let saved: serde_json::Value = serde_json::from_str(&f.run(
        &worktree,
        "successor",
        &["task", "finish", "--save", "--json"],
    ))
    .unwrap();
    let revision = saved["result"].as_str().unwrap();
    for (actor, independent) in [("author", false), ("unrelated-reviewer", true)] {
        f.run(
            &f.root,
            actor,
            &["review", "start", revision, "--no-worktree"],
        );
        let vote: serde_json::Value = serde_json::from_str(&f.run(
            &f.root,
            actor,
            &["review", "finish", "--clear", "-m", "reviewed", "--json"],
        ))
        .unwrap();
        assert_eq!(vote["independent"], independent, "{vote}");
        assert_eq!(vote["clear"], independent, "{vote}");
    }
}

#[test]
fn wdzz_amended_copy_retains_source_holders() {
    wdzz_copied_source_authors(true);
}
#[test]
fn v07_direct_git_record_keeps_author_and_allows_independent_review_with_notice() {
    let f = Fixture::saved();
    reopen_review_task(&f);
    std::fs::write(f.author.join("README.md"), "direct Git work\n").unwrap();
    f.git(&f.author, &["add", "--", "README.md"]);
    f.git(&f.author, &["commit", "-m", "ordinary git"]);
    let head = f.git(&f.author, &["rev-parse", "HEAD"]);
    let git_author = f.git(&f.author, &["show", "-s", "--format=%an <%ae>", &head]);
    let saved: serde_json::Value =
        serde_json::from_str(&f.run(&f.author, "author", &["task", "finish", "--save", "--json"]))
            .unwrap();
    let revision = saved["result"].as_str().unwrap();
    assert_eq!(
        f.git(&f.root, &["show", "-s", "--format=%an <%ae>", &head]),
        git_author
    );
    f.run(
        &f.root,
        "independent",
        &["review", "start", revision, "--no-worktree"],
    );
    let vote: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "independent",
        &["review", "finish", "--clear", "-m", "reviewed", "--json"],
    ))
    .unwrap();
    assert_eq!(vote["independent"], true, "{vote}");
    assert_eq!(vote["clear"], true, "{vote}");
    assert!(vote["warnings"].to_string().contains("Git"), "{vote}");
}
fn confirmed_finding(reviewer: &str) -> (Fixture, String, String, serde_json::Value) {
    let (f, id, next) = addressed_finding(reviewer);
    let output = f.stw(&f.root, reviewer, &["review", "resolve", &id, "--json"]);
    assert!(output.status.success(), "confirmation: {output:?}");
    let confirmed = serde_json::from_slice(&output.stdout).unwrap();
    (f, id, next, confirmed)
}

/// A finding with a saved fix, which `reviewer` has started to look at.
fn addressed_finding(reviewer: &str) -> (Fixture, String, String) {
    let f = Fixture::saved();
    let start: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    assert!(start["worktree"].as_str().is_some(), "{start}");
    let finding: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "comment", "--blocking", "Needs a fix", "--json"],
    ))
    .unwrap();
    let id = finding["id"].as_str().unwrap().to_owned();
    f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Needs work"],
    );
    reopen_review_task(&f);
    std::fs::write(f.author.join("README.md"), "fixed\n").unwrap();
    f.run(&f.author, "author", &["commit", "-m", "fix finding"]);
    f.run(
        &f.author,
        "author",
        &["review", "address", &id, "--commit", "HEAD"],
    );
    let saved: serde_json::Value =
        serde_json::from_str(&f.run(&f.author, "author", &["task", "finish", "--save", "--json"]))
            .unwrap();
    let next = saved["result"].as_str().unwrap().to_owned();
    let delta: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        reviewer,
        &["review", "start", &next, "--base", &f.revision, "--json"],
    ))
    .unwrap();
    assert_eq!(delta["revision"], next);
    (f, id, next)
}

#[test]
fn whoever_took_the_task_over_cannot_confirm_its_fix() {
    let (f, id, next) = addressed_finding("reviewer");
    let task = next.split('/').next().unwrap();
    f.run(&f.root, "reviewer", &["task", "take", task]);
    let refused = f.stw(&f.root, "reviewer", &["review", "resolve", &id, "--json"]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stdout).contains("independent reviewer is required"),
        "{refused:?}"
    );
}

#[test]
fn f07_original_finder_confirms_the_fix() {
    let (f, _id, _next, _confirmed) = confirmed_finding("reviewer");
    let clear: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--clear", "-m", "Fix checked", "--json"],
    ))
    .unwrap();
    assert_eq!(clear["clear"], true, "{clear}");
    assert_eq!(
        f.event(2).actor,
        stw::task_storage::Actor::Declared("reviewer".into())
    );
    let confirmation = f.event(6);
    assert_eq!(
        confirmation.actor,
        stw::task_storage::Actor::Declared("reviewer".into())
    );
    assert!(matches!(
        confirmation.payload,
        stw::task_storage::ReviewPayload::Confirmation { .. }
    ));
}

#[test]
fn f10_new_finding_preserves_the_prior_confirmation() {
    let (f, id, next, confirmed) = confirmed_finding("reviewer-next");
    let followup: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer-next",
        &["review", "comment", "--blocking", "Still broken", "--json"],
    ))
    .unwrap();
    let history: serde_json::Value =
        serde_json::from_str(&f.run(&f.root, "observer", &["review", "status", &next, "--json"]))
            .unwrap();
    let events = history["events"].as_array().unwrap();
    assert!(
        events.iter().any(|e| e["kind"] == "confirmation"
            && e["id"] == confirmed["id"]
            && e["finding"] == id),
        "{history}"
    );
    assert!(
        events.iter().any(|e| e["kind"] == "finding"
            && e["id"] == followup["id"]
            && e["revision"] == next
            && e["open"] == true),
        "{history}"
    );
    let clear = f.stw(
        &f.root,
        "reviewer-next",
        &["review", "finish", "--clear", "-m", "reviewed", "--json"],
    );
    assert_eq!(clear.status.code(), Some(2), "{clear:?}");
    assert!(
        String::from_utf8_lossy(&clear.stdout).contains("blocking"),
        "{clear:?}"
    );
}

#[test]
fn f09b_confirmed_finding_cannot_be_withdrawn() {
    let (f, id, next, _confirmed) = confirmed_finding("reviewer");
    let before = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let rejected = f.stw(
        &f.root,
        "reviewer",
        &[
            "review",
            "resolve",
            &id,
            "--withdrawn",
            "--note",
            "late withdrawal",
            "--json",
        ],
    );
    assert_eq!(rejected.status.code(), Some(2), "{rejected:?}");
    assert!(
        String::from_utf8_lossy(&rejected.stdout).contains("already confirmed"),
        "{rejected:?}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), before);
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
    let mut forged = f.event(2);
    let original = forged.id;
    forged.id = stw::task_storage::Id([85; 13]);
    forged.payload = stw::task_storage::ReviewPayload::WithdrawFinding {
        finding: original,
        reason: "forged".into(),
    };
    append_synthetic_review_event(&f, forged);
    let result = f.stw(&f.root, "observer", &["review", "status", &next, "--json"]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stdout).contains("invalid finding withdrawal"),
        "{result:?}"
    );
}

fn reopened_confirmed_finding() -> (Fixture, String, String) {
    let (f, finding, _, _) = confirmed_finding("reviewer-next");
    reopen_review_task(&f);
    std::fs::write(f.author.join("README.md"), "revised fix\n").unwrap();
    f.git(&f.author, &["add", "--", "README.md"]);
    f.git(&f.author, &["commit", "--amend", "--no-edit"]);
    let revised_fix = f.git(&f.author, &["rev-parse", "HEAD"]);
    let saved: serde_json::Value =
        serde_json::from_str(&f.run(&f.author, "author", &["task", "finish", "--save", "--json"]))
            .unwrap();
    let revision = saved["result"].as_str().unwrap().to_owned();
    f.run(
        &f.root,
        "author",
        &["review", "address", &finding, "--commit", &revised_fix],
    );
    let status: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "observer",
        &["review", "status", &revision, "--json"],
    ))
    .unwrap();
    assert!(
        status["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["id"] == finding && e["open"] == true),
        "{status}"
    );
    f.run(
        &f.root,
        "reviewer-third",
        &["review", "start", &revision, "--no-worktree"],
    );
    (f, finding, revision)
}

fn assert_confirmed_withdrawal_names_both_paths(f: &Fixture, finding: &str) {
    let review = f.git(&f.root, &["rev-parse", &f.review_ref()]);
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let rejected = f.stw(
        &f.root,
        "reviewer",
        &[
            "review",
            "resolve",
            finding,
            "--withdrawn",
            "--note",
            "no longer relevant",
            "--json",
        ],
    );
    assert_eq!(rejected.status.code(), Some(2), "{rejected:?}");
    let text = String::from_utf8_lossy(&rejected.stdout);
    assert!(
        text.contains("new finding")
            && text.contains("independent reviewer")
            && text.contains("confirm"),
        "{rejected:?}"
    );
    assert_eq!(f.git(&f.root, &["rev-parse", &f.review_ref()]), review);
    assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn f09b_reopened_problem_can_be_reported_as_a_new_finding() {
    let (f, finding, revision) = reopened_confirmed_finding();
    assert_confirmed_withdrawal_names_both_paths(&f, &finding);
    let added: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer-third",
        &[
            "review",
            "comment",
            "--blocking",
            "Problem still present",
            "--json",
        ],
    ))
    .unwrap();
    assert_ne!(added["id"], finding);
    let status: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "observer",
        &["review", "status", &revision, "--json"],
    ))
    .unwrap();
    assert!(
        status["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["id"] == added["id"] && e["open"] == true),
        "{status}"
    );
    let clear = f.stw(
        &f.root,
        "reviewer-third",
        &["review", "finish", "--clear", "-m", "checked", "--json"],
    );
    assert_eq!(clear.status.code(), Some(2), "{clear:?}");
}

#[test]
fn f09b_reopened_finding_can_be_confirmed_again() {
    let (f, finding, revision) = reopened_confirmed_finding();
    assert_confirmed_withdrawal_names_both_paths(&f, &finding);
    let confirmed: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer-third",
        &["review", "resolve", &finding, "--json"],
    ))
    .unwrap();
    let status: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "observer",
        &["review", "status", &revision, "--json"],
    ))
    .unwrap();
    let events = status["events"].as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|e| e["id"] == finding && e["open"] == false),
        "{status}"
    );
    assert!(
        events.iter().any(|e| e["id"] == confirmed["id"]
            && e["kind"] == "confirmation"
            && e["actor"] == "reviewer-third"),
        "{status}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e["kind"] == "confirmation" && e["finding"] == finding)
            .count(),
        2,
        "{status}"
    );
    let vote: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer-third",
        &[
            "review",
            "finish",
            "--clear",
            "-m",
            "checked again",
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(vote["clear"], true, "{vote}");
}

/// A started Task of `actor`, with its ID and checkout.
fn started_by(f: &Fixture, actor: &str) -> (String, PathBuf) {
    let value: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        actor,
        &["task", "create", actor, "--start", "--json"],
    ))
    .unwrap();
    let tree = PathBuf::from(value["worktree"].as_str().unwrap());
    // Own work first, so that a copied Record gets a commit of its own.
    let file = format!("{actor}-base.txt");
    std::fs::write(tree.join(&file), actor).unwrap();
    f.run(&tree, actor, &["add", "--", &file]);
    f.run(&tree, actor, &["commit", "-m", "base"]);
    (value["id"].as_str().unwrap().to_owned(), tree)
}

fn saved_by(f: &Fixture, actor: &str, tree: &Path) -> String {
    let saved: serde_json::Value =
        serde_json::from_str(&f.run(tree, actor, &["task", "finish", "--save", "--json"])).unwrap();
    saved["result"].as_str().unwrap().to_owned()
}

fn clear_by(f: &Fixture, actor: &str, revision: &str) -> serde_json::Value {
    f.run(
        &f.root,
        actor,
        &["review", "start", revision, "--no-worktree"],
    );
    serde_json::from_str(&f.run(
        &f.root,
        actor,
        &["review", "finish", "--clear", "-m", "reviewed", "--json"],
    ))
    .unwrap()
}

fn assert_contributor(f: &Fixture, actor: &str, revision: &str) -> serde_json::Value {
    let vote = clear_by(f, actor, revision);
    assert_eq!(vote["independent"], false, "{actor}: {vote}");
    assert_eq!(vote["clear"], false, "{actor}: {vote}");
    vote
}

fn assert_outsider(f: &Fixture, revision: &str) -> serde_json::Value {
    let vote = clear_by(f, "outsider", revision);
    assert_eq!(vote["independent"], true, "{vote}");
    assert_eq!(vote["clear"], true, "{vote}");
    vote
}

/// A Task of `second` that takes the fixture Record over with plain Git.
fn taken_with_git(how: &str) {
    let f = Fixture::saved();
    let (_, tree) = started_by(&f, "second");
    match how {
        "pick" => {
            f.git(&tree, &["cherry-pick", &f.head]);
        }
        "pick-then-changed" => {
            f.git(&tree, &["cherry-pick", "-x", &f.head]);
            std::fs::write(tree.join("README.md"), "after, changed\n").unwrap();
            f.git(&tree, &["commit", "--amend", "--no-edit", "-a"]);
        }
        "am" => {
            let patch = f.git(&f.root, &["format-patch", "-1", "--stdout", &f.head]);
            let file = f._dir.path().join("record.patch");
            std::fs::write(&file, patch + "\n").unwrap();
            f.git(&tree, &["am", file.to_str().unwrap()]);
        }
        _ => unreachable!(),
    }
    let revision = saved_by(&f, "second", &tree);
    assert_contributor(&f, "author", &revision);
    assert_outsider(&f, &revision);
    // a later copy keeps the notice about Git Records
    let (_, third) = started_by(&f, "third");
    let head = f.git(&tree, &["rev-parse", "HEAD"]);
    f.run(&third, "third", &["record", "copy", &head]);
    let copied = saved_by(&f, "third", &third);
    let vote = assert_contributor(&f, "author", &copied);
    assert!(
        vote["warnings"].to_string().contains("Git Records"),
        "{vote}"
    );
}

#[test]
fn a_cherry_picked_record_counts_its_holders() {
    taken_with_git("pick");
}

#[test]
fn a_named_cherry_pick_counts_its_holders_after_a_change() {
    taken_with_git("pick-then-changed");
}

#[test]
fn an_applied_patch_counts_the_holders_of_the_record() {
    taken_with_git("am");
}

#[test]
fn own_git_work_stays_independent_of_other_tasks() {
    let f = Fixture::saved();
    let (_, tree) = started_by(&f, "second");
    std::fs::write(tree.join("own.txt"), "own\n").unwrap();
    f.git(&tree, &["add", "--", "own.txt"]);
    f.git(&tree, &["commit", "-m", "own work"]);
    let revision = saved_by(&f, "second", &tree);
    let vote = clear_by(&f, "author", &revision);
    assert_eq!(vote["independent"], true, "{vote}");
}

/// `second` puts the fixture Record into its checkout without a commit.
fn applied_without_commit(plain_git: bool) {
    let f = Fixture::saved();
    let (_, tree) = started_by(&f, "second");
    f.run(&tree, "second", &["record", "copy", &f.head, "--no-commit"]);
    // changed before the commit, so only the remembered source tells
    std::fs::write(tree.join("README.md"), "after, edited\n").unwrap();
    f.run(&tree, "second", &["add", "--", "README.md"]);
    if plain_git {
        f.git(&tree, &["commit", "-a", "-m", "applied"]);
    } else {
        f.run(&tree, "second", &["commit", "-m", "applied"]);
    }
    let revision = saved_by(&f, "second", &tree);
    assert_contributor(&f, "author", &revision);
    assert_outsider(&f, &revision);
}

#[test]
fn a_record_applied_without_commit_counts_its_holders() {
    applied_without_commit(false);
}

#[test]
fn a_record_applied_then_committed_with_git_counts_its_holders() {
    applied_without_commit(true);
}

#[test]
fn who_wrote_an_applied_fix_cannot_confirm_its_finding() {
    let (f, finding) = finding_fixture(Some("--blocking"));
    let (_, helper) = started_by(&f, "helper");
    std::fs::write(helper.join("fix.txt"), "fix\n").unwrap();
    f.run(&helper, "helper", &["add", "--", "fix.txt"]);
    f.run(&helper, "helper", &["commit", "-m", "the fix"]);
    let fix = f.git(&helper, &["rev-parse", "HEAD"]);
    reopen_review_task(&f);
    f.run(
        &f.author,
        "author",
        &["record", "copy", &fix, "--no-commit"],
    );
    std::fs::write(f.author.join("fix.txt"), "fix, edited\n").unwrap();
    f.run(&f.author, "author", &["add", "--", "fix.txt"]);
    f.run(&f.author, "author", &["commit", "-m", "address finding"]);
    let id = finding["id"].as_str().unwrap();
    f.run(
        &f.author,
        "author",
        &["review", "address", id, "--commit", "HEAD"],
    );
    let next = saved_by(&f, "author", &f.author);
    f.run(
        &f.root,
        "helper",
        &["review", "start", &next, "--no-worktree"],
    );
    let refused = f.stw(&f.root, "helper", &["review", "resolve", id]);
    assert!(!refused.status.success(), "{refused:?}");
    f.run(
        &f.root,
        "outsider",
        &["review", "start", &next, "--no-worktree"],
    );
    f.run(&f.root, "outsider", &["review", "resolve", id]);
}

/// The chain of copies is followed, and other copies in a source Task do not hide it.
#[test]
fn a_copy_of_a_copy_counts_both_holders() {
    let f = Fixture::saved();
    let (_, second) = started_by(&f, "second");
    f.run(&second, "second", &["record", "copy", &f.head]);
    let first_copy = f.git(&second, &["rev-parse", "HEAD"]);
    let (_, third) = started_by(&f, "third");
    f.run(&third, "third", &["record", "copy", &first_copy]);
    let revision = saved_by(&f, "third", &third);
    assert_contributor(&f, "author", &revision);
    assert_contributor(&f, "second", &revision);
    assert_outsider(&f, &revision);
}

#[test]
fn an_unrelated_copy_in_a_source_task_leaves_others_independent() {
    let f = Fixture::saved();
    let (_, second) = started_by(&f, "second");
    std::fs::write(second.join("own.txt"), "own\n").unwrap();
    f.run(&second, "second", &["add", "--", "own.txt"]);
    f.run(&second, "second", &["commit", "-m", "own"]);
    let own = f.git(&second, &["rev-parse", "HEAD"]);
    f.run(&second, "second", &["record", "copy", &f.head]);
    let (_, third) = started_by(&f, "third");
    f.run(&third, "third", &["record", "copy", &own]);
    let revision = saved_by(&f, "third", &third);
    assert_contributor(&f, "second", &revision);
    let vote = clear_by(&f, "author", &revision);
    assert_eq!(vote["independent"], true, "{vote}");
    assert_outsider(&f, &revision);
}

fn git_commit_file(f: &Fixture, tree: &Path, file: &str, text: &str, message: &str) {
    std::fs::write(tree.join(file), text).unwrap();
    f.git(tree, &["add", "--", file]);
    f.git(tree, &["commit", "-m", message]);
}

/// The writer is registered only after the Task that took the change over.
#[test]
fn a_record_registered_later_counts_its_holders_when_read() {
    let f = Fixture::saved();
    let (_, writer) = started_by(&f, "writer");
    let (_, second) = started_by(&f, "second");
    git_commit_file(&f, &writer, "shared.txt", "shared\n", "the change");
    let written = f.git(&writer, &["rev-parse", "HEAD"]);
    f.git(&second, &["cherry-pick", &written]);
    let revision = saved_by(&f, "second", &second);
    let vote = clear_by(&f, "writer", &revision);
    assert_eq!(vote["independent"], true, "{vote}");
    saved_by(&f, "writer", &writer);
    let vote = assert_contributor(&f, "writer", &revision);
    let warnings = vote["warnings"].to_string();
    assert!(
        warnings.contains("repeats Record") && warnings.contains("of Task"),
        "{vote}"
    );
    assert_outsider(&f, &revision);
}

#[test]
fn every_named_source_of_a_combined_record_counts() {
    let f = Fixture::saved();
    let (_, helper) = started_by(&f, "helper");
    git_commit_file(&f, &helper, "helped.txt", "helped\n", "helped");
    let helped = f.git(&helper, &["rev-parse", "HEAD"]);
    saved_by(&f, "helper", &helper);
    let (_, second) = started_by(&f, "second");
    let message = format!(
        "combined\n\n(cherry picked from commit {})\n    (cherry picked from commit {helped})",
        f.head
    );
    git_commit_file(&f, &second, "combined.txt", "both\n", &message);
    let revision = saved_by(&f, "second", &second);
    assert_contributor(&f, "author", &revision);
    assert_contributor(&f, "helper", &revision);
    assert_outsider(&f, &revision);
}

#[test]
fn empty_records_do_not_match_each_other() {
    let f = Fixture::saved();
    let (_, writer) = started_by(&f, "writer");
    f.git(&writer, &["commit", "--allow-empty", "-m", "empty"]);
    saved_by(&f, "writer", &writer);
    let (_, second) = started_by(&f, "second");
    f.git(&second, &["commit", "--allow-empty", "-m", "also empty"]);
    let revision = saved_by(&f, "second", &second);
    let vote = clear_by(&f, "writer", &revision);
    assert_eq!(vote["independent"], true, "{vote}");
}

#[test]
fn a_copy_of_a_commit_no_task_had_names_its_own_cause() {
    let f = Fixture::saved();
    let tree = f.git(&f.root, &["rev-parse", "HEAD^{tree}"]);
    let blob = {
        let file = f._dir.path().join("foreign.txt");
        std::fs::write(&file, "foreign\n").unwrap();
        f.git(&f.root, &["hash-object", "-w", file.to_str().unwrap()])
    };
    let index = f._dir.path().join("foreign-index");
    let indexed = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&f.root)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    indexed(&["read-tree", &tree]);
    indexed(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},foreign.txt"),
    ]);
    let tree = indexed(&["write-tree"]);
    let parent = f.git(&f.root, &["rev-parse", "HEAD"]);
    let foreign = f.git(
        &f.root,
        &["commit-tree", &tree, "-p", &parent, "-m", "foreign"],
    );
    let (_, second) = started_by(&f, "second");
    f.run(&second, "second", &["record", "copy", &foreign]);
    let revision = saved_by(&f, "second", &second);
    let vote = clear_by(&f, "outsider", &revision);
    assert_eq!(vote["independent"], serde_json::Value::Null, "{vote}");
    assert!(
        vote["warnings"]
            .to_string()
            .contains("was never a Record of another Task"),
        "{vote}"
    );
}

#[test]
fn a_clear_names_the_standing_objection_of_another_reviewer() {
    let f = Fixture::saved();
    f.run(
        &f.root,
        "critic",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    f.run(
        &f.root,
        "critic",
        &["review", "finish", "--changes", "-m", "not yet"],
    );
    let vote = clear_by(&f, "outsider", &f.revision);
    assert_eq!(vote["clear"], true, "{vote}");
    let warnings = vote["warnings"].to_string();
    assert!(warnings.contains("critic still holds vote -1"), "{vote}");
}

#[test]
fn a_refused_clear_names_the_finding_and_the_next_command() {
    let (f, finding) = finding_fixture(Some("--blocking"));
    let refused = f.stw(
        &f.root,
        "reviewer",
        &["review", "finish", "--clear", "-m", "reviewed"],
    );
    assert!(!refused.status.success(), "{refused:?}");
    let error = String::from_utf8_lossy(&refused.stderr);
    assert!(error.contains(finding["id"].as_str().unwrap()), "{error}");
    assert!(error.contains("stw review resolve ID"), "{error}");
    assert!(error.contains("stw review address ID"), "{error}");
}

#[test]
fn a_task_without_a_revision_number_is_told_which_to_name() {
    let f = Fixture::saved();
    let task = f.revision.split('/').next().unwrap();
    for verb in ["start", "status"] {
        let refused = f.stw(&f.root, "reviewer", &["review", verb, task]);
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        let error = String::from_utf8_lossy(&refused.stderr);
        assert!(error.contains(&format!("use {task}/1")), "{error}");
    }
}

#[test]
fn text_output_names_the_checkout_and_reads_the_history_line_by_line() {
    let f = Fixture::saved();
    let started = f.run(&f.root, "reviewer", &["review", "start", &f.revision]);
    let checkout = started
        .lines()
        .find_map(|line| line.strip_prefix("Review checkout: "))
        .unwrap_or_else(|| panic!("{started}"));
    assert!(Path::new(checkout).is_dir(), "{started}");
    f.run(&f.root, "reviewer", &["review", "comment", "look\nhere"]);
    let vote: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "no", "--json"],
    ))
    .unwrap();
    let id = vote["id"].as_str().unwrap();
    f.run(
        &f.root,
        "reviewer",
        &["review", "withdraw", id, "-m", "done"],
    );
    let text = f.run(&f.root, "observer", &["review", "status", &f.revision]);
    assert!(!text.contains('{'), "{text}");
    assert!(text.contains(": look here"), "{text}");
    assert!(
        text.contains(&format!(
            "vote {id} -1 [independent, withdrawn] by reviewer: no"
        )),
        "{text}"
    );
    let json: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "observer",
        &["review", "status", &f.revision, "--json"],
    ))
    .unwrap();
    let row = json["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "vote")
        .unwrap();
    assert_eq!(row["withdrawn"], true, "{json}");
}

#[test]
fn reopening_a_task_finding_says_what_to_do_instead() {
    let (f, finding) = finding_fixture(Some("--blocking"));
    let id = finding["id"].as_str().unwrap();
    let refused = f.stw(&f.root, "reviewer", &["review", "resolve", id, "--reopen"]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    let error = String::from_utf8_lossy(&refused.stderr);
    assert!(error.contains("new finding"), "{error}");
}

#[test]
fn a_review_checkout_without_a_session_is_named_on_the_next_start() {
    let f = Fixture::saved();
    let first: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    let left = first["worktree"].as_str().unwrap();
    assert!(
        !first["warnings"].to_string().contains("without a session"),
        "{first}"
    );
    // as if the command had stopped before it recorded the session
    f.git(&f.root, &["update-ref", "-d", &f.review_ref()]);
    let second: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--json"],
    ))
    .unwrap();
    let warnings = second["warnings"].to_string();
    assert!(
        warnings.contains("without a session") && warnings.contains(left),
        "{second}"
    );
}

#[test]
fn a_confirmation_does_not_close_the_finding_on_a_later_revision() {
    let (f, id, next, _) = confirmed_finding("reviewer");
    reopen_review_task(&f);
    std::fs::write(f.author.join("later.txt"), "later\n").unwrap();
    f.run(&f.author, "author", &["add", "--", "later.txt"]);
    f.run(&f.author, "author", &["commit", "-m", "later"]);
    let later = saved_by(&f, "author", &f.author);
    for (revision, open) in [(&next, false), (&later, true)] {
        let history: serde_json::Value = serde_json::from_str(&f.run(
            &f.root,
            "observer",
            &["review", "status", revision, "--json"],
        ))
        .unwrap();
        let row = history["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id.as_str())
            .unwrap();
        assert_eq!(row["open"], open, "{revision}: {history}");
    }
}

/// An unrecognized Address State cannot prove a confirmation; the stored event stays readable.
#[test]
fn an_unrecognized_address_state_keeps_the_confirmation_readable_but_ineffective() {
    let (f, finding, _) = f04_active_fix();
    f.run(
        &f.author,
        "author",
        &["review", "address", &finding, "--commit", "HEAD"],
    );
    let mut address = f.event(3);
    let next = saved_by(&f, "author", &f.author);
    f.run(
        &f.root,
        "reviewer-next",
        &["review", "start", &next, "--no-worktree"],
    );
    let mut confirmation = f.event(4);
    let stw::task_storage::ReviewPayload::Address {
        finding,
        record,
        state,
        ..
    } = &mut address.payload
    else {
        unreachable!()
    };
    let tree = f.git(
        &f.root,
        &["rev-parse", &format!("{}^{{tree}}", state.unwrap().hex())],
    );
    let parent = f.git(
        &f.root,
        &["rev-parse", &format!("{}^", state.unwrap().hex())],
    );
    let outside = f.git(
        &f.root,
        &["commit-tree", &tree, "-p", &parent, "-m", "outside"],
    );
    let bytes = gix::ObjectId::from_hex(outside.as_bytes()).unwrap();
    *state = Some(stw::task_storage::Oid::Sha1(
        bytes.as_slice().try_into().unwrap(),
    ));
    let (finding, record) = (*finding, *record);
    address.id = stw::task_storage::Id([85; 13]);
    confirmation.id = stw::task_storage::Id([86; 13]);
    confirmation.payload = stw::task_storage::ReviewPayload::Confirmation {
        finding,
        address: address.id,
        record,
        foreign_origins: Vec::new(),
        reason: None,
    };
    append_synthetic_review_event(&f, address);
    append_synthetic_review_event(&f, confirmation);
    let result = f.stw(&f.root, "observer", &["review", "status", &next, "--json"]);
    assert!(result.status.success(), "{result:?}");
    let history: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    let events = history["events"].as_array().unwrap();
    let confirmation = events
        .iter()
        .find(|row| row["kind"] == "confirmation")
        .unwrap();
    assert!(confirmation["independent"].is_null(), "{history}");
    assert!(
        confirmation["independence_reason"]
            .as_str()
            .unwrap()
            .contains("Address State is not in this State history"),
        "{history}"
    );
    assert_eq!(
        events
            .iter()
            .find(|row| row["id"] == id_key(finding))
            .unwrap()["open"],
        true,
        "{history}"
    );
    let refused = f.stw(
        &f.root,
        "reviewer-next",
        &["review", "resolve", &id_key(finding), "--json"],
    );
    assert!(!refused.status.success(), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stdout).contains("Address State"),
        "{refused:?}"
    );
    let refused = f.stw(
        &f.root,
        "reviewer-next",
        &[
            "review",
            "finish",
            "--revision",
            &next,
            "--clear",
            "-m",
            "Reviewed",
            "--json",
        ],
    );
    assert!(
        !refused.status.success(),
        "an unrecognized Address must not grant CLEAR: {refused:?}"
    );
    f.run(
        &f.root,
        "author",
        &[
            "review",
            "address",
            &id_key(finding),
            "--commit",
            &record.hex(),
        ],
    );
    f.run(
        &f.root,
        "reviewer-next",
        &["review", "resolve", &id_key(finding)],
    );
    let vote: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer-next",
        &[
            "review",
            "finish",
            "--revision",
            &next,
            "--clear",
            "-m",
            "Verified the evidenced Address",
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(vote["clear"], true, "{vote}");
}

#[test]
fn a_recorded_copy_does_not_make_its_taker_a_contributor_of_the_source() {
    for no_commit in [false, true] {
        let f = Fixture::saved();
        let (_, second) = started_by(&f, "second");
        if no_commit {
            f.run(
                &second,
                "second",
                &["record", "copy", &f.head, "--no-commit"],
            );
            f.run(&second, "second", &["commit", "-m", "applied"]);
        } else {
            f.run(&second, "second", &["record", "copy", &f.head]);
        }
        saved_by(&f, "second", &second);
        let vote = clear_by(&f, "second", &f.revision);
        assert_eq!(vote["independent"], true, "{no_commit}: {vote}");
    }
}

/// A fix that is already below the base of the finding Task is no Record of it;
/// who made it still cannot confirm it.
#[test]
fn the_holder_of_a_landed_fix_task_cannot_confirm_it() {
    let (f, finding, original, task, worktree, fix) = follow_up_fixture();
    set_fixture_predecessor(&f, &task, original.task, original.repository, false);
    f.run(
        &worktree,
        "successor",
        &["review", "address", &finding, "--commit", "HEAD"],
    );
    saved_by(&f, "successor", &worktree);
    f.git(&f.root, &["reset", "--hard", &fix]);
    f.git(&f.author, &["rebase", "main"]);
    let next = saved_by(&f, "author", &f.author);
    f.run(
        &f.root,
        "successor",
        &["review", "start", &next, "--no-worktree"],
    );
    let refused = f.stw(&f.root, "successor", &["review", "resolve", &finding]);
    assert!(!refused.status.success(), "{refused:?}");
    f.run(
        &f.root,
        "outsider",
        &["review", "start", &next, "--no-worktree"],
    );
    f.run(&f.root, "outsider", &["review", "resolve", &finding]);
}

/// `helper` writes, `second` applies that without a commit and changes it, `third` takes
/// the Record of `second`: whoever wrote at the start still counts.
fn taken_after_an_altered_apply(with_git: bool) {
    let f = Fixture::saved();
    let (_, second) = started_by(&f, "second");
    f.run(
        &second,
        "second",
        &["record", "copy", &f.head, "--no-commit"],
    );
    std::fs::write(second.join("README.md"), "after, edited\n").unwrap();
    f.run(&second, "second", &["add", "--", "README.md"]);
    f.run(&second, "second", &["commit", "-m", "applied"]);
    let applied = f.git(&second, &["rev-parse", "HEAD"]);
    let (_, third) = started_by(&f, "third");
    if with_git {
        f.git(&third, &["cherry-pick", &applied]);
    } else {
        f.run(&third, "third", &["record", "copy", &applied]);
    }
    let revision = saved_by(&f, "third", &third);
    assert_contributor(&f, "author", &revision);
    assert_outsider(&f, &revision);
}

#[test]
fn an_altered_apply_still_counts_behind_a_copy() {
    taken_after_an_altered_apply(false);
}

#[test]
fn an_altered_apply_still_counts_behind_a_cherry_pick() {
    taken_after_an_altered_apply(true);
}

#[test]
fn applying_a_repeat_later_does_not_take_a_writer_out() {
    let f = Fixture::saved();
    let (_, second) = started_by(&f, "second");
    f.git(&second, &["cherry-pick", &f.head]);
    let repeat = f.git(&second, &["rev-parse", "HEAD"]);
    let revision = saved_by(&f, "second", &second);
    reopen_review_task(&f);
    std::fs::write(f.author.join("README.md"), "before\n").unwrap();
    f.run(&f.author, "author", &["commit", "-m", "remove"]);
    // refreshes the stat data that a commit through stw leaves empty in the index
    f.git(&f.author, &["status", "--porcelain"]);
    f.run(
        &f.author,
        "author",
        &["record", "copy", &repeat, "--no-commit"],
    );
    f.run(&f.author, "author", &["commit", "-m", "again"]);
    saved_by(&f, "author", &f.author);
    assert_contributor(&f, "author", &revision);
}

#[test]
fn putting_an_own_earlier_record_back_keeps_independence_known() {
    for no_commit in [false, true] {
        let f = Fixture::saved();
        let (_, second) = started_by(&f, "second");
        std::fs::write(second.join("own.txt"), "own\n").unwrap();
        f.run(&second, "second", &["add", "--", "own.txt"]);
        f.run(&second, "second", &["commit", "-m", "own"]);
        let own = f.git(&second, &["rev-parse", "HEAD"]);
        f.git(&second, &["rm", "-q", "own.txt"]);
        f.run(&second, "second", &["commit", "-m", "removed"]);
        if no_commit {
            f.run(&second, "second", &["record", "copy", &own, "--no-commit"]);
            f.run(&second, "second", &["commit", "-m", "back"]);
        } else {
            f.run(&second, "second", &["record", "copy", &own]);
        }
        let revision = saved_by(&f, "second", &second);
        assert_contributor(&f, "second", &revision);
        assert_outsider(&f, &revision);
    }
}

#[test]
fn a_reopened_task_takes_no_vote_along_and_keeps_its_findings() {
    let f = Fixture::saved();
    let task = f.revision.split('/').next().unwrap().to_owned();
    let earlier = clear_by(&f, "early", &f.revision);
    assert_eq!(earlier["clear"], true, "{earlier}");
    f.run(
        &f.root,
        "running",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let finding: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "running",
        &["review", "comment", "still wrong", "--blocking", "--json"],
    ))
    .unwrap();
    f.run(&f.root, "author", &["task", "reopen", &task]);
    std::fs::write(f.author.join("README.md"), "reworked\n").unwrap();
    f.run(&f.author, "author", &["commit", "-m", "rework"]);
    let second = saved_by(&f, "author", &f.author);
    assert!(second.ends_with("/2"), "{second}");

    // the running review is told that its Revision is no longer the newest
    let late: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "running",
        &["review", "finish", "--vote", "+1", "-m", "first", "--json"],
    ))
    .unwrap();
    assert_eq!(late["revision"], f.revision, "{late}");
    // everything is saved, so nothing is called unsaved
    assert!(
        !late["warnings"].to_string().contains("may be unsaved"),
        "{late}"
    );
    assert!(
        late["warnings"]
            .to_string()
            .contains("Task has a newer saved Revision"),
        "{late}"
    );
    let shown: serde_json::Value =
        serde_json::from_str(&f.run(&f.root, "early", &["review", "status", &second, "--json"]))
            .unwrap();
    let events = shown["events"].as_array().unwrap();
    assert!(
        events
            .iter()
            .filter(|event| event["kind"] == "vote")
            .all(|event| event["revision"] != second.as_str()),
        "{shown}"
    );
    assert!(
        events.iter().any(|event| event["kind"] == "finding"
            && event["id"] == finding["id"]
            && event["open"] == true),
        "{shown}"
    );
    // the open finding still blocks the new Revision
    f.run(
        &f.root,
        "late",
        &["review", "start", &second, "--no-worktree"],
    );
    let blocked = f.stw(&f.root, "late", &["review", "finish", "--clear", "-m", "x"]);
    assert!(!blocked.status.success(), "{blocked:?}");
    // work beyond the newest Revision is named for the older ones too
    std::fs::write(f.author.join("README.md"), "more\n").unwrap();
    f.run(&f.root, "author", &["task", "reopen", &task]);
    f.run(&f.author, "author", &["commit", "-m", "more"]);
    f.run(
        &f.root,
        "after",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let vote = f.run(
        &f.root,
        "after",
        &["review", "finish", "--vote", "+1", "-m", "old", "--json"],
    );
    assert!(vote.contains("may be unsaved"), "{vote}");
}

/// Nine lines on the Stream, so that two changes can be neighbours.
fn with_shared_lines(f: &Fixture) -> Vec<String> {
    let lines: Vec<String> = (0..9).map(|line| format!("line {line}\n")).collect();
    std::fs::write(f.root.join("shared.txt"), lines.concat()).unwrap();
    f.git(&f.root, &["add", "shared.txt"]);
    f.git(&f.root, &["commit", "-qm", "shared"]);
    lines
}

fn change_line(tree: &Path, lines: &[String], line: usize, text: &str) {
    let mut lines = lines.to_vec();
    lines[line] = format!("{text}\n");
    std::fs::write(tree.join("shared.txt"), lines.concat()).unwrap();
}

#[test]
fn a_change_taken_from_a_copy_with_another_context_keeps_its_first_author() {
    let f = Fixture::saved();
    let lines = with_shared_lines(&f);
    let (_, ada) = started_by(&f, "ada");
    change_line(&ada, &lines, 4, "ada");
    f.run(&ada, "ada", &["commit", "-m", "ada"]);
    let written = f.git(&ada, &["rev-parse", "HEAD"]);
    saved_by(&f, "ada", &ada);
    let (_, cleo) = started_by(&f, "cleo");
    change_line(&cleo, &lines, 2, "cleo");
    f.run(&cleo, "cleo", &["commit", "-m", "cleo"]);
    // refreshes the stat data that a commit through stw leaves empty in the index
    f.git(&cleo, &["status", "--porcelain"]);
    f.run(&cleo, "cleo", &["record", "copy", &written]);
    let copied = f.git(&cleo, &["rev-parse", "HEAD"]);
    saved_by(&f, "cleo", &cleo);
    let (_, ben) = started_by(&f, "ben");
    change_line(&ben, &lines, 2, "cleo");
    f.git(&ben, &["commit", "-qam", "ben"]);
    f.git(&ben, &["cherry-pick", &copied]);
    let revision = saved_by(&f, "ben", &ben);
    assert_contributor(&f, "ada", &revision);
    assert_outsider(&f, &revision);
}

#[test]
fn what_a_source_task_applies_later_is_no_part_of_the_copy() {
    let f = Fixture::saved();
    let (_, dora) = started_by(&f, "dora");
    std::fs::write(dora.join("dora.txt"), "dora\n").unwrap();
    f.run(&dora, "dora", &["add", "--", "dora.txt"]);
    f.run(&dora, "dora", &["commit", "-m", "dora"]);
    let applied = f.git(&dora, &["rev-parse", "HEAD"]);
    saved_by(&f, "dora", &dora);
    let (_, ada) = started_by(&f, "ada");
    std::fs::write(ada.join("ada.txt"), "ada\n").unwrap();
    f.run(&ada, "ada", &["add", "--", "ada.txt"]);
    f.run(&ada, "ada", &["commit", "-m", "ada"]);
    let written = f.git(&ada, &["rev-parse", "HEAD"]);
    let (_, ben) = started_by(&f, "ben");
    f.git(&ben, &["status", "--porcelain"]);
    f.run(&ben, "ben", &["record", "copy", &written]);
    f.git(&ada, &["status", "--porcelain"]);
    f.run(&ada, "ada", &["record", "copy", &applied, "--no-commit"]);
    f.run(&ada, "ada", &["commit", "-m", "apply"]);
    saved_by(&f, "ada", &ada);
    let revision = saved_by(&f, "ben", &ben);
    let vote = clear_by(&f, "dora", &revision);
    assert_eq!(vote["independent"], true, "{vote}");
}

#[test]
fn a_foreign_commit_taken_from_a_taker_stays_unknown() {
    let f = Fixture::saved();
    f.git(&f.root, &["checkout", "-q", "--detach"]);
    std::fs::write(f.root.join("foreign.txt"), "foreign\n").unwrap();
    f.git(&f.root, &["add", "foreign.txt"]);
    f.git(&f.root, &["commit", "-qm", "foreign"]);
    let foreign = f.git(&f.root, &["rev-parse", "HEAD"]);
    f.git(&f.root, &["checkout", "-q", "main"]);
    let (_, ada) = started_by(&f, "ada");
    f.run(&ada, "ada", &["record", "copy", &foreign]);
    let copied = f.git(&ada, &["rev-parse", "HEAD"]);
    saved_by(&f, "ada", &ada);
    let (_, ben) = started_by(&f, "ben");
    f.git(&ben, &["cherry-pick", &copied]);
    let revision = saved_by(&f, "ben", &ben);
    let vote = clear_by(&f, "outsider", &revision);
    assert_eq!(vote["independent"], serde_json::Value::Null, "{vote}");
    assert!(
        vote["warnings"]
            .to_string()
            .contains("was never a Record of another Task"),
        "{vote}"
    );
}

#[test]
fn what_a_taker_applied_is_no_part_of_the_original() {
    let f = Fixture::saved();
    let (_, dora) = started_by(&f, "dora");
    std::fs::write(dora.join("dora.txt"), "dora\n").unwrap();
    f.run(&dora, "dora", &["add", "--", "dora.txt"]);
    f.run(&dora, "dora", &["commit", "-m", "dora"]);
    let applied = f.git(&dora, &["rev-parse", "HEAD"]);
    saved_by(&f, "dora", &dora);
    let (_, ada) = started_by(&f, "ada");
    std::fs::write(ada.join("ada.txt"), "ada\n").unwrap();
    f.run(&ada, "ada", &["add", "--", "ada.txt"]);
    f.run(&ada, "ada", &["commit", "-m", "ada"]);
    let written = f.git(&ada, &["rev-parse", "HEAD"]);
    let revision = saved_by(&f, "ada", &ada);
    let (_, ben) = started_by(&f, "ben");
    f.git(&ben, &["status", "--porcelain"]);
    f.run(&ben, "ben", &["record", "copy", &applied, "--no-commit"]);
    f.run(&ben, "ben", &["commit", "-m", "apply"]);
    f.git(&ben, &["status", "--porcelain"]);
    f.run(&ben, "ben", &["record", "copy", &written]);
    saved_by(&f, "ben", &ben);
    let vote = clear_by(&f, "dora", &revision);
    assert_eq!(vote["independent"], true, "{vote}");
}

/// What `changed_after_a_copy` does in cleo's Task.
/// Returns the Record to take when it is not the one cleo ends with.
fn change_the_copy(f: &Fixture, cleo: &Path, change: &str) -> Option<String> {
    let edit = |text: &str| {
        std::fs::write(cleo.join("ada.txt"), format!("{text}\n")).unwrap();
        f.run(cleo, "cleo", &["add", "--", "ada.txt"]);
    };
    let rebase = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(cleo)
            .env("GIT_SEQUENCE_EDITOR", "true")
            .env("GIT_EDITOR", "true")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
    };
    match change {
        "amend" => {
            for round in ["once", "twice"] {
                edit(round);
                f.run(cleo, "cleo", &["amend"]);
            }
        }
        "git" => {
            for round in ["once", "twice"] {
                edit(round);
                f.git(cleo, &["commit", "--amend", "--no-edit", "-qa"]);
            }
        }
        "fixup" | "squash" => {
            edit("more");
            f.git(
                cleo,
                &["commit", "-qa", &format!("--{change}=HEAD"), "--no-edit"],
            );
            rebase(&["rebase", "-q", "-i", "--autosquash", "HEAD~2"]);
        }
        "melt" => {
            f.git(cleo, &["reset", "-q", "--soft", "HEAD~2"]);
            f.git(cleo, &["commit", "-qam", "both"]);
        }
        "undone" => {
            edit("more");
            f.run(cleo, "cleo", &["amend"]);
            let amended = f.git(cleo, &["rev-parse", "HEAD"]);
            f.run(cleo, "cleo", &["undo"]);
            f.git(cleo, &["reset", "-q", "--hard"]);
            return Some(amended);
        }
        _ => unreachable!(),
    }
    None
}

/// ada writes, cleo copies it into the own Task and changes it there, and ben takes cleo's
/// new Record. ada stays a contributor of ben's Task.
fn changed_after_a_copy(change: &str, take: &str) {
    let f = Fixture::saved();
    let (_, ada) = started_by(&f, "ada");
    std::fs::write(ada.join("ada.txt"), "ada\n").unwrap();
    f.run(&ada, "ada", &["add", "--", "ada.txt"]);
    f.run(&ada, "ada", &["commit", "-m", "ada"]);
    let written = f.git(&ada, &["rev-parse", "HEAD"]);
    saved_by(&f, "ada", &ada);
    let (_, cleo) = started_by(&f, "cleo");
    f.git(&cleo, &["status", "--porcelain"]);
    f.run(&cleo, "cleo", &["record", "copy", &written]);
    let undone = change_the_copy(&f, &cleo, change);
    let changed = undone.unwrap_or_else(|| f.git(&cleo, &["rev-parse", "HEAD"]));
    saved_by(&f, "cleo", &cleo);
    let (_, ben) = started_by(&f, "ben");
    f.git(&ben, &["status", "--porcelain"]);
    match take {
        "copy" => {
            f.run(&ben, "ben", &["record", "copy", &changed]);
        }
        "apply" => {
            f.run(&ben, "ben", &["record", "copy", &changed, "--no-commit"]);
            f.run(&ben, "ben", &["commit", "-m", "applied"]);
        }
        "pick" => {
            f.git(&ben, &["cherry-pick", &changed]);
        }
        "pick -x" => {
            f.git(&ben, &["cherry-pick", "-x", &changed]);
        }
        _ => unreachable!(),
    }
    let revision = saved_by(&f, "ben", &ben);
    assert_contributor(&f, "ada", &revision);
    assert_contributor(&f, "cleo", &revision);
    assert_outsider(&f, &revision);
}

#[test]
fn an_amended_copy_keeps_its_first_author() {
    for take in ["copy", "apply", "pick", "pick -x"] {
        changed_after_a_copy("amend", take);
    }
}

#[test]
fn a_copy_amended_with_git_keeps_its_first_author() {
    for take in ["copy", "pick"] {
        changed_after_a_copy("git", take);
    }
}

#[test]
fn a_copy_rewritten_by_a_rebase_keeps_its_first_author() {
    for (change, take) in [
        ("fixup", "copy"),
        ("fixup", "pick"),
        ("squash", "pick"),
        ("melt", "copy"),
    ] {
        changed_after_a_copy(change, take);
    }
}

#[test]
fn an_amended_copy_that_was_undone_keeps_its_first_author() {
    for take in ["copy", "pick"] {
        changed_after_a_copy("undone", take);
    }
}

#[test]
fn a_new_message_for_a_copy_adds_nobody_to_the_original() {
    let f = Fixture::saved();
    let (_, ada) = started_by(&f, "ada");
    std::fs::write(ada.join("ada.txt"), "ada\n").unwrap();
    f.run(&ada, "ada", &["add", "--", "ada.txt"]);
    f.run(&ada, "ada", &["commit", "-m", "ada"]);
    let written = f.git(&ada, &["rev-parse", "HEAD"]);
    let revision = saved_by(&f, "ada", &ada);
    let (_, cleo) = started_by(&f, "cleo");
    f.git(&cleo, &["status", "--porcelain"]);
    f.run(&cleo, "cleo", &["record", "copy", &written]);
    f.run(&cleo, "cleo", &["reword", "-m", "another message"]);
    saved_by(&f, "cleo", &cleo);
    let vote = clear_by(&f, "cleo", &revision);
    assert_eq!(vote["independent"], true, "{vote}");
}

/// A rebase of a whole Task replaces every Record at once. Whoever takes one of them gets
/// who had a part in that one, not in the others.
#[test]
fn a_rebased_task_passes_on_only_what_the_taken_record_holds() {
    let f = Fixture::saved();
    let (_, dora) = started_by(&f, "dora");
    std::fs::write(dora.join("dora.txt"), "dora\n").unwrap();
    f.run(&dora, "dora", &["add", "--", "dora.txt"]);
    f.run(&dora, "dora", &["commit", "-m", "dora"]);
    let foreign = f.git(&dora, &["rev-parse", "HEAD"]);
    saved_by(&f, "dora", &dora);
    let (_, ada) = started_by(&f, "ada");
    std::fs::write(ada.join("ada.txt"), "ada\n").unwrap();
    f.run(&ada, "ada", &["add", "--", "ada.txt"]);
    f.run(&ada, "ada", &["commit", "-m", "ada"]);
    f.git(&ada, &["status", "--porcelain"]);
    f.run(&ada, "ada", &["record", "copy", &foreign]);
    // both Records of ada get a new object ID with the same change
    let rebased = Command::new("git")
        .current_dir(&ada)
        .args(["rebase", "-q", "--force-rebase", "HEAD~2", "--exec", "true"])
        .env("GIT_COMMITTER_DATE", "2030-01-01T00:00:00Z")
        .output()
        .unwrap();
    assert!(rebased.status.success(), "{rebased:?}");
    let first = f.git(&ada, &["rev-parse", "HEAD~1"]);
    saved_by(&f, "ada", &ada);
    let (_, ben) = started_by(&f, "ben");
    f.git(&ben, &["status", "--porcelain"]);
    f.run(&ben, "ben", &["record", "copy", &first]);
    let revision = saved_by(&f, "ben", &ben);
    assert_contributor(&f, "ada", &revision);
    let vote = clear_by(&f, "dora", &revision);
    assert_eq!(vote["independent"], true, "{vote}");
}

#[test]
fn a_copy_of_a_copy_adds_nobody_to_the_original() {
    let f = Fixture::saved();
    let (_, ada) = started_by(&f, "ada");
    std::fs::write(ada.join("ada.txt"), "ada\n").unwrap();
    f.run(&ada, "ada", &["add", "--", "ada.txt"]);
    f.run(&ada, "ada", &["commit", "-m", "ada"]);
    let written = f.git(&ada, &["rev-parse", "HEAD"]);
    let revision = saved_by(&f, "ada", &ada);
    let (_, ben) = started_by(&f, "ben");
    f.git(&ben, &["status", "--porcelain"]);
    f.run(&ben, "ben", &["record", "copy", &written]);
    let passed = f.git(&ben, &["rev-parse", "HEAD"]);
    saved_by(&f, "ben", &ben);
    let (_, cleo) = started_by(&f, "cleo");
    f.git(&cleo, &["status", "--porcelain"]);
    f.run(&cleo, "cleo", &["record", "copy", &passed]);
    saved_by(&f, "cleo", &cleo);
    let vote = clear_by(&f, "ben", &revision);
    assert_eq!(vote["independent"], true, "{vote}");
}

#[test]
fn what_a_taker_applied_besides_the_change_is_no_part_of_the_original() {
    let f = Fixture::saved();
    let mut sources = Vec::new();
    let mut revision = String::new();
    for actor in ["dora", "ada"] {
        let (_, tree) = started_by(&f, actor);
        let file = format!("{actor}.txt");
        std::fs::write(tree.join(&file), actor).unwrap();
        f.run(&tree, actor, &["add", "--", &file]);
        f.run(&tree, actor, &["commit", "-m", actor]);
        sources.push(f.git(&tree, &["rev-parse", "HEAD"]));
        revision = saved_by(&f, actor, &tree);
    }
    let (_, ben) = started_by(&f, "ben");
    for source in &sources {
        f.git(&ben, &["status", "--porcelain"]);
        f.run(&ben, "ben", &["record", "copy", source, "--no-commit"]);
        f.run(&ben, "ben", &["commit", "-m", "applied"]);
    }
    saved_by(&f, "ben", &ben);
    let vote = clear_by(&f, "dora", &revision);
    assert_eq!(vote["independent"], true, "{vote}");
}

/// cleo puts an own neighbouring change before the copy, which gives the copy another
/// change ID. ben, who made the same neighbouring change, takes the rewritten Record.
#[test]
fn a_copy_rebased_into_another_context_keeps_its_first_author() {
    let f = Fixture::saved();
    let lines = with_shared_lines(&f);
    let (_, ada) = started_by(&f, "ada");
    change_line(&ada, &lines, 4, "ada");
    f.run(&ada, "ada", &["commit", "-m", "ada"]);
    let written = f.git(&ada, &["rev-parse", "HEAD"]);
    saved_by(&f, "ada", &ada);
    let (_, cleo) = started_by(&f, "cleo");
    f.git(&cleo, &["status", "--porcelain"]);
    f.run(&cleo, "cleo", &["record", "copy", &written]);
    let mut both = lines.clone();
    both[4] = "ada\n".into();
    change_line(&cleo, &both, 2, "cleo");
    f.run(&cleo, "cleo", &["commit", "-m", "cleo"]);
    let reordered = Command::new("git")
        .current_dir(&cleo)
        .env("GIT_SEQUENCE_EDITOR", "sed -i '1{h;d};2{G}'")
        .args(["rebase", "-q", "-i", "HEAD~2"])
        .output()
        .unwrap();
    assert!(reordered.status.success(), "{reordered:?}");
    let changed = f.git(&cleo, &["rev-parse", "HEAD"]);
    saved_by(&f, "cleo", &cleo);
    let (_, ben) = started_by(&f, "ben");
    change_line(&ben, &lines, 2, "cleo");
    f.git(&ben, &["commit", "-qam", "ben"]);
    f.git(&ben, &["cherry-pick", &changed]);
    let revision = saved_by(&f, "ben", &ben);
    assert_contributor(&f, "ada", &revision);
    assert_outsider(&f, &revision);
}

/// A finished Task of `ada`, not yet saved.
fn finished_by_ada(f: &Fixture) -> String {
    let (id, tree) = started_by(f, "ada");
    f.run(&tree, "ada", &["task", "finish"]);
    id
}

fn save(f: &Fixture, actor: &str, id: &str) -> String {
    let saved: serde_json::Value =
        serde_json::from_str(&f.run(&f.root, actor, &["task", "save", id, "--json"])).unwrap();
    saved["revision"].as_str().unwrap().to_owned()
}

#[test]
fn whoever_passed_a_finished_task_on_is_no_outsider() {
    let f = Fixture::saved();
    let id = finished_by_ada(&f);
    f.run(&f.root, "ben", &["task", "take", &id]);
    f.run(&f.root, "cleo", &["task", "take", &id]);
    let revision = save(&f, "cleo", &id);
    for holder in ["ada", "ben", "cleo"] {
        assert_contributor(&f, holder, &revision);
    }
    assert_outsider(&f, &revision);
}

#[test]
fn a_taker_who_never_opened_the_task_is_no_outsider() {
    let f = Fixture::saved();
    let id = finished_by_ada(&f);
    f.run(&f.root, "ben", &["task", "take", &id]);
    let revision = save(&f, "ada", &id);
    assert_contributor(&f, "ben", &revision);
    assert_outsider(&f, &revision);
}

#[test]
fn a_take_after_the_save_counts_for_votes_from_then_on() {
    let f = Fixture::saved();
    let id = f.revision.split('/').next().unwrap().to_owned();
    let before = clear_by(&f, "early", &f.revision);
    assert_eq!(before["clear"], true, "{before}");
    f.run(&f.root, "early", &["task", "take", &id]);
    f.run(&f.root, "late", &["task", "take", &id]);
    assert_contributor(&f, "late", &f.revision);
    assert_contributor(&f, "early", &f.revision);
    assert_outsider(&f, &f.revision);
    let shown: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "outsider",
        &["review", "status", &f.revision, "--json"],
    ))
    .unwrap();
    let told: Vec<_> = shown["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["kind"] == "vote" && event["actor"] != "outsider")
        .map(|event| (event["actor"].clone(), event["independent"].clone()))
        .collect();
    assert_eq!(
        told,
        [
            ("early".into(), true.into()),
            ("late".into(), false.into()),
            ("early".into(), false.into()),
        ],
        "{shown}"
    );
}

/// cleo writes a change, reverts it and copies the same change from ada. A rebase of the whole
/// Task, with or without a fixup into the copy, leaves no telling which of the two the copy was.
#[test]
fn equal_changes_in_one_task_cannot_be_told_apart() {
    for melt in [false, true] {
        let f = Fixture::saved();
        let lines = with_shared_lines(&f);
        let (_, ada) = started_by(&f, "ada");
        change_line(&ada, &lines, 4, "ada");
        f.run(&ada, "ada", &["commit", "-m", "ada"]);
        let written = f.git(&ada, &["rev-parse", "HEAD"]);
        saved_by(&f, "ada", &ada);
        let (_, cleo) = started_by(&f, "cleo");
        change_line(&cleo, &lines, 2, "cleo");
        f.run(&cleo, "cleo", &["commit", "-m", "context"]);
        let mut both = lines.clone();
        both[2] = "cleo\n".into();
        change_line(&cleo, &both, 4, "ada");
        f.run(&cleo, "cleo", &["commit", "-m", "own"]);
        change_line(&cleo, &both, 4, "line 4");
        f.run(&cleo, "cleo", &["commit", "-m", "back"]);
        f.git(&cleo, &["status", "--porcelain"]);
        f.run(&cleo, "cleo", &["record", "copy", &written]);
        if melt {
            std::fs::write(cleo.join("extra.txt"), "extra\n").unwrap();
            f.run(&cleo, "cleo", &["add", "--", "extra.txt"]);
            f.run(&cleo, "cleo", &["commit", "-m", "extra"]);
        }
        let count = if melt { "HEAD~4" } else { "HEAD~3" };
        let edit = if melt {
            "sed -i '4s/^pick/fixup/'"
        } else {
            "true"
        };
        let rebased = Command::new("git")
            .current_dir(&cleo)
            .env("GIT_SEQUENCE_EDITOR", edit)
            .env("GIT_COMMITTER_DATE", "2030-01-01T00:00:00Z")
            .args(["rebase", "-q", "--force-rebase", "-i", count])
            .output()
            .unwrap();
        assert!(rebased.status.success(), "{rebased:?}");
        let copy = f.git(&cleo, &["rev-parse", "HEAD"]);
        saved_by(&f, "cleo", &cleo);
        let (_, ben) = started_by(&f, "ben");
        change_line(&ben, &lines, 2, "cleo");
        f.run(&ben, "ben", &["commit", "-m", "context"]);
        f.git(&ben, &["status", "--porcelain"]);
        f.run(&ben, "ben", &["record", "copy", &copy]);
        let revision = saved_by(&f, "ben", &ben);
        assert_contributor(&f, "ada", &revision);
        assert_outsider(&f, &revision);
    }
}

/// One autosquash changes cleo's own Record and her copy. Whoever takes her own one does not
/// get the author of the copied one.
#[test]
fn two_fixups_at_once_do_not_share_their_origins() {
    let f = Fixture::saved();
    let (_, ada) = started_by(&f, "ada");
    std::fs::write(ada.join("ada.txt"), "ada\n").unwrap();
    f.run(&ada, "ada", &["add", "--", "ada.txt"]);
    f.run(&ada, "ada", &["commit", "-m", "ada"]);
    let written = f.git(&ada, &["rev-parse", "HEAD"]);
    saved_by(&f, "ada", &ada);
    let (_, cleo) = started_by(&f, "cleo");
    std::fs::write(cleo.join("own.txt"), "own\n").unwrap();
    f.run(&cleo, "cleo", &["add", "--", "own.txt"]);
    f.run(&cleo, "cleo", &["commit", "-m", "own"]);
    f.git(&cleo, &["status", "--porcelain"]);
    f.run(&cleo, "cleo", &["record", "copy", &written]);
    let own = f.git(&cleo, &["rev-parse", "HEAD~1"]);
    let copy = f.git(&cleo, &["rev-parse", "HEAD"]);
    for (file, target) in [("own.txt", &own), ("ada.txt", &copy)] {
        std::fs::write(cleo.join(file), "more\n").unwrap();
        f.git(&cleo, &["commit", "-qa", &format!("--fixup={target}")]);
    }
    let rebased = Command::new("git")
        .current_dir(&cleo)
        .env("GIT_SEQUENCE_EDITOR", "true")
        .args(["rebase", "-q", "-i", "--autosquash", "HEAD~4"])
        .output()
        .unwrap();
    assert!(rebased.status.success(), "{rebased:?}");
    let first = f.git(&cleo, &["rev-parse", "HEAD~1"]);
    saved_by(&f, "cleo", &cleo);
    let (_, ben) = started_by(&f, "ben");
    f.git(&ben, &["status", "--porcelain"]);
    f.run(&ben, "ben", &["record", "copy", &first]);
    let revision = saved_by(&f, "ben", &ben);
    assert_contributor(&f, "cleo", &revision);
    let vote = clear_by(&f, "ada", &revision);
    assert_eq!(vote["independent"], true, "{vote}");
}

#[test]
fn an_objection_of_one_who_had_taken_the_task_over_does_not_stand() {
    let f = Fixture::saved();
    let id = f.revision.split('/').next().unwrap().to_owned();
    let object = |actor: &str| {
        f.run(
            &f.root,
            actor,
            &["review", "start", &f.revision, "--no-worktree"],
        );
        f.run(
            &f.root,
            actor,
            &["review", "finish", "--vote=-2", "-m", "no"],
        );
    };
    object("early");
    f.run(&f.root, "late", &["task", "take", &id]);
    object("late");
    let warnings = assert_outsider(&f, &f.revision)["warnings"].to_string();
    assert!(warnings.contains("early still holds vote -2"), "{warnings}");
    assert!(!warnings.contains("late still holds"), "{warnings}");
}

/// A rebase amends the copy of ada and leaves the change of the other Records, among them a
/// copy of dora, as it was.
#[test]
fn an_unchanged_record_is_no_part_of_a_changed_one() {
    let f = Fixture::saved();
    let write = |actor: &str| {
        let (_, tree) = started_by(&f, actor);
        let file = format!("{actor}.txt");
        std::fs::write(tree.join(&file), "text\n").unwrap();
        f.run(&tree, actor, &["add", "--", &file]);
        f.run(&tree, actor, &["commit", "-m", actor]);
        let written = f.git(&tree, &["rev-parse", "HEAD"]);
        saved_by(&f, actor, &tree);
        written
    };
    let (ada, dora) = (write("ada"), write("dora"));
    let (_, cleo) = started_by(&f, "cleo");
    f.git(&cleo, &["status", "--porcelain"]);
    f.run(&cleo, "cleo", &["record", "copy", &ada]);
    f.git(&cleo, &["status", "--porcelain"]);
    f.run(&cleo, "cleo", &["record", "copy", &dora]);
    let rebased = Command::new("git")
        .current_dir(&cleo)
        .env("GIT_COMMITTER_DATE", "2030-01-01T00:00:00Z")
        // the changed Record then shares no file with any earlier one
        .env(
            "GIT_SEQUENCE_EDITOR",
            "sed -i '1a exec git mv ada.txt moved.txt \\&\\& git commit -q --amend --no-edit'",
        )
        .args(["rebase", "-q", "--force-rebase", "-i", "HEAD~2"])
        .output()
        .unwrap();
    assert!(rebased.status.success(), "{rebased:?}");
    let changed = f.git(&cleo, &["rev-parse", "HEAD~1"]);
    saved_by(&f, "cleo", &cleo);
    let (_, ben) = started_by(&f, "ben");
    f.git(&ben, &["status", "--porcelain"]);
    f.run(&ben, "ben", &["record", "copy", &changed]);
    let revision = saved_by(&f, "ben", &ben);
    assert_contributor(&f, "ada", &revision);
    let vote = clear_by(&f, "dora", &revision);
    assert_eq!(vote["independent"], true, "{vote}");
}

#[test]
fn a_lock_left_by_a_landing_names_the_landing_first() {
    let f = Fixture::saved();
    let id = f.revision.split('/').next().unwrap();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &f.revision, "--no-worktree"],
    );
    let lock = f.root.join(format!(".git/{}.lock", f.review_ref()));
    std::fs::write(&lock, format!("landing of Task {id} by stw\n")).unwrap();
    let refused = f.stw(
        &f.root,
        "reviewer",
        &["review", "finish", "--clear", "-m", "x", "--json"],
    );
    assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    let error: serde_json::Value = serde_json::from_slice(&refused.stdout).unwrap();
    let error = error["error"].as_str().unwrap();
    let land = error.find(&format!("stw task land {id}")).expect(error);
    let remove = error.find("remove").expect(error);
    assert!(land < remove, "{error}");
}

fn foreign_origin_fixture() -> (Fixture, String, String) {
    let f = Fixture::saved();
    f.git(&f.root, &["checkout", "-q", "--detach"]);
    std::fs::write(f.root.join("foreign.txt"), "foreign\n").unwrap();
    f.git(&f.root, &["add", "foreign.txt"]);
    f.git(&f.root, &["commit", "-qm", "foreign"]);
    let source = f.git(&f.root, &["rev-parse", "HEAD"]);
    f.git(&f.root, &["checkout", "-q", "main"]);
    let (_, tree) = started_by(&f, "integrator");
    f.run(&tree, "integrator", &["record", "copy", &source]);
    let revision = saved_by(&f, "integrator", &tree);
    (f, source, revision)
}

fn foreign_origin_vote(
    f: &Fixture,
    actor: &str,
    revision: &str,
    source: &str,
    vote: &str,
) -> std::process::Output {
    f.run(
        &f.root,
        actor,
        &["review", "start", revision, "--no-worktree"],
    );
    f.stw(
        &f.root,
        actor,
        &[
            "review",
            "finish",
            "--vote",
            vote,
            "--confirm-foreign-origin",
            source,
            "-m",
            "Checked the upstream source and its authorship",
            "--json",
        ],
    )
}

#[test]
fn foreign_origin_confirmation_is_explicit_stored_and_shown() {
    let (f, source, revision) = foreign_origin_fixture();
    let out = foreign_origin_vote(&f, "reviewer", &revision, &source, "2");
    assert!(out.status.success(), "{out:?}");
    let vote: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(vote["independent"], true, "{vote}");
    assert_eq!(vote["clear"], true, "{vote}");
    let history: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reader",
        &["review", "status", &revision, "--json"],
    ))
    .unwrap();
    let event = history["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "vote")
        .unwrap();
    assert_eq!(event["independent"], true, "{event}");
    assert_eq!(event["foreign_origins"][0]["source"], source);
    assert_eq!(
        event["foreign_origins"][0]["reason"],
        "Checked the upstream source and its authorship"
    );
    let text = f.run(&f.root, "reader", &["review", "status", &revision]);
    assert!(
        text.contains(&source) && text.contains("foreign origin"),
        "{text}"
    );
    // Another reviewer's later vote does not inherit this declaration.
    let later = clear_by(&f, "another", &revision);
    assert_eq!(later["independent"], serde_json::Value::Null, "{later}");
    let status: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reader",
        &["review", "status", &revision, "--json"],
    ))
    .unwrap();
    let later = status["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "vote" && row["actor"] == "another")
        .unwrap();
    assert!(later["independent"].is_null(), "{status}");
    assert_eq!(later["foreign_origins"], serde_json::json!([]));
    let text = f.run(&f.root, "reader", &["review", "status", &revision]);
    assert!(
        text.lines()
            .any(|line| line.contains("by another") && line.contains("independence unknown")),
        "{text}"
    );
}

#[test]
fn foreign_origin_confirmation_cannot_be_made_by_a_contributor() {
    let (f, source, revision) = foreign_origin_fixture();
    let before = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let out = foreign_origin_vote(&f, "integrator", &revision, &source, "2");
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("independent"),
        "{out:?}"
    );
    assert_eq!(before, f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]));
    let history = f.run(
        &f.root,
        "reader",
        &["review", "status", &revision, "--json"],
    );
    assert!(!history.contains("\"kind\":\"vote\""), "{history}");
}

#[test]
fn foreign_origin_confirmation_refuses_a_source_not_used_by_the_revision() {
    let (f, _, revision) = foreign_origin_fixture();
    let out = foreign_origin_vote(&f, "reviewer", &revision, &f.head, "2");
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("foreign"),
        "{out:?}"
    );
}

#[test]
fn foreign_origin_confirmation_requires_a_positive_vote() {
    for value in ["-2", "-1", "0"] {
        let (f, source, revision) = foreign_origin_fixture();
        let out = foreign_origin_vote(&f, "reviewer", &revision, &source, value);
        assert!(!out.status.success(), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("positive vote"),
            "{out:?}"
        );
    }
}

#[test]
fn foreign_origin_confirmation_does_not_replace_missing_state_evidence() {
    let (f, source, revision) = foreign_origin_fixture();
    let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
    let tree = f.git(&f.root, &["rev-parse", "refs/stw/v2/state^{tree}"]);
    let detached = f.git(&f.root, &["commit-tree", &tree, "-m", "missing history"]);
    f.git(
        &f.root,
        &["update-ref", "refs/stw/v2/state", &detached, &state],
    );
    let out = foreign_origin_vote(&f, "reviewer", &revision, &source, "2");
    assert!(!out.status.success(), "{out:?}");
}

#[test]
fn foreign_origin_confirmation_requires_every_source_and_rejects_duplicates() {
    let (f, first, _) = foreign_origin_fixture();
    f.git(&f.root, &["checkout", "-q", "--detach"]);
    std::fs::write(f.root.join("another.txt"), "another source\n").unwrap();
    f.git(&f.root, &["add", "another.txt"]);
    f.git(&f.root, &["commit", "-qm", "another foreign source"]);
    let second = f.git(&f.root, &["rev-parse", "HEAD"]);
    f.git(&f.root, &["checkout", "-q", "main"]);
    let (_, tree) = started_by(&f, "next-integrator");
    f.run(&tree, "next-integrator", &["record", "copy", &first]);
    f.run(&tree, "next-integrator", &["record", "copy", &second]);
    let revision = saved_by(&f, "next-integrator", &tree);
    let partial = foreign_origin_vote(&f, "reviewer", &revision, &first, "2");
    assert!(!partial.status.success(), "{partial:?}");
    assert!(
        String::from_utf8_lossy(&partial.stdout).contains(&second),
        "{partial:?}"
    );
    let duplicate = f.stw(
        &f.root,
        "reviewer",
        &[
            "review",
            "finish",
            "--clear",
            "--confirm-foreign-origin",
            &first,
            "--confirm-foreign-origin",
            &first,
            "--confirm-foreign-origin",
            &second,
            "-m",
            "checked",
            "--json",
        ],
    );
    assert!(!duplicate.status.success(), "{duplicate:?}");
    assert!(
        String::from_utf8_lossy(&duplicate.stdout).contains("only once"),
        "{duplicate:?}"
    );
    let complete: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "finish",
            "--clear",
            "--confirm-foreign-origin",
            &first,
            "--confirm-foreign-origin",
            &second,
            "-m",
            "checked both upstream sources",
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(complete["clear"], true, "{complete}");
}

#[test]
fn foreign_origin_confirmation_keeps_contributors_of_a_matching_record() {
    let f = Fixture::saved();
    let tree = f.git(&f.root, &["rev-parse", &format!("{}^{{tree}}", f.head)]);
    let parent = f.git(&f.root, &["rev-parse", &format!("{}^", f.head)]);
    let source = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &parent,
            "-m",
            "upstream message",
        ],
    );
    let (_, integrator) = started_by(&f, "integrator");
    f.run(&integrator, "integrator", &["record", "copy", &source]);
    let revision = saved_by(&f, "integrator", &integrator);
    let out = foreign_origin_vote(&f, "author", &revision, &source, "2");
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("independent"),
        "{out:?}"
    );
    let independent = foreign_origin_vote(&f, "outsider", &revision, &source, "2");
    assert!(independent.status.success(), "{independent:?}");
}

#[test]
fn foreign_origin_confirmation_terminates_for_equal_foreign_sources() {
    let (f, first, revision) = foreign_origin_fixture();
    let tree = f.git(&f.root, &["rev-parse", &format!("{first}^{{tree}}")]);
    let parent = f.git(&f.root, &["rev-parse", &format!("{first}^")]);
    let second = f.git(
        &f.root,
        &[
            "commit-tree",
            &tree,
            "-p",
            &parent,
            "-m",
            "another foreign message",
        ],
    );
    let (_, relay) = started_by(&f, "relay");
    f.run(&relay, "relay", &["record", "copy", &second]);
    saved_by(&f, "relay", &relay);
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &revision, "--no-worktree"],
    );
    let out = f.stw(
        &f.root,
        "reviewer",
        &[
            "review",
            "finish",
            "--clear",
            "--confirm-foreign-origin",
            &first,
            "--confirm-foreign-origin",
            &second,
            "-m",
            "checked both foreign sources",
            "--json",
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let vote: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(vote["clear"], true, "{vote}");
}

fn foreign_origin_addressed_fix() -> (Fixture, String, String, String, PathBuf) {
    let (f, source, first) = foreign_origin_fixture();
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &first, "--no-worktree"],
    );
    let finding: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "comment",
            "--blocking",
            "Correct the imported content",
            "--json",
        ],
    ))
    .unwrap();
    let finding = finding["id"].as_str().unwrap().to_owned();
    f.run(
        &f.root,
        "reviewer",
        &["review", "finish", "--changes", "-m", "Fix required"],
    );
    let id = first.split('/').next().unwrap();
    f.run(&f.root, "integrator", &["task", "reopen", id]);
    let shown: serde_json::Value =
        serde_json::from_str(&f.run(&f.root, "integrator", &["task", "show", id, "--json"]))
            .unwrap();
    let tree = PathBuf::from(shown["task"]["worktree"].as_str().unwrap());
    std::fs::write(tree.join("foreign.txt"), "corrected foreign content\n").unwrap();
    f.run(
        &tree,
        "integrator",
        &["commit", "-m", "Correct imported content"],
    );
    f.run(
        &tree,
        "integrator",
        &["review", "address", &finding, "--commit", "HEAD"],
    );
    let next = saved_by(&f, "integrator", &tree);
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &next, "--no-worktree"],
    );
    (f, source, next, finding, tree)
}

#[test]
fn a_foreign_origin_fix_can_be_explicitly_resolved_before_finishing() {
    let (f, source, next, finding, tree) = foreign_origin_addressed_fix();
    let before = f.git(
        &f.root,
        &[
            "rev-parse",
            &format!(
                "refs/stw/v2/private-review/{}",
                next.split('/').next().unwrap()
            ),
        ],
    );
    let refused = f.stw(
        &f.root,
        "reviewer",
        &["review", "resolve", &finding, "--json"],
    );
    assert!(!refused.status.success(), "{refused:?}");
    assert!(
        String::from_utf8_lossy(&refused.stdout).contains("confirm-foreign-origin"),
        "{refused:?}"
    );
    assert_eq!(
        f.git(
            &f.root,
            &[
                "rev-parse",
                &format!(
                    "refs/stw/v2/private-review/{}",
                    next.split('/').next().unwrap()
                )
            ]
        ),
        before
    );
    let resolved = f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "resolve",
            &finding,
            "--confirm-foreign-origin",
            &source,
            "--note",
            "Checked upstream authors and the addressed fix",
            "--json",
        ],
    );
    assert!(resolved.contains("confirmed"), "{resolved}");
    let history: serde_json::Value =
        serde_json::from_str(&f.run(&f.root, "reader", &["review", "status", &next, "--json"]))
            .unwrap();
    let event = history["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "confirmation")
        .unwrap();
    assert_eq!(event["actor"], "reviewer");
    assert_eq!(event["revision"], next);
    assert_eq!(event["foreign_origins"][0]["source"], source);
    assert_eq!(
        event["foreign_origins"][0]["reason"],
        "Checked upstream authors and the addressed fix"
    );
    let text = f.run(&f.root, "reader", &["review", "status", &next]);
    assert!(
        text.contains(&source) && text.contains("Checked upstream authors and the addressed fix"),
        "{text}"
    );
    let vote = f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "finish",
            "--clear",
            "--confirm-foreign-origin",
            &source,
            "-m",
            "Source and changes checked",
            "--json",
        ],
    );
    let vote: serde_json::Value = serde_json::from_str(&vote).unwrap();
    assert_eq!(vote["independent"], true, "{vote}");
    assert_eq!(vote["clear"], true, "{vote}");
    f.run(
        &f.root,
        "integrator",
        &["task", "reopen", next.split('/').next().unwrap()],
    );
    std::fs::write(tree.join("foreign.txt"), "a later revision\n").unwrap();
    f.run(&tree, "integrator", &["commit", "-m", "Later revision"]);
    let later = saved_by(&f, "integrator", &tree);
    f.run(
        &f.root,
        "reviewer",
        &["review", "start", &later, "--no-worktree"],
    );
    let refused = f.stw(
        &f.root,
        "reviewer",
        &[
            "review",
            "finish",
            "--clear",
            "--confirm-foreign-origin",
            &source,
            "-m",
            "Checked later source",
            "--json",
        ],
    );
    assert!(
        !refused.status.success(),
        "a confirmation belongs to one Revision: {refused:?}"
    );
    assert!(
        String::from_utf8_lossy(&refused.stdout).contains("blocking"),
        "{refused:?}"
    );
}

#[test]
fn foreign_origin_resolve_requires_its_own_complete_reasoned_declaration() {
    let (f, source, next, finding, tree) = foreign_origin_addressed_fix();
    let task = next.split('/').next().unwrap();
    let review_ref = format!("refs/stw/v2/private-review/{task}");
    let before = f.git(&f.root, &["rev-parse", &review_ref]);
    let wrong = f.git(&tree, &["rev-parse", "HEAD"]);
    for tail in [
        vec!["--confirm-foreign-origin", source.as_str()],
        vec![
            "--confirm-foreign-origin",
            wrong.as_str(),
            "--note",
            "Checked",
        ],
        vec![
            "--confirm-foreign-origin",
            source.as_str(),
            "--confirm-foreign-origin",
            source.as_str(),
            "--note",
            "Checked",
        ],
    ] {
        let mut args = vec!["review", "resolve", finding.as_str(), "--json"];
        args.extend(tail);
        let refused = f.stw(&f.root, "reviewer", &args);
        assert!(!refused.status.success(), "{args:?}: {refused:?}");
        assert_eq!(f.git(&f.root, &["rev-parse", &review_ref]), before);
    }
    let vote = f.stw(
        &f.root,
        "reviewer",
        &[
            "review",
            "finish",
            "--clear",
            "--confirm-foreign-origin",
            &source,
            "-m",
            "Source checked",
            "--json",
        ],
    );
    assert!(
        !vote.status.success(),
        "a vote must not confirm the finding: {vote:?}"
    );
    assert!(
        String::from_utf8_lossy(&vote.stdout).contains("blocking"),
        "{vote:?}"
    );
    f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "resolve",
            &finding,
            "--confirm-foreign-origin",
            &source,
            "--note",
            "Checked",
        ],
    );
    let vote: serde_json::Value = serde_json::from_str(&f.run(
        &f.root,
        "reviewer",
        &[
            "review",
            "finish",
            "--clear",
            "-m",
            "Changes checked",
            "--json",
        ],
    ))
    .unwrap();
    assert!(
        vote["independent"].is_null(),
        "resolve provenance must not transfer to a vote: {vote}"
    );
    assert_eq!(vote["clear"], false, "{vote}");
}

#[test]
fn foreign_origin_resolve_still_excludes_contributors_and_takers() {
    for actor in ["integrator", "taker"] {
        let (f, source, next, finding, _) = foreign_origin_addressed_fix();
        if actor == "taker" {
            f.run(
                &f.root,
                actor,
                &["task", "take", next.split('/').next().unwrap()],
            );
        }
        f.run(&f.root, actor, &["review", "start", &next, "--no-worktree"]);
        let refused = f.stw(
            &f.root,
            actor,
            &[
                "review",
                "resolve",
                &finding,
                "--confirm-foreign-origin",
                &source,
                "--note",
                "Checked",
                "--json",
            ],
        );
        assert!(!refused.status.success(), "{actor}: {refused:?}");
        assert!(
            String::from_utf8_lossy(&refused.stdout).contains("independent"),
            "{refused:?}"
        );
    }
}

struct ConfirmedFinding {
    fixture: Fixture,
    revision: String,
    finding: String,
    roots: Vec<String>,
    owner: &'static str,
    patch: String,
}

fn confirmed_finding_for_a_later_source(foreign: bool) -> ConfirmedFinding {
    let (f, revision, finding, roots, owner, patch) = if foreign {
        let (f, source, revision, finding, _) = foreign_origin_addressed_fix();
        (
            f,
            revision,
            finding,
            vec![source.clone()],
            "integrator",
            source,
        )
    } else {
        let f = Fixture::saved();
        f.run(
            &f.root,
            "reviewer",
            &["review", "start", &f.revision, "--no-worktree"],
        );
        let finding: serde_json::Value = serde_json::from_str(&f.run(
            &f.root,
            "reviewer",
            &[
                "review",
                "comment",
                "--blocking",
                "Correct the content",
                "--json",
            ],
        ))
        .unwrap();
        let finding = finding["id"].as_str().unwrap().to_owned();
        f.run(
            &f.root,
            "reviewer",
            &["review", "finish", "--changes", "-m", "Fix required"],
        );
        f.run(
            &f.root,
            "author",
            &["task", "reopen", f.revision.split('/').next().unwrap()],
        );
        std::fs::write(f.author.join("README.md"), "addressed\n").unwrap();
        f.run(&f.author, "author", &["commit", "-m", "Address finding"]);
        f.run(
            &f.author,
            "author",
            &["review", "address", &finding, "--commit", "HEAD"],
        );
        let revision = saved_by(&f, "author", &f.author);
        f.run(
            &f.root,
            "reviewer",
            &["review", "start", &revision, "--no-worktree"],
        );
        let patch = f.head.clone();
        (f, revision, finding, Vec::new(), "author", patch)
    };
    resolve_with_sources(&f, &finding, &revision, &roots);
    let vote = finish_with_sources(&f, &revision, &roots);
    assert_eq!(vote["independent"], true, "{vote}");
    assert_eq!(vote["clear"], true, "{vote}");
    ConfirmedFinding {
        fixture: f,
        revision,
        finding,
        roots,
        owner,
        patch,
    }
}

fn resolve_with_sources(f: &Fixture, finding: &str, revision: &str, sources: &[String]) {
    let mut args = vec!["review", "resolve", finding, "--task", revision];
    for source in sources {
        args.extend(["--confirm-foreign-origin", source.as_str()]);
    }
    if !sources.is_empty() {
        args.extend(["--note", "Checked the sources and the addressed fix"]);
    }
    f.run(&f.root, "reviewer", &args);
}

fn finish_with_sources(f: &Fixture, revision: &str, sources: &[String]) -> serde_json::Value {
    let mut args = vec![
        "review",
        "finish",
        "--revision",
        revision,
        "--clear",
        "-m",
        "Checked sources and changes",
        "--json",
    ];
    for source in sources {
        args.extend(["--confirm-foreign-origin", source.as_str()]);
    }
    serde_json::from_str(&f.run(&f.root, "reviewer", &args)).unwrap()
}

fn git_patch_id(f: &Fixture, commit: &str) -> String {
    let patch = Command::new("git")
        .current_dir(&f.root)
        .args(["show", "--format=", "--binary", commit])
        .output()
        .unwrap();
    assert!(patch.status.success(), "{patch:?}");
    let mut id = Command::new("git")
        .current_dir(&f.root)
        .args(["patch-id", "--stable"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(id.stdin.as_mut().unwrap(), &patch.stdout).unwrap();
    drop(id.stdin.take());
    let id = id.wait_with_output().unwrap();
    assert!(id.status.success(), "{id:?}");
    String::from_utf8(id.stdout)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned()
}

fn add_a_later_equal_foreign_source(case: &ConfirmedFinding, foreign: bool) -> String {
    let f = &case.fixture;
    let parent = f.git(&f.root, &["rev-parse", &format!("{}^", case.patch)]);
    f.git(&f.root, &["checkout", "-q", "--detach", &parent]);
    git_commit_file(
        f,
        &f.root,
        "other-context.txt",
        "another branch\n",
        "Other base",
    );
    let (file, content) = if foreign {
        ("foreign.txt", "foreign\n")
    } else {
        ("README.md", "after\n")
    };
    git_commit_file(f, &f.root, file, content, "Equal upstream change");
    let source = f.git(&f.root, &["rev-parse", "HEAD"]);
    assert_ne!(source, case.patch);
    assert_eq!(git_patch_id(f, &source), git_patch_id(f, &case.patch));
    f.git(&f.root, &["checkout", "-q", "main"]);
    let (_, other) = started_by(f, "other");
    f.run(&other, "other", &["record", "copy", &source]);
    saved_by(f, "other", &other);
    source
}

#[test]
fn a_later_equal_copy_keeps_confirmation_history_readable_and_the_finding_open() {
    for foreign in [false, true] {
        let case = confirmed_finding_for_a_later_source(foreign);
        let f = &case.fixture;
        let task = case.revision.split('/').next().unwrap();
        let review = format!("refs/stw/v2/private-review/{task}");
        let before = f.git(&f.root, &["rev-parse", &review]);
        add_a_later_equal_foreign_source(&case, foreign);
        let state = f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]);
        let history: serde_json::Value = serde_json::from_str(&f.run(
            &f.root,
            "observer",
            &["review", "status", &case.revision, "--json"],
        ))
        .unwrap();
        let events = history["events"].as_array().unwrap();
        let confirmation = events
            .iter()
            .find(|row| row["kind"] == "confirmation")
            .unwrap();
        assert!(confirmation["independent"].is_null(), "{history}");
        let reason = confirmation["independence_reason"].as_str().unwrap();
        assert!(!reason.is_empty(), "{history}");
        let finding = events.iter().find(|row| row["id"] == case.finding).unwrap();
        assert_eq!(finding["open"], true, "{history}");
        let vote = events
            .iter()
            .find(|row| row["kind"] == "vote" && row["value"] == 2)
            .unwrap();
        assert!(
            vote["independent"].is_null(),
            "the old vote is also unproven: {history}"
        );
        assert!(!vote["independence_reason"].as_str().unwrap().is_empty());
        let text = f.run(&f.root, "observer", &["review", "status", &case.revision]);
        assert!(
            text.contains("cannot currently be verified") && text.contains(reason),
            "{text}"
        );
        assert_eq!(f.git(&f.root, &["rev-parse", &review]), before);
        assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
        let main = f.git(&f.root, &["rev-parse", "main"]);
        let refused = f.stw(&f.root, case.owner, &["task", "land", task, "--json"]);
        assert!(!refused.status.success(), "{refused:?}");
        assert_eq!(f.git(&f.root, &["rev-parse", "main"]), main);
        assert_eq!(f.git(&f.root, &["rev-parse", "refs/stw/v2/state"]), state);
        f.run(
            &f.root,
            "observer",
            &["review", "start", &case.revision, "--no-worktree"],
        );
    }
}

#[test]
fn an_unproven_fix_can_be_confirmed_again_without_rewriting_history() {
    for foreign in [false, true] {
        let mut case = confirmed_finding_for_a_later_source(foreign);
        let f = &case.fixture;
        let task = case.revision.split('/').next().unwrap();
        let review = format!("refs/stw/v2/private-review/{task}");
        let before = f.git(&f.root, &["rev-parse", &review]);
        let original_entries = f.git(&f.root, &["ls-tree", "-r", &before, "--", "events"]);
        let extra = add_a_later_equal_foreign_source(&case, foreign);
        case.roots.push(extra);
        f.run(
            &f.root,
            "reviewer",
            &["review", "start", &case.revision, "--no-worktree"],
        );
        resolve_with_sources(f, &case.finding, &case.revision, &case.roots);
        let vote = finish_with_sources(f, &case.revision, &case.roots);
        assert_eq!(vote["independent"], true, "{vote}");
        assert_eq!(vote["clear"], true, "{vote}");
        let history: serde_json::Value = serde_json::from_str(&f.run(
            &f.root,
            "observer",
            &["review", "status", &case.revision, "--json"],
        ))
        .unwrap();
        let confirmations: Vec<_> = history["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["kind"] == "confirmation")
            .collect();
        assert_eq!(confirmations.len(), 2, "{history}");
        assert!(confirmations[0]["independent"].is_null(), "{history}");
        assert_eq!(confirmations[1]["independent"], true, "{history}");
        let votes: Vec<_> = history["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["kind"] == "vote" && row["value"] == 2)
            .collect();
        assert_eq!(votes.len(), 2, "{history}");
        assert!(votes[0]["independent"].is_null(), "{history}");
        assert_eq!(votes[1]["independent"], true, "{history}");
        let finding = history["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == case.finding)
            .unwrap();
        assert_eq!(finding["open"], false, "{history}");
        let after = f.git(&f.root, &["rev-parse", &review]);
        let entries = f.git(&f.root, &["ls-tree", "-r", &after, "--", "events"]);
        for entry in original_entries.lines() {
            assert!(
                entries.lines().any(|line| line == entry),
                "old event changed: {entry}\n{entries}"
            );
        }
    }
}
