//! Layout 1. Pin one metadata tree per attempt and publish by comparing its original tip.
use super::{Document, Entry, Id, Repository, Stream};
use crate::error::{Error, Result};
use gix::objs::tree::EntryKind;
use gix::refs::transaction::PreviousValue;
use std::io::Read;
pub(crate) const STATE: &str = "refs/stw/v2/state";
const LAYOUT: &[u8] = &[0xa4, 0, 1, 1, 12, 2, 1, 3, 1];

type StoreResult<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

fn key(id: Id) -> String {
    let mut value = [0; 16];
    value[3..].copy_from_slice(&id.0);
    let bits = u128::from_be_bytes(value) | (1 << 104);
    (0..21)
        .rev()
        .map(|n| ALPHABET[((bits >> (n * 5)) & 31) as usize] as char)
        .collect()
}

fn blob(tree: &gix::Tree<'_>, path: &str) -> StoreResult<Vec<u8>> {
    let entry = tree
        .lookup_entry_by_path(path)?
        .ok_or("missing registered object")?;
    if entry.mode().kind() != EntryKind::Blob {
        return Err("expected regular metadata file".into());
    }
    Ok(entry.object()?.try_into_blob()?.data.clone())
}

pub(crate) struct Registration {
    pub repository: Id,
    pub default_stream: Option<Id>,
    pub streams: Vec<Stream>,
}
fn registered(tree: &gix::Tree<'_>) -> StoreResult<Registration> {
    if blob(tree, "layout.cbor")? != LAYOUT {
        return Err("unsupported repository layout".into());
    }
    let raw = blob(tree, "repository.cbor")?;
    let repository = Document::read(&raw)?;
    let Entry::Repository(Repository {
        id: repository_id,
        default_stream,
    }) = repository.entry()?
    else {
        return Err("invalid repository".into());
    };
    let streams = tree
        .lookup_entry_by_path("streams")?
        .ok_or("no registered Stream")?
        .object()?
        .try_into_tree()?;
    let mut registered = vec![];
    for shard in streams.iter() {
        let shard = shard?;
        let dir = shard.object()?.try_into_tree()?;
        for file in dir.iter() {
            let file = file?;
            let path = format!("streams/{}/{}", shard.filename(), file.filename());
            let raw = blob(tree, &path)?;
            let stream = Document::read(&raw)?;
            let Entry::Stream(Stream { id, name, branch }) = stream.entry()? else {
                return Err("invalid Stream".into());
            };
            let label = key(*id);
            if path != format!("streams/{}/{label}.cbor", &label[..2])
                || !branch.starts_with("refs/heads/")
                || gix::refs::FullName::try_from(branch.as_str()).is_err()
            {
                return Err("invalid Stream registration".into());
            }
            registered.push(Stream {
                id: *id,
                name: name.clone(),
                branch: branch.clone(),
            });
        }
    }
    Ok(Registration {
        repository: *repository_id,
        default_stream: *default_stream,
        streams: registered,
    })
}

fn random_id() -> StoreResult<Id> {
    random_id_from(std::path::Path::new("/dev/urandom"))
}

fn random_id_from(path: &std::path::Path) -> StoreResult<Id> {
    let mut bytes = [0; 13];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
    Ok(Id(bytes))
}

#[cfg(test)]
mod entropy_tests {
    use super::*;

    #[test]
    fn missing_entropy_source_names_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing-entropy");
        let error = random_id_from(&path).err().unwrap().to_string();
        assert!(error.contains(path.to_str().unwrap()), "{error}");
    }
}

fn open() -> Result<gix::Repository> {
    let cwd = std::env::current_dir().map_err(refusal)?;
    let repo = crate::repo::discover::discover(&cwd).ok_or_else(|| {
        Error::preflight(
            "open a trusted Git repository or run git init first; this build does not support SHA-256 repositories",
        )
    })?;
    crate::repo::open_for_commit(repo.git_dir()).map_err(refusal)
}

