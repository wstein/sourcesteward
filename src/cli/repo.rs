//! Bump a checked-out submodule's recorded commit without changing its checkout.
use crate::error::{Error, Result};
use crate::{attach, repo, sync::fetch};
use std::path::PathBuf;
use stw_model::setup::{Bumped, Bumps};
use stw_model::{CommitId, Envelope, Next, Notice, Outcome, RefName, Repo};

#[derive(clap::Subcommand)]
pub(super) enum Action {
    /// Bind an existing GitHub repository as a project (git submodule) of the workspace; one local commit
    #[command(after_help = super::EXIT_CODES)]
    Attach(super::attach_cmd::AttachArgs),
    /// Fetch origin, verify ancestry and commit only the existing gitlink locally
    Bump {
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
        /// Print one JSON object instead of text
        #[arg(long)]
        json: bool,
    },
}

pub(super) fn run(action: Action) -> Result<u8> {
    let (path, root, to, dry_run, json) = match action {
        Action::Attach(args) => return super::attach_cmd::run(args),
        Action::Bump {
            repo,
            root,
            to,
            dry_run,
            json,
        } => (repo, root, to, dry_run, json),
    };
    let mut doc = Envelope {
        schema_version: 5,
        command: "repo bump".into(),
        outcome: if dry_run {
            Outcome::Planned
        } else {
            Outcome::Done
        },
        data: None,
        writes: vec![],
        operation: None,
        next: vec![],
        notices: vec![],
        error: None,
    };
    let mut started = false;
    let result = execute(
        &path,
        root,
        to.as_deref(),
        dry_run,
        json,
        &mut doc,
        &mut started,
    )
    .map_err(|error| if started { error.after_start() } else { error });
    if !json {
        return result.map(|_| crate::error::exit::OK);
    }
    let status = match result {
        Ok(()) => crate::error::exit::OK,
        Err(e) => {
            let usage = e.kind() == crate::error::Kind::Usage;
            let repo = doc
                .data
                .as_ref()
                .map(|d: &Bumps| d.items[0].repo.clone())
                .or_else(|| (!usage).then(|| Repo(path)));
            if doc.writes.is_empty() {
                doc.outcome = Outcome::Refused;
                doc.data = None;
            } else {
                doc.outcome = Outcome::Failed;
            }
            let (code, command) = match e.refusal() {
                Some(r) => (r.code, r.next.clone()),
                None if usage => ("usage", "stw repo bump --help".into()),
                None => ("repo-bump-failed", "stw status".into()),
            };
            doc.error = Some(stw_model::Error {
                code: code.into(),
                message: e.to_string(),
                repo,
                next: vec![Next {
                    command,
                    why: "check the workspace and the submodule before retrying".into(),
                }],
            });
            e.exit_code()
        }
    };
    crate::output::print_report(&doc);
    Ok(status)
}

fn execute(
    path: &str,
    root: Option<PathBuf>,
    to: Option<&str>,
    dry_run: bool,
    json: bool,
    doc: &mut Envelope<Bumps>,
    started: &mut bool,
) -> Result<()> {
    let to = to
        .map(|id| {
            gix::ObjectId::from_hex(id.as_bytes())
                .map_err(|_| Error::usage("--to needs a full commit id"))
        })
        .transpose()?;
    let root = root
        .or_else(|| repo::add_root(&std::env::current_dir().ok()?))
        .ok_or_else(|| Error::usage("pass --root PATH or run inside the workspace"))?;
    let root = attach::absolute_root(&root)?;
    let child = super::selected_repo(Some(&root), Some(path))?;
    if child.path == root.join(path) && repo::submodule_paths(&root).iter().any(|p| p == path) {
        bump(&root, path, to, dry_run, json, doc, started)?;
    } else {
        return Err(Error::usage("expected a direct checked-out submodule"));
    }
    Ok(())
}

fn bump(
    root: &std::path::Path,
    path: &str,
    to: Option<gix::ObjectId>,
    dry_run: bool,
    json: bool,
    doc: &mut Envelope<Bumps>,
    started: &mut bool,
) -> Result<()> {
    let ws = repo::open(root)?;
    let parent = ws.head_commit()?;
    let tree = parent.tree_id()?.detach();
    let baseline = ws.index_from_tree(&tree)?;
    let entry = baseline
        .entry_by_path(path.into())
        .filter(|e| e.mode == gix::index::entry::Mode::COMMIT)
        .ok_or_else(|| Error::preflight("expected an existing gitlink in HEAD"))?;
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
        return Err(Error::preflight(
            "expected the standard origin fetch mapping +refs/heads/*:refs/remotes/origin/*",
        ));
    }
    let client = crate::github::Client::from_env();
    let tracking = json.then(|| tracking_tips(&checkout)).transpose()?;
    *started = true;
    let fetched = fetch::fetch_origin_with(&checkout, client.as_ref(), fetch::Prune::Off);
    if let Some(before) = tracking {
        if tracking_tips(&repo::open(&dir)?)? != before {
            doc.writes.push("local-ref".into());
        }
    }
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
    let target = to.unwrap_or(tip);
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
    let item = Bumped {
        repo: Repo(path.to_owned()),
        dry_run,
        changes: vec![],
        before: CommitId(old.to_string()),
        after: CommitId(target.to_string()),
        branch: RefName(branch.clone()),
        tip: CommitId(tip.to_string()),
        ci: ci.into(),
        commit: None,
    };
    if ci != "green" && json {
        doc.notices.push(Notice {
            code: "ci-not-green".into(),
            message: format!("CI status {ci}; verify before publishing"),
            source: "repo bump".into(),
            repos: vec![item.repo.clone()],
            changes: vec![],
            count: None,
        });
    } else if ci != "green" {
        eprintln!("CI status {ci}; verify before publishing");
    }
    let item = &mut doc.data.insert(Bumps { items: vec![item] }).items[0];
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
    let subject = format!("chore: bump {path} to {target}");
    let message = format!(
        "{subject}\n\nAfter git -C {path} fetch origin:\n\
         git -C {path} branch -r --contains {target}: {remote} ({tip})\n\
         git -C {path} merge-base --is-ancestor {old} {target}: exit 0\n"
    );
    if !json {
        println!("{message}");
    }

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
    let id = attach::commit_binding(
        &ws,
        signer,
        Some(parent.id),
        edit.write()?.detach(),
        &subject,
        message,
    )?;
    item.commit = Some(CommitId(id.clone()));
    if doc.writes.is_empty() {
        doc.writes.push("local-ref".into());
    }
    lock.commit()
        .map_err(|e| Error::repository(format!("commit {id} made but index update failed: {e}")))?;
    doc.writes.push("index".into());
    if !json {
        println!("committed {id}");
    }
    Ok(())
}

/// Even a preview can advance tracking refs before a later check refuses the pin.
fn tracking_tips(
    repo: &gix::Repository,
) -> Result<std::collections::BTreeMap<Vec<u8>, gix::ObjectId>> {
    let mut tips = std::collections::BTreeMap::new();
    for found in repo.references()?.prefixed("refs/remotes/origin/")? {
        let reference = found.map_err(|e| Error::repository(e.to_string()))?;
        if let Some(id) = reference.try_id() {
            tips.insert(reference.name().as_bstr().to_vec(), id.detach());
        }
    }
    Ok(tips)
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
