#[path = "common/isolate.rs"]
mod isolate;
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
        let temp = tempfile::tempdir().unwrap();
        let r = Self(temp.path().join("repo"), temp);
        std::fs::create_dir(&r.0).unwrap();
        r.git(&["init", "-b", "main"]);
        r.git(&["config", "user.name", "Example"]);
        r.git(&["config", "user.email", "example@example.test"]);
        r.git(&["commit", "--allow-empty", "-m", "first"]);
        r
    }
}

#[test]
fn messages_name_a_native_task_in_text_and_json() {
    let repo = Repo::new();
    let (task, _) = repo.start();
    let link = format!("task {task}");
    for flag in ["--task", "--change"] {
        let sent = repo.run(&[
            "message", "send", "--to", "worker", flag, &task, "-m", "ready", "--json",
        ]);
        let report: serde_json::Value = serde_json::from_str(&sent).unwrap();
        let message = &report["data"]["items"][0]["messages"][0];
        assert_eq!(message["task"], task);
        assert!(message["change"].is_null());
        let id = message["id"].as_str().unwrap();
        assert!(repo
            .run(&["message", "list", "--as", "worker"])
            .contains(&link));
        let listed = repo.run(&["message", "list", "--as", "worker", "--json"]);
        let list: serde_json::Value = serde_json::from_str(&listed).unwrap();
        assert_eq!(list["data"]["items"][0]["task"], task);
        assert!(repo
            .run(&["message", "read", id, "--as", "worker"])
            .contains(&link));
        let read = repo.run(&["message", "read", id, "--as", "worker", "--json"]);
        let report: serde_json::Value = serde_json::from_str(&read).unwrap();
        assert_eq!(report["data"]["items"][0]["messages"][0]["task"], task);
    }
}

#[test]
fn messages_refuse_unknown_incomplete_or_conflicting_task_links_before_writing() {
    let repo = Repo::new();
    let (task, _) = repo.start();
    for args in [
        vec!["--task", &task[..8]],
        vec!["--task", "Z00000000000000000000"],
        vec!["--change", "Z00000000000000000000"],
        vec!["--task", &task, "--change", &task],
    ] {
        let out = repo
            .cmd(&["message", "send", "--to", "worker", "-m", "bad"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{out:?}");
    }
    let inbox = repo.run(&["message", "list", "--as", "worker", "--json"]);
    let report: serde_json::Value = serde_json::from_str(&inbox).unwrap();
    assert_eq!(report["data"]["items"], serde_json::json!([]));
}

#[test]
fn standalone_task_worktree_and_main_checkout_share_messages() {
    let mut repo = Repo::new();
    let (_, worktree) = repo.start();
    repo.run(&["message", "send", "--to", "worker", "-m", "check the file"]);
    let main = std::mem::replace(&mut repo.0, worktree);
    let unread = |repo: &Repo, agent: &str| {
        let inbox = repo.run(&["message", "list", "--as", agent, "--json"]);
        let report: serde_json::Value = serde_json::from_str(&inbox).unwrap();
        report["data"]["items"].as_array().unwrap().clone()
    };
    let messages = unread(&repo, "worker");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["text"], "check the file");
    let id = messages[0]["id"].as_str().unwrap();
    repo.run(&["message", "read", id, "--as", "worker"]);
    repo.run(&[
        "message",
        "send",
        "--as",
        "worker",
        "--to",
        "starter",
        "--reply-to",
        id,
        "-m",
        "checked",
    ]);
    repo.0 = main;
    assert!(unread(&repo, "worker").is_empty());
    let replies = unread(&repo, "starter");
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["reply_to"], id);
    assert_eq!(replies[0]["text"], "checked");
}

