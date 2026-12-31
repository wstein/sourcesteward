//! Commits of the local default branch that its upstream does not have: what waits for the owner's push.
use crate::oplog::undo_plan::shell_word;
use crate::repo;
use gix::bstr::ByteSlice;
use std::path::Path;
use stw_model::web::{PushIdentity, WebPush};

/// Whose commits are asked for the identity; more, and it is unknown.
const COMMITS: u64 = 500;

pub(super) fn push(root: &Path) -> Option<WebPush> {
    let repo = repo::open(root).ok()?;
    let branch = repo::base_ref(&repo)
        .and_then(|full| Some(full.strip_prefix("refs/remotes/origin/")?.to_owned()))
        .unwrap_or_else(|| "main".to_owned());
    let head = repo::resolve(&repo, &format!("refs/heads/{branch}"))?;
    let upstream = repo::upstream_of(&repo, &branch);
    let (tracking, tip) = (upstream.full?, upstream.tip?);
    // From the configuration: a remote name may hold a slash. `.` is a local upstream, which nothing is pushed to.
    let config = repo.config_snapshot();
    let setting = |key: &str| {
        let found =
            config
                .plumbing()
                .string_by("branch", Some(branch.as_bytes().as_bstr()), key)?;
        Some(found.to_str().ok()?.to_owned())
    };
    let remote = setting("remote").filter(|remote| remote != ".")?;
    let merge = setting("merge")?;
    let there = merge.strip_prefix("refs/heads/")?;
    let count = repo::count_range(&repo, head, tip).ok()? as u64;
    if count == 0 {
        return None;
    }
    let identity = if count > COMMITS {
        PushIdentity::Unknown
    } else {
        identity(&repo, head, tip).unwrap_or(PushIdentity::Unknown)
    };
    let action = format!(
        "git push {} {}",
        shell_word(&remote),
        shell_word(&format!("refs/heads/{branch}:refs/heads/{there}"))
    );
    let command = (identity == PushIdentity::Same).then(|| {
        format!(
            "cd {} && test \"$(git log --format='%an <%ae>%n%cn <%ce>' {} -- | sort -u)\" = \
             \"$(git config user.name) <$(git config user.email)>\" && {action}",
            shell_word(&root.to_string_lossy()),
            shell_word(&format!("{tracking}..refs/heads/{branch}")),
        )
    });
    Some(WebPush {
        branch,
        count,
        identity,
        action,
        command_copy: command.as_deref().and_then(super::shown::copyable),
        command,
    })
}

fn identity(
    repo: &gix::Repository,
    head: gix::ObjectId,
    tip: gix::ObjectId,
) -> Option<PushIdentity> {
    let (name, email) = crate::replay::configured_user(repo)?;
    let (mut author, mut committer) = (false, false);
    for id in repo::range_commits(repo, head, tip).ok()? {
        let commit = repo.find_commit(id).ok()?;
        let other = |found: gix::actor::SignatureRef<'_>| {
            found.name.trim() != name.as_slice() || found.email.trim() != email.as_slice()
        };
        author |= other(commit.author().ok()?);
        committer |= other(commit.committer().ok()?);
    }
    Some(match (author, committer) {
        (false, false) => PushIdentity::Same,
        (true, false) => PushIdentity::Author,
        (false, true) => PushIdentity::Committer,
        (true, true) => PushIdentity::Both,
    })
}
