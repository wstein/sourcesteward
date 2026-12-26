//! Raise a checked-out submodule's recorded commit without changing its checkout.
use crate::error::{Error, Result};
use crate::{add, repo, sync::fetch};
use std::path::PathBuf;

#[derive(clap::Subcommand)]
pub(super) enum Action {
    /// Fetch origin, verify ancestry and commit only the existing gitlink locally
    Raise {
        /// Checked-out submodule path relative to the workspace
        repo: String,
        /// Workspace directory
        #[arg(long)]
        root: Option<PathBuf>,
        /// Full commit id on the origin default branch (defaults to its tip)
        #[arg(long)]
        to: Option<String>,
        /// Fetch and verify without writing the workspace index or HEAD
        #[arg(long)]
        dry_run: bool,
    },
}

pub(super) fn run(
    Action::Raise {
        repo: path,
        root,
        to,
        dry_run,
    }: Action,
) -> Result<u8> {
    let root = root
        .or_else(|| repo::add_root(&std::env::current_dir().ok()?))
        .ok_or_else(|| Error::usage("pass --root PATH or run inside the workspace"))?;
    let root = add::absolute_root(&root)?;
    let child = super::selected_repo(Some(&root), Some(&path))?;
    if child.path == root.join(&path) && repo::submodule_paths(&root).contains(&path) {
        raise(&root, &path, to.as_deref(), dry_run)?;
    } else {
        return Err(Error::usage("expected a direct checked-out submodule"));
    }
    Ok(0)
}

fn raise(root: &std::path::Path, path: &str, to: Option<&str>, dry_run: bool) -> Result<()> {
    let ws = repo::open(root)?;
    let parent = ws.head_commit()?;
    let tree = parent.tree_id()?.detach();
    let baseline = ws.index_from_tree(&tree)?;
    let entry = baseline
        .entry_by_path(path.into())
        .filter(|e| e.mode == gix::index::entry::Mode::COMMIT)
        .ok_or_else(|| Error::repository("expected an existing gitlink in HEAD"))?;
    let old = entry.id;
    let dir = root.join(path);
    let checkout = repo::open(&dir)?;
    // A partial fetch could leave a stale tracking tip as false evidence.
    let config = checkout.config_snapshot();
    let specs = config
        .plumbing()
        .strings_by("remote", Some("origin".into()), "fetch")
        .unwrap_or_default();
    if specs.len() != 1 || specs[0].to_string() != "+refs/heads/*:refs/remotes/origin/*" {
        return Err(Error::repository(
            "expected the standard origin fetch mapping +refs/heads/*:refs/remotes/origin/*",
        ));
    }
    let client = crate::github::Client::from_env();
    let fetched = fetch::fetch_origin_with(&checkout, client.as_ref(), fetch::Prune::Off);
    if !matches!(fetched.fetch, fetch::Fetch::Done) {
        return Err(Error::repository(
            fetched.message().unwrap_or(fetched.label()).to_owned(),
        ));
    }
    let sub = repo::open(&dir)?;
    let branch = repo::base_ref(&sub)
        .filter(|r| r.starts_with("refs/remotes/origin/"))
        .ok_or_else(|| Error::repository("no origin default branch"))?;
    let tip =
        repo::resolve(&sub, &branch).ok_or_else(|| Error::repository("missing origin tip"))?;
    verify_origin(&dir, &branch, tip)?;
    let target = match to {
        Some(id) => gix::ObjectId::from_hex(id.as_bytes())
            .map_err(|_| Error::usage("--to needs a full commit id"))?,
        None => tip,
    };
    sub.find_commit(target)?;
    if !repo::is_ancestor(&sub, target, tip)? {
        return Err(Error::repository(
            "target is outside the origin default branch",
        ));
    }
    if old == target {
        return Err(Error::repository("gitlink already at the target commit"));
    }
    if !repo::is_ancestor(&sub, old, target)? {
        return Err(Error::repository(
            "target must descend from the current gitlink",
        ));
    }
    let ci = repo::slug(&sub)
        .zip(client.as_ref())
        .and_then(|(slug, client)| crate::status_ci::read_ci_main(client, &slug).ok())
        .filter(|status| status.head == target.to_string())
        .map_or("unknown", |status| status.class);
    if ci != "green" {
        eprintln!("CI status {ci}; verify before publishing");
    }
    let mut lock = gix::lock::File::acquire_to_update_resource(
        &ws.index_path(),
        gix::lock::acquire::Fail::Immediately,
        None,
        Default::default(),
    )
    .map_err(|e| Error::repository(e.to_string()))?;
    let mut index = ws.open_index()?;
    if index.entries().len() != baseline.entries().len()
        || index
            .entries()
            .iter()
            .zip(baseline.entries())
            .any(|(a, b)| {
                a.path(&index) != b.path(&baseline)
                    || a.id != b.id
                    || a.mode != b.mode
                    || a.stage_raw() != 0
            })
    {
        return Err(Error::repository(
            "staged changes: clear the workspace index first",
        ));
    }
    if ws.state().is_some() || ws.head_id()?.detach() != parent.id {
        return Err(Error::repository("workspace busy or HEAD moved"));
    }
    let remote = branch.trim_start_matches("refs/remotes/");
    let subject = format!("chore: raise {path} to {target}");
    let message = format!(
        "{subject}\n\nAfter git -C {path} fetch origin:\n\
         git -C {path} branch -r --contains {target}: {remote} ({tip})\n\
         git -C {path} merge-base --is-ancestor {old} {target}: exit 0\n"
    );
    println!("{message}");

    if dry_run {
        return Ok(());
    }
    let position = index
        .entries()
        .iter()
        .position(|e| e.path(&index) == path.as_bytes())
        .ok_or_else(|| Error::repository("missing gitlink"))?;
    let link = &mut index.entries_mut()[position];
    link.id = target;
    link.stat = Default::default();
    index.remove_tree();
    index.write_to(&mut lock, Default::default())?;
    let mut edit = ws.edit_tree(tree)?;
    edit.upsert(path, gix::objs::tree::EntryKind::Commit, target)?;
    let signer = crate::commit_write::Signer::load(&ws)?;
    let id = add::commit_binding(
        &ws,
        signer,
        Some(parent.id),
        edit.write()?.detach(),
        &subject,
        message,
    )?;
    lock.commit()
        .map_err(|e| Error::repository(format!("commit {id} made but index update failed: {e}")))?;
    println!("committed {id}");
    Ok(())
}

/// A fetch may leave stale remote-tracking refs, including origin/HEAD.
/// Require the server to advertise the same branch and object together.
fn verify_origin(dir: &std::path::Path, branch: &str, tip: gix::ObjectId) -> Result<()> {
    use crate::git_runner::{self, Op};
    let output = git_runner::shared()
        .run(dir, Op::OriginHead)
        .map_err(|e| {
            Error::repository(format!(
                "git ls-remote failed: {e}. For private HTTPS repositories, configure a Git credential helper. \
                 stw does not pass its GitHub token to git ls-remote."
            ))
        })?;
    let name = branch
        .strip_prefix("refs/remotes/origin/")
        .ok_or_else(|| Error::repository("invalid origin default branch"))?;
    let expected = format!("ref: refs/heads/{name}\tHEAD\n{tip}\tHEAD\n");
    if output.stdout != expected.as_bytes() {
        return Err(Error::repository(
            "origin default branch or tip differs from the fetched tracking ref; check origin/HEAD",
        ));
    }
    Ok(())
}
