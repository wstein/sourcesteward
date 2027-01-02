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
    fn watch_tasks(&self, args: &[&str]) -> Vec<serde_json::Value> {
        let out = self
            .cmd(&["watch", "--tasks", "--json", "--state-dir"])
            .arg(self.1.path().join("task-cursor"))
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(|line| {
                let report: serde_json::Value = serde_json::from_str(line).unwrap();
                assert_eq!(report["command"], "watch");
                report["data"].clone()
            })
            .collect()
    }
}

fn interrupted_task_poll(
    repo: &Repo,
    workspace: bool,
    mode: &str,
) -> (std::path::PathBuf, Command) {
    let dir = repo.1.path().join(format!("pipe-{workspace}-{mode}"));
    let mut watch = repo.cmd(&["watch", "--tasks", mode, "--state-dir"]);
    watch.arg(&dir);
    if workspace {
        watch.arg("--workspace");
    }
    (dir, watch)
}

fn fail_task_output(watch: &mut Command) {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let out = watch
        .stdout(std::process::Stdio::from(writer))
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
}

#[test]
fn task_watch_replays_an_unconfirmed_first_inbox_after_a_closed_pipe() {
    let repo = Repo::new();
    for workspace in [true, false] {
        for mode in ["--json", "--human"] {
            let agent = format!("reader{}{}", workspace, &mode[2..]);
            repo.run(&["message", "send", "--to", &agent, "-m", "first inbox"]);
            let (dir, mut first) = interrupted_task_poll(&repo, workspace, mode);
            fail_task_output(first.args(["--for", &agent, "--once"]));
            let journal = std::fs::read_to_string(dir.join("journal.jsonl")).unwrap();
            assert!(journal.contains("first inbox"), "{journal}");
            let (_, mut retry) = interrupted_task_poll(&repo, workspace, mode);
            let result = retry
                .args([
                    "--for",
                    &agent,
                    "--until-event",
                    "message-posted",
                    "--timeout",
                    "1s",
                ])
                .output()
                .unwrap();
            assert!(
                result.status.success()
                    && String::from_utf8_lossy(&result.stdout).contains("first inbox"),
                "{workspace} {mode} {result:?}"
            );
        }
    }
}

#[test]
fn task_watch_reprints_unconfirmed_messages_without_a_state_file() {
    let repo = Repo::new();
    for workspace in [false, true] {
        let agent = format!("lost{workspace}");
        repo.run(&["message", "send", "--to", &agent, "-m", "never printed"]);
        let (dir, mut first) = interrupted_task_poll(&repo, workspace, "--json");
        fail_task_output(first.args(["--for", &agent, "--once"]));
        assert!(std::fs::read_to_string(dir.join("journal.jsonl"))
            .unwrap()
            .contains("never printed"));
        std::fs::remove_file(dir.join("state.json")).unwrap();
        let retry = || {
            let (_, mut watch) = interrupted_task_poll(&repo, workspace, "--json");
            let result = watch.args(["--for", &agent, "--once"]).output().unwrap();
            assert!(result.status.success(), "{result:?}");
            String::from_utf8(result.stdout).unwrap()
        };
        let printed = retry();
        assert!(printed.contains("never printed"), "{workspace}: {printed}");
        assert!(retry().is_empty());
    }
}

#[test]
fn task_watch_repeats_unconfirmed_task_steps_without_a_state_file() {
    let repo = Repo::new();
    for workspace in [false, true] {
        let watch = || {
            let (_, mut watch) = interrupted_task_poll(&repo, workspace, "--json");
            watch.arg("--once");
            watch
        };
        assert!(watch().output().unwrap().status.success());
        repo.run(&["task", "create", "never printed step"]);
        let (dir, mut broken) = interrupted_task_poll(&repo, workspace, "--json");
        fail_task_output(broken.arg("--once"));
        assert!(std::fs::read_to_string(dir.join("journal.jsonl"))
            .unwrap()
            .contains("never printed step"));
        std::fs::remove_file(dir.join("state.json")).unwrap();
        let printed = watch().output().unwrap();
        assert!(printed.status.success(), "{printed:?}");
        let printed = String::from_utf8(printed.stdout).unwrap();
        assert!(
            printed.contains("task-created") && printed.contains("never printed step"),
            "{workspace}: {printed}"
        );
        assert!(!printed.contains("task-snapshot"), "{workspace}: {printed}");
        assert!(watch().output().unwrap().stdout.is_empty());
    }
}

