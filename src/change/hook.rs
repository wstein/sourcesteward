//! The optional commit-msg hook is shared by the worktrees of one clone.
//! No path from the worktree or from Git config is a write target.
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use serde_json::json;

use super::args::HookCommand;
use super::{Ctx, Refusal, Report, Result};

const NAME: &str = "commit-msg";
const PREVIOUS: &str = "commit-msg.stw-original";
const SCRIPT: &str = include_str!("commit-msg.sh");
// Keep every shipped version available for byte-for-byte ownership checks.
// The file is data for identification; only SCRIPT can ever be installed.
const V2: &str = include_str!("commit-msg-v2.txt");
const V1: &str = include_str!("commit-msg-v1.txt");
const STATUS: &str = "stw change hook status";

/// The wrapper calls the original in every worktree, including the main checkout.
/// Refuse to skip a missing or disabled check.
fn chained(script: &str) -> String {
    let run = r#"previous="$0.stw-original"
if [ ! -f "$previous" ] || [ -L "$previous" ] || [ ! -x "$previous" ]; then
    echo "commit-msg: check the original hook at $previous" >&2
    exit 1
fi
"$previous" "$@""#;
    script.replacen("set -eu", &format!("set -eu\n{run}"), 1)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Absent,
    Installed,
    Chained,
    Outdated { chain: bool },
    Foreign,
    Blocked(&'static str),
}

impl State {
    fn name(self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::Installed => "installed",
            Self::Chained => "chained",
            Self::Outdated { .. } => "outdated",
            Self::Foreign => "foreign",
            Self::Blocked(_) => "blocked",
        }
    }
}

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn executable(meta: &fs::Metadata) -> bool {
    meta.is_file() && meta.permissions().mode() & 0o111 != 0
}

/// Ownership requires an exact match, not only a header that an edit might have kept.
fn inspect(dir: &Path) -> Result<State> {
    if metadata(dir)?.is_some_and(|meta| !meta.is_dir()) {
        return Ok(State::Blocked(
            "the hooks directory is a link or not a directory",
        ));
    }
    let file = dir.join(NAME);
    let backup = metadata(&dir.join(PREVIOUS))?;
    let Some(meta) = metadata(&file)? else {
        return Ok(if backup.is_none() {
            State::Absent
        } else {
            State::Blocked("the original hook is still saved")
        });
    };
    if !executable(&meta) {
        return Ok(State::Blocked(
            "commit-msg is a link or not an executable regular file",
        ));
    }
    let wrapper = chained(SCRIPT);
    let earlier = [chained(V1), chained(V2)];
    let mut bytes = Vec::new();
    crate::git_runner::open_owner_marker(&file)?
        .take(wrapper.len().max(earlier[0].len()).max(earlier[1].len()) as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes == wrapper.as_bytes() || earlier.iter().any(|old| bytes == old.as_bytes()) {
        return Ok(if !backup.as_ref().is_some_and(executable) {
            State::Blocked("the original commit-msg hook is missing or not executable")
        } else if bytes == wrapper.as_bytes() {
            State::Chained
        } else {
            State::Outdated { chain: true }
        });
    }
    if backup.is_some() {
        return Ok(State::Blocked("the backup name is in use"));
    }
    Ok(if bytes == SCRIPT.as_bytes() {
        State::Installed
    } else if bytes == V1.as_bytes() || bytes == V2.as_bytes() {
        State::Outdated { chain: false }
    } else if bytes.starts_with(b"#!/bin/sh\n# stw change hook v") {
        State::Blocked("commit-msg was edited or requires another version of stw")
    } else {
        State::Foreign
    })
}

/// Build a complete executable before exposing it under the name Git calls. A hard
/// link reserves the backup name without overwriting anything and keeps the mode.
fn install(dir: &Path, before: State) -> Result<()> {
    fs::create_dir_all(dir)?;
    let file = dir.join(NAME);
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    let contents = match before {
        State::Foreign | State::Outdated { chain: true } => chained(SCRIPT),
        _ => SCRIPT.to_owned(),
    };
    staged.write_all(contents.as_bytes())?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))?;
    staged.as_file().sync_all()?;
    if before == State::Foreign {
        let backup = dir.join(PREVIOUS);
        fs::hard_link(&file, &backup)?;
        if let Err(error) = staged.persist(&file) {
            fs::remove_file(backup)?;
            return Err(error.error.into());
        }
    } else if matches!(before, State::Outdated { .. }) {
        // The previous hook already has its private name. Never chain the wrapper.
        staged.persist(file).map_err(|error| error.error)?;
    } else {
        staged
            .persist_noclobber(file)
            .map_err(|error| error.error)?;
    }
    Ok(())
}

