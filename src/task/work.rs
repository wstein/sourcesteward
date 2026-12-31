//! What a Task changed, from its base to its checkout: files and lines, saved, unsaved and untracked. Reads only,
//! starts no program, and stops at its limits with "unknown" rather than a part of the answer.
use crate::error::{Error, Result};
use gix::bstr::{BString, ByteSlice};
use gix::diff::blob::{Algorithm, Diff, InternedInput};
use gix::objs::tree::EntryKind;
use gix::ObjectId;
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;

/// More paths than this, or a larger file, and the numbers stay unknown.
const PATHS: usize = 2000;
const BYTES: u64 = 1 << 20;

/// `None` is unknown. Each file counts once: in `unsaved` when the checkout differs from its last commit, else in
/// `files`. Lines are the net change from the base to the checkout.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Work {
    pub files: Option<u64>,
    pub unsaved: Option<u64>,
    pub added: Option<u64>,
    pub removed: Option<u64>,
    /// Commits of the checkout that stw has not recorded yet.
    pub unrecorded: Option<u64>,
}

/// `dir` is the checkout, or without one the served repository. `base` is absent for a planned Task, which has
/// changed nothing; `recorded` is the last Record, else the base. Without a checkout only what the Records hold is
/// counted: unsaved files and unrecorded commits are unknown.
pub fn work(
    dir: &Path,
    checkout: bool,
    base: Option<ObjectId>,
    recorded: Option<ObjectId>,
    deadline: Instant,
) -> Work {
    let (Some(base), Some(recorded)) = (base, recorded) else {
        return Work {
            files: Some(0),
            unsaved: Some(0),
            added: Some(0),
            removed: Some(0),
            unrecorded: Some(0),
        };
    };
    read(dir, checkout, base, recorded, deadline).unwrap_or_default()
}

fn read(
    dir: &Path,
    checkout: bool,
    base: ObjectId,
    recorded: ObjectId,
    deadline: Instant,
) -> Result<Work> {
    let repo = crate::repo::open(dir)?;
    let head = if checkout {
        repo.head_id()?.detach()
    } else {
        recorded
    };
    let mut found = Work::default();
    if checkout {
        found.unrecorded = Some(crate::repo::count_range(&repo, head, recorded)? as u64);
    }
    let old = repo.find_commit(base)?.tree()?;
    let new = repo.find_commit(head)?.tree()?;
    let committed: BTreeSet<BString> = crate::patch_id::changed_files(&repo, &old, &new)
        .map_err(|why| Error::repository(why.to_string()))?
        .into_iter()
        .map(|file| file.path)
        .collect();
    let mut unsaved = BTreeSet::new();
    if checkout {
        let top = repo
            .workdir()
            .ok_or_else(|| Error::preflight("no checkout"))?;
        for path in candidates(&repo, deadline)? {
            if !same(&repo, &new, top, &path)? {
                unsaved.insert(path);
            }
        }
    }
    let all: BTreeSet<&BString> = committed.iter().chain(&unsaved).collect();
    if all.len() > PATHS {
        return Ok(found);
    }
    found.files = Some(committed.difference(&unsaved).count() as u64);
    found.unsaved = checkout.then_some(unsaved.len() as u64);
    let (mut added, mut removed) = (0u64, 0u64);
    for path in all {
        if Instant::now() >= deadline || is_sensitive(path) {
            return Ok(found);
        }
        let before = stored(&old, path)?;
        let after = match repo.workdir().filter(|_| unsaved.contains(path)) {
            Some(top) => on_disk(top, path)?,
            None => stored(&new, path)?,
        };
        let (Some(before), Some(after)) = (before.text(), after.text()) else {
            // A large file leaves the lines unknown; a binary one has none.
            if before.too_large() || after.too_large() {
                return Ok(found);
            }
            continue;
        };
        if before != after {
            let input = InternedInput::new(before, after);
            let diff = Diff::compute(Algorithm::Histogram, &input);
            added += u64::from(diff.count_additions());
            removed += u64::from(diff.count_removals());
        }
    }
    found.added = Some(added);
    found.removed = Some(removed);
    Ok(found)
}