#[test]
fn task_watch_repeats_news_again_when_the_repeat_itself_is_interrupted() {
    let repo = Repo::new();
    for workspace in [false, true] {
        let agent = format!("twice{workspace}");
        repo.run(&["message", "send", "--to", &agent, "-m", "twice unheard"]);
        let (dir, mut first) = interrupted_task_poll(&repo, workspace, "--json");
        fail_task_output(first.args(["--for", &agent, "--once"]));
        std::fs::remove_file(dir.join("state.json")).unwrap();
        let (_, mut repeat) = interrupted_task_poll(&repo, workspace, "--json");
        fail_task_output(repeat.args(["--for", &agent, "--once"]));
        let (_, mut last) = interrupted_task_poll(&repo, workspace, "--json");
        let last = last.args(["--for", &agent, "--once"]).output().unwrap();
        assert!(
            last.status.success()
                && String::from_utf8_lossy(&last.stdout).contains("twice unheard"),
            "{workspace}: {last:?}"
        );
    }
}

#[test]
fn task_watch_rejects_another_reader_before_printing_pending_events() {
    let repo = Repo::new();
    let task = repo.run(&["task", "create", "alternate selection"]);
    for workspace in [false, true] {
        for mode in ["--json", "--human"] {
            let agent = format!("owner{}{}", workspace, &mode[2..]);
            let (dir, mut initial) = interrupted_task_poll(&repo, workspace, mode);
            assert!(initial
                .args(["--for", &agent, "--once"])
                .output()
                .unwrap()
                .status
                .success());
            repo.run(&["message", "send", "--to", &agent, "-m", "private pending"]);
            let (_, mut broken) = interrupted_task_poll(&repo, workspace, mode);
            fail_task_output(broken.args(["--for", &agent, "--once"]));
            let before = std::fs::read(dir.join("state.json")).unwrap();
            for selection in [
                &["--for", "different"][..],
                &["--for", &agent, "--task", &task][..],
            ] {
                let (_, mut wrong) = interrupted_task_poll(&repo, workspace, mode);
                let refused = wrong.args(selection).arg("--once").output().unwrap();
                assert!(
                    !refused.status.success()
                        && !String::from_utf8_lossy(&refused.stdout).contains("private pending"),
                    "{workspace} {mode} {refused:?}"
                );
                assert_eq!(before, std::fs::read(dir.join("state.json")).unwrap());
            }
            let (_, mut original) = interrupted_task_poll(&repo, workspace, mode);
            let delivered = original.args(["--for", &agent, "--once"]).output().unwrap();
            assert!(
                delivered.status.success()
                    && String::from_utf8_lossy(&delivered.stdout).contains("private pending"),
                "{delivered:?}"
            );
        }
    }
}

