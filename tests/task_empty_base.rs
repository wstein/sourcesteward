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

fn assert_safe_advice(text: &str) {
    for forbidden in [
        "reset --hard",
        "clean -f",
        "checkout -f",
        "branch -D",
        "restore --staged",
    ] {
        assert!(
            !text.contains(forbidden),
            "unsafe advice {forbidden:?}: {text}"
        );
    }
}

#[test]
fn staged_only_content_is_preserved_and_advice_is_safe() {
    let mut r = Repo::new();
    let (_, dir) = r.start();
    r.0 = dir;
    std::fs::write(r.0.join("file"), "only in index").unwrap();
    r.git(&["add", "file"]);
    std::fs::write(r.0.join("file"), "worktree version").unwrap();
    let head = r.git(&["rev-parse", "HEAD"]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let staged = r.git(&["show", ":file"]);
    let out = r
        .cmd(&["commit", "-m", "refused", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    let report: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["error"]["code"], "staged-changes");
    assert_eq!(report["writes"], serde_json::json!([]));
    assert!(text.contains("git status"), "{text}");
    assert_safe_advice(&text);
    assert_eq!(r.git(&["show", ":file"]), staged);
    assert_eq!(staged, "only in index");
    assert_eq!(
        std::fs::read(r.0.join("file")).unwrap(),
        b"worktree version"
    );
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn shortened_task_refusal_names_saved_tip_without_destructive_advice() {
    let mut r = Repo::new();
    let (_, dir) = r.start();
    r.0 = dir;
    for name in ["one", "two"] {
        std::fs::write(r.0.join(name), name).unwrap();
        r.git(&["add", name]);
        r.run(&["commit", "-m", name]);
    }
    let saved = r.git(&["rev-parse", "HEAD"]);
    r.git(&["rebase", "--onto", "HEAD~2", "HEAD~1"]);
    std::fs::write(r.0.join("two"), "next").unwrap();
    let head = r.git(&["rev-parse", "HEAD"]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let status = r.git(&["status", "--porcelain"]);
    let out = r
        .cmd(&["commit", "-m", "refused", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    let report: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["writes"], serde_json::json!([]));
    assert!(
        text.contains(&saved) && text.contains("shortened"),
        "{text}"
    );
    assert!(text.contains("git branch backup-task HEAD"), "{text}");
    assert_safe_advice(&text);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(r.git(&["status", "--porcelain"]), status);
    assert_eq!(std::fs::read(r.0.join("two")).unwrap(), b"next");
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
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(&head),
            "{out:?}"
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("git status"),
            "{out:?}"
        );
        assert_eq!(self.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(self.git(&["rev-parse", "refs/stw/v2/state"]), state);
    }
}

#[test]
fn empty_task_rebase_or_fast_forward_adopts_the_stream_base() {
    use stw::task_storage::{Document, Entry};
    for mode in ["rebase", "fast-forward", "tracking", "origin"] {
        let mut r = Repo::new();
        let (id, task_dir) = r.start();
        let old = r.git(&["rev-parse", "HEAD"]);
        r.git(&["commit", "--allow-empty", "-m", "upstream"]);
        let stream = r.git(&["rev-parse", "HEAD"]);
        if matches!(mode, "tracking" | "origin") {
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
            if mode == "tracking" {
                r.git(&["branch", "--set-upstream-to", "origin/main", "main"]);
            }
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

fn check_reconcile(movement: &str, writer: &str) {
    use stw::task_storage::{Document, Entry};
    let mut r = Repo::new();
    let (id, dir) = r.start();
    r.git(&["commit", "--allow-empty", "-m", "upstream"]);
    let stream = r.git(&["rev-parse", "HEAD"]);
    r.0 = dir;
    match movement {
        "fast-forward" => {
            r.git(&["merge", "--ff-only", "main"]);
        }
        _ => {
            r.git(&["rebase", "main"]);
        }
    }
    std::fs::write(r.0.join("one"), "first work").unwrap();
    r.git(&["add", "one"]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    if writer == "git" {
        r.git(&["commit", "-m", "external first"]);
    } else {
        let out = r
            .cmd(&["commit", "-m", "interrupted first"])
            .env("STW_UNDO_KILL_AT", "before-task-record")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), None, "{movement}: {out:?}");
    }
    let first = r.git(&["rev-parse", "HEAD"]);
    assert_eq!(
        r.git(&["rev-parse", "HEAD^"]),
        stream,
        "{movement}/{writer}"
    );
    assert_eq!(
        r.git(&["rev-parse", "refs/stw/v2/state"]),
        state,
        "{movement}/{writer}"
    );
    std::fs::write(r.0.join("one"), "second work").unwrap();
    let last = r.run(&["commit", "-m", "followup"]);
    assert_eq!(r.git(&["rev-parse", "HEAD^"]), first, "{movement}/{writer}");
    let bytes = r.task_bytes(&id);
    let Document::Known(Entry::Task(task)) = Document::read(&bytes).unwrap() else {
        panic!("Task")
    };
    assert_eq!(task.base.unwrap().hex(), stream, "{movement}/{writer}");
    assert_eq!(
        task.records
            .unwrap()
            .iter()
            .map(|oid| oid.hex())
            .collect::<Vec<_>>(),
        vec![first.clone(), last],
        "{movement}/{writer}"
    );
    let claim = r.git(&["show", &format!("refs/stw/v2/state:claims/{id}.json")]);
    let claim: serde_json::Value = serde_json::from_str(&claim).unwrap();
    assert_eq!(claim["base"], stream, "{movement}/{writer}");
    assert_eq!(r.git(&["show", &format!("{first}:one")]), "first work");
    assert_eq!(std::fs::read(r.0.join("one")).unwrap(), b"second work");
}

#[test]
fn fast_forward_then_git_commit() {
    check_reconcile("fast-forward", "git");
}

#[test]
fn fast_forward_then_interrupted_commit() {
    check_reconcile("fast-forward", "interrupted-stw");
}

#[test]
fn rebase_then_git_commit() {
    check_reconcile("rebase", "git");
}

#[test]
fn rebase_then_interrupted_commit() {
    check_reconcile("rebase", "interrupted-stw");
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
    r.refuse_tip("cannot establish Task ownership");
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
    r.refuse_tip("rebase target");
}

#[test]
fn task_with_records_still_refuses_a_stream_checkout() {
    let mut r = Repo::new();
    let (_, task_dir) = r.start();
    let main = r.0.clone();
    r.0 = task_dir.clone();
    std::fs::write(r.0.join("file"), "own work").unwrap();
    r.git(&["add", "file"]);
    let saved = r.run(&["commit", "-m", "own"]);
    r.0 = main;
    r.git(&["commit", "--allow-empty", "-m", "stream"]);
    r.0 = task_dir;
    r.git(&["checkout", "--detach", "main"]);
    std::fs::write(r.0.join("next"), "new work").unwrap();
    r.git(&["add", "next"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let status = r.git(&["status", "--porcelain"]);
    let out = r
        .cmd(&["commit", "-m", "refuse", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(r.git(&["status", "--porcelain"]), status);
    let text = String::from_utf8(out.stdout).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(doc["writes"], serde_json::json!([]));
    assert!(
        text.contains(&saved)
            && text.contains("git branch NAME HEAD")
            && text.contains(&format!("git checkout --detach {saved}")),
        "{text}"
    );
    assert_safe_advice(&text);
}

fn check_rebased_foreign(kind: &str) {
    {
        let mut r = Repo::new();
        let (_, own_dir) = r.start();
        let main_dir = r.0.clone();
        let foreign = if kind == "task" {
            let (_, dir) = r.start();
            r.0 = dir;
            std::fs::write(r.0.join("foreign"), "foreign").unwrap();
            r.git(&["add", "foreign"]);
            r.run(&["commit", "-m", "foreign task"])
        } else {
            r.git(&["checkout", "-b", "foreign"]);
            std::fs::write(r.0.join("foreign"), "foreign").unwrap();
            r.git(&["add", "foreign"]);
            r.git(&["commit", "-m", "foreign branch"]);
            r.git(&["rev-parse", "HEAD"])
        };
        r.0 = main_dir;
        if kind == "branch" {
            r.git(&["checkout", "main"]);
        }
        r.git(&["commit", "--allow-empty", "-m", "advance stream"]);
        r.0 = own_dir;
        r.git(&["checkout", "--detach", &foreign]);
        r.git(&["rebase", "main"]);
        let head = r.git(&["rev-parse", "HEAD"]);
        let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
        std::fs::write(r.0.join("own"), "own").unwrap();
        r.git(&["add", "own"]);
        let status = r.git(&["status", "--porcelain"]);
        let out = r
            .cmd(&["commit", "-m", "refuse", "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{kind}: {out:?}");
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["writes"], serde_json::json!([]));
        assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
        assert_eq!(r.git(&["status", "--porcelain"]), status);
    }
}

#[test]
fn rebased_foreign_branch_is_not_adopted() {
    check_rebased_foreign("branch");
}

#[test]
fn rebased_foreign_task_tip_is_not_adopted() {
    check_rebased_foreign("task");
}

#[test]
fn saved_task_tip_already_on_tracking_stream_accepts_further_work() {
    use stw::task_storage::{Document, Entry};
    let mut r = Repo::new();
    let bare = r.1.path().join("origin.git");
    let out = Command::new("git")
        .args(["clone", "--bare"])
        .arg(&r.0)
        .arg(&bare)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    r.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
    r.git(&["fetch", "origin"]);
    let (id, dir) = r.start();
    r.0 = dir;
    std::fs::write(r.0.join("one"), "one").unwrap();
    r.git(&["add", "one"]);
    let first = r.run(&["commit", "-m", "one"]);
    r.git(&["push", "origin", "HEAD:refs/heads/main"]);
    r.git(&["fetch", "origin"]);
    assert_ne!(r.git(&["rev-parse", "main"]), first);
    assert_eq!(r.git(&["rev-parse", "origin/main"]), first);
    std::fs::write(r.0.join("two"), "two").unwrap();
    r.git(&["add", "two"]);
    let second = r.run(&["commit", "-m", "two"]);
    let Document::Known(Entry::Task(task)) = Document::read(&r.task_bytes(&id)).unwrap() else {
        panic!("Task")
    };
    assert_eq!(
        task.records
            .unwrap()
            .iter()
            .map(|o| o.hex())
            .collect::<Vec<_>>(),
        vec![first, second]
    );
}
