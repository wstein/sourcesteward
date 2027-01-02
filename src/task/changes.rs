//! What differs between a base and a commit or a checkout, file by file: the one reader for the numbers on the cards
//! and for the files and diffs of a Task. Reads only and starts no program.
use crate::error::{Error, Result};
use crate::patch_id::{self, FileChange};
use gix::bstr::{BString, ByteSlice};
use gix::objs::tree::EntryKind;
use gix::ObjectId;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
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
    /// As the checkout holds it, with this mode.
    Disk(EntryKind),
}

#[derive(Debug)]
pub(crate) struct Entry {
    pub(crate) path: BString,
    /// Set for a rename.
    pub(crate) old_path: Option<BString>,
    pub(crate) similarity: Option<u64>,
    pub(crate) old: Stored,
    pub(crate) new: New,
    /// The last commit differs from the base.
    pub(crate) committed: bool,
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
    let mut disk = Disk::new(repo, top)?;
    let mut changed = Vec::new();
    for path in candidates(repo, deadline)? {
        if !disk.same(head, &path)? {
            changed.push(path);
        }
    }
    // A rename stays one while its source is gone and its destination is there, edited or not. Else its two paths
    // are compared on their own, so that no stale rename consumes a source that is back.
    let mut split = Vec::new();
    for entry in found.values() {
        let Some(old) = &entry.old_path else {
            continue;
        };
        let back = changed.contains(old) && disk.kind(old, entry.old)?.is_some();
        let gone = changed.contains(&entry.path) && disk.kind(&entry.path, entry.old)?.is_none();
        if back || gone {
            split.push(entry.path.clone());
        }
    }
    for path in split {
        let Some(entry) = found.remove(&path) else {
            continue;
        };
        let Some(old_path) = entry.old_path else {
            continue;
        };
        for (path, old, new) in [(old_path, entry.old, New::Gone), (path, None, entry.new)] {
            found.insert(
                path.clone(),
                Entry {
                    path,
                    old_path: None,
                    similarity: None,
                    old,
                    new,
                    committed: true,
                    unsaved: false,
                    untracked: false,
                },
            );
        }
    }
    for path in changed {
        let present = disk.kind(&path, tree_entry(head, &path)?)?;
        let untracked = index.entry_by_path(path.as_bstr()).is_none()
            && head.lookup_entry(path.split_str("/"))?.is_none();
        let old = tree_entry(base, &path)?;
        let entry = found.entry(path.clone()).or_insert_with(|| Entry {
            path: path.clone(),
            old_path: None,
            similarity: None,
            old,
            new: New::Gone,
            committed: false,
            unsaved: true,
            untracked,
        });
        entry.new = present.map_or(New::Gone, New::Disk);
        entry.unsaved = true;
        entry.untracked = untracked;
    }
    // Gone again, or back to what the base holds: nothing to show.
    let mut entries = Vec::new();
    for entry in found.into_values() {
        let nothing = match (entry.old, entry.new) {
            (None, New::Gone) => true,
            (Some(_), New::Disk(_)) if entry.old_path.is_none() => disk.same(base, &entry.path)?,
            _ => false,
        };
        // It stays listed while the checkout differs from its last commit.
        if !nothing || entry.unsaved {
            entries.push(entry);
        }
    }
    Ok(entries)
}

fn unpaired(files: Vec<FileChange>) -> Vec<Entry> {
    files
        .into_iter()
        .map(|file| Entry {
            path: file.path,
            old_path: None,
            similarity: None,
            old: file.old,
            new: file
                .new
                .map_or(New::Gone, |(kind, id)| New::Object(kind, id)),
            committed: true,
            unsaved: false,
            untracked: false,
        })
        .collect()
}

/// A path as a message names it: quoted as in the header of a patch when it holds bytes a terminal would act on.
pub(crate) fn quoted(path: &BString) -> String {
    String::from_utf8_lossy(&crate::patch_id::quote_path(b"", path.as_bstr())).into_owned()
}