#[test]
fn task_watch_distinguishes_a_module_named_like_the_workspace_root() {
    let repo = Repo::new();
    let source = Repo::new();
    let sub = task_module(&repo, source.0.to_str().unwrap(), "repo");
    register_module(&repo, "repo");
    let watch = || repo.watch_tasks(&["--workspace", "--for", "reader", "--once"]);
    let first = watch();
    assert_eq!(first.len(), 2, "{first:?}");
    assert!(
        first.iter().all(|e| e["kind"] == "task-snapshot"),
        "{first:?}"
    );
    assert_ne!(first[0]["repo"], first[1]["repo"]);
    assert_ne!(first[0]["id"], first[1]["id"]);
    let admin = sub.join(".git");
    let saved = sub.join("unavailable");
    std::fs::rename(&admin, &saved).unwrap();
    std::fs::write(&admin, "gitdir: missing\n").unwrap();
    let errors = watch();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0]["repo"], first[1]["repo"]);
    assert_eq!(errors[0]["kind"], "watch-error");
    std::fs::rename(&saved, &admin).unwrap();
    let recovery = watch();
    assert_eq!(recovery.len(), 1, "{recovery:?}");
    assert_eq!(recovery[0]["repo"], first[1]["repo"]);
    assert_eq!(recovery[0]["kind"], "watch-recovered");
    for (path, text) in [(&repo.0, "root body"), (&sub, "child body")] {
        let out = repo
            .cmd(&["message", "send", "--to", "reader", "-m", text])
            .current_dir(path)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    let events = watch();
    assert_eq!(events.len(), 2, "{events:?}");
    for (i, text) in ["root body", "child body"].iter().enumerate() {
        assert_eq!(events[i]["repo"], first[i]["repo"]);
        assert_eq!(events[i]["details"]["detail"]["text"], *text);
    }
    assert!(watch().is_empty());
    std::fs::remove_file(repo.1.path().join("task-cursor/state.json")).unwrap();
    assert_eq!(watch(), events);
    assert!(watch().is_empty());
}

#[test]
fn task_watch_reports_new_messages_once_and_waits_for_a_task_message() {
    let repo = Repo::new();
    let task = repo.run(&["task", "create", "delivery"]);
    let send = |text: &str| {
        repo.run(&[
            "message", "send", "--to", "reader", "--task", &task, "-m", text,
        ])
    };
    send("before");
    assert_eq!(repo.watch_tasks(&["--once"]).len(), 1);
    send("after");
    let lines = repo.watch_tasks(&["--once"]);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["kind"], "message-posted");
    assert_eq!(lines[0]["details"]["detail"]["task"], task);
    assert_eq!(lines[0]["details"]["detail"]["text"], "after");
    assert!(repo.watch_tasks(&["--once"]).is_empty());
    send("wake");
    let wake = repo.watch_tasks(&[
        "--until-event",
        &format!("message-posted:{task}"),
        "--timeout",
        "2s",
    ]);
    assert_eq!(wake[0]["details"]["detail"]["text"], "wake");
}

#[test]
fn task_watch_for_keeps_own_finish_and_addressed_messages_only() {
    let repo = Repo::new();
    let send = |to: &str, body: &str| repo.run(&["message", "send", "--to", to, "-m", body]);
    send("starter", "waiting");
    send("unrelated", "other");
    let first = repo.watch_tasks(&["--once", "--for", "starter"]);
    assert_eq!(first.len(), 2, "{first:?}");
    assert_eq!(first[1]["details"]["detail"]["text"], "waiting");
    let own = repo.run(&["task", "create", "own"]);
    let info: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &own, "--json"])).unwrap();
    let cwd = std::path::Path::new(info["worktree"].as_str().unwrap());
    repo.git(&[
        "-C",
        cwd.to_str().unwrap(),
        "commit",
        "--allow-empty",
        "-m",
        "own work",
    ]);
    assert!(repo
        .cmd(&["task", "finish"])
        .current_dir(cwd)
        .output()
        .unwrap()
        .status
        .success());
    repo.run(&["task", "save", &own]);
    let other = repo.run(&["task", "create", "different"]);
    assert!(repo
        .cmd(&["task", "start", &other])
        .env("STW_ACTOR", "unrelated")
        .output()
        .unwrap()
        .status
        .success());
    send("unrelated", "ignore");
    send("starter", "now");
    let events = repo.watch_tasks(&["--once", "--for", "starter"]);
    let mut kinds = Vec::new();
    for event in &events {
        if event["kind"] == "message-posted" {
            assert_eq!(event["details"]["detail"]["text"], "now");
        } else {
            assert_eq!(event["details"]["task"], own, "{event}");
        }
        kinds.push(event["kind"].as_str().unwrap());
    }
    assert_eq!(
        kinds,
        [
            "task-started",
            "task-holder-changed",
            "task-finished",
            "task-holder-changed",
            "task-saved",
            "message-posted"
        ]
    );
    assert!(repo.watch_tasks(&["--once", "--for", "starter"]).is_empty());
    assert!(!repo
        .cmd(&[
            "watch",
            "--tasks",
            "--once",
            "--for",
            "unrelated",
            "--state-dir"
        ])
        .arg(repo.1.path().join("task-cursor"))
        .output()
        .unwrap()
        .status
        .success());
}

