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