#[test]
fn native_commit_keeps_external_parent_and_message() {
    let mut r = Repo::new();
    let id = r.run(&["task", "create", "planned"]);
    let started: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
    r.0 = started["worktree"].as_str().unwrap().into();
    r.git(&["commit", "--allow-empty", "-m", "external"]);
    let parent = r.git(&["rev-parse", "HEAD"]);
    std::fs::write(r.0.join("file"), "content").unwrap();
    r.git(&["add", "file"]);
    let args = ["commit", "-m", "native"];
    assert!(!r
        .cmd(&args)
        .env("STW_ACTOR", "other")
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(r.git(&["rev-parse", "HEAD"]), parent);
    let head = r.run(&args);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(r.git(&["rev-parse", "HEAD^"]), parent);
    assert_eq!(r.git(&["log", "-1", "--format=%B"]), "native");
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    let path = format!("refs/stw/v2/state:tasks/{}/{id}.cbor", &id[..2]);
    let data = Command::new("git")
        .current_dir(&r.0)
        .args(["show", &path])
        .output()
        .unwrap()
        .stdout;
    for oid in [parent, head] {
        let bytes = gix::ObjectId::from_hex(oid.as_bytes()).unwrap();
        assert!(data.windows(20).any(|s| s == bytes.as_slice()));
    }
}

#[test]
fn undo_keeps_the_external_parent_and_the_work() {
    let mut r = Repo::new();
    let id = r.run(&["task", "create", "planned"]);
    let started: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
    r.0 = started["worktree"].as_str().unwrap().into();
    r.git(&["commit", "--allow-empty", "-m", "external"]);
    let parent = r.git(&["rev-parse", "HEAD"]);
    std::fs::write(r.0.join("file"), "content").unwrap();
    r.git(&["add", "file"]);
    let written: serde_json::Value =
        serde_json::from_str(&r.run(&["commit", "-m", "native", "--json"])).unwrap();
    r.run(&["undo", written["operation"].as_str().unwrap()]);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), parent);
    assert_eq!(std::fs::read(r.0.join("file")).unwrap(), b"content");
    r.git(&["add", "file"]);
    r.run(&["commit", "-m", "replacement"]);
    assert_eq!(r.git(&["rev-parse", "HEAD^"]), parent);
}

