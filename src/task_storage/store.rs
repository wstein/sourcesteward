//! Layout 1. Pin one metadata tree per attempt and publish by comparing its original tip.
use super::{Document, Entry, Id, Repository, Stream};
use crate::error::{Error, Result};
use gix::objs::tree::EntryKind;
use gix::refs::transaction::PreviousValue;
use std::io::Read;
const PARALLEL: &str = "refs/stw-v2/state";
const STATE: &str = "refs/stw/v2/state";
const LAYOUT: &[u8] = &[0xa4, 0, 1, 1, 12, 2, 1, 3, 1];

type StoreResult<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn key(id: Id) -> String {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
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
    let mut bytes = [0; 13];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(Id(bytes))
}

fn open() -> Result<gix::Repository> {
    gix::discover(".").map_err(|e| {
        let detail = format!("{e:?}").to_lowercase();
        if detail.contains("sha256") || detail.contains("sha-256") {
            Error::preflight("SHA-256 Git repositories are unsupported by this build")
        } else {
            Error::preflight(format!("open a Git repository or run git init first: {e}"))
        }
    })
}

fn snapshot(repo: &gix::Repository) -> StoreResult<Option<(&'static str, gix::ObjectId)>> {
    let (reference, state) = match (
        repo.try_find_reference(STATE)?,
        repo.try_find_reference(PARALLEL)?,
    ) {
        (Some(state), None) => (STATE, state),
        (None, Some(state)) => (PARALLEL, state),
        (None, None) => return Ok(None),
        _ => return Err("ambiguous V2 repository stores".into()),
    };
    let old = state
        .try_id()
        .ok_or("symbolic metadata reference")?
        .detach();
    Ok(Some((reference, old)))
}

pub(crate) fn init() -> Result<String> {
    let repo = open()?;
    let (reference, old) = snapshot(&repo)
        .map_err(refusal)?
        .map_or((STATE, None), |(r, id)| (r, Some(id)));
    if let Some(old) = old {
        let tree = repo
            .find_commit(old)
            .map_err(refusal)?
            .tree()
            .map_err(refusal)?;
        return Ok(key(registered(&tree).map_err(refusal)?.repository));
    }
    let head = repo
        .head_name()
        .map_err(refusal)?
        .ok_or_else(|| Error::preflight("check out a branch before registration"))?;
    let branch = std::str::from_utf8(head.as_bstr()).map_err(refusal)?;
    let name = branch
        .strip_prefix("refs/heads/")
        .ok_or_else(|| Error::preflight("expected a local branch"))?;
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
        name: name.into(),
        branch: branch.into(),
    })
    .bytes()
    .map_err(refusal)?;
    let tree = repo.empty_tree();
    let writes = [
        ("layout.cbor".to_owned(), LAYOUT.to_vec()),
        ("repository.cbor".to_owned(), data),
        (format!("streams/{}/{label}.cbor", &label[..2]), target),
    ];
    publish(&repo, reference, None, &tree, writes, "Register repository")?;
    Ok(key(id))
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
        let (reference, old) = snapshot(&repo)
            .map_err(refusal)?
            .ok_or_else(|| Error::preflight("no registered repository here; run stw init first"))?;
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
            reference,
            Some(old),
            &tree,
            [(path.clone(), data)],
            &format!("Create Task {label}"),
        )? {
            return Ok(label);
        }
        std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
    }
    let lock = repo.common_dir().join(format!("{STATE}.lock"));
    if lock.exists() {
        return Err(Error::repository(format!("metadata lock at {}. Only if no stw or git process is running, remove this lock and retry",lock.display())));
    }
    Err(Error::repository(
        "another writer updated the metadata; retry the command",
    ))
}

fn publish<const N: usize>(
    repo: &gix::Repository,
    reference: &str,
    old: Option<gix::ObjectId>,
    tree: &gix::Tree<'_>,
    writes: [(String, Vec<u8>); N],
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
    match repo.reference(reference, updated.id, previous, message) {
        Ok(_) => Ok(true),
        Err(_)
            if old.is_some()
                && (snapshot(repo).map_err(failure)?.map(|(_, id)| id) != old
                    || repo.common_dir().join(format!("{reference}.lock")).exists()) =>
        {
            Ok(false)
        }
        Err(e) => Err(failure(e)),
    }
}
