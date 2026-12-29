//! `stw … | head -1`: a reader of the output that has gone ends the output, not the command. No panic, no message, the
//! exit code of the command's own result; a write command finishes its work. The exceptions are the commands whose work
//! is the delivery: `watch` (and `message read`, tested in `message.rs`) exit 1 and give the same again later.
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::changes::change::{fixture, git, json as change, start};

fn stw(dir: &Path, args: &[&str]) -> Command {
    assert!(dir.is_absolute(), "unconfined");
    let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
    command
        .current_dir(dir)
        .env_remove("STW_ACTOR")
        .env_remove("STW_MODEL")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .args(args);
    command
}

/// The writing end of a pipe that nobody reads.
fn gone() -> Stdio {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    writer.into()
}

fn unread(dir: &Path, args: &[&str]) -> Output {
    stw(dir, args).stdout(gone()).output().unwrap()
}

/// Exit code `code`, and nothing about the output on standard error.
fn assert_quiet(out: &Output, code: i32) {
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{out:?}");
}

fn finish(mut child: Child) -> Output {
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            child.kill().unwrap();
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

#[test]
fn a_reader_that_has_gone_leaves_the_exit_code_and_says_nothing() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    for args in [
        &["change", "list"] as &[&str],
        &["change", "list", "--json"],
        &["review", "status", &id],
        &["review", "status", &id, "--json"],
        &["status"],
        &["status", "--json"],
        &["oplog"],
        &["--help"],
    ] {
        let read = stw(&fx.path, args).output().unwrap();
        let code = read.status.code().unwrap();
        let out = unread(&fx.path, args);
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(stderr, String::from_utf8_lossy(&read.stderr), "{args:?}");
    }
}

#[test]
fn a_reader_that_leaves_in_a_long_output_ends_it_quietly() {
    let fx = fixture();
    // more than a pipe holds, so that stw is still writing when the reader leaves
    let body = "a line of a long message\n".repeat(150);
    for _ in 0..24 {
        let args = [
            "message", "send", "--as", "claude-1", "--to", "codex-1", "-m", &body,
        ];
        let out = stw(&fx.path, &args).output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    for extra in [&[] as &[&str], &["--json"]] {
        let args = [&["message", "list", "--as", "codex-1"], extra].concat();
        let whole = stw(&fx.path, &args).output().unwrap();
        assert!(whole.stdout.len() > 70_000, "{}", whole.stdout.len());
        let mut child = stw(&fx.path, &args).spawn().unwrap();
        let mut reader = BufReader::with_capacity(16, child.stdout.take().unwrap());
        let mut first = [0u8; 16];
        std::io::Read::read_exact(&mut reader, &mut first).unwrap();
        drop(reader);
        assert_quiet(&finish(child), 0);
    }
}

#[test]
fn a_write_command_without_a_reader_does_all_its_work() {
    let fx = fixture();
    let mut command = stw(&fx.path, &["change", "start", "--name", "unread"]);
    command.env("STW_ACTOR", "author-1").stdout(gone());
    assert_quiet(&command.output().unwrap(), 0);
    let listed = change(&fx.path, &["list"], 0);
    let changes = listed["data"]["items"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{listed}");
    let id = changes[0]["id"].as_str().unwrap();
    let worktrees = git(&fx.path, &["worktree", "list", "--porcelain"]);
    assert!(worktrees.contains(id), "{worktrees}");
}

#[test]
fn a_closed_error_output_leaves_the_exit_code() {
    let fx = fixture();
    for (args, code) in [
        (&["change", "save", "ZZZZZZZZ"] as &[&str], 2),
        (&["watch", "--changes"], 2),
    ] {
        let out = stw(&fx.path, args).stderr(gone()).output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        let both = stw(&fx.path, args)
            .stdout(gone())
            .stderr(gone())
            .status()
            .unwrap();
        assert_eq!(both.code(), Some(code), "{args:?}: {both:?}");
    }
}

/// Only a reader that has gone is quiet: a full disk stays a failure.
#[cfg(target_os = "linux")]
#[test]
fn an_output_that_cannot_be_written_stays_a_failure() {
    let fx = fixture();
    let full = || {
        std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap()
    };
    let out = stw(&fx.path, &["change", "list"])
        .stdout(full())
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("failed printing to stdout"), "{stderr}");
}

#[test]
fn a_watcher_without_a_reader_ends_quietly_and_keeps_the_events() {
    let fx = fixture();
    start(&fx.path);
    let dir = fx.path.parent().unwrap().join("closed-output-once");
    let dir = dir.to_str().unwrap();
    let once = ["watch", "--changes", "--once", "--state-dir", dir];
    assert_quiet(&unread(&fx.path, &once), 1);
    let again = stw(&fx.path, &once).output().unwrap();
    assert_eq!(again.status.code(), Some(0), "{again:?}");
    let event: Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(event["schema_version"], 5);
    assert_eq!(event["command"], "watch");
    assert_eq!(event["outcome"], "listed");
    assert_eq!(event["data"]["kind"], "snapshot");
    // the status has nothing to deliver later: its exit code is its answer
    let status = ["watch", "--status", "--state-dir", dir];
    let read = stw(&fx.path, &status).output().unwrap();
    let code = read.status.code().unwrap();
    assert_quiet(&unread(&fx.path, &status), code);
}

#[test]
fn a_stream_ends_at_the_next_event_after_its_reader_left() {
    let fx = fixture();
    let dir = fx.path.parent().unwrap().join("closed-output-stream");
    let dir = dir.to_str().unwrap();
    let args = ["watch", "--changes", "--stream", "--state-dir", dir];
    let mut child = stw(&fx.path, &args).spawn().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    drop(reader);
    assert!(first.contains("snapshot"), "{first:?}");
    start(&fx.path);
    assert_quiet(&finish(child), 1);
}

#[test]
fn raw_patch_ignores_a_closed_reader_but_reports_other_write_errors() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let lines = "one line of a long patch\n".repeat(65536);
    super::change::commit(&ws, "long", &lines, "long patch");
    change(&ws, &["save", &id], 0);
    let args = ["change", "diff", "--raw"];
    let mut child = stw(&ws, &args).spawn().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    drop(reader);
    assert!(first.starts_with("diff --git "), "{first:?}");
    assert_quiet(&finish(child), 0);
    assert_quiet(&unread(&ws, &args), 0);

    #[cfg(target_os = "linux")]
    {
        let full = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap();
        let out = stw(&ws, &args).stdout(full).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("cannot write patch"),
            "{out:?}"
        );
    }
}