/// Folders of the checkout that are repositories of their own and no submodule of `head`: none of their files is
/// compared.
pub(crate) fn nested(
    repo: &gix::Repository,
    head: &gix::Tree<'_>,
    top: &Path,
    deadline: Instant,
) -> Result<Vec<BString>> {
    let mut found = Vec::new();
    for mut path in candidates(repo, deadline)? {
        if path.last() == Some(&b'/') {
            path.pop();
        }
        let folder = found_on_disk(top, &path)?.is_some_and(|meta| meta.is_dir());
        if folder
            && place(top, &path)?.join(".git").exists()
            && !matches!(tree_entry(head, &path)?, Some((EntryKind::Commit, _)))
        {
            found.push(path);
        }
    }
    Ok(found)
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
        committed: true,
        unsaved: false,
        untracked: false,
    };
    if !pairable {
        return Ok(unpaired(files));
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
    /// Stored through a filter program, which is not run.
    Filtered,
}

pub(crate) enum Sides {
    Text(Vec<u8>, Vec<u8>),
    Binary,
    Large,
    Submodule(Option<ObjectId>, Option<ObjectId>),
    /// A secret name: never read for a checkout.
    Secret,
    Filtered,
}

/// Read both sides. A checkout with a secret name returns no content; a commit can show its stored content.
pub(crate) fn contents(
    repo: &gix::Repository,
    entry: &Entry,
    disk: Option<&mut Disk<'_>>,
) -> Result<Option<(Content, Content)>> {
    contents_with_limit(repo, entry, disk, BYTES)
}

/// The same protected reader without the viewer's per-file display limit, for a complete patch.
pub(crate) fn full_contents(
    repo: &gix::Repository,
    entry: &Entry,
    disk: Option<&mut Disk<'_>>,
) -> Result<Option<(Content, Content)>> {
    contents_with_limit(repo, entry, disk, u64::MAX)
}

fn contents_with_limit(
    repo: &gix::Repository,
    entry: &Entry,
    disk: Option<&mut Disk<'_>>,
    limit: u64,
) -> Result<Option<(Content, Content)>> {
    if disk.is_some()
        && (is_sensitive(&entry.path) || entry.old_path.as_ref().is_some_and(is_sensitive))
    {
        return Ok(None);
    }
    let old = match entry.old {
        None => Content::Absent,
        Some((kind, id)) => stored(repo, kind, id, limit)?,
    };
    let new = match (entry.new, disk) {
        (New::Object(kind, id), _) => stored(repo, kind, id, limit)?,
        (New::Disk(_), Some(disk)) => disk.read_with_limit(&entry.path, limit)?,
        _ => Content::Absent,
    };
    Ok(Some((old, new)))
}

