//! What differs between a base and a commit or a checkout, file by file: the one reader for the numbers on the cards
//! and for the files and diffs of a Task. Reads only and starts no program.
use crate::error::{Error, Result};
use crate::patch_id::{self, FileChange};
use gix::bstr::{BString, ByteSlice};
use gix::objs::tree::EntryKind;
use gix::ObjectId;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

/// More paths than this and the checkout stays unread.
pub(crate) const PATHS: usize = 2000;
/// A larger file is counted and not read.
pub(crate) const BYTES: u64 = 1 << 20;

pub(crate) type Stored = Option<(EntryKind, ObjectId)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum New {
    Gone,
    Object(EntryKind, ObjectId),
    /// As the checkout holds it.
    Disk,
}

#[derive(Debug)]
pub(crate) struct Entry {
    pub(crate) path: BString,
    /// Set for a rename.
    pub(crate) old_path: Option<BString>,
    pub(crate) similarity: Option<u64>,
    pub(crate) old: Stored,
    pub(crate) new: New,
    /// The checkout differs from its last commit.
    pub(crate) unsaved: bool,
    pub(crate) untracked: bool,
}

/// Every file that differs from `base` to `head`, or with `top` to the checkout on `head`; ordered by path.
/// A rename is found among committed files only.
pub(crate) fn between(
    repo: &gix::Repository,
    base: &gix::Tree<'_>,
    head: &gix::Tree<'_>,
    top: Option<&Path>,
    deadline: Instant,
) -> Result<Vec<Entry>> {
    let files = patch_id::changed_files(repo, base, head)
        .map_err(|why| Error::repository(why.to_string()))?;
    let mut found = BTreeMap::new();
    for entry in committed(repo, files)? {
        found.insert(entry.path.clone(), entry);
    }
    let Some(top) = top else {
        return Ok(found.into_values().collect());
    };
    let index = repo
        .index_or_empty()
        .map_err(|why| Error::repository(why.to_string()))?;
    for path in candidates(repo, deadline)? {
        if same(repo, head, top, &path)? {
            continue;
        }
        let present = found_on_disk(top, &path)?.is_some_and(|meta| !meta.is_dir());
        let untracked = index.entry_by_path(path.as_bstr()).is_none()
            && head.lookup_entry(path.split_str("/"))?.is_none();
        let old = tree_entry(base, &path)?;
        let entry = found.entry(path.clone()).or_insert_with(|| Entry {
            path: path.clone(),
            old_path: None,
            similarity: None,
            old,
            new: New::Gone,
            unsaved: true,
            untracked,
        });
        entry.new = if present { New::Disk } else { New::Gone };
        entry.unsaved = true;
        entry.untracked = untracked;
    }
    // Gone again, or back to what the base holds: nothing to show.
    let mut entries = Vec::new();
    for entry in found.into_values() {
        let nothing = match (entry.old, entry.new) {
            (None, New::Gone) => true,
            (Some(_), New::Disk) if entry.old_path.is_none() => same(repo, base, top, &entry.path)?,
            _ => false,
        };
        // It stays listed while the checkout differs from its last commit.
        if !nothing || entry.unsaved {
            entries.push(entry);
        }
    }
    Ok(entries)
}

/// The committed difference with renames paired; beyond the limits each path stands alone.
fn committed(repo: &gix::Repository, files: Vec<FileChange>) -> Result<Vec<Entry>> {
    let small = |side: &Stored| {
        side.is_none_or(|(kind, id)| {
            kind == EntryKind::Commit || repo.find_header(id).is_ok_and(|h| h.size() <= BYTES)
        })
    };
    let pairable = files.len() <= PATHS && files.iter().all(|f| small(&f.old) && small(&f.new));
    let new = |side: Stored| side.map_or(New::Gone, |(kind, id)| New::Object(kind, id));
    let entry = |path: BString, old, after| Entry {
        path,
        old_path: None,
        similarity: None,
        old,
        new: new(after),
        unsaved: false,
        untracked: false,
    };
    if !pairable {
        return Ok(files
            .into_iter()
            .map(|f| entry(f.path, f.old, f.new))
            .collect());
    }
    let pairs = crate::patch_rename::paired_entries(repo, files)
        .map_err(|why| Error::repository(why.to_string()))?;
    Ok(pairs
        .into_iter()
        .map(|pair| {
            let mut found = entry(pair.new_path.clone(), pair.old, pair.new);
            if pair.similarity.is_some() {
                found.old_path = Some(pair.old_path);
                found.similarity = pair.similarity;
            }
            found
        })
        .collect())
}

