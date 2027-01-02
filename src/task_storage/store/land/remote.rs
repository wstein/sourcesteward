//! A Stream that has its branch on a remote: the remote alone says what is landed.
use super::*;
use crate::git_runner::{BranchRef, RemoteName};

/// Where the Stream of a landing lives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Remote {
    pub name: String,
    /// The full name of the branch on the remote.
    pub branch: String,
    /// The hash of its URL: a lookup only counts for the repository that was pushed to.
    url: String,
}

/// A move of a Stream that did not report success, and what the Stream said when it was read again.
pub(super) struct Failed {
    pub why: String,
    /// Whether the Stream has the Records, or why nobody can say.
    pub has: std::result::Result<bool, String>,
}

fn root(repo: &gix::Repository) -> PathBuf {
    crate::repo::worktrees::main_work_tree(repo).unwrap_or_else(|| repo.common_dir().to_owned())
}

fn run(repo: &gix::Repository, op: Op) -> std::result::Result<String, String> {
    let out = git_runner::shared()
        .run(&root(repo), op)
        .map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn names(remote: &Remote) -> std::result::Result<(RemoteName, BranchRef), String> {
    RemoteName::parse(&remote.name)
        .zip(BranchRef::parse(&remote.branch))
        .ok_or_else(|| "unsupported remote or branch name".to_owned())
}

/// The one URL that the remote is both read from and pushed to, as a hash.
fn one_url(repo: &gix::Repository, name: &str) -> std::result::Result<String, String> {
    let remote = RemoteName::parse(name).ok_or("unsupported remote name")?;
    let urls = |push| {
        let remote = remote.clone();
        run(repo, Op::RemoteUrls { remote, push })
    };
    let (fetch, push) = (urls(false)?, urls(true)?);
    if fetch.lines().count() != 1 || fetch != push {
        return Err(format!(
            "the remote {name} is not one place: it is read from one URL and pushed to another one or to several; \
             give it one URL"
        ));
    }
    gix::objs::compute_hash(repo.object_hash(), gix::objs::Kind::Blob, fetch.as_bytes())
        .map(|id| id.to_string())
        .map_err(|e| e.to_string())
}

/// The remote branch of the Stream `branch`, none in a repository without a remote.
pub(super) fn authority(repo: &gix::Repository, branch: &str) -> Result<Option<Remote>> {
    let remotes: Vec<String> = repo.remote_names().iter().map(|n| n.to_string()).collect();
    if remotes.is_empty() {
        return Ok(None);
    }
    let short = short(branch);
    let setting = |key: &str| {
        repo.config_snapshot()
            .string(format!("branch.{short}.{key}").as_str())
            .map(|value| value.to_string())
    };
    let mapped = setting("remote")
        .filter(|name| remotes.contains(name))
        .zip(setting("merge").filter(|name| name.starts_with("refs/heads/")));
    let Some((name, merge)) = mapped else {
        return Err(Error::preflight(format!(
            "the Stream {short} is not mapped to a branch of a remote, but the repository has remotes ({}); name the \
             branch it belongs to with git branch --set-upstream-to=REMOTE/{short} {short}",
            remotes.join(", ")
        )));
    };
    if repo.shallow_commits().map_err(refusal)?.is_some() {
        return Err(Error::preflight(
            "the history of this repository is shallow; fetch all of it with git fetch --unshallow before landing",
        ));
    }
    let url = one_url(repo, &name).map_err(Error::preflight)?;
    Ok(Some(Remote {
        name,
        branch: merge,
        url,
    }))
}

pub(super) fn short(branch: &str) -> &str {
    branch.strip_prefix("refs/heads/").unwrap_or(branch)
}

/// How messages name the branch on the remote.
pub(super) fn label(remote: &Remote) -> String {
    format!("{}/{}", remote.name, short(&remote.branch))
}

/// The commit the remote advertises for the Stream.
pub(super) fn tip(
    repo: &gix::Repository,
    remote: &Remote,
) -> std::result::Result<Option<gix::ObjectId>, String> {
    let (name, branch) = names(remote)?;
    let listing = run(
        repo,
        Op::StreamTip {
            remote: name,
            branch,
        },
    )?;
    listing
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .find(|(_, reference)| *reference == remote.branch)
        .map(|(id, _)| gix::ObjectId::from_hex(id.as_bytes()).map_err(|e| e.to_string()))
        .transpose()
}

/// Whether `head` is `tip` or below it, by the commits as they are transported: no replace refs. Fetches the objects
/// of `tip` when they are missing.
pub(super) fn holds(
    repo: &gix::Repository,
    remote: &Remote,
    tip: gix::ObjectId,
    head: gix::ObjectId,
) -> std::result::Result<bool, String> {
    if tip == head {
        return Ok(true);
    }
    if !repo.has_object(tip) {
        let (name, _) = names(remote)?;
        let tip = Hex40::parse(&tip.to_string()).ok_or("expected SHA-1")?;
        run(repo, Op::StreamObject { remote: name, tip })?;
    }
    descends(repo, head, tip)
}

/// Whether `head` is `tip` or below it in the original commits.
fn descends(
    repo: &gix::Repository,
    head: gix::ObjectId,
    tip: gix::ObjectId,
) -> std::result::Result<bool, String> {
    let original =
        crate::repo::open_original_objects(repo.common_dir()).map_err(|e| e.to_string())?;
    crate::repo::is_ancestor(&original, head, tip).map_err(|e| e.to_string())
}

/// Whether the remote has `head` on the Stream, asked now.
pub(super) fn has(
    repo: &gix::Repository,
    remote: &Remote,
    head: gix::ObjectId,
) -> std::result::Result<bool, String> {
    if one_url(repo, &remote.name)? != remote.url {
        return Err(format!(
            "the remote {} has another URL than at the push",
            remote.name
        ));
    }
    match tip(repo, remote)? {
        Some(tip) => holds(repo, remote, tip, head),
        None => Ok(false),
    }
}

/// Where a begun landing is looked up now.
pub(super) struct Seen {
    /// The remote branch that has the Records; the local branch when no remote is left.
    pub found: Option<String>,
    /// The remote that has the Stream now, none when the repository has no remote left.
    pub at: Option<Remote>,
    /// It is not the URL or not the branch that was pushed to.
    pub moved: bool,
}

/// Ask where the Stream lives now: the remote of the landing may have been renamed, moved or removed, and the
/// Stream may track another branch. The branch that was pushed to is asked first, so that Records that are there
/// are never landed a second time elsewhere.
pub(super) fn look(
    repo: &gix::Repository,
    branch: &str,
    was: &Remote,
    head: gix::ObjectId,
) -> std::result::Result<Seen, String> {
    let at = authority(repo, branch).map_err(|e| e.to_string())?;
    let moved = at
        .as_ref()
        .is_none_or(|now| now.url != was.url || now.branch != was.branch);
    let mut found = None;
    match &at {
        Some(now) => {
            let pushed = Remote {
                branch: was.branch.clone(),
                ..now.clone()
            };
            for place in [&pushed, now] {
                let there = match tip(repo, place)? {
                    Some(tip) => holds(repo, place, tip, head)?,
                    None => false,
                };
                if there {
                    found = Some(label(place));
                    break;
                }
            }
        }
        None => {
            let tip =
                crate::repo::resolve(repo, branch).ok_or("the local branch cannot be read")?;
            if descends(repo, head, tip)? {
                found = Some(short(branch).to_owned());
            }
        }
    }
    Ok(Seen { found, at, moved })
}

fn push_op(
    remote: &Remote,
    old: &str,
    new: &str,
    dry_run: bool,
) -> std::result::Result<Op, String> {
    let (name, branch) = names(remote)?;
    let (new, expected) = Hex40::parse(new)
        .zip(Hex40::parse(old))
        .ok_or("expected SHA-1")?;
    Ok(Op::LandPush {
        remote: name,
        branch,
        new,
        expected,
        dry_run,
    })
}

const NOT_ATOMIC: &str = "does not support --atomic push";

/// Ask the remote whether it would take the push, without sending anything.
pub(super) fn probe(repo: &gix::Repository, remote: &Remote, old: &str, new: &str) -> Result<()> {
    let op = push_op(remote, old, new, true).map_err(Error::preflight)?;
    match run(repo, op) {
        Ok(_) => Ok(()),
        Err(why) if why.contains(NOT_ATOMIC) => Err(Error::preflight(format!(
            "the remote {} does not support atomic pushes, which landing needs",
            remote.name
        ))),
        Err(why) => Err(Error::preflight(format!(
            "the remote {} does not take the push: {why}",
            remote.name
        ))),
    }
}

/// The lease only compares and swaps: that the push is a fast-forward is proved here.
fn fast_forward(repo: &gix::Repository, old: &str, new: &str) -> std::result::Result<(), String> {
    let id = |hex: &str| gix::ObjectId::from_hex(hex.as_bytes()).map_err(|e| e.to_string());
    if descends(repo, id(old)?, id(new)?)? {
        Ok(())
    } else {
        Err(format!("{new} does not descend from {old}"))
    }
}

/// Push and look what the remote has afterwards: the exit of the push alone proves nothing.
pub(super) fn push(
    repo: &gix::Repository,
    remote: &Remote,
    old: &str,
    new: &str,
) -> std::result::Result<(), Failed> {
    let op = match fast_forward(repo, old, new).and_then(|()| push_op(remote, old, new, false)) {
        Ok(op) => op,
        Err(why) => {
            return Err(Failed {
                why,
                has: Ok(false),
            })
        }
    };
    let pushed = run(repo, op);
    crate::journal::kill_point("land-pushed");
    let seen = gix::ObjectId::from_hex(new.as_bytes())
        .map_err(|e| e.to_string())
        .and_then(|head| has(repo, remote, head));
    let refused = |why: &str| why.contains("rejected]") || why.contains(NOT_ATOMIC);
    match (seen, pushed) {
        (Ok(true), _) => Ok(()),
        (Ok(false), Err(why)) if refused(&why) => Err(Failed {
            why: format!("the remote refused the push: {why}"),
            has: Ok(false),
        }),
        // Without a refusal by name the remote may still be at work.
        (Ok(false), Err(why)) => Err(Failed {
            why,
            has: Err("the remote does not have them yet".to_owned()),
        }),
        (Ok(false), Ok(_)) => Err(Failed {
            why: "git reported success".to_owned(),
            has: Err("the remote does not have them".to_owned()),
        }),
        (Err(unread), pushed) => Err(Failed {
            why: pushed
                .err()
                .unwrap_or_else(|| "git reported success".to_owned()),
            has: Err(unread),
        }),
    }
}

/// Let the local Stream and its tracking ref follow a confirmed landing. The landing stands whatever happens here.
pub(super) fn follow(
    repo: &gix::Repository,
    remote: &Remote,
    branch: &str,
    new: gix::ObjectId,
) -> Vec<String> {
    let follow = || -> std::result::Result<(), String> {
        let fail = |e: &dyn std::fmt::Display| e.to_string();
        let tracking = crate::repo::upstream_of(repo, short(branch));
        if let (Some(_), Some(tip)) = (&tracking.full, tracking.tip) {
            if crate::repo::is_ancestor(repo, tip, new).map_err(|e| fail(&e))? {
                let name = RemoteName::parse(&remote.name).ok_or("unsupported remote name")?;
                crate::sync::stream::track(repo, short(branch), &name, new)
                    .map_err(|e| fail(&e))?;
            }
        }
        let local = crate::repo::resolve(repo, branch).ok_or("the local branch is missing")?;
        if crate::repo::is_ancestor(repo, new, local).map_err(|e| fail(&e))? {
            return Ok(());
        }
        if !crate::repo::is_ancestor(repo, local, new).map_err(|e| fail(&e))? {
            return Err(
                "it holds Records that the remote does not; move them onto the remote branch"
                    .to_owned(),
            );
        }
        if let Some(admin) = detached_work(repo, branch) {
            return Err(format!(
                "a rebase or bisect of {branch} is in progress (see {}); finish or abort it",
                admin.display()
            ));
        }
        let found = checkouts(repo, branch);
        if found.len() > 1 {
            return Err("it is checked out in several working trees".to_owned());
        }
        advance(repo, branch, local, new, found.first())
    };
    match follow() {
        Ok(()) => Vec::new(),
        Err(why) => vec![format!(
            "landed on {}, but the local {} did not follow: {why}; once that is settled, run stw pull here",
            label(remote),
            short(branch)
        )],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replace_ref_does_not_make_a_fast_forward() {
        let temp = tempfile::tempdir().unwrap();
        gix::init(temp.path()).unwrap();
        let repo = crate::repo::open(temp.path()).unwrap();
        let tree = repo
            .write_object(gix::objs::Tree::empty())
            .unwrap()
            .detach();
        let commit = |message: &str, parents: &[gix::ObjectId]| {
            let signature = gix::actor::SignatureRef {
                name: "Example".into(),
                email: "example@example.test".into(),
                time: "0 +0000",
            };
            repo.new_commit_as(signature, signature, message, tree, parents.iter().copied())
                .unwrap()
                .id
        };
        let old = commit("old", &[]);
        let unrelated = commit("unrelated", &[]);
        let child = commit("child", &[old]);
        repo.reference(
            format!("refs/replace/{unrelated}"),
            child,
            PreviousValue::MustNotExist,
            "replace",
        )
        .unwrap();
        // Replace refs are read when a repository is opened.
        let repo = crate::repo::open(temp.path()).unwrap();
        let hex = |id: gix::ObjectId| id.to_string();
        assert!(fast_forward(&repo, &hex(old), &hex(child)).is_ok());
        assert!(fast_forward(&repo, &hex(old), &hex(unrelated)).is_err());
    }
}
