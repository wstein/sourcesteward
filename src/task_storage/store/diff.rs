//! Read saved Revision endpoints from one immutable metadata snapshot.
use super::{blob, key, registered, snapshot, Document, Entry};
use crate::error::{Error, Result};
use gix::ObjectId;

/// Resolve both endpoints from the same state tree, checking the recorded identities and manifest.
pub(crate) fn revisions(
    repo: &gix::Repository,
    endpoints: &[(&str, u64)],
) -> Result<Vec<ObjectId>> {
    let fail = |why: String| Error::preflight(why);
    let tip = snapshot(repo)
        .map_err(|e| fail(e.to_string()))?
        .ok_or_else(|| Error::preflight("run stw init first"))?;
    let commit = repo.find_commit(tip).map_err(|e| fail(e.to_string()))?;
    let tree = commit.tree().map_err(|e| fail(e.to_string()))?;
    let repository = registered(&tree)
        .map_err(|e| fail(e.to_string()))?
        .repository;
    let mut result = Vec::with_capacity(endpoints.len());
    for (id, number) in endpoints {
        if id.len() != 21
            || !id
                .bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            || *number == 0
        {
            return Err(Error::preflight(
                "expected a full Task ID followed by /NUMBER",
            ));
        }
        let prefix = format!("revisions/{id}");
        let numbered = format!("{prefix}/numbers/{number}.cbor");
        if tree
            .lookup_entry_by_path(numbered.as_str())
            .map_err(|e| fail(e.to_string()))?
            .is_none()
        {
            return Err(Error::preflight(format!("no Revision {id}/{number}")));
        }
        let raw = blob(&tree, &numbered).map_err(|e| fail(e.to_string()))?;
        let doc = Document::read(&raw).map_err(|e| fail(e.to_string()))?;
        let Entry::Number(found) = doc.entry().map_err(|e| fail(e.to_string()))? else {
            return Err(Error::preflight("invalid Revision number"));
        };
        if key(found.task) != *id || found.number != *number {
            return Err(Error::preflight("Revision number does not match Task"));
        }
        let raw = blob(
            &tree,
            &format!("{prefix}/occurrences/{}.cbor", key(found.occurrence)),
        )
        .map_err(|e| fail(e.to_string()))?;
        let occurrence = Document::read(&raw).map_err(|e| fail(e.to_string()))?;
        let Entry::Occurrence(found_occurrence) =
            occurrence.entry().map_err(|e| fail(e.to_string()))?
        else {
            return Err(Error::preflight("invalid Revision occurrence"));
        };
        if found_occurrence.id != found.occurrence || found_occurrence.task != found.task {
            return Err(Error::preflight("Revision occurrence does not match Task"));
        }
        let digest: String = found_occurrence
            .revision
            .digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let raw = blob(&tree, &format!("{prefix}/manifests/{digest}.cbor"))
            .map_err(|e| fail(e.to_string()))?;
        found_occurrence
            .check_manifest(&raw)
            .map_err(|e| fail(e.to_string()))?;
        let manifest = Document::read(&raw).map_err(|e| fail(e.to_string()))?;
        let Entry::Manifest(manifest) = manifest.entry().map_err(|e| fail(e.to_string()))? else {
            return Err(Error::preflight("invalid Revision manifest"));
        };
        if manifest.repository != repository {
            return Err(Error::preflight("Revision belongs to another repository"));
        }
        manifest
            .check_parents(|oid| {
                let oid = ObjectId::from_hex(oid.hex().as_bytes()).ok()?;
                let parent = repo.find_commit(oid).ok()?.parent_ids().next()?.detach();
                Some(crate::task_storage::Oid::Sha1(
                    parent.as_bytes().try_into().ok()?,
                ))
            })
            .map_err(|e| fail(e.to_string()))?;
        let head =
            ObjectId::from_hex(manifest.head.hex().as_bytes()).map_err(|e| fail(e.to_string()))?;
        repo.find_commit(head).map_err(|e| fail(e.to_string()))?;
        result.push(head);
    }
    Ok(result)
}