/// What one side holds at a path.
pub(crate) enum Content {
    Absent,
    File(Vec<u8>),
    Link(Vec<u8>),
    /// A submodule, by its commit; or a folder, a nested repository.
    Submodule(Option<ObjectId>),
    TooLarge,
}

pub(crate) enum Sides {
    Text(Vec<u8>, Vec<u8>),
    Binary,
    Large,
    Submodule(Option<ObjectId>, Option<ObjectId>),
    /// A secret name: never read for a checkout.
    Secret,
}

/// Both sides of an entry for reading lines. With `top` this is the view of a checkout, which shows nothing of a
/// file with a secret name; a commit shows it, as the present viewer does.
pub(crate) fn sides(repo: &gix::Repository, entry: &Entry, top: Option<&Path>) -> Result<Sides> {
    if top.is_some()
        && (is_sensitive(&entry.path) || entry.old_path.as_ref().is_some_and(is_sensitive))
    {
        return Ok(Sides::Secret);
    }
    let old = match entry.old {
        None => Content::Absent,
        Some((kind, id)) => stored(repo, kind, id)?,
    };
    let new = match (entry.new, top) {
        (New::Object(kind, id), _) => stored(repo, kind, id)?,
        (New::Disk, Some(top)) => on_disk(top, &entry.path)?,
        _ => Content::Absent,
    };
    let id = |content: &Content| match content {
        Content::Submodule(id) => *id,
        _ => None,
    };
    if matches!(old, Content::Submodule(_)) || matches!(new, Content::Submodule(_)) {
        return Ok(Sides::Submodule(id(&old), id(&new)));
    }
    let bytes = |content| match content {
        Content::Absent => Some(Vec::new()),
        Content::File(data) | Content::Link(data) => Some(data),
        Content::Submodule(_) | Content::TooLarge => None,
    };
    Ok(match (bytes(old), bytes(new)) {
        (Some(old), Some(new)) if patch_id::is_binary(&old) || patch_id::is_binary(&new) => {
            Sides::Binary
        }
        (Some(old), Some(new)) => Sides::Text(old, new),
        _ => Sides::Large,
    })
}

/// Added and removed lines.
pub(crate) fn count(old: &[u8], new: &[u8]) -> (u64, u64) {
    let mut found = (0, 0);
    for hunk in patch_id::unified(old, new) {
        found.0 += hunk.lines.iter().filter(|(sign, _)| *sign == b'+').count() as u64;
        found.1 += hunk.lines.iter().filter(|(sign, _)| *sign == b'-').count() as u64;
    }
    found
}

/// Names of secret files, as in the present viewer: a list of names, no scan of the content. An untracked one is never
/// opened; a tracked one may be read and compared by the status, as `git status` does. A template (`.env.example`)
/// holds no secret.
pub(crate) fn is_sensitive(path: &BString) -> bool {
    let name = path.rsplit(|byte| *byte == b'/').next().unwrap_or_default();
    let name = name.to_ascii_lowercase();
    let starts = |prefix: &str| name.starts_with(prefix.as_bytes());
    let ends = |suffix: &str| name.ends_with(suffix.as_bytes());
    !ends(".example")
        && ([
            ".env",
            "id_rsa",
            "id_ed25519",
            "id_ecdsa",
            "secrets.",
            "credentials",
        ]
        .into_iter()
        .any(starts)
            || ends(".pem")
            || ends(".key")
            || matches!(name.as_slice(), b".npmrc" | b".pypirc" | b".netrc"))
}

