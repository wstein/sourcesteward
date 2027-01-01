//! The files of one Record: their list, and the text of one. Reads the tree of the Record, never a checkout.
use super::records::Stand;
use crate::task::changes;
use gix::bstr::{BString, ByteSlice};
use gix::object::tree::EntryKind;
use gix::ObjectId;
use stw_model::web::{ContentKind, WebContent, WebTree, WebTreeEntry};

/// The files that one list holds.
const ENTRIES: usize = 20_000;
/// What the page shows of one file.
const BYTES: u64 = 1024 * 1024;
const LINES: usize = 10_000;

/// Endings of files that are never text, as in the present viewer: such a file is not listed.
const NOT_TEXT: [&str; 14] = [
    ".png", ".jpg", ".jpeg", ".gif", ".webp", ".ico", ".pdf", ".zip", ".gz", ".tar", ".wasm",
    ".woff", ".woff2", ".ttf",
];

/// What the browser asks for.
#[derive(Default)]
pub(super) struct Wanted {
    pub at: Option<String>,
    pub path: Option<String>,
}

impl Wanted {
    pub(super) fn parse(query: &str) -> Self {
        let mut wanted = Self::default();
        for (name, value) in form_urlencoded::parse(query.as_bytes()) {
            match name.as_ref() {
                "at" => wanted.at = Some(value.into_owned()),
                "path" => wanted.path = Some(value.into_owned()),
                _ => {}
            }
        }
        wanted
    }
}

pub(super) fn tree(key: &str, stand: Stand) -> Option<WebTree> {
    let mut out = WebTree {
        api: "v1".into(),
        repository: key.to_owned(),
        name: stand.name,
        at: stand.record.map(|id| id.to_string()),
        streams: stand.streams,
        entries: Vec::new(),
        cut: false,
        unnamed: 0,
    };
    let Some(record) = stand.record else {
        return Some(out);
    };
    let root = stand
        .repo
        .find_commit(record)
        .ok()?
        .tree_id()
        .ok()?
        .detach();
    let mut folders: Vec<(ObjectId, String)> = vec![(root, String::new())];
    'folders: while let Some((id, above)) = folders.pop() {
        let folder = stand.repo.find_tree(id).ok()?;
        for entry in folder.iter() {
            let entry = entry.ok()?;
            let Ok(name) = entry.filename().to_str() else {
                out.unnamed += 1;
                continue;
            };
            let path = format!("{above}{name}");
            let submodule = match entry.mode().kind() {
                EntryKind::Tree => {
                    folders.push((entry.object_id(), path + "/"));
                    continue;
                }
                EntryKind::Link => continue,
                EntryKind::Commit => Some(entry.object_id().to_string()),
                EntryKind::Blob | EntryKind::BlobExecutable => {
                    let lower = name.to_ascii_lowercase();
                    if NOT_TEXT.iter().any(|ending| lower.ends_with(ending)) {
                        continue;
                    }
                    None
                }
            };
            if out.entries.len() >= ENTRIES {
                out.cut = true;
                break 'folders;
            }
            let secret = submodule.is_none() && changes::is_sensitive(&BString::from(name));
            out.entries.push(WebTreeEntry {
                path,
                submodule,
                secret,
            });
        }
    }
    out.entries.sort_by(|a, b| a.path.cmp(&b.path));
    Some(out)
}

pub(super) fn content(key: &str, stand: Stand, path: &str) -> Option<WebContent> {
    let record = stand.record?;
    let (kind, text, submodule) = read(&stand.repo, record, path);
    Some(WebContent {
        api: "v1".into(),
        repository: key.to_owned(),
        name: stand.name,
        at: record.to_string(),
        path: path.to_owned(),
        kind,
        body: text,
        submodule,
    })
}

fn read(
    repo: &gix::Repository,
    record: ObjectId,
    path: &str,
) -> (ContentKind, Option<String>, Option<String>) {
    let none = |kind| (kind, None, None);
    let found = repo.find_commit(record).ok().and_then(|commit| {
        let tree = commit.tree().ok()?;
        let entry = tree.lookup_entry(path.split('/')).ok()?;
        Some(entry.map(|entry| (entry.mode().kind(), entry.object_id())))
    });
    let (kind, id) = match found {
        Some(Some(found)) => found,
        Some(None) => return none(ContentKind::Missing),
        None => return none(ContentKind::Unread),
    };
    match kind {
        EntryKind::Tree => none(ContentKind::Missing),
        EntryKind::Commit => (ContentKind::Submodule, None, Some(id.to_string())),
        EntryKind::Link => none(ContentKind::Link),
        // By the name alone: nothing of such a file is read.
        _ if changes::is_sensitive(&BString::from(path)) => none(ContentKind::Secret),
        _ => {
            let Ok(header) = repo.find_header(id) else {
                return none(ContentKind::Unread);
            };
            if header.size() > BYTES {
                return none(ContentKind::Large);
            }
            let Ok(object) = repo.find_object(id) else {
                return none(ContentKind::Unread);
            };
            let data = &object.data;
            if crate::patch_id::is_binary(data) {
                none(ContentKind::Binary)
            } else if data.lines().count() > LINES {
                none(ContentKind::Large)
            } else {
                (
                    ContentKind::Text,
                    Some(data.to_str_lossy().into_owned()),
                    None,
                )
            }
        }
    }
}
