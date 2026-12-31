#[path = "common/isolate.rs"]
mod isolate;

use std::process::{Command, Output};
const STATE: &str = "refs/stw/v2/state";

struct Repo(tempfile::TempDir);
impl Repo {
    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(self.0.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
    fn create(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(self.0.path())
            .args(["task", "create"])
            .args(args)
            .output()
            .unwrap()
    }
    fn new() -> Self {
        let r = Self(tempfile::tempdir().unwrap());
        r.git(&["init", "-q", "-b", "main"]);
        r.git(&["config", "user.name", "Example"]);
        r.git(&["config", "user.email", "example@example.test"]);
        r
    }
}

#[test]
fn no_registered_store_means_no_write() {
    let repo = Repo::new();
    let out = repo.create(&["example"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("registered"));
    assert!(repo.git(&["for-each-ref"]).is_empty());
}

impl Repo {
    fn register(&self, layout: u8, default: bool) {
        let mut repo = vec![0xa4, 0, 1, 1, 1, 2, 1, 3, 0x4d];
        repo.extend([1; 13]);
        if default {
            repo[0] += 1;
            repo.extend([4, 0x4d]);
            repo.extend([2; 13]);
        }
        let mut stream = vec![0xa6, 0, 1, 1, 4, 2, 1, 3, 0x4d];
        stream.extend([2; 13]);
        stream.extend(b"\x04\x64main\x05\x6frefs/heads/main");
        for (file, data) in [
            ("layout.cbor", vec![0xa4, 0, 1, 1, 12, 2, 1, 3, layout]),
            ("repository.cbor", repo),
            ("streams/G4/G40G2081040G2081040G2.cbor", stream),
        ] {
            let path = self.0.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, data).unwrap();
        }
        self.git(&["add", "."]);
        let tree = self.git(&["write-tree"]);
        let commit = self.git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "commit-tree",
            &tree,
            "-m",
            "fixture",
        ]);
        self.git(&["update-ref", STATE, &commit]);
    }
}

#[test]
fn planned_task_is_the_only_added_path() {
    let repo = Repo::new();
    repo.register(1, true);
    let before = repo.git(&["write-tree"]);
    let out = repo.create(&["example"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let id = String::from_utf8(out.stdout).unwrap();
    let id = id.trim();
    use stw::task_storage::{Document, Entry, Id, Lifecycle, Task};
    let path = format!("tasks/{}/{id}.cbor", &id[..2]);
    let raw = Command::new("git")
        .current_dir(repo.0.path())
        .args(["show", &format!("{STATE}:{path}")])
        .output()
        .unwrap();
    assert!(raw.status.success());
    let Document::Known(Entry::Task(task)) = Document::read(&raw.stdout).unwrap() else {
        panic!("expected Task")
    };
    assert_eq!(
        task,
        Task {
            id: task.id,
            title: "example".into(),
            lifecycle: Lifecycle::Planned,
            target: Id([2; 13]),
            items: vec![],
            base: None,
            records: None,
            predecessor: None,
            current: None
        }
    );
    assert_eq!(id.len(), 21);

    assert_eq!(
        repo.git(&["diff-tree", "--no-commit-id", "-r", "--name-only", STATE]),
        format!("tasks/{}/{id}.cbor", &id[..2])
    );
    assert_eq!(repo.git(&["write-tree"]), before);
    assert_eq!(repo.git(&["for-each-ref", "--format=%(refname)"]), STATE);
    assert_eq!(
        repo.git(&["worktree", "list", "--porcelain"])
            .matches("worktree ")
            .count(),
        1
    );
}

#[test]
fn refuse_unknown_layout_unknown_target_and_missing_default() {
    for (layout, args) in [
        (2, vec!["example", "--into", "main"]),
        (1, vec!["example", "--into", "other"]),
        (1, vec!["example"]),
        (1, vec![" ", "--into", "main"]),
    ] {
        let repo = Repo::new();
        repo.register(layout, false);
        let old = repo.git(&["rev-parse", STATE]);
        assert!(!repo.create(&args).status.success());
        assert_eq!(repo.git(&["rev-parse", STATE]), old);
    }
}

#[test]
fn parallel_store_accepts_a_named_stream_and_rejects_two_stores() {
    let r = Repo::new();
    r.register(1, false);
    let old = r.git(&["rev-parse", STATE]);
    let parallel = "refs/stw-v2/state";
    r.git(&["update-ref", parallel, &old]);
    assert!(!r.create(&["example", "--into", "main"]).status.success());
    assert_eq!(r.git(&["rev-parse", parallel]), old);
    assert_eq!(r.git(&["rev-parse", STATE]), old);
    r.git(&["update-ref", "-d", STATE, &old]);
    let out = r.create(&["example", "--into", "main"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_ne!(r.git(&["rev-parse", parallel]), old);
    assert_eq!(r.git(&["for-each-ref", "--format=%(refname)"]), parallel);
}

#[test]
fn creating_a_sibling_keeps_optional_repository_bytes() {
    let r = Repo::new();
    r.register(1, true);
    let path = r.0.path().join("repository.cbor");
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[0] += 1;
    bytes.extend([0x18, 128, 0xf5]);
    std::fs::write(path, bytes).unwrap();
    r.git(&["add", "repository.cbor"]);
    let tree = r.git(&["write-tree"]);
    let commit = r.git(&["commit-tree", &tree, "-m", "extension"]);
    r.git(&["update-ref", STATE, &commit]);
    let out = r.create(&["example"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        r.git(&["rev-parse", &format!("{STATE}:repository.cbor")]),
        r.git(&["rev-parse", &format!("{commit}:repository.cbor")])
    );
}
