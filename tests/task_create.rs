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
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("stw init"));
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
    let out = repo.create(&["  example  "]);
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
            lifecycle: Lifecycle::Open,
            target: Id([2; 13]),
            items: vec![],
            base: None,
            records: None,
            predecessor: None,
        }
    );
    let vectors: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/task_storage/valid.json")).unwrap();
    let expected = vectors["planned"].as_str().unwrap().replacen(
        &"03".repeat(13),
        &task
            .id
            .0
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
        1,
    );
    let actual = raw
        .stdout
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    assert_eq!(actual, expected);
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
fn refuse_unknown_layout_unknown_target_and_control_characters() {
    for (layout, args) in [
        (2, vec!["example", "--into", "main"]),
        (1, vec!["example", "--into", "other"]),
        (1, vec!["bad\nline"]),
        (1, vec!["bad\x1b"]),
        (1, vec![" ", "--into", "main"]),
    ] {
        let repo = Repo::new();
        repo.register(layout, false);
        let old = repo.git(&["rev-parse", STATE]);
        let refusal = repo.create(&args);
        assert_eq!(refusal.status.code(), Some(2));
        if args.contains(&"other") {
            assert!(String::from_utf8_lossy(&refusal.stderr).contains("main"));
        }
        assert_eq!(repo.git(&["rev-parse", STATE]), old);
    }
}

#[test]
fn a_named_stream_works_without_a_default() {
    let r = Repo::new();
    r.register(1, false);
    assert!(r.create(&["example", "--into", "main"]).status.success());
}

#[test]
fn creating_a_sibling_keeps_optional_repository_bytes() {
    let r = Repo::new();
    r.register(1, true);
    for file in ["repository.cbor", "streams/G4/G40G2081040G2081040G2.cbor"] {
        let path = r.0.path().join(file);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[0] += 1;
        bytes.extend([0x18, 128, 0xf5]);
        std::fs::write(path, bytes).unwrap();
        r.git(&["add", file]);
    }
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
        r.git(&["rev-parse", &format!("{STATE}:streams")]),
        r.git(&["rev-parse", &format!("{commit}:streams")])
    );
    assert_eq!(
        r.git(&["rev-parse", &format!("{STATE}:repository.cbor")]),
        r.git(&["rev-parse", &format!("{commit}:repository.cbor")])
    );
}

impl Repo {
    fn init(&self) -> Output {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(self.0.path())
            .arg("init")
            .output()
            .unwrap()
    }
}