/// Paths that may differ from the last commit of the checkout, untracked ones one by one.
fn candidates(repo: &gix::Repository, deadline: Instant) -> Result<Vec<BString>> {
    let items = repo
        .status(gix::progress::Discard)?
        .untracked_files(gix::status::UntrackedFiles::Files)
        .tree_index_track_renames(gix::status::tree_index::TrackRenames::Disabled)
        // Pairing renames would read untracked files, secret ones among them.
        .index_worktree_rewrites(None)
        .into_iter(Vec::<BString>::new())?;
    let mut paths = std::collections::BTreeSet::new();
    for item in items {
        if Instant::now() >= deadline || paths.len() > PATHS {
            return Err(Error::preflight("too much to read"));
        }
        paths.insert(item?.location().to_owned());
    }
    Ok(paths.into_iter().collect())
}

fn tree_entry(tree: &gix::Tree<'_>, path: &BString) -> Result<Stored> {
    Ok(tree
        .lookup_entry(path.split_str("/"))?
        .map(|entry| (entry.mode().kind(), entry.object_id()))
        .filter(|(kind, _)| *kind != EntryKind::Tree))
}

fn stored(repo: &gix::Repository, kind: EntryKind, id: ObjectId) -> Result<Content> {
    if kind == EntryKind::Commit {
        return Ok(Content::Submodule(Some(id)));
    }
    if repo.find_header(id)?.size() > BYTES {
        return Ok(Content::TooLarge);
    }
    let data = repo.find_object(id)?.detach().data;
    Ok(match kind {
        EntryKind::Link => Content::Link(data),
        _ => Content::File(data),
    })
}

fn place(top: &Path, path: &BString) -> Result<std::path::PathBuf> {
    let relative = gix::path::from_bstr(path.as_bstr());
    Ok(top.join(relative.map_err(|why| Error::repository(why.to_string()))?))
}

/// What the checkout holds at `path`, a link itself. Nothing is there beyond a link in place of a folder, as for
/// Git: what it leads to is no part of the checkout and is never read.
fn found_on_disk(top: &Path, path: &BString) -> Result<Option<std::fs::Metadata>> {
    let file = place(top, path)?;
    let linked = file
        .ancestors()
        .skip(1)
        .take_while(|folder| *folder != top)
        .any(|folder| std::fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_symlink()));
    Ok((!linked)
        .then(|| std::fs::symlink_metadata(file).ok())
        .flatten())
}

fn on_disk(top: &Path, path: &BString) -> Result<Content> {
    let file = place(top, path)?;
    let Some(meta) = found_on_disk(top, path)? else {
        return Ok(Content::Absent);
    };
    Ok(if meta.is_symlink() {
        let target = std::fs::read_link(&file)?;
        let target = gix::path::into_bstr(target);
        let target = target.map_err(|why| Error::repository(why.to_string()))?;
        Content::Link(target.into_owned().into())
    } else if !meta.is_file() {
        Content::Submodule(None)
    } else if meta.len() > BYTES {
        Content::TooLarge
    } else {
        Content::File(std::fs::read(&file)?)
    })
}

/// Whether the checkout holds at `path` what `tree` holds there.
fn same(repo: &gix::Repository, tree: &gix::Tree<'_>, top: &Path, path: &BString) -> Result<bool> {
    let entry = tree.lookup_entry(path.split_str("/"))?;
    let meta = found_on_disk(top, path)?;
    let (Some(entry), Some(meta)) = (&entry, &meta) else {
        // A folder in place of nothing is no file.
        return Ok(entry.is_none() && meta.is_none_or(|meta| meta.is_dir()));
    };
    Ok(match entry.mode().kind() {
        EntryKind::Commit => meta.is_dir(),
        kind => {
            let executable =
                std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o100 != 0;
            let same_kind = match kind {
                EntryKind::Link => meta.is_symlink(),
                EntryKind::Blob => meta.is_file() && !executable,
                EntryKind::BlobExecutable => meta.is_file() && executable,
                _ => false,
            };
            // A file with a secret name is not opened here: a candidate of the status is taken as changed.
            if !same_kind || meta.len() != entry.id().header()?.size() || is_sensitive(path) {
                return Ok(false);
            }
            let (Content::File(data) | Content::Link(data)) = on_disk(top, path)? else {
                // Too large to compare: take it as changed.
                return Ok(false);
            };
            gix::objs::compute_hash(repo.object_hash(), gix::object::Kind::Blob, &data)
                .map_err(|why| Error::repository(why.to_string()))?
                == entry.object_id()
        }
    })
}