#[test]
fn preview_reads_an_amend_and_reset_needs_a_correction() {
    let mut r = Repo::new();
    let id = r.run(&["task", "create", "planned"]);
    let started: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
    r.0 = started["worktree"].as_str().unwrap().into();
    std::fs::write(r.0.join("file"), "first").unwrap();
    r.git(&["add", "file"]);
    r.run(&["commit", "-m", "first"]);
    r.git(&["commit", "--amend", "-m", "external edit"]);
    let amended = r.git(&["rev-parse", "HEAD"]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    std::fs::write(r.0.join("file"), "second").unwrap();
    r.run(&["commit", "--dry-run"]);
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
    r.run(&["commit", "-m", "second"]);
    assert_eq!(r.git(&["rev-parse", "HEAD^"]), amended);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let lost = r.git(&["rev-parse", "HEAD"]);
    r.git(&["reset", "--soft", "HEAD^"]);
    let result = r.cmd(&["commit", "-m", "third"]).output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains(&lost));
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("shortened"),
        "{result:?}"
    );
    assert_eq!(r.git(&["rev-parse", "HEAD"]), amended);
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn checking_out_another_tip_is_not_an_amend() {
    let mut r = Repo::new();
    let id = r.run(&["task", "create", "planned"]);
    let started: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
    r.0 = started["worktree"].as_str().unwrap().into();
    std::fs::write(r.0.join("file"), "first").unwrap();
    r.git(&["add", "file"]);
    r.run(&["commit", "-m", "first"]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    r.git(&["checkout", "--detach", "HEAD^"]);
    r.git(&["commit", "--allow-empty", "-m", "different history"]);
    std::fs::write(r.0.join("file"), "second").unwrap();
    r.git(&["add", "file"]);
    let result = r.cmd(&["commit", "-m", "third"]).output().unwrap();
    assert!(!result.status.success(), "{result:?}");
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn metadata_contention_reports_the_written_head_and_recovery() {
    let mut r = Repo::new();
    let id = r.run(&["task", "create", "planned"]);
    let started: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
    let lock = r.0.join(".git/refs/stw/v2/state.lock");
    r.0 = started["worktree"].as_str().unwrap().into();
    let old = r.git(&["rev-parse", "HEAD"]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    std::fs::write(r.0.join("file"), "first").unwrap();
    r.git(&["add", "file"]);
    std::fs::write(&lock, "held").unwrap();
    let result = r.cmd(&["commit", "-m", "native"]).output().unwrap();
    assert!(!result.status.success());
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(std::fs::read(&lock).unwrap(), b"held");
    let head = r.git(&["rev-parse", "HEAD"]);
    assert_ne!(head, old);
    let message = String::from_utf8_lossy(&result.stderr);
    assert!(message.contains(&head), "{message}");
    assert!(!message.contains("stw undo "), "{message}");
    assert!(message.contains("Inspect git status"), "{message}");
    assert!(!message.contains("after contention clears"), "{message}");
    std::fs::remove_file(lock).unwrap();
    r.run(&["undo"]);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), old);
    assert_eq!(std::fs::read(r.0.join("file")).unwrap(), b"first");
}

#[test]
fn interrupted_publication_preserves_the_git_commit_for_the_next_write() {
    let mut r = Repo::new();
    let id = r.run(&["task", "create", "planned"]);
    let started: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
    r.0 = started["worktree"].as_str().unwrap().into();
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    std::fs::write(r.0.join("file"), "first").unwrap();
    r.git(&["add", "file"]);
    let result = r
        .cmd(&["commit", "-m", "native"])
        .env("STW_UNDO_KILL_AT", "before-task-record")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), None, "{result:?}");
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
    let head = r.git(&["rev-parse", "HEAD"]);
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    std::fs::write(r.0.join("file"), "next").unwrap();
    r.run(&["commit", "-m", "second"]);
    assert_eq!(r.git(&["rev-parse", "HEAD^"]), head);
    let path = format!("refs/stw/v2/state:tasks/{}/{id}.cbor", &id[..2]);
    let data = Command::new("git")
        .current_dir(&r.0)
        .args(["show", &path])
        .output()
        .unwrap()
        .stdout;
    assert!(data
        .windows(20)
        .any(|s| s == gix::ObjectId::from_hex(head.as_bytes()).unwrap().as_slice()));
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
        Command::new("git")
            .current_dir(&self.0)
            .args(["show", &addr])
            .output()
            .unwrap()
            .stdout
    }

    fn contains(&self, id: &str, head: &str) -> bool {
        let oid = gix::ObjectId::from_hex(head.as_bytes()).unwrap();
        self.task_bytes(id).windows(20).any(|s| s == oid.as_slice())
    }
}

#[test]
fn moved_stream_is_the_new_base_and_never_own_work() {
    let mut r = Repo::new();
    let (id, dir) = r.start();
    let original = r.git(&["rev-parse", "HEAD"]);
    r.git(&["commit", "--allow-empty", "-m", "upstream"]);
    let stream = r.git(&["rev-parse", "HEAD"]);
    r.0 = dir;
    r.git(&["commit", "--allow-empty", "-m", "own"]);
    r.git(&["rebase", "main"]);
    std::fs::write(r.0.join("file"), "test").unwrap();
    r.git(&["add", "file"]);
    r.run(&["commit", "-m", "native"]);
    assert!(!r.contains(&id, &original));
    assert!(r.contains(&id, &stream));
    assert!(r.contains(&id, &r.git(&["rev-parse", "HEAD^"])));
}

#[test]
fn empty_task_fast_forward_succeeds_and_foreign_tip_is_refused() {
    let mut r = Repo::new();
    let (id, first) = r.start();
    let (_, second) = r.start();
    r.git(&["commit", "--allow-empty", "-m", "upstream"]);
    let stream = r.git(&["rev-parse", "HEAD"]);
    r.0 = first;
    r.git(&["merge", "--ff-only", "main"]);
    std::fs::write(r.0.join("file"), "test").unwrap();
    r.git(&["add", "file"]);
    let first_record = r.run(&["commit", "-m", "native"]);
    assert_eq!(r.git(&["rev-parse", "HEAD^"]), stream);
    assert!(r.contains(&id, &first_record));
    std::fs::write(r.0.join("file"), "foreign").unwrap();
    r.git(&["add", "file"]);
    r.run(&["commit", "-m", "foreign"]);
    let foreign = r.git(&["rev-parse", "HEAD"]);
    assert!(r.contains(&id, &foreign));
    r.0 = second;
    r.git(&["checkout", "--detach", &foreign]);
    std::fs::write(r.0.join("file"), "test").unwrap();
    r.refuse_tip("belongs to another Task");
}

