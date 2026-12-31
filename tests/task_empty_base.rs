#[path = "common/isolate.rs"]
mod isolate;
use std::process::Command;

struct Repo(std::path::PathBuf, tempfile::TempDir);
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

impl Repo {
    fn start(&self) -> (String, std::path::PathBuf) {
        let id = self.run(&["task", "create", "planned"]);
        let doc: serde_json::Value =
            serde_json::from_str(&self.run(&["task", "start", &id, "--json"])).unwrap();
        (id, doc["worktree"].as_str().unwrap().into())
    }
    fn task_bytes(&self, id: &str) -> Vec<u8> {
        let addr = format!("refs/stw/v2/state:tasks/{}/{id}.cbor", &id[..2]);
        let out = Command::new("git")
            .current_dir(&self.0)
            .args(["show", &addr])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        out.stdout
    }
    fn refuse_tip(&self, expected: &str) {
        let head = self.git(&["rev-parse", "HEAD"]);
        let state = self.git(&["rev-parse", "refs/stw/v2/state"]);
        let out = self.cmd(&["commit", "-m", "native"]).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(expected),
            "{out:?}"
        );
        assert_eq!(self.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(self.git(&["rev-parse", "refs/stw/v2/state"]), state);
    }
}

#[test]
fn empty_task_rebase_or_fast_forward_adopts_the_stream_base() {
    use stw::task_storage::{Document, Entry};
    for mode in ["rebase", "fast-forward", "tracking"] {
        let mut r = Repo::new();
        let (id, task_dir) = r.start();
        let old = r.git(&["rev-parse", "HEAD"]);
        r.git(&["commit", "--allow-empty", "-m", "upstream"]);
        let stream = r.git(&["rev-parse", "HEAD"]);
        if mode == "tracking" {
            let bare = r.1.path().join("origin.git");
            let cloned = Command::new("git")
                .args(["clone", "--bare"])
                .arg(&r.0)
                .arg(&bare)
                .output()
                .unwrap();
            assert!(cloned.status.success(), "{cloned:?}");
            r.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
            r.git(&["fetch", "origin"]);
            r.git(&["branch", "--set-upstream-to", "origin/main", "main"]);
            r.git(&["reset", "--hard", &old]);
        }
        r.0 = task_dir;
        std::fs::write(r.0.join("file"), "work").unwrap();
        match mode {
            "rebase" => {
                r.git(&["rebase", "main"]);
            }
            "fast-forward" => {
                r.git(&["merge", "--ff-only", "main"]);
            }
            _ => {
                r.git(&["rebase", "origin/main"]);
            }
        }
        assert_eq!(r.git(&["rev-parse", "HEAD"]), stream, "{mode}");
        assert_eq!(std::fs::read(r.0.join("file")).unwrap(), b"work", "{mode}");
        r.git(&["add", "file"]);
        let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
        r.run(&["commit", "--dry-run"]);
        assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state, "{mode}");
        let head = r.run(&["commit", "-m", "first Task record"]);
        assert_eq!(r.git(&["rev-parse", "HEAD^"]), stream, "{mode}");
        let bytes = r.task_bytes(&id);
        let Document::Known(Entry::Task(task)) = Document::read(&bytes).unwrap() else {
            panic!("Task")
        };
        assert_eq!(task.base.unwrap().hex(), stream, "{mode}");
        assert_eq!(
            task.records
                .unwrap()
                .iter()
                .map(|oid| oid.hex())
                .collect::<Vec<_>>(),
            vec![head],
            "{mode}"
        );
        let claim = r.git(&["show", &format!("refs/stw/v2/state:claims/{id}.json")]);
        let claim: serde_json::Value = serde_json::from_str(&claim).unwrap();
        assert_eq!(claim["base"], stream, "{mode}");
    }
}

#[test]
fn empty_task_refuses_a_tip_below_its_original_base() {
    let mut r = Repo::new();
    let before_base = r.git(&["rev-parse", "HEAD"]);
    r.git(&["commit", "--allow-empty", "-m", "base"]);
    let (_, task_dir) = r.start();
    r.0 = task_dir;
    r.git(&["checkout", "--detach", &before_base]);
    std::fs::write(r.0.join("file"), "work").unwrap();
    r.git(&["add", "file"]);
    r.refuse_tip("Stream checkout or fast-forward");
}

#[test]
fn empty_task_refuses_foreign_tip_and_preserves_state() {
    let mut r = Repo::new();
    let (_, task_dir) = r.start();
    r.git(&["checkout", "-b", "foreign"]);
    r.git(&["commit", "--allow-empty", "-m", "foreign"]);
    let foreign = r.git(&["rev-parse", "HEAD"]);
    r.0 = task_dir;
    r.git(&["checkout", "--detach", &foreign]);
    std::fs::write(r.0.join("file"), "work").unwrap();
    r.git(&["add", "file"]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let before = r.git(&["status", "--porcelain"]);
    let result = r
        .cmd(&["commit", "-m", "must refuse", "--json"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    let doc: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(doc["writes"], serde_json::json!([]));
    assert_eq!(r.git(&["rev-parse", "HEAD"]), foreign);
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(r.git(&["status", "--porcelain"]), before);
}

#[test]
fn empty_task_does_not_trust_an_unconfigured_remote_ref() {
    let mut r = Repo::new();
    let (_, task_dir) = r.start();
    r.git(&["checkout", "-b", "foreign"]);
    r.git(&["commit", "--allow-empty", "-m", "foreign"]);
    let foreign = r.git(&["rev-parse", "HEAD"]);
    r.git(&["update-ref", "refs/remotes/origin/main", &foreign]);
    r.0 = task_dir;
    r.git(&["rebase", "origin/main"]);
    std::fs::write(r.0.join("file"), "work").unwrap();
    r.git(&["add", "file"]);
    r.refuse_tip("Stream checkout or fast-forward");
}

#[test]
fn task_with_records_still_refuses_a_stream_checkout() {
    let mut r = Repo::new();
    let (_, task_dir) = r.start();
    let main = r.0.clone();
    r.0 = task_dir.clone();
    std::fs::write(r.0.join("file"), "own work").unwrap();
    r.git(&["add", "file"]);
    r.run(&["commit", "-m", "own"]);
    r.0 = main;
    r.git(&["commit", "--allow-empty", "-m", "stream"]);
    r.0 = task_dir;
    r.git(&["checkout", "--detach", "main"]);
    std::fs::write(r.0.join("next"), "new work").unwrap();
    r.git(&["add", "next"]);
    r.refuse_tip("Stream checkout or fast-forward");
}
