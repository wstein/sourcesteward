//! Create planned Tasks in a registered repository. DATA-08, layout 1.
use crate::error::{Error, Result};
use crate::task_storage::{Document, Entry, Id, Lifecycle, Repository, Stream, Task};
use gix::objs::tree::EntryKind;
use std::io::Read;

const PARALLEL: &str = "refs/stw-v2/state";
const STATE: &str = "refs/stw/v2/state";
const LAYOUT: &[u8] = &[0xa4, 0, 1, 1, 12, 2, 1, 3, 1];

#[derive(clap::Subcommand)]
pub(crate) enum Action {
    /// Create a planned Task and print its ID. Leave the worktree and author claim for start.
    Create {
        title: String,
        /// Registered Stream name. Defaults to the repository's configured Stream.
        #[arg(long)]
        into: Option<String>,
    },
}

pub(crate) fn run(action: Action) -> Result<u8> {
    let Action::Create { title, into } = action;
    let id = create(title, into.as_deref())
        .map_err(|e| Error::repository(format!("task create: {e}")))?;
    println!("{id}");
    Ok(0)
}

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

fn registered(tree: &gix::Tree<'_>, target: Option<&str>) -> StoreResult<Id> {
    if blob(tree, "layout.cbor")? != LAYOUT {
        return Err("unsupported repository layout".into());
    }
    let raw = blob(tree, "repository.cbor")?;
    let repository = Document::read(&raw)?;
    let Entry::Repository(Repository { default_stream, .. }) = repository.entry()? else {
        return Err("invalid repository".into());
    };
    let streams = tree
        .lookup_entry_by_path("streams")?
        .ok_or("no registered Stream")?
        .object()?
        .try_into_tree()?;
    let mut found = None;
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
            if target.map_or(Some(*id) == *default_stream, |wanted| wanted == name)
                && found.replace(*id).is_some()
            {
                return Err("ambiguous Stream".into());
            }
        }
    }
    found.ok_or_else(|| "choose a registered Stream with --into".into())
}

fn create(title: String, target: Option<&str>) -> StoreResult<String> {
    let repo = gix::discover(".")?;
    let (reference, state) = match (
        repo.try_find_reference(STATE)?,
        repo.try_find_reference(PARALLEL)?,
    ) {
        (Some(state), None) => (STATE, state),
        (None, Some(state)) => (PARALLEL, state),
        (None, None) => return Err("no registered repository".into()),
        _ => return Err("ambiguous V2 repository stores".into()),
    };
    let old = state
        .try_id()
        .ok_or("symbolic metadata reference")?
        .detach();
    let tree = repo.find_commit(old)?.tree()?;
    let target = registered(&tree, target)?;
    let mut random = [0; 13];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    let id = Id(random);
    let label = key(id);
    let path = format!("tasks/{}/{label}.cbor", &label[..2]);
    if tree.lookup_entry_by_path(&path)?.is_some() {
        return Err("Task ID already exists".into());
    }
    let bytes = Entry::Task(Task {
        id,
        title,
        lifecycle: Lifecycle::Planned,
        target,
        items: vec![],
        base: None,
        records: None,
        predecessor: None,
        current: None,
    })
    .bytes()?;
    let (name, email) =
        crate::replay::configured_user(&repo).ok_or("configure Git user.name and user.email")?;
    let signature = gix::actor::Signature {
        name,
        email,
        time: gix::date::Time::now_local_or_utc(),
    };
    let mut edit = tree.edit()?;
    edit.upsert(path.as_str(), EntryKind::Blob, repo.write_blob(bytes)?)?;
    let mut time = Default::default();
    let actor = signature.to_ref(&mut time);
    let updated = repo.new_commit_as(
        actor,
        actor,
        format!("Create Task {label}"),
        edit.write()?,
        [old],
    )?;
    repo.reference(
        reference,
        updated.id,
        gix::refs::transaction::PreviousValue::MustExistAndMatch(old.into()),
        "stw task create",
    )?;
    Ok(label)
}