#[test]
fn squash_with_identical_tree_and_followup_commit() {
    let mut r = Repo::new();
    let (_, dir) = r.start();
    r.0 = dir;
    std::fs::write(r.0.join("file"), "first").unwrap();
    r.git(&["add", "file"]);
    r.run(&["commit", "-m", "first"]);
    std::fs::write(r.0.join("file"), "second").unwrap();
    r.run(&["commit", "-m", "second"]);
    r.git(&["reset", "--soft", "HEAD~2"]);
    r.git(&["commit", "-m", "squash"]);
    std::fs::write(r.0.join("file"), "third").unwrap();
    r.run(&["commit", "-m", "third"]);
}

#[test]
fn simultaneous_tasks_publish_both_records() {
    let mut r = Repo::new();
    let (a, one) = r.start();
    let (b, two) = r.start();
    let mut children = Vec::new();
    for dir in [one.clone(), two.clone()] {
        r.0 = dir;
        std::fs::write(r.0.join("file"), r.0.display().to_string()).unwrap();
        r.git(&["add", "file"]);
        children.push(
            r.cmd(&["commit", "-m", "own"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        );
    }
    for (mut child, (id, dir)) in children.drain(..).zip([(a, one), (b, two)]) {
        assert!(child.wait().unwrap().success());
        r.0 = dir;
        assert!(r.contains(&id, &r.git(&["rev-parse", "HEAD"])));
    }
}

fn commit_tasks_together(r: &mut Repo, tasks: Vec<(String, std::path::PathBuf)>) {
    for (_, dir) in &tasks {
        r.0 = dir.clone();
        std::fs::write(dir.join("file"), dir.display().to_string()).unwrap();
        r.git(&["add", "file"]);
    }
    let children: Vec<_> = tasks
        .iter()
        .map(|(_, dir)| {
            r.cmd(&["commit", "-m", "own", "--json"])
                .current_dir(dir)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let outputs: Vec<_> = children
        .into_iter()
        .map(|child| child.wait_with_output().unwrap())
        .collect();
    for (out, (id, dir)) in outputs.into_iter().zip(tasks) {
        assert!(out.status.success(), "{out:?}");
        r.0 = dir;
        assert!(r.contains(&id, &r.git(&["rev-parse", "HEAD"])));
    }
}

#[test]
fn eight_tasks_commit_concurrently_on_first_journal_use() {
    let mut r = Repo::new();
    let tasks = (0..8).map(|_| r.start()).collect();
    commit_tasks_together(&mut r, tasks);
}

#[test]
fn eight_parallel_first_init_create_start_and_commit() {
    let mut r = Repo::uninitialized();
    let inits: Vec<_> = (0..8)
        .map(|_| {
            r.cmd(&["init"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let inits: Vec<_> = inits
        .into_iter()
        .map(|child| child.wait_with_output().unwrap())
        .collect();
    for out in inits {
        assert!(out.status.success(), "init: {out:?}");
    }
    let creates: Vec<_> = (0..8)
        .map(|i| {
            r.cmd(&["task", "create", &format!("job {i}")])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let creates: Vec<_> = creates
        .into_iter()
        .map(|child| child.wait_with_output().unwrap())
        .collect();
    let ids: Vec<_> = creates
        .into_iter()
        .map(|out| {
            assert!(out.status.success(), "create: {out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        })
        .collect();
    let starts: Vec<_> = ids
        .iter()
        .map(|id| {
            r.cmd(&["task", "start", id, "--json"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let starts: Vec<_> = starts
        .into_iter()
        .map(|child| child.wait_with_output().unwrap())
        .collect();
    let tasks: Vec<_> = ids
        .into_iter()
        .zip(starts)
        .map(|(id, out)| {
            assert!(out.status.success(), "start: {out:?}");
            let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            (id, doc["worktree"].as_str().unwrap().into())
        })
        .collect();
    commit_tasks_together(&mut r, tasks);
}

#[test]
fn missing_index_names_its_path_and_a_v2_next_step() {
    let mut r = Repo::new();
    let (_, dir) = r.start();
    r.0 = dir;
    std::fs::write(r.0.join("file"), "content").unwrap();
    r.git(&["add", "file"]);
    let before = r.git(&["rev-parse", "HEAD"]);
    let index = std::path::PathBuf::from(r.git(&["rev-parse", "--absolute-git-dir"])).join("index");
    std::fs::remove_file(&index).unwrap();
    let out = r
        .cmd(&["commit", "-m", "message", "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains(index.to_str().unwrap()),
        "{doc}"
    );
    assert_eq!(doc["error"]["next"], "git status", "{doc}");
    r.git(&["status", "--short"]);
    assert_eq!(r.git(&["rev-parse", "HEAD"]), before);
    assert_eq!(std::fs::read(r.0.join("file")).unwrap(), b"content");
}

#[test]
fn task_message_edits_name_the_git_command() {
    let mut r = Repo::new();
    let (_, dir) = r.start();
    r.0 = dir;
    let before = r.git(&["rev-parse", "HEAD"]);
    let amend = r.cmd(&["amend", "-m", "subject"]).output().unwrap();
    assert!(!amend.status.success(), "{amend:?}");
    assert!(
        String::from_utf8_lossy(&amend.stderr).contains("not the last own Record"),
        "{amend:?}"
    );
    assert_eq!(r.git(&["rev-parse", "HEAD"]), before);
    let old_reword = r
        .cmd(&["change", "rewrite", "reword", "HEAD", "-m", "subject"])
        .output()
        .unwrap();
    assert!(!old_reword.status.success(), "{old_reword:?}");
    let said = String::from_utf8_lossy(&old_reword.stderr);
    assert!(
        said.contains("use stw reword")
            && said.contains("stw amend")
            && !said.contains("git commit"),
        "{said}"
    );
    assert_eq!(r.git(&["rev-parse", "HEAD"]), before);
}

#[test]
fn init_names_open_v1_changes_before_switching_storage() {
    let r = Repo::new();
    let old = r.git(&["rev-parse", "HEAD"]);
    r.git(&["update-ref", "-d", "refs/stw/v2/state"]);
    let created: serde_json::Value =
        serde_json::from_str(&r.run(&["change", "start", "--name", "legacy", "--json"])).unwrap();
    let id = created["change"]["id"].as_str().unwrap();
    let out = r.cmd(&["init"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains(id), "{out:?}");
    assert_eq!(r.git(&["rev-parse", "HEAD"]), old);
}

#[test]
fn resolved_rebase_moves_the_base_and_excludes_the_stream() {
    let mut r = Repo::new();
    std::fs::write(r.0.join("file"), "base").unwrap();
    r.git(&["add", "file"]);
    r.git(&["commit", "-m", "base"]);
    let old = r.git(&["rev-parse", "HEAD"]);
    let (id, dir) = r.start();
    let main = r.0.clone();
    r.0 = dir.clone();
    std::fs::write(r.0.join("file"), "ours").unwrap();
    r.run(&["commit", "-m", "own"]);
    r.0 = main;
    std::fs::write(r.0.join("file"), "stream").unwrap();
    r.git(&["commit", "-am", "upstream"]);
    let tip = r.git(&["rev-parse", "HEAD"]);
    r.0 = dir;
    let conflict = Command::new("git")
        .current_dir(&r.0)
        .args(["rebase", "main"])
        .output()
        .unwrap();
    assert!(!conflict.status.success());
    std::fs::write(r.0.join("file"), "resolved").unwrap();
    r.git(&["add", "file"]);
    let continued = Command::new("git")
        .current_dir(&r.0)
        .args(["rebase", "--continue"])
        .env("GIT_EDITOR", "true")
        .output()
        .unwrap();
    assert!(continued.status.success(), "{continued:?}");
    let replayed = r.git(&["rev-parse", "HEAD"]);
    std::fs::write(r.0.join("file"), "next").unwrap();
    r.run(&["commit", "-m", "after conflict"]);
    assert!(!r.contains(&id, &old));
    assert!(r.contains(&id, &tip));
    assert!(r.contains(&id, &replayed));
}

impl Repo {
    fn refuse_tip(&self, expected: &str) {
        let head = self.git(&["rev-parse", "HEAD"]);
        let state = self.git(&["rev-parse", "refs/stw/v2/state"]);
        let out = self.cmd(&["commit", "-m", "native"]).output().unwrap();
        assert!(!out.status.success(), "{out:?}");
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(text.contains(expected), "{out:?}");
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
        assert_eq!(self.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(self.git(&["rev-parse", "refs/stw/v2/state"]), state);
    }
}

#[test]
fn foreign_git_tip_and_interrupted_publication_are_not_local_work() {
    for interrupt in [false, true] {
        let mut r = Repo::new();
        let (_, first) = r.start();
        let (id, second) = r.start();
        r.0 = first;
        if interrupt {
            std::fs::write(r.0.join("file"), "first").unwrap();
            r.git(&["add", "file"]);
            let out = r
                .cmd(&["commit", "-m", "own"])
                .env("STW_UNDO_KILL_AT", "before-task-record")
                .output()
                .unwrap();
            assert!(out.status.code().is_none(), "{out:?}");
        } else {
            r.git(&["commit", "--allow-empty", "-m", "external owner"]);
        }
        let foreign = r.git(&["rev-parse", "HEAD"]);
        r.0 = second;
        r.git(&["checkout", "--detach", &foreign]);
        std::fs::write(r.0.join("file"), "second").unwrap();
        r.git(&["add", "file"]);
        r.refuse_tip("HEAD reflog");
        assert!(!r.contains(&id, &foreign));
    }
}

#[test]
fn undo_then_external_commit_is_a_local_replacement() {
    let mut r = Repo::new();
    let (id, dir) = r.start();
    r.0 = dir;
    std::fs::write(r.0.join("file"), "first").unwrap();
    r.git(&["add", "file"]);
    r.run(&["commit", "-m", "own"]);
    let old = r.git(&["rev-parse", "HEAD"]);
    r.run(&["undo"]);
    r.git(&["add", "file"]);
    r.git(&["commit", "-m", "external replacement"]);
    let replacement = r.git(&["rev-parse", "HEAD"]);
    std::fs::write(r.0.join("file"), "next").unwrap();
    r.run(&["commit", "-m", "next"]);
    assert!(!r.contains(&id, &old));
    assert!(r.contains(&id, &replacement));
}

#[test]
fn missing_reflog_and_foreign_reset_are_not_ownership_evidence() {
    let mut r = Repo::new();
    let (_, one) = r.start();
    let (_, two) = r.start();
    r.0 = one;
    r.git(&["commit", "--allow-empty", "-m", "external"]);
    let tip = r.git(&["rev-parse", "HEAD"]);
    r.0 = two;
    r.git(&["reset", "--hard", &tip]);
    std::fs::write(r.0.join("file"), "new").unwrap();
    r.git(&["add", "file"]);
    r.refuse_tip("HEAD reflog");
    r.git(&["reflog", "expire", "--expire=now", "HEAD"]);
    r.refuse_tip("HEAD reflog");
}

#[test]
fn pull_rebase_keeps_the_stream_outside_own_records() {
    let mut r = Repo::new();
    let (id, dir) = r.start();
    let old = r.git(&["rev-parse", "HEAD"]);
    let main = r.0.clone();
    std::fs::write(r.0.join("upstream"), "from stream").unwrap();
    r.git(&["add", "upstream"]);
    r.git(&["commit", "-m", "external"]);
    let upstream = r.git(&["rev-parse", "HEAD"]);
    r.0 = dir;
    std::fs::write(r.0.join("file"), "first").unwrap();
    r.git(&["add", "file"]);
    r.run(&["commit", "-m", "own"]);
    r.git(&["pull", "--rebase", main.to_str().unwrap(), "main"]);
    let replayed = r.git(&["rev-parse", "HEAD"]);
    std::fs::write(r.0.join("file"), "next").unwrap();
    r.run(&["commit", "-m", "native"]);
    assert!(!r.contains(&id, &old));
    assert!(r.contains(&id, &upstream));
    assert!(r.contains(&id, &replayed));
}

#[test]
fn cherry_pick_and_revert_are_local_git_work() {
    let mut r = Repo::new();
    let (id, dir) = r.start();
    std::fs::write(r.0.join("external"), "work").unwrap();
    r.git(&["add", "external"]);
    r.git(&["commit", "-m", "picked"]);
    let source = r.git(&["rev-parse", "HEAD"]);
    r.0 = dir;
    r.git(&["commit", "--allow-empty", "-m", "local"]);
    r.git(&["cherry-pick", &source]);
    let picked = r.git(&["rev-parse", "HEAD"]);
    r.git(&["revert", "--no-edit", &picked]);
    let reverted = r.git(&["rev-parse", "HEAD"]);
    std::fs::write(r.0.join("file"), "next").unwrap();
    r.git(&["add", "file"]);
    r.run(&["commit", "-m", "next"]);
    assert!(r.contains(&id, &picked));
    assert!(r.contains(&id, &reverted));
}

#[test]
fn soft_reset_with_extra_files_preserves_the_original_change() {
    let mut r = Repo::new();
    let (id, dir) = r.start();
    r.0 = dir;
    std::fs::write(r.0.join("file"), "first").unwrap();
    r.git(&["add", "file"]);
    r.run(&["commit", "-m", "first"]);
    let old = r.git(&["rev-parse", "HEAD"]);
    r.git(&["reset", "--soft", "HEAD^"]);
    std::fs::write(r.0.join("extra"), "extra").unwrap();
    r.git(&["add", "extra"]);
    r.git(&["commit", "-m", "squash and add"]);
    let replaced = r.git(&["rev-parse", "HEAD"]);
    std::fs::write(r.0.join("file"), "next").unwrap();
    r.run(&["commit", "-m", "next"]);
    assert!(r.contains(&id, &replaced));
    assert!(!r.contains(&id, &old));
}

#[test]
fn a_drop_with_missing_work_points_to_the_recorded_tip() {
    let mut r = Repo::new();
    let (_, dir) = r.start();
    r.0 = dir;
    for name in ["one", "two"] {
        std::fs::write(r.0.join(name), name).unwrap();
        r.git(&["add", name]);
        r.run(&["commit", "-m", name]);
    }
    let old = r.git(&["rev-parse", "HEAD"]);
    r.git(&["rebase", "--onto", "HEAD~2", "HEAD~1"]);
    std::fs::write(r.0.join("two"), "next").unwrap();
    r.refuse_tip(&old);
}

#[test]
fn replacing_a_record_with_unrelated_files_is_not_a_squash() {
    let mut r = Repo::new();
    let (_, dir) = r.start();
    r.0 = dir;
    std::fs::write(r.0.join("file"), "original").unwrap();
    r.git(&["add", "file"]);
    r.run(&["commit", "-m", "original"]);
    let old = r.git(&["rev-parse", "HEAD"]);
    r.git(&["reset", "--soft", "HEAD^"]);
    r.git(&["restore", "--staged", "file"]);
    std::fs::write(r.0.join("extra"), "extra").unwrap();
    r.git(&["add", "extra"]);
    r.git(&["commit", "-m", "replacement"]);
    r.git(&["add", "file"]);
    r.refuse_tip(&old);
}

#[test]
fn remote_replay_excludes_fetched_work_while_the_stream_lags() {
    for mode in ["rebase", "configured", "quiet", "explicit"] {
        let mut r = Repo::new();
        let (id, dir) = r.start();
        let old = r.git(&["rev-parse", "HEAD"]);
        r.git(&["branch", "upstream"]);
        r.git(&["switch", "upstream"]);
        std::fs::write(r.0.join("external"), "stream").unwrap();
        r.git(&["add", "external"]);
        r.git(&["commit", "-m", "external"]);
        let upstream = r.git(&["rev-parse", "HEAD"]);
        let main = r.0.clone();
        r.0 = dir;
        r.git(&["remote", "add", "origin", main.to_str().unwrap()]);
        r.git(&[
            "config",
            "remote.origin.fetch",
            "+refs/heads/upstream:refs/remotes/origin/main",
        ]);
        r.git(&["config", "branch.main.remote", "origin"]);
        r.git(&["config", "branch.main.merge", "refs/heads/upstream"]);
        std::fs::write(r.0.join("file"), "first").unwrap();
        r.git(&["add", "file"]);
        r.run(&["commit", "-m", "own"]);
        match mode {
            "configured" => {
                r.git(&["config", "pull.rebase", "true"]);
                r.git(&["pull", "origin", "upstream"]);
            }
            "explicit" => {
                r.git(&["pull", "--rebase", "origin", "upstream"]);
            }
            "quiet" => {
                r.git(&["pull", "-q", "--rebase", "origin", "upstream"]);
            }
            _ => {
                r.git(&["fetch", "origin"]);
                r.git(&["rebase", "origin/main"]);
            }
        }
        let replayed = r.git(&["rev-parse", "HEAD"]);
        std::fs::write(r.0.join("file"), "next").unwrap();
        r.run(&["commit", "-m", "after replay"]);
        assert_eq!(r.git(&["rev-parse", "main"]), old);
        assert!(r.contains(&id, &upstream));
        assert!(
            !r.contains(&id, &old),
            "{mode} attributed the Stream to the Task"
        );
        assert!(r.contains(&id, &replayed));
    }
}

#[test]
fn unrecorded_rebase_target_and_fast_forward_cherry_pick_are_refused() {
    for mode in ["task", "branch", "ff"] {
        let mut r = Repo::new();
        let (owner, first) = r.start();
        let (other, second) = r.start();
        r.0 = first;
        std::fs::write(r.0.join("foreign"), "owner").unwrap();
        r.git(&["add", "foreign"]);
        r.git(&["commit", "-m", "external owner"]);
        let foreign = r.git(&["rev-parse", "HEAD"]);
        let checkout = r.0.clone();
        r.0 = second;
        if mode != "ff" {
            r.git(&["commit", "--allow-empty", "-m", "local"]);
            if mode == "branch" {
                r.git(&["branch", "foreign", &foreign]);
                r.git(&["rebase", "foreign"]);
            } else {
                r.git(&["rebase", &foreign]);
            }
        } else {
            r.git(&["cherry-pick", "--ff", &foreign]);
        }
        std::fs::write(r.0.join("file"), "next").unwrap();
        r.git(&["add", "file"]);
        r.refuse_tip(if mode != "ff" {
            "rebase target"
        } else {
            "fast-forward"
        });
        assert!(!r.contains(&other, &foreign));
        r.0 = checkout;
        std::fs::write(r.0.join("foreign"), "more").unwrap();
        r.run(&["commit", "-m", "own"]);
        assert!(r.contains(&owner, &foreign));
    }
}

#[test]
fn a_foreign_record_names_its_owning_task() {
    let mut repo = Repo::new();
    let (owner, first) = repo.start();
    let (_, second) = repo.start();
    repo.0 = first;
    std::fs::write(repo.0.join("foreign"), "owner").unwrap();
    repo.git(&["add", "foreign"]);
    repo.run(&["commit", "-m", "owner"]);
    let foreign = repo.git(&["rev-parse", "HEAD"]);
    repo.0 = second;
    repo.git(&["checkout", "--detach", &foreign]);
    std::fs::write(repo.0.join("own"), "next").unwrap();
    repo.git(&["add", "own"]);
    let out = repo.cmd(&["commit", "-m", "next"]).output().unwrap();
    assert!(!out.status.success());
    let message = String::from_utf8_lossy(&out.stderr);
    assert!(message.contains(&owner), "{message}");
    assert!(message.contains(&foreign), "{message}");
}
