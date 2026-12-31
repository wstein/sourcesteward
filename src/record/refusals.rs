//! What a command says when no record can be made of the worktree.
use super::domain::Unready;
use super::publish::Refusal;

pub(crate) fn unready(why: Unready, paths: &[String], amend: bool) -> Refusal {
    let paths: Vec<String> = paths.iter().map(|path| super::git::shown(path)).collect();
    let files = paths.join(", ");
    let quoted = paths
        .iter()
        .map(|path| quoted(path))
        .collect::<Vec<_>>()
        .join(" ");
    match why {
        Unready::Unresolved => Refusal::new(
            "unresolved-path",
            format!("Unresolved conflicts: {files}."),
            "git status",
        ),
        Unready::Untracked => Refusal::new(
            "untracked-files",
            format!("Untracked files: {files}. Track them with stw add, name the files to commit, or leave them out with --tracked."),
            format!("stw add -- {quoted}"),
        ),
        Unready::Missing => Refusal::new(
            "missing-paths",
            format!("Missing files: {files}. Name each removal, or register it with stw rm --after."),
            format!("stw rm --after -- {quoted}"),
        ),
        Unready::Staged => Refusal::new(
            "staged-changes",
            format!("Staged changes differ from the worktree in {files}. Save separate staged edits before unstaging."),
            "git restore --staged -- :/",
        ),
        Unready::NotTracked => Refusal::new(
            "not-tracked",
            format!("{files} is not tracked"),
            format!("stw add -- {quoted}"),
        ),
        Unready::Folder => Refusal::new(
            "file-required",
            format!("{files} is a directory; name files"),
            "git status",
        ),
        Unready::Nothing => Refusal::new(
            "nothing-to-commit",
            "No tracked file differs from the last commit.",
            "git status",
        ),
        Unready::Changed => Refusal::new(
            "plan-changed",
            "The worktree, the index or HEAD changed since the plan. Make a new one.",
            if amend {
                "stw amend --dry-run --json"
            } else {
                "stw commit --dry-run --json"
            },
        ),
    }
}

/// `word` as one shell argument.
pub(crate) fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./~^@".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}