fn task_module(repo: &Repo, source: &str, name: &str) -> std::path::PathBuf {
    repo.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        source,
        name,
    ]);
    repo.git(&["commit", "-m", "workspace"]);
    repo.git(&["-C", name, "config", "user.name", "Example"]);
    repo.git(&["-C", name, "config", "user.email", "example@example.test"]);
    repo.0.join(name)
}

fn register_module(repo: &Repo, name: &str) {
    repo.git(&[
        "-C",
        name,
        "fetch",
        "origin",
        "refs/stw/v2/state:refs/stw/v2/state",
    ]);
}

#[test]
fn task_watch_workspace_keeps_each_repository_cursor_through_a_read_error() {
    let repo = Repo::new();
    let sub = task_module(&repo, "./", "module");
    let in_sub = |args: &[&str]| {
        let out = repo.cmd(args).current_dir(&sub).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let watch = || repo.watch_tasks(&["--workspace", "--once"]);
    let first = watch();
    assert_eq!(first.len(), 2, "{first:?}");
    assert!(
        first
            .iter()
            .any(|e| e["kind"] == "watch-error" && e["repo"] == "module"),
        "{first:?}"
    );
    assert!(
        first
            .iter()
            .any(|e| e["kind"] == "task-snapshot" && e["repo"] == "."),
        "{first:?}"
    );
    let root_task = repo.run(&["task", "create", "root before repair"]);
    let next = watch();
    assert!(
        next.iter()
            .any(|e| e["repo"] == "." && e["details"]["task"] == root_task),
        "{next:?}"
    );
    register_module(&repo, "module");
    assert!(watch()
        .iter()
        .any(|e| e["kind"] == "task-snapshot" && e["repo"] == "module"));
    let sub_task = in_sub(&["task", "create", "child"]);
    let module_git = sub.join(".git");
    let parked = sub.join("broken");
    std::fs::rename(&module_git, &parked).unwrap();
    std::fs::write(&module_git, "gitdir: missing\n").unwrap();
    repo.run(&[
        "message",
        "send",
        "--to",
        "other",
        "-m",
        "root still active",
    ]);
    let broken = watch();
    assert!(
        broken
            .iter()
            .any(|e| e["kind"] == "watch-error" && e["repo"] == "module"),
        "{broken:?}"
    );
    assert!(
        broken
            .iter()
            .any(|e| e["kind"] == "message-posted" && e["repo"] == "."),
        "{broken:?}"
    );
    std::fs::rename(&parked, &module_git).unwrap();
    let later = watch();
    assert!(
        later
            .iter()
            .any(|e| e["repo"] == "module" && e["details"]["task"] == sub_task),
        "{later:?}"
    );
    assert!(later.iter().all(|e| e["repo"] == "module"), "{later:?}");
    assert!(watch().is_empty());
    std::fs::remove_file(repo.1.path().join("task-cursor/state.json")).unwrap();
    // Every journalled message and Task step comes again, in journal order.
    let news: Vec<_> = [next, broken, later]
        .concat()
        .into_iter()
        .filter(|e| e["kind"] == "message-posted" || e["kind"] == "task-created")
        .collect();
    assert_eq!(news.len(), 3, "{news:?}");
    assert_eq!(watch(), news);
    assert!(watch().is_empty());
}

#[test]
fn task_watch_human_names_the_task_and_the_message_participants() {
    let repo = Repo::new();
    let watch = || {
        let out = repo
            .cmd(&["watch", "--tasks", "--once", "--human", "--state-dir"])
            .arg(repo.1.path().join("human"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    watch();
    let id = repo.run(&["task", "create", "blue lantern"]);
    repo.run(&[
        "message",
        "send",
        "--to",
        "reader",
        "--task",
        &id,
        "-m",
        "line one\nline two",
    ]);
    let text = watch();
    let task = text
        .lines()
        .find(|line| line.contains("task-created"))
        .unwrap();
    assert!(
        task.contains(&id) && task.contains("blue lantern"),
        "{text}"
    );
    let msg = text
        .lines()
        .find(|line| line.contains("message-posted"))
        .unwrap();
    for field in ["starter", "reader", "line one", "line two", &id] {
        assert!(msg.contains(field), "{text}");
    }
    assert_eq!(text.lines().count(), 2, "{text}");
}

#[test]
fn task_watch_waits_for_existing_and_live_messages_and_resumes_after_a_stop() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    let repo = Repo::new();
    for mode in ["--human", "--json"] {
        let watch = |agent: &str| {
            let mut command = repo.cmd(&["watch", "--tasks", mode, "--for", agent, "--state-dir"]);
            command.arg(repo.1.path().join(format!("{agent}{mode}")));
            command
        };
        let send =
            |agent: &str, body: &str| repo.run(&["message", "send", "--to", agent, "-m", body]);
        let wait = ["--until-event", "message-posted", "--timeout", "120s"];
        let early = format!("early{}", &mode[2..]);
        send(&early, "before-wait");
        let before = watch(&early).args(wait).output().unwrap();
        assert!(
            before.status.success()
                && String::from_utf8_lossy(&before.stdout).contains("before-wait"),
            "{before:?}"
        );

        let agent = format!("live{}", &mode[2..]);
        let mut child = watch(&agent)
            .args(wait)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Seeing the first snapshot proves that the initial inbox scan has returned.
        let mut first = String::new();
        BufReader::new(child.stdout.as_mut().unwrap())
            .read_line(&mut first)
            .unwrap();
        assert!(first.contains("task-snapshot"), "{first}");
        send(&agent, "during-wait");
        let during = child.wait_with_output().unwrap();
        assert!(
            during.status.success()
                && String::from_utf8_lossy(&during.stdout).contains("during-wait"),
            "{during:?}"
        );

        // Stop after the first visible delivery. It may be replayed, but the
        // next pending messages must arrive even when the process was killed.
        let mut stream = watch(&agent)
            .args(["--stream", "--max-idle", "120s"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        send(&agent, "stop-here");
        let mut line = String::new();
        BufReader::new(stream.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(line.contains("stop-here"), "{line}");
        stream.kill().unwrap();
        stream.wait().unwrap();
        for body in ["after-stop-a", "after-stop-b"] {
            send(&agent, body);
        }
        let restart = watch(&agent).arg("--once").output().unwrap();
        assert!(restart.status.success(), "{restart:?}");
        let lines = String::from_utf8(restart.stdout).unwrap();
        for body in ["after-stop-a", "after-stop-b"] {
            assert!(lines.contains(body), "{lines}");
        }
    }
}

#[test]
fn task_watch_workspace_delivers_the_whole_batch_to_one_reader() {
    let repo = Repo::new();
    let module = task_module(&repo, "./", "module");
    register_module(&repo, "module");
    for mode in ["--json", "--human"] {
        let agent = format!("reader{}", &mode[2..]);
        let read = || {
            let out = repo
                .cmd(&[
                    "watch",
                    "--tasks",
                    "--workspace",
                    "--once",
                    mode,
                    "--for",
                    &agent,
                    "--state-dir",
                ])
                .arg(repo.1.path().join(&agent))
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        let first = read();
        assert_eq!(
            first
                .lines()
                .filter(|line| line.contains("task-snapshot"))
                .count(),
            2,
            "{first}"
        );
        let mut expected = Vec::new();
        for (dir, name) in [(&repo.0, "."), (&module, "module")] {
            let item = repo
                .cmd(&["task", "create", name, "--start", "--json"])
                .current_dir(dir)
                .env("STW_ACTOR", &agent)
                .output()
                .unwrap();
            assert!(item.status.success(), "{item:?}");
            let task: serde_json::Value = serde_json::from_slice(&item.stdout).unwrap();
            let id = task["id"].as_str().unwrap();
            expected.push((name, "task-started", id.to_owned()));
            for n in 1..=2 {
                let body = format!("body-{name}-{n}");
                let sent = repo
                    .cmd(&["message", "send", "--to", &agent, "--task", id, "-m", &body])
                    .current_dir(dir)
                    .output()
                    .unwrap();
                assert!(sent.status.success(), "{sent:?}");
                expected.push((name, "message-posted", body));
            }
        }
        let lines = read();
        for (name, kind, key) in expected {
            assert!(
                lines.lines().any(|line| {
                    if mode == "--human" {
                        return line.split_whitespace().nth(1) == Some(name)
                            && line.contains(kind)
                            && line.contains(&key);
                    }
                    let row: serde_json::Value = serde_json::from_str(line).unwrap();
                    let event = &row["data"];
                    event["repo"] == name
                        && event["kind"] == kind
                        && (event["details"]["task"] == key
                            || event["details"]["detail"]["text"] == key)
                }),
                "{name} {kind} {key}: {lines}"
            );
        }
        assert!(read().is_empty());
    }
}

#[test]
fn task_watch_workspace_from_task_checkout_resumes_the_main_cursor() {
    let repo = Repo::new();
    let sub = task_module(&repo, "./", "module");
    register_module(&repo, "module");
    let id = repo.run(&["task", "create", "linked"]);
    let info: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &id, "--json"])).unwrap();
    let watch = |path: &std::path::Path, args: &[&str]| {
        let out = repo
            .cmd(&["watch", "--tasks", "--workspace", "--json"])
            .current_dir(path)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(watch(&repo.0, &["--once"]).lines().count(), 2);
    assert!(repo
        .cmd(&["message", "send", "--to", "reader", "-m", "module news"])
        .current_dir(sub)
        .output()
        .unwrap()
        .status
        .success());
    let events = watch(
        std::path::Path::new(info["worktree"].as_str().unwrap()),
        &["--until-event", "message-posted", "--timeout", "1s"],
    );
    assert_eq!(events.lines().count(), 1, "{events}");
    assert!(events.contains("module news"));
    assert!(watch(&repo.0, &["--once"]).is_empty());
}

#[test]
fn task_watch_workspace_reports_removed_and_empty_modules() {
    let repo = Repo::new();
    let sub = task_module(&repo, "./", "module");
    register_module(&repo, "module");
    let watch = || repo.watch_tasks(&["--workspace", "--once"]);
    assert_eq!(watch().len(), 2);
    let away = repo.1.path().join("away");
    for empty in [false, true] {
        std::fs::rename(&sub, &away).unwrap();
        if empty {
            std::fs::create_dir(&sub).unwrap();
        }
        let missing = watch();
        assert_eq!(missing.len(), 1, "{missing:?}");
        assert_eq!(missing[0]["kind"], "watch-error");
        assert_eq!(missing[0]["repo"], "module");
        assert!(watch().is_empty());
        if empty {
            std::fs::remove_dir(&sub).unwrap();
        }
        std::fs::rename(&away, &sub).unwrap();
        assert_eq!(watch()[0]["kind"], "watch-recovered");
    }
}

#[test]
fn task_watch_workspace_only_reports_changed_errors_until_recovery() {
    let repo = Repo::new();
    let sub = task_module(&repo, "./", "module");
    let watch = || repo.watch_tasks(&["--workspace", "--once"]);
    assert_eq!(watch().len(), 2);
    assert!(watch().is_empty());
    let mut child = repo
        .cmd(&[
            "watch",
            "--tasks",
            "--workspace",
            "--stream",
            "--max-idle",
            "2s",
            "--state-dir",
        ])
        .arg(repo.1.path().join("task-cursor"))
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > limit {
            child.kill().unwrap();
            panic!("repeated errors reset idle");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(child.wait_with_output().unwrap().stdout.is_empty());
    std::fs::rename(&sub, repo.1.path().join("away")).unwrap();
    assert_eq!(watch()[0]["kind"], "watch-error");
    assert!(watch().is_empty());
}

#[test]
fn task_watch_workspace_named_wait_honors_the_current_holder() {
    let repo = Repo::new();
    task_module(&repo, "./", "module");
    register_module(&repo, "module");
    let out = repo
        .cmd(&["task", "create", "existing", "--start", "--json"])
        .current_dir(repo.0.join("module"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let info: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let id = info["id"].as_str().unwrap();
    for agent in ["starter", "observer"] {
        let result = repo
            .cmd(&[
                "watch",
                "--tasks",
                "--workspace",
                "--for",
                agent,
                "--until-event",
                &format!("task-started:{id}"),
                "--timeout",
                "1s",
                "--state-dir",
            ])
            .arg(repo.1.path().join(agent))
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(if agent == "starter" { 0 } else { 4 }),
            "{result:?}"
        );
    }
}

#[test]
fn task_watch_filtered_replay_keeps_seen_messages() {
    let repo = Repo::new();
    let task = repo.run(&["task", "create", "watch"]);
    let other = repo.run(&["task", "create", "excluded"]);
    let watch = || repo.watch_tasks(&["--task", &task, "--once"]);
    repo.run(&[
        "message", "send", "--to", "reader", "--task", &task, "-m", "old",
    ]);
    watch();
    repo.run(&[
        "message", "send", "--to", "reader", "--task", &other, "-m", "other",
    ]);
    assert!(watch().is_empty());
    repo.run(&[
        "message", "send", "--to", "reader", "--task", &task, "-m", "current",
    ]);
    let current = watch();
    assert_eq!(current.len(), 1, "{current:?}");
    assert_eq!(current[0]["details"]["detail"]["text"], "current");
    std::fs::remove_file(repo.1.path().join("task-cursor/state.json")).unwrap();
    let replay = watch();
    assert_eq!(replay, current);
    assert!(watch().is_empty());
}

#[test]
fn task_watch_reports_loss_of_a_claim_to_its_previous_holder() {
    let repo = Repo::new();
    let task = repo.run(&["task", "create", "release"]);
    repo.run(&["task", "start", &task]);
    let filtered = || repo.watch_tasks(&["--for", "starter", "--once"]);
    filtered();

    // A normal Finish also records the actor in its proof. Remove just
    // the claim in a private State tree to isolate the previous holder.
    let state = "refs/stw/v2/state";
    let tip = repo.git(&["rev-parse", state]);
    let index = repo.1.path().join("release-index");
    let staged = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo.0)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    staged(&["read-tree", &tip]);
    staged(&[
        "update-index",
        "--force-remove",
        &format!("claims/{task}.json"),
    ]);
    let tree = staged(&["write-tree"]);
    let next = repo.git(&["commit-tree", &tree, "-p", &tip, "-m", "release claim"]);
    repo.git(&["update-ref", state, &next, &tip]);
    let events = filtered();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["kind"], "task-holder-changed");
    assert_eq!(events[0]["details"]["previous_holder"], "starter");
}

#[test]
fn task_watch_workspace_keeps_legacy_namesake_positions() {
    let repo = Repo::new();
    let source = Repo::new();
    let sub = task_module(&repo, source.0.to_str().unwrap(), "repo");
    register_module(&repo, "repo");
    let watch = || repo.watch_tasks(&["--workspace", "--once"]);
    assert_eq!(watch().len(), 2);
    let path = repo.1.path().join("task-cursor/state.json");
    let mut state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let cursors = state["task_repos"].as_object_mut().unwrap();
    let root = cursors.remove(".").unwrap();
    let child = cursors.remove("repo").unwrap();
    cursors.insert("repo".into(), root);
    cursors.insert("./repo".into(), child);
    std::fs::write(&path, serde_json::to_vec(&state).unwrap()).unwrap();
    for dir in [&repo.0, &sub] {
        let out = repo
            .cmd(&["message", "send", "--to", "reader", "-m", "after upgrade"])
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    let events = watch();
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(events.iter().all(|e| e["kind"] == "message-posted"));
    assert!(watch().is_empty());
}