/// A path chosen by the owner may be shared by unrelated clones. Never
/// write there, nor to the inactive hooks directory in this clone.
fn configured(path: &str, action: HookCommand) -> Result<Report> {
    let path_text = super::view::printable(path);
    let note = format!(
        "core.hooksPath is set to {path_text:?}. To integrate manually, copy src/change/commit-msg.sh \
         from the stw source to a trusted location and call it from your commit-msg hook with the message file as its first argument"
    );
    if !matches!(action, HookCommand::Status) {
        return Err(Refusal::new("hook-blocked", note, STATUS));
    }
    let mut report = Report::new("done");
    report.field("state", json!("blocked"));
    report.field("hooks_path", json!(path));
    report.field("reason", json!(note));
    report.text = format!("commit-msg: blocked. {note}\n");
    Ok(report)
}

pub(super) fn run(ctx: &Ctx, action: HookCommand) -> Result<Report> {
    if let Some(path) = crate::oplog::hooks::configured_hooks_path(&ctx.repo) {
        return configured(&path, action);
    }
    let dir = ctx.common.join("hooks");
    let file = dir.join(NAME);
    let status = matches!(action, HookCommand::Status);
    let _lock = if status { None } else { Some(ctx.repo_lock()?) };
    let before = inspect(&dir)?;
    let mut report = Report::new("done");
    match (action, before) {
        (HookCommand::Status, _)
        | (HookCommand::Remove, State::Absent)
        | (HookCommand::Install { .. }, State::Installed | State::Chained) => {}
        (_, State::Blocked(reason)) => return Err(Refusal::new("hook-blocked", reason, STATUS)),
        (HookCommand::Install { chain: true }, State::Foreign)
        | (HookCommand::Install { .. }, State::Outdated { .. } | State::Absent) => {
            install(&dir, before)?;
            report.writes.push("file");
        }
        (_, State::Foreign) => {
            return Err(Refusal::new(
                "foreign-hook",
                "commit-msg belongs to another tool. Inspect it before using --chain",
                STATUS,
            ));
        }
        (HookCommand::Remove, State::Installed | State::Outdated { chain: false }) => {
            fs::remove_file(&file)?;
            report.writes.push("file");
        }
        (HookCommand::Remove, State::Chained | State::Outdated { chain: true }) => {
            fs::rename(dir.join(PREVIOUS), &file)?;
            report.writes.push("file");
        }
    }
    let state = if report.writes.is_empty() {
        before
    } else {
        inspect(&dir)?
    };
    report.field("state", json!(state.name()));
    report.field("file", json!(file));
    report.text = format!(
        "commit-msg: {} ({})\n",
        state.name(),
        super::view::printable(&file.to_string_lossy())
    );
    if let State::Outdated { chain } = state {
        report.field("chained", json!(chain));
        report.next(
            "stw change hook install",
            "update the script and keep its existing setup",
        );
    }
    if let State::Blocked(reason) = state {
        report.text.push_str(&format!("{reason}\n"));
        report.field("reason", json!(reason));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_configured_path_has_integration_instructions_and_blocks_both_writes() {
        for path in ["", "/shared hooks", ".githooks"] {
            let status = configured(path, HookCommand::Status).ok().unwrap();
            assert!(status.writes.is_empty());
            assert_eq!(status.fields["hooks_path"], path);
            assert!(status.text.contains("src/change/commit-msg.sh"));
            assert!(status.text.contains(path));
            for action in [
                HookCommand::Install { chain: false },
                HookCommand::Install { chain: true },
                HookCommand::Remove,
            ] {
                let refusal = configured(path, action).err().unwrap();
                assert_eq!(refusal.code, "hook-blocked");
                assert!(refusal.writes.is_empty());
                assert!(refusal.message.contains("src/change/commit-msg.sh"));
                assert!(refusal.message.contains(path));
            }
        }
    }
}