/// Classify both sides for the viewer without running external filters.
pub(crate) fn sides(
    repo: &gix::Repository,
    entry: &Entry,
    disk: Option<&mut Disk<'_>>,
) -> Result<Sides> {
    let Some((old, new)) = contents(repo, entry, disk)? else {
        return Ok(Sides::Secret);
    };
    let id = |content: &Content| match content {
        Content::Submodule(id) => *id,
        _ => None,
    };
    if matches!(old, Content::Submodule(_)) || matches!(new, Content::Submodule(_)) {
        return Ok(Sides::Submodule(id(&old), id(&new)));
    }
    if matches!(new, Content::Filtered) {
        return Ok(Sides::Filtered);
    }
    let bytes = |content| match content {
        Content::Absent => Some(Vec::new()),
        Content::File(data) | Content::Link(data) => Some(data),
        Content::Submodule(_) | Content::TooLarge | Content::Filtered => None,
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
        // Only the commit of a submodule: a look into its files would follow its own configuration.
        .index_worktree_submodules(gix::status::Submodule::Given {
            ignore: gix::submodule::config::Ignore::Dirty,
            check_dirty: false,
        })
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
    // A submodule that no `.gitmodules` names is not part of the status.
    let index = repo
        .index_or_empty()
        .map_err(|why| Error::repository(why.to_string()))?;
    for entry in index.entries() {
        if entry.mode == gix::index::entry::Mode::COMMIT {
            paths.insert(entry.path(&index).to_owned());
        }
    }
    Ok(paths.into_iter().collect())
}

fn tree_entry(tree: &gix::Tree<'_>, path: &BString) -> Result<Stored> {
    Ok(tree
        .lookup_entry(path.split_str("/"))?
        .map(|entry| (entry.mode().kind(), entry.object_id()))
        .filter(|(kind, _)| *kind != EntryKind::Tree))
}

fn stored(repo: &gix::Repository, kind: EntryKind, id: ObjectId, limit: u64) -> Result<Content> {
    if kind == EntryKind::Commit {
        return Ok(Content::Submodule(Some(id)));
    }
    if repo.find_header(id)?.size() > limit {
        return Ok(Content::TooLarge);
    }
    let data = repo.find_object(id)?.detach().data;
    Ok(match kind {
        EntryKind::Link => Content::Link(data),
        _ => Content::File(data),
    })
}

fn place(top: &Path, path: &BString) -> Result<std::path::PathBuf> {
    let relative =
        gix::path::from_bstr(path.as_bstr()).map_err(|why| Error::repository(why.to_string()))?;
    if relative.components().any(|component| match component {
        std::path::Component::Normal(name) => name.as_encoded_bytes().eq_ignore_ascii_case(b".git"),
        _ => true,
    }) {
        return Err(Error::preflight("unsafe worktree path"));
    }
    Ok(top.join(relative))
}

fn unread(path: &BString, why: std::io::Error) -> Error {
    Error::repository(format!("{}: {why}", quoted(path)))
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

/// The commit a submodule's clone in the checkout stands on; `None` where the folder holds no clone.
fn submodule_head(dir: &Path) -> Option<ObjectId> {
    if !dir.join(".git").exists() {
        return None;
    }
    let repo = crate::repo::open_isolated(dir).ok()?;
    repo.head_id().ok().map(|id| id.detach())
}

/// The checkout, read as Git would store it: line endings and encodings converted. No filter program runs, as
/// `repo::open` drops them; a file that names one is not compared.
pub(crate) struct Disk<'repo> {
    top: PathBuf,
    repo: &'repo gix::Repository,
    pipeline: gix::filter::Pipeline<'repo>,
    index: gix::worktree::IndexPersistedOrInMemory,
    attributes: gix::AttributeStack<'repo>,
    /// `core.filemode`: whether the executable bit of the checkout means anything.
    filemode: bool,
}

impl<'repo> Disk<'repo> {
    pub(crate) fn new(repo: &'repo gix::Repository, top: &Path) -> Result<Self> {
        let failed = |why: String| Error::repository(why);
        let (pipeline, index) = repo
            .filter_pipeline(None)
            .map_err(|why| failed(why.to_string()))?;
        let attributes = repo
            .attributes_only(
                &index,
                gix::worktree::stack::state::attributes::Source::WorktreeThenIdMapping,
            )
            .map_err(|why| failed(why.to_string()))?;
        Ok(Disk {
            top: top.to_owned(),
            repo,
            pipeline,
            index,
            attributes,
            filemode: repo
                .config_snapshot()
                .boolean("core.filemode")
                .unwrap_or(true),
        })
    }

    /// The mode the checkout has at `path`; `before` answers where the bit is not tracked. `None` where no file,
    /// link or submodule is.
    fn kind(&self, path: &BString, before: Stored) -> Result<Option<EntryKind>> {
        let Some(meta) = found_on_disk(&self.top, path)? else {
            return Ok(None);
        };
        Ok(if meta.is_symlink() {
            Some(EntryKind::Link)
        } else if meta.is_dir() {
            submodule_head(&place(&self.top, path)?).map(|_| EntryKind::Commit)
        } else if !meta.is_file() {
            None
        } else if !self.filemode {
            Some(match before {
                Some((EntryKind::BlobExecutable, _)) => EntryKind::BlobExecutable,
                _ => EntryKind::Blob,
            })
        } else if std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o100 != 0 {
            Some(EntryKind::BlobExecutable)
        } else {
            Some(EntryKind::Blob)
        })
    }

    /// Whether the attributes of `path` name a filter.
    pub(crate) fn filtered(&mut self, path: &BString) -> Result<bool> {
        let mut found = self.attributes.selected_attribute_matches(["filter"]);
        self.attributes
            .at_entry(path.as_bstr(), None)?
            .matching_attributes(&mut found);
        let named = found
            .iter_selected()
            .any(|one| matches!(one.assignment.state, gix::attrs::StateRef::Value(_)));
        Ok(named)
    }

    fn read(&mut self, path: &BString) -> Result<Content> {
        self.read_with_limit(path, BYTES)
    }

    fn read_with_limit(&mut self, path: &BString, limit: u64) -> Result<Content> {
        let file = place(&self.top, path)?;
        let Some(meta) = found_on_disk(&self.top, path)? else {
            return Ok(Content::Absent);
        };
        if meta.is_symlink() {
            let target = std::fs::read_link(&file).map_err(|why| unread(path, why))?;
            let target = gix::path::into_bstr(target);
            let target = target.map_err(|why| Error::repository(why.to_string()))?;
            return Ok(Content::Link(target.into_owned().into()));
        }
        if !meta.is_file() {
            return Ok(Content::Submodule(submodule_head(&file)));
        }
        if meta.len() > limit {
            return Ok(Content::TooLarge);
        }
        if self.filtered(path)? {
            return Ok(Content::Filtered);
        }
        let raw = std::fs::read(&file).map_err(|why| unread(path, why))?;
        let relative = gix::path::from_bstr(path.as_bstr())
            .map_err(|why| Error::repository(why.to_string()))?;
        let mut stored = Vec::new();
        // A conversion that Git would refuse (`core.safecrlf`) leaves the file not compared.
        let converted = self
            .pipeline
            .convert_to_git(raw.as_slice(), &relative, &self.index);
        Ok(match converted {
            Ok(mut out) => {
                std::io::Read::read_to_end(&mut out, &mut stored)?;
                Content::File(stored)
            }
            Err(_) => Content::Filtered,
        })
    }

    /// Whether the checkout holds at `path` what `tree` holds there.
    fn same(&mut self, tree: &gix::Tree<'_>, path: &BString) -> Result<bool> {
        let entry = tree.lookup_entry(path.split_str("/"))?;
        let meta = found_on_disk(&self.top, path)?;
        let (Some(entry), Some(meta)) = (&entry, &meta) else {
            // A folder in place of nothing is no file.
            return Ok(entry.is_none() && meta.is_none_or(|meta| meta.is_dir()));
        };
        let kind = entry.mode().kind();
        if kind == EntryKind::Commit {
            // A submodule without its clone has not moved.
            return Ok(meta.is_dir()
                && submodule_head(&place(&self.top, path)?)
                    .is_none_or(|head| head == entry.object_id()));
        }
        // A file with a secret name is not opened here: a candidate of the status is taken as changed.
        if self.kind(path, Some((kind, entry.object_id())))? != Some(kind) || is_sensitive(path) {
            return Ok(false);
        }
        let (Content::File(data) | Content::Link(data)) = self.read(path)? else {
            // Too large or filtered to compare: take it as changed.
            return Ok(false);
        };
        let hash = gix::objs::compute_hash(self.repo.object_hash(), gix::object::Kind::Blob, &data)
            .map_err(|why| Error::repository(why.to_string()))?;
        Ok(hash == entry.object_id())
    }
}

#[cfg(test)]
mod path_boundary_tests {
    use super::*;

    #[test]
    fn checkout_paths_exclude_git_metadata_and_traversal() {
        let root = tempfile::tempdir().unwrap();
        for path in [".git/config", "dir/.GiT/config", "../outside", "/absolute"] {
            assert!(place(root.path(), &BString::from(path)).is_err(), "{path}");
        }
        assert_eq!(
            place(root.path(), &BString::from("dir/file")).unwrap(),
            root.path().join("dir/file")
        );
    }
}