fn snapshot(repo: &gix::Repository) -> StoreResult<Option<gix::ObjectId>> {
    let Some(state) = repo.try_find_reference(STATE)? else {
        return Ok(None);
    };
    let old = state
        .try_id()
        .ok_or("symbolic metadata reference")?
        .detach();
    Ok(Some(old))
}

/// Before registration, the checked-out Git branch is the integration line.
/// Once registered, require the exact ref of a Stream in this snapshot.
pub(crate) fn require_stream(repo: &gix::Repository, branch: &str) -> Result<()> {
    let Some(tip) = snapshot(repo).map_err(refusal)? else {
        return Ok(());
    };
    let tree = repo
        .find_commit(tip)
        .map_err(refusal)?
        .tree()
        .map_err(refusal)?;
    if registered(&tree)
        .map_err(refusal)?
        .streams
        .iter()
        .any(|s| s.branch == branch)
    {
        Ok(())
    } else {
        Err(Error::preflight(format!(
            "Git branch {branch} is not a registered Stream"
        )))
    }
}

pub(crate) struct Identity {
    pub id: String,
    pub stream: String,
    pub warnings: Vec<String>,
}

fn existing(
    repo: &gix::Repository,
    old: gix::ObjectId,
    requested: Option<&str>,
) -> Result<Identity> {
    let tree = repo
        .find_commit(old)
        .map_err(refusal)?
        .tree()
        .map_err(refusal)?;
    let state = registered(&tree).map_err(refusal)?;
    let target = state
        .streams
        .iter()
        .find(|s| Some(s.id) == state.default_stream)
        .ok_or_else(|| Error::preflight("missing default Stream registration"))?;
    if let Some(wanted) = requested {
        if wanted != target.name {
            return Err(Error::preflight(format!(
                "registered default Stream is {}, not {wanted}; registration cannot replace it",
                target.name
            )));
        }
    }
    Ok(Identity {
        warnings: Vec::new(),
        id: key(state.repository),
        stream: target.name.clone(),
    })
}

fn check_remotes(repo: &gix::Repository) -> Result<Vec<String>> {
    use crate::git_runner::{self, Op, RemoteName};
    let mut warnings = Vec::new();
    let root = repo
        .workdir()
        .unwrap_or(repo.path())
        .canonicalize()
        .map_err(refusal)?;
    for remote in repo.remote_names().iter() {
        let name = RemoteName::parse(std::str::from_utf8(remote.as_slice()).map_err(refusal)?)
            .ok_or_else(|| Error::preflight("cannot verify remote name"))?;
        eprintln!("checking remote {remote} for repository identity");
        match git_runner::shared().run(&root, Op::RemoteState(name)) {
            Ok(out) if !out.stdout.is_empty() => {
                return Err(Error::preflight(format!(
                    "remote {remote} has a repository identity; fetch it with git fetch {remote} {STATE}:{STATE}"
                )));
            }
            Ok(_) => {}
            Err(_) => warnings.push(format!(
                "cannot verify remote {remote}. Before publishing this new identity, reconnect and check git ls-remote {remote} {STATE} for an existing identity"
            )),
        }
    }
    Ok(warnings)
}

fn stream_name(repo: &gix::Repository, stream: Option<&str>) -> Result<String> {
    let head = repo.head_name().map_err(refusal)?;
    let local = head
        .as_ref()
        .and_then(|head| std::str::from_utf8(head.as_bstr()).ok())
        .and_then(|s| s.strip_prefix("refs/heads/"));
    let remote = crate::repo::base_ref(repo);
    let configured = repo
        .config_snapshot()
        .string("init.defaultbranch")
        .map(|s| s.to_string());
    let available = |name: &str| -> Result<bool> {
        let branch = format!("refs/heads/{name}");
        if gix::refs::FullName::try_from(branch.as_str()).is_err() {
            return Ok(false);
        }
        Ok(Some(name) == local
            || repo
                .try_find_reference(branch.as_str())
                .map_err(refusal)?
                .is_some())
    };
    if let Some(name) = stream {
        return if available(name)? {
            Ok(name.to_owned())
        } else {
            Err(Error::preflight(
                "choose an existing local branch with --stream NAME",
            ))
        };
    }
    let origin = remote
        .as_deref()
        .and_then(|s| s.strip_prefix("refs/remotes/origin/"));
    if let Some(name) = origin {
        if !available(name)? {
            return Err(Error::preflight(format!(
                "origin's default Stream {name} has no local branch; choose a local branch with --stream NAME"
            )));
        }
    }
    for candidate in [
        origin,
        configured.as_deref(),
        local.filter(|s| matches!(*s, "main" | "master")),
    ]
    .into_iter()
    .flatten()
    {
        if available(candidate)? {
            return Ok(candidate.to_owned());
        }
    }
    Err(Error::preflight(
        "cannot determine a default branch; use --stream NAME",
    ))
}

