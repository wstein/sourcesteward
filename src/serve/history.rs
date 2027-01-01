//! Where the lines of a file come from. Reads objects only, never a checkout.
use super::files;
use super::records::Stand;
use gix::bstr::ByteSlice;
use gix::ObjectId;
use std::cell::Cell;
use std::time::{Duration, Instant};
use stw_model::web::{ContentKind, WebAnnotation, WebBlameBlock};

/// What finding the Records of the lines may read before it gives up.
const OBJECTS: usize = 1_000_000;
const PATIENCE: Duration = Duration::from_secs(10);

pub(super) fn annotate(key: &str, stand: Stand, path: &str) -> Option<WebAnnotation> {
    let record = stand.record?;
    let (kind, body, _) = files::read(&stand.repo, record, path);
    let found = (kind == ContentKind::Text)
        .then(|| blocks(&stand.repo, record, path, OBJECTS))
        .flatten();
    Some(WebAnnotation {
        api: "v1".into(),
        repository: key.to_owned(),
        name: stand.name,
        at: record.to_string(),
        path: path.to_owned(),
        kind,
        unavailable: kind == ContentKind::Text && found.is_none(),
        body,
        blocks: found.unwrap_or_default(),
    })
}

/// The objects of a repository, until enough are read or enough time has passed. The blame of gix has no other
/// way to stop it.
struct Budget<'a> {
    objects: &'a gix::OdbHandle,
    left: Cell<usize>,
    until: Instant,
}

impl Budget<'_> {
    fn spend(&self) -> gix::Result<()> {
        let left = self.left.get();
        if left == 0 || Instant::now() > self.until {
            return Err(gix::error::Error::from_error(std::io::Error::other(
                "the budget is used up",
            )));
        }
        self.left.set(left - 1);
        Ok(())
    }
}

impl gix::objs::Find for Budget<'_> {
    fn try_find<'a>(
        &self,
        id: &gix::oid,
        buffer: &'a mut Vec<u8>,
    ) -> gix::Result<Option<gix::objs::Data<'a>>> {
        self.spend()?;
        gix::objs::Find::try_find(self.objects, id, buffer)
    }
}

impl gix::objs::FindHeader for Budget<'_> {
    fn try_header(&self, id: &gix::oid) -> gix::Result<Option<gix::objs::Header>> {
        self.spend()?;
        gix::objs::FindHeader::try_header(self.objects, id)
    }
}

fn blocks(
    repo: &gix::Repository,
    record: ObjectId,
    path: &str,
    objects: usize,
) -> Option<Vec<WebBlameBlock>> {
    let mut cache = repo.diff_resource_cache_for_tree_diff().ok()?;
    let found = gix::blame::file(
        Budget {
            objects: &repo.objects,
            left: Cell::new(objects),
            until: Instant::now() + PATIENCE,
        },
        gix::blame::Start::Commit(record),
        repo.commit_graph_if_enabled().ok().flatten(),
        &mut cache,
        path.as_bytes().as_bstr(),
        gix::blame::Options {
            diff_algorithm: repo.diff_algorithm().ok()?,
            ranges: Default::default(),
            since: None,
            rewrites: Some(Default::default()),
            debug_track_path: false,
        },
    )
    .ok()?;
    let mut entries = found.entries;
    entries.sort_by_key(|entry| entry.start_in_blamed_file);
    let mut out: Vec<WebBlameBlock> = Vec::new();
    for entry in entries {
        let (start, len) = (
            u64::from(entry.start_in_blamed_file),
            u64::from(entry.len.get()),
        );
        let id = entry.commit_id.to_string();
        match out.last_mut() {
            Some(last) if last.record == id && last.start + last.len == start => last.len += len,
            _ => {
                let commit = repo.find_commit(entry.commit_id).ok()?;
                let author = commit.author().ok()?;
                out.push(WebBlameBlock {
                    start,
                    len,
                    record: id,
                    author: author.name.to_str_lossy().into_owned(),
                    time: commit.time().ok()?.seconds,
                    subject: subject(&commit),
                });
            }
        }
    }
    Some(out)
}

fn subject(commit: &gix::Commit<'_>) -> String {
    let message = commit.message_raw_sloppy().to_str_lossy();
    message.lines().next().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gix::objs::tree::{Entry, EntryKind};

    #[test]
    fn a_blame_gives_up_at_its_budget() {
        let temp = tempfile::tempdir().unwrap();
        gix::init(temp.path()).unwrap();
        let repo = crate::repo::open(temp.path()).unwrap();
        // Five commits that each change the one file.
        let mut head = None;
        for n in 0..5 {
            let blob = repo.write_blob(format!("line {n}\n")).unwrap().detach();
            let entries = vec![Entry {
                mode: EntryKind::Blob.into(),
                filename: "a.txt".into(),
                oid: blob,
            }];
            let tree = repo.write_object(gix::objs::Tree { entries }).unwrap();
            let who = gix::actor::Signature {
                name: "Test".into(),
                email: "test@example.invalid".into(),
                time: gix::date::Time::new(1_000_000 + n, 0),
            };
            let commit = gix::objs::Commit {
                tree: tree.detach(),
                parents: head.into_iter().collect(),
                author: who.clone(),
                committer: who,
                encoding: None,
                message: format!("change {n}").into(),
                extra_headers: Vec::new(),
            };
            head = Some(repo.write_object(commit).unwrap().detach());
        }
        let head = head.unwrap();
        assert!(blocks(&repo, head, "a.txt", OBJECTS).is_some());
        assert!(blocks(&repo, head, "a.txt", 2).is_none());
    }
}