#[test]
fn init_registers_the_current_branch_once_and_create_returns_json() {
    let r = Repo::new();
    r.git(&["symbolic-ref", "HEAD", "refs/heads/trunk"]);
    let out = r.init();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--stream"));
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(r.0.path())
        .args(["init", "--stream", "trunk", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let docs: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(docs["stream"], "trunk");
    let old = r.git(&["rev-parse", STATE]);
    let again = r.init();
    assert!(again.status.success());
    assert!(String::from_utf8_lossy(&again.stdout).contains("trunk"));
    assert_eq!(r.git(&["rev-parse", STATE]), old);
    assert_eq!(
        r.git(&["ls-tree", "-r", "--name-only", STATE])
            .lines()
            .count(),
        3
    );
    let output = r.create(&["example", "--into", "trunk", "--json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let id = doc["id"].as_str().unwrap();
    assert_eq!(id.len(), 21);
    assert_eq!(doc["schema_version"], 1);
    assert_eq!(
        r.git(&["ls-tree", "-r", "--name-only", STATE, "tasks"]),
        format!("tasks/{}/{id}.cbor", &id[..2])
    );
    let bad = r.create(&["example", "--into", "absent", "--json"]);
    assert_eq!(bad.status.code(), Some(2));
    let doc: serde_json::Value = serde_json::from_slice(&bad.stdout).unwrap();
    assert!(doc["blocker"].as_str().unwrap().contains("trunk"));
}

#[test]
fn simultaneous_creates_publish_every_task_once() {
    let r = Repo::new();
    r.register(1, false);
    let gate = std::sync::Barrier::new(24);
    let ids = std::thread::scope(|s| {
        let workers: Vec<_> = (0..24)
            .map(|_| {
                s.spawn(|| {
                    gate.wait();
                    let out = r.create(&["example"]);
                    assert!(
                        out.status.success(),
                        "{}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                    String::from_utf8(out.stdout).unwrap().trim().to_owned()
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().unwrap())
            .collect::<std::collections::BTreeSet<_>>()
    });
    assert_eq!(ids.len(), 24);
    assert_eq!(r.git(&["rev-list", "--count", STATE]), "25");
    assert_eq!(
        r.git(&["ls-tree", "-r", "--name-only", STATE, "tasks"]),
        ids.into_iter()
            .map(|id| format!("tasks/{}/{id}.cbor", &id[..2]))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn refused_initialization_and_missing_identity_leave_refs_untouched() {
    let empty = Repo(tempfile::tempdir().unwrap());
    let out = empty.init();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("git init"));
    let sha = Repo(tempfile::tempdir().unwrap());
    sha.git(&["init", "--object-format=sha256", "-q"]);
    let out = sha.init();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("SHA-256"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let r = Repo::new();
    r.git(&["config", "--unset", "user.email"]);
    assert_eq!(r.init().status.code(), Some(2));
    assert!(r.git(&["for-each-ref"]).is_empty());
    r.register(1, true);
    let old = r.git(&["rev-parse", STATE]);
    assert_eq!(r.create(&["example"]).status.code(), Some(2));
    assert_eq!(r.git(&["rev-parse", STATE]), old);
}

#[test]
fn a_held_state_lock_is_bounded_and_actionable() {
    let r = Repo::new();
    r.register(1, true);
    let old = r.git(&["rev-parse", STATE]);
    let lock = r.0.path().join(format!(".git/{STATE}.lock"));
    std::fs::write(&lock, b"other").unwrap();
    let out = r.create(&["example"]);
    assert_eq!(out.status.code(), Some(1));
    let message = String::from_utf8_lossy(&out.stderr);
    assert!(
        message.contains("refs/stw/v2/state.lock")
            && message.contains("no stw or git process")
            && message.contains("remove"),
        "{message}"
    );
    let out = r.create(&["example", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["outcome"], "failed");
    assert!(doc["blocker"]
        .as_str()
        .unwrap()
        .contains("refs/stw/v2/state.lock"));
    assert_eq!(std::fs::read(&lock).unwrap(), b"other");
    assert_eq!(r.git(&["rev-parse", STATE]), old);
}

#[test]
fn init_races_return_one_repository_and_doctor_accepts_the_state() {
    let r = Repo::new();
    let barrier = std::sync::Barrier::new(8);
    let ids = std::thread::scope(|s| {
        let workers: Vec<_> = (0..8)
            .map(|_| {
                s.spawn(|| {
                    barrier.wait();
                    let out = r.init();
                    assert!(
                        out.status.success(),
                        "{}",
                        String::from_utf8_lossy(&out.stderr)
                    );
                    String::from_utf8(out.stdout).unwrap()
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().unwrap())
            .collect::<std::collections::BTreeSet<_>>()
    });
    assert_eq!(ids.len(), 1);
    assert_eq!(r.git(&["rev-list", "--count", STATE]), "1");
    let doctor = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(r.0.path())
        .args(["doctor", "records"])
        .output()
        .unwrap();
    assert!(
        doctor.status.success(),
        "{}{}",
        String::from_utf8_lossy(&doctor.stdout),
        String::from_utf8_lossy(&doctor.stderr)
    );
}

#[test]
fn remote_state_is_fetched_instead_of_forking_the_identity() {
    let upstream = Repo::new();
    upstream.register(1, true);
    let r = Repo::new();
    r.git(&[
        "remote",
        "add",
        "origin",
        upstream.0.path().to_str().unwrap(),
    ]);
    let out = r.init();
    assert_eq!(
        out.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stderr)
        .contains("git fetch origin refs/stw/v2/state:refs/stw/v2/state"));
    assert!(r.git(&["for-each-ref"]).is_empty());
}

#[test]
fn offline_origin_warns_before_a_new_identity_and_is_not_silently_ignored() {
    for json in [true, false] {
        let r = Repo::new();
        r.git(&["remote", "add", "origin", "../absent.git"]);
        let out = if json {
            Command::new(env!("CARGO_BIN_EXE_stw"))
                .current_dir(r.0.path())
                .args(["init", "--json"])
                .output()
                .unwrap()
        } else {
            r.init()
        };
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let warning = if json {
            let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            doc["warnings"][0].as_str().unwrap().to_string()
        } else {
            String::from_utf8_lossy(&out.stderr).into_owned()
        };
        for word in ["origin", "cannot verify", "refs/stw/v2/state", "identity"] {
            assert!(warning.contains(word), "{warning}");
        }
        assert_eq!(r.git(&["for-each-ref", "--format=%(refname)"]), STATE);
    }
}

#[test]
fn a_dead_remote_cannot_hide_a_registered_remote_in_either_order() {
    let upstream = Repo::new();
    upstream.register(1, true);
    for unavailable in ["aaa", "zzz"] {
        let r = Repo::new();
        r.git(&["remote", "add", unavailable, "../absent.git"]);
        r.git(&[
            "remote",
            "add",
            "origin",
            upstream.0.path().to_str().unwrap(),
        ]);
        let out = r.init();
        assert_eq!(out.status.code(), Some(2));
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("git fetch origin"),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(r.git(&["for-each-ref"]).is_empty());
    }
}

#[test]
fn an_explicit_conflicting_stream_never_succeeds() {
    let r = Repo::new();
    assert!(r.init().status.success());
    let old = r.git(&["rev-parse", STATE]);
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(r.0.path())
        .args(["init", "--stream", "feat"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let msg = String::from_utf8_lossy(&out.stderr);
    assert!(msg.contains("main") && msg.contains("feat"), "{msg}");
    assert_eq!(r.git(&["rev-parse", STATE]), old);
}

#[test]
fn a_missing_configured_default_falls_back_to_main() {
    let r = Repo::new();
    r.git(&["commit", "--allow-empty", "-qm", "root"]);
    r.git(&["config", "init.defaultBranch", "master"]);
    let out = r.init();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("main"));
    assert!(r.create(&["example", "--into", "main"]).status.success());
}