pub(crate) fn init(requested: Option<&str>) -> Result<Identity> {
    let repo = open()?;
    if let Some(old) = snapshot(&repo).map_err(refusal)? {
        return existing(&repo, old, requested);
    }
    if repo.workdir().is_some() {
        let open = crate::change::open_change_ids(&repo)?;
        if !open.is_empty() {
            return Err(Error::preflight(format!(
                "finish open Changes before stw init: {}",
                open.join(", ")
            )));
        }
    }
    let warnings = check_remotes(&repo)?;
    let name = stream_name(&repo, requested)?;
    let branch = format!("refs/heads/{name}");
    let id = random_id().map_err(refusal)?;
    let stream = random_id().map_err(refusal)?;
    let label = key(stream);
    let data = Entry::Repository(Repository {
        id,
        default_stream: Some(stream),
    })
    .bytes()
    .map_err(refusal)?;
    let target = Entry::Stream(Stream {
        id: stream,
        name: name.clone(),
        branch,
    })
    .bytes()
    .map_err(refusal)?;
    let tree = repo.empty_tree();
    let writes = [
        ("layout.cbor".to_owned(), LAYOUT.to_vec()),
        ("repository.cbor".to_owned(), data),
        (format!("streams/{}/{label}.cbor", &label[..2]), target),
    ];
    for attempt in 0..32 {
        if let Some(old) = snapshot(&repo).map_err(failure)? {
            return existing(&repo, old, requested);
        }
        if publish(&repo, None, &tree, writes.clone(), "Register repository")? {
            return Ok(Identity {
                id: key(id),
                stream: name,
                warnings,
            });
        }
        std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
    }
    Err(contention(&repo))
}

fn refusal(e: impl std::fmt::Display) -> Error {
    Error::preflight(e.to_string())
}
fn failure(e: impl std::fmt::Display) -> Error {
    Error::repository(e.to_string())
}

pub(crate) fn add_task(plan: impl Fn(Id, &Registration) -> Result<Entry>) -> Result<String> {
    let repo = open()?;
    let id = random_id().map_err(refusal)?;
    let label = key(id);
    let path = format!("tasks/{}/{label}.cbor", &label[..2]);
    for attempt in 0..32 {
        let old = snapshot(&repo)
            .map_err(refusal)?
            .ok_or_else(|| Error::preflight("no registered repository here; run stw init only in the first clone to create a new identity; in another clone fetch the metadata with git fetch origin refs/stw/v2/state:refs/stw/v2/state"))?;
        let tree = repo
            .find_commit(old)
            .map_err(refusal)?
            .tree()
            .map_err(refusal)?;
        let state = registered(&tree).map_err(refusal)?;
        if tree.lookup_entry_by_path(&path).map_err(refusal)?.is_some() {
            return Err(Error::preflight("Task ID already exists"));
        }
        let data = plan(id, &state)?.bytes().map_err(refusal)?;
        if publish(
            &repo,
            Some(old),
            &tree,
            [(path.clone(), data)],
            &format!("Create Task {label}"),
        )? {
            return Ok(label);
        }
        std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
    }
    Err(contention(&repo))
}