/// Names of secret files, as in the present viewer: a list of names, no scan of the content. An untracked one is never
/// opened; a tracked one may be read and compared by the status, as `git status` does. Content and line count are never
/// shown. A template (`.env.example`) holds no secret.
fn is_sensitive(path: &BString) -> bool {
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
fn candidates(repo: &gix::Repository, deadline: Instant) -> Result<BTreeSet<BString>> {
    let items = repo
        .status(gix::progress::Discard)?
        .untracked_files(gix::status::UntrackedFiles::Files)
        .tree_index_track_renames(gix::status::tree_index::TrackRenames::Disabled)
        // Pairing renames would read untracked files, secret ones among them.
        .index_worktree_rewrites(None)
        .into_iter(Vec::<BString>::new())?;
    let mut paths = BTreeSet::new();
    for item in items {
        if Instant::now() >= deadline || paths.len() > PATHS {
            return Err(Error::preflight("too much to read"));
        }
        paths.insert(item?.location().to_owned());
    }
    Ok(paths)
}

/// What one side holds at a path.
enum Content {
    Absent,
    File(Vec<u8>),
    Link(Vec<u8>),
    /// A submodule or a folder: counted, without lines.
    Other,
    TooLarge,
}

impl Content {
    /// The bytes that have lines; a missing file has none of them.
    fn text(&self) -> Option<&[u8]> {
        match self {
            Self::Absent => Some(&[]),
            Self::File(data) | Self::Link(data) => (data.iter().take(8000))
                .all(|byte| *byte != 0)
                .then_some(data),
            Self::Other | Self::TooLarge => None,
        }
    }
    fn too_large(&self) -> bool {
        matches!(self, Self::TooLarge)
    }
}

fn stored(tree: &gix::Tree<'_>, path: &BString) -> Result<Content> {
    let Some(entry) = tree.lookup_entry(path.split_str("/"))? else {
        return Ok(Content::Absent);
    };
    Ok(match entry.mode().kind() {
        EntryKind::Blob | EntryKind::BlobExecutable | EntryKind::Link => {
            if entry.id().header()?.size() > BYTES {
                return Ok(Content::TooLarge);
            }
            let data = entry.object()?.detach().data;
            if entry.mode().kind() == EntryKind::Link {
                Content::Link(data)
            } else {
                Content::File(data)
            }
        }
        _ => Content::Other,
    })
}

fn on_disk(top: &Path, path: &BString) -> Result<Content> {
    let relative = gix::path::from_bstr(path.as_bstr());
    let file = top.join(relative.map_err(|why| Error::repository(why.to_string()))?);
    let Ok(meta) = std::fs::symlink_metadata(&file) else {
        return Ok(Content::Absent);
    };
    Ok(if meta.is_symlink() {
        let target = std::fs::read_link(&file)?;
        let target = gix::path::into_bstr(target);
        let target = target.map_err(|why| Error::repository(why.to_string()))?;
        Content::Link(target.into_owned().into())
    } else if !meta.is_file() {
        Content::Other
    } else if meta.len() > BYTES {
        Content::TooLarge
    } else {
        Content::File(std::fs::read(&file)?)
    })
}

/// Whether the checkout holds what its last commit holds.
fn same(repo: &gix::Repository, tree: &gix::Tree<'_>, top: &Path, path: &BString) -> Result<bool> {
    let entry = tree.lookup_entry(path.split_str("/"))?;
    let relative = gix::path::from_bstr(path.as_bstr());
    let file = top.join(relative.map_err(|why| Error::repository(why.to_string()))?);
    let meta = std::fs::symlink_metadata(&file).ok();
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
