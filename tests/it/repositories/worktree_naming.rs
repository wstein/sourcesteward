//! The word "workspace" names the workspace repository (the superproject: `--root`, `STW_ROOT`, `watch --workspace`).
//! A Change's detached checkout and the `stw worktree` commands are called "worktree". This test keeps them apart.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Lines that may keep the word in a file where it otherwise means a worktree: they name the workspace repository.
const MAY_SAY_WORKSPACE: &[&str] = &[
    "Repository of the workspace (name as printed by stw)",
    "Workspace root [default:",
    "WHR_WORKSPACE_NAME",
    "the-workspace",
    "the_credential_helper_the_workspace_name_but_no_token",
    "reads the workspace name from its environment",
    "workspace with it; without it the helper finds no token",
    "for the Workspace (`clone = false`)",
    // the key of local change records written before the rename is read as data, in these places only
    "LEGACY_WORKTREE_KEY",
    "written before the rename names the checkout",
    "legacy_workspace_key",
    "doc[\"workspace\"] = ws;",
    "file.get(\"workspace\")",
    // The nit store uses this legacy root alias in stored records.
    "LEGACY_NIT_ROOT",
    // formats of data that is already stored: renaming them would orphan checkpoints and saved plans
    "\"stw-workspace-v1\"",
    "\"stw-workspace-plan-v1\"",
];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Files that speak only of worktrees (a Change's checkout, the `stw worktree` commands, the git operations
/// behind them): the word "workspace" may stay only on a line of `MAY_SAY_WORKSPACE`.
fn worktree_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    rust_files(&root().join("src/change"), &mut files);
    // the module of the `stw worktree` commands was `workspace` before the rename
    for name in [
        "git_runner",
        "hunk_select",
        "selective_commit",
        "check_runner",
        "worktree",
        "workspace",
    ] {
        files.push(root().join(format!("src/{name}.rs")));
    }
    for path in [
        "absorption/hunk_select.rs",
        "repositories/worktree.rs",
        "repositories/workspace.rs",
        "git_operations/git_runner_ops.rs",
        "changes/local_review.rs",
    ] {
        files.push(root().join("tests/it").join(path));
    }
    files.retain(|f| f.exists());
    for entry in fs::read_dir(root().join("tests/it/changes")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.starts_with("change") && name.ends_with(".rs") {
            files.push(path);
        }
    }
    files
}

#[test]
fn files_about_worktrees_do_not_say_workspace() {
    let mut found = Vec::new();
    for file in worktree_files() {
        let text = fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        // Push targets the superproject and its submodules. Check the rest of each line too.
        let text = if file.ends_with("src/change/push.rs") {
            [
                "Send a workspace from the leaves up",
                "workspace repository",
                "workspace settings",
                "workspace visibility file",
                "stw/workspace.json",
                "workspace_settings",
                "WorkspaceSettings",
                "Workspace root",
                "no workspace root: pass --root PATH or run inside a workspace",
                "no workspace root",
                "--workspace-settings",
            ]
            .iter()
            .fold(text, |text, phrase| text.replace(phrase, ""))
        } else {
            text
        };
        for (n, line) in text.lines().enumerate() {
            if line.to_ascii_lowercase().contains("workspace")
                && !MAY_SAY_WORKSPACE.iter().any(|ok| line.contains(ok))
            {
                found.push(format!(
                    "{}:{}: {}",
                    file.strip_prefix(root()).unwrap().display(),
                    n + 1,
                    line.trim()
                ));
            }
        }
    }
    assert!(
        found.is_empty(),
        "workspace where a worktree is meant:\n{}",
        found.join("\n")
    );
}

/// Phrases that always meant a worktree or the command group; a document or script that keeps one is not renamed.
const OLD_PHRASES: &[&str] = &[
    "stw workspace",
    "workspace checkpoint",
    "workspace inspect",
    "workspace retirement-plan",
    "workspace resume",
    "workspace commit-plan",
    "workspace commit-apply",
    "workspace worktree-",
    "worktree-plan",
    "worktree-apply",
    "detached workspace",
    "Change workspace",
    "workspace of a change",
    "workspace_state",
    "workspace_removed",
    "no-workspace",
    "workspace-on-branch",
    "workspace-foreign",
    "workspace-missing",
    "workspace-head",
    "workspace-not-at-work-head",
];

#[test]
fn documents_and_scripts_use_the_worktree_names() {
    let mut files = vec![
        root().join("README.md"),
        root().join("ROADMAP.md"),
        root().join("llms.md"),
        root().join("acceptance/rezept-stw-review-handoff.sh"),
        root().join("tests/snapshots/snapshots_cli__help_text.snap"),
    ];
    for entry in fs::read_dir(root().join("docs")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "md") {
            files.push(path);
        }
    }
    let mut found = Vec::new();
    for file in files {
        let text = fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        for (n, line) in text.lines().enumerate() {
            if let Some(p) = OLD_PHRASES.iter().find(|p| line.contains(**p)) {
                found.push(format!(
                    "{}:{}: {p}",
                    file.strip_prefix(root()).unwrap().display(),
                    n + 1
                ));
            }
        }
    }
    assert!(found.is_empty(), "old names:\n{}", found.join("\n"));
}

fn stw_help(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .args(args)
        .arg("--help")
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn the_help_of_change_and_worktree_says_worktree() {
    let change = stw_help(&["change"]);
    let mut texts = vec![change.clone()];
    let commands = change
        .lines()
        .skip_while(|l| *l != "Commands:")
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| l.split_whitespace().next())
        .filter(|c| *c != "help")
        .map(str::to_string)
        .collect::<Vec<_>>();
    assert!(commands.len() >= 10, "{commands:?}");
    for c in &commands {
        texts.push(stw_help(&["change", c]));
    }
    let worktree = stw_help(&["worktree"]);
    for sub in [
        "checkpoint",
        "inspect",
        "retirement-plan",
        "add-plan",
        "add-apply",
        "commit-plan",
        "commit-apply",
        "resume",
    ] {
        assert!(
            worktree.contains(&format!("  {sub} ")),
            "{sub} missing:\n{worktree}"
        );
        texts.push(stw_help(&["worktree", sub]));
    }
    texts.push(worktree);
    let mut bad = Vec::new();
    for text in texts {
        for line in text.lines() {
            if line.to_ascii_lowercase().contains("workspace")
                && !MAY_SAY_WORKSPACE.iter().any(|ok| line.contains(ok))
            {
                bad.push(line.to_string());
            }
        }
    }
    assert!(
        bad.is_empty(),
        "help lines with workspace:\n{}",
        bad.join("\n")
    );
}

#[test]
fn the_old_command_group_is_gone_without_an_alias() {
    for args in [
        &["workspace", "--help"][..],
        &["worktree", "worktree-plan", "--help"][..],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("unrecognized subcommand"),
            "{args:?}: {out:?}"
        );
    }
}
