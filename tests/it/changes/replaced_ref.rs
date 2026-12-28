//! A ref is replaced by a rename, and a listing of its folder can miss it while that happens. A whole id names its
//! record all the same. Every test runs the real binary against a throwaway repository.
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use super::change::{fixture, json, start};

const RUNS: usize = 200;

/// Run `during` while the loose ref in `file` is replaced by itself, over and over.
fn while_replaced(file: PathBuf, during: impl FnOnce()) {
    let value = std::fs::read(&file).unwrap();
    // git and gix pass over a `.lock` file, and no command takes a lock of this name
    let next = file.with_file_name("replacement.lock");
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                std::fs::write(&next, &value).unwrap();
                std::fs::rename(&next, &file).unwrap();
            }
        });
        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(during));
        stop.store(true, Ordering::Relaxed);
        if let Err(panic) = out {
            std::panic::resume_unwind(panic);
        }
    });
}

fn send(dir: &Path, more: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .stdin(Stdio::null())
        .args([
            "message", "send", "--as", "a", "--to", "b", "-m", "x", "--json",
        ])
        .args(more)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let sent: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    sent["data"]["items"][0]["messages"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn a_whole_change_id_is_found_while_its_record_is_replaced() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let file = fx.path.join(format!(".git/refs/stw/changes/{id}/meta"));
    while_replaced(file, || {
        for _ in 0..RUNS {
            json(&fx.path, &["show", &id], 0);
        }
    });
}

#[test]
fn a_whole_message_id_is_found_while_its_record_is_replaced() {
    let fx = fixture();
    let first = send(&fx.path, &[]);
    let file = fx.path.join(format!(".git/refs/stw/data/messages/{first}"));
    while_replaced(file, || {
        for _ in 0..RUNS {
            send(&fx.path, &["--reply-to", &first]);
        }
    });
}