fn contention(repo: &gix::Repository) -> Error {
    let lock = repo.common_dir().join(format!("{STATE}.lock"));
    if lock.exists() {
        return Error::repository(format!("metadata lock at {}. Only if no stw or git process is running, remove this lock and retry",lock.display()));
    }
    Error::repository("another writer updated the metadata; retry the command")
}

fn publish(
    repo: &gix::Repository,
    old: Option<gix::ObjectId>,
    tree: &gix::Tree<'_>,
    writes: impl IntoIterator<Item = (String, Vec<u8>)>,
    message: &str,
) -> Result<bool> {
    let (name, email) = crate::replay::configured_user(repo)
        .ok_or_else(|| Error::preflight("configure Git user.name and user.email"))?;
    let signature = gix::actor::Signature {
        name,
        email,
        time: gix::date::Time::now_local_or_utc(),
    };
    let mut edit = tree.edit().map_err(failure)?;
    for (path, bytes) in writes {
        edit.upsert(
            path.as_str(),
            EntryKind::Blob,
            repo.write_blob(bytes).map_err(failure)?,
        )
        .map_err(failure)?;
    }
    let mut time = Default::default();
    let actor = signature.to_ref(&mut time);
    let updated = repo
        .new_commit_as(actor, actor, message, edit.write().map_err(failure)?, old)
        .map_err(failure)?;
    let previous = old.map_or(PreviousValue::MustNotExist, |id| {
        PreviousValue::MustExistAndMatch(id.into())
    });
    match repo.reference(STATE, updated.id, previous, message) {
        Ok(_) => Ok(true),
        Err(_)
            if snapshot(repo).map_err(failure)? != old
                || repo.common_dir().join(format!("{STATE}.lock")).exists() =>
        {
            Ok(false)
        }
        Err(e) => Err(failure(e)),
    }
}

/// Replace the State `old`, keeping `keep` reachable through it. `None` removes a file, which need not exist.
/// `false`: another writer was first.
fn publish_change(
    repo: &gix::Repository,
    old: gix::ObjectId,
    tree: &gix::Tree<'_>,
    writes: &[(String, Option<Vec<u8>>)],
    keep: &[gix::ObjectId],
    message: &str,
) -> Result<bool> {
    let (name, email) = crate::replay::configured_user(repo)
        .ok_or_else(|| Error::preflight("configure Git user.name and user.email"))?;
    let signature = gix::actor::Signature {
        name,
        email,
        time: gix::date::Time::now_local_or_utc(),
    };
    let mut edit = tree.edit().map_err(failure)?;
    for (path, bytes) in writes {
        match bytes {
            Some(bytes) => edit.upsert(
                path.as_str(),
                EntryKind::Blob,
                repo.write_blob(bytes).map_err(failure)?,
            ),
            None => edit.remove(path.as_str()),
        }
        .map_err(failure)?;
    }
    let mut time = Default::default();
    let actor = signature.to_ref(&mut time);
    // The previous State stays the first parent: history readers follow it.
    let parents = std::iter::once(old).chain(keep.iter().copied());
    let updated = repo
        .new_commit_as(
            actor,
            actor,
            message,
            edit.write().map_err(failure)?,
            parents,
        )
        .map_err(failure)?;
    match repo.reference(
        STATE,
        updated.id,
        PreviousValue::MustExistAndMatch(old.into()),
        message,
    ) {
        Ok(_) => Ok(true),
        Err(_)
            if snapshot(repo).map_err(failure)? != Some(old)
                || repo.common_dir().join(format!("{STATE}.lock")).exists() =>
        {
            Ok(false)
        }
        Err(e) => Err(failure(e)),
    }
}

pub(crate) mod abandon;
pub(crate) mod commit;
pub(crate) mod diff;
pub(crate) mod events;
pub mod land;
pub(crate) mod links;
mod proof;
pub(crate) mod read;
pub(crate) mod reopen;
pub(crate) mod review;
pub use review::{check_review, ReviewCheck, ReviewRequirement};
pub(crate) mod save;
pub(crate) mod source;
pub(crate) mod start;
pub(crate) mod take;
mod walk;
pub(crate) mod work_items;
