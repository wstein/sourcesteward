//! Where the work items of a repository are kept: in the repository itself, or in one other place.
//!
//! `work-item-source.json` in the private metadata names that place by its repository ID and by a path relative to the
//! main checkout, which holds wherever the two folders are mounted. Only this path is read; nothing is searched. A
//! version of stw that does not know the file leaves it where it is.
use super::*;
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

const SOURCE: &str = "work-item-source.json";

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct Source {
    schema_version: u64,
    /// The ID of the repository that holds the items.
    pub repository: String,
    /// From the main checkout of this repository to the main checkout of that one.
    pub path: String,
}

fn entry(tree: &gix::Tree<'_>) -> StoreResult<Option<Source>> {
    if tree.lookup_entry_by_path(SOURCE)?.is_none() {
        return Ok(None);
    }
    let raw: serde_json::Value = serde_json::from_slice(&blob(tree, SOURCE)?)?;
    if raw["schema_version"]
        .as_u64()
        .is_some_and(|version| version > 1)
    {
        return Err("newer format of the work item source; read it with a newer stw".into());
    }
    let source: Source = serde_json::from_value(raw)?;
    if source.schema_version != 1 {
        return Err("newer format of the work item source; read it with a newer stw".into());
    }
    Ok(Some(source))
}

/// The repository that holds the items, as it is now.
pub(super) struct Place {
    pub repo: gix::Repository,
    pub tip: gix::ObjectId,
    pub repository: Id,
}

impl Place {
    pub(super) fn tree(&self) -> StoreResult<gix::Tree<'_>> {
        Ok(self.repo.find_commit(self.tip)?.tree()?)
    }
}

/// `..` and `.` taken by name, so that no symbolic link is followed.
fn lexical(path: &Path) -> PathBuf {
    let mut found = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if found.file_name().is_some() => {
                found.pop();
            }
            part => found.push(part),
        }
    }
    found
}

fn relative(from: &Path, to: &Path) -> PathBuf {
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    let same = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let up = std::iter::repeat_n(Component::ParentDir, from.len() - same);
    up.chain(to[same..].iter().copied()).collect()
}

/// The main checkout with aliases resolved, so paths between checkouts survive a move together.
pub(super) fn root(repo: &gix::Repository) -> Result<PathBuf> {
    crate::repo::worktrees::spelled_main_work_tree(repo)
        .ok_or_else(|| Error::preflight("a work item source needs a main checkout"))?
        .canonicalize()
        .map_err(Into::into)
}

/// The main checkout at `dir` and its registered State.
fn registered_at(dir: &Path) -> StoreResult<(gix::Repository, gix::ObjectId, Id)> {
    let repo = crate::repo::open_isolated(dir).map_err(|_| "there is no repository")?;
    if repo.git_dir() != repo.common_dir() {
        return Err("it is a linked worktree; name the main checkout".into());
    }
    let tip = snapshot(&repo)?.ok_or("it is not registered; run stw init there")?;
    let tree = repo.find_commit(tip)?.tree()?;
    let repository = registered(&tree)?.repository;
    if entry(&tree)?.is_some() {
        return Err("it keeps its work items elsewhere; name the place itself".into());
    }
    drop(tree);
    Ok((repo, tip, repository))
}

/// The place that `tree`, the metadata of `own`, names. The inner error says why it cannot be read now.
pub(super) fn place(
    own: &gix::Repository,
    tip: gix::ObjectId,
) -> Result<std::result::Result<Place, String>> {
    let tree = own
        .find_commit(tip)
        .map_err(refusal)?
        .tree()
        .map_err(refusal)?;
    let source = match entry(&tree) {
        Ok(source) => source,
        Err(why) => return Ok(Err(format!("work item source cannot be read: {why}"))),
    };
    let Some(source) = source else {
        let repository = registered(&tree).map_err(refusal)?.repository;
        return Ok(Ok(Place {
            repo: own.clone(),
            tip,
            repository,
        }));
    };
    let found = root(own)
        .map_err(|e| e.to_string())
        .and_then(|root| registered_at(&root.join(&source.path)).map_err(|e| e.to_string()))
        .and_then(|(repo, tip, repository)| {
            if key(repository) != source.repository {
                return Err("another repository is there".to_owned());
            }
            Ok(Place {
                repo,
                tip,
                repository,
            })
        })
        .map_err(|why| {
            format!(
                "work items are kept in {}, which cannot be read: {why}",
                source.path
            )
        });
    Ok(found)
}

/// The entry of this repository, and why its place cannot be read.
pub(crate) fn show() -> Result<Option<(Source, Option<String>)>> {
    let own = super::work_items::reading()?;
    let tip = super::work_items::registered_tip(&own)?;
    let tree = super::work_items::tree_at(&own, tip)?;
    let Some(source) = entry(&tree).map_err(refusal)? else {
        return Ok(None);
    };
    let lost = place(&own, tip)?.err();
    Ok(Some((source, lost)))
}

/// Enter the place once. A moved place gets its new path; another repository is taken only while no Task links an
/// item. `false`: nothing differs.
pub(crate) fn set(path: &Path) -> Result<(Source, bool)> {
    let own = open()?;
    super::work_items::writer()?;
    let cwd = std::env::current_dir()?;
    let target = lexical(&cwd.join(path));
    let (_, _, repository) = registered_at(&target)
        .map_err(|why| Error::preflight(format!("cannot use {}: {why}", path.display())))?;
    let relative = relative(&root(&own)?, &target.canonicalize()?);
    let source = Source {
        schema_version: 1,
        repository: key(repository),
        path: relative
            .to_str()
            .ok_or_else(|| Error::preflight("the path is not UTF-8"))?
            .to_owned(),
    };
    for attempt in 0..32 {
        let old = super::work_items::registered_tip(&own)?;
        let tree = super::work_items::tree_at(&own, old)?;
        if registered(&tree).map_err(refusal)?.repository == repository {
            return Err(Error::preflight("that is this repository itself"));
        }
        if !super::work_items::numbers(&tree)?.is_empty() {
            return Err(Error::preflight(
                "this repository holds work items of its own; each number is kept in one place",
            ));
        }
        if let Some(before) = entry(&tree).map_err(refusal)? {
            if before.repository == source.repository && before.path == source.path {
                return Ok((source, false));
            }
            if before.repository != source.repository
                && super::links::any(
                    &tree,
                    super::work_items::parse_id(&before.repository).ok_or_else(|| {
                        Error::preflight("unreadable work item source repository ID")
                    })?,
                )?
            {
                return Err(Error::preflight(
                    "Tasks link work items of the place entered now; it cannot be replaced",
                ));
            }
        }
        let bytes = serde_json::to_vec(&source).map_err(failure)?;
        if publish(
            &own,
            Some(old),
            &tree,
            [(SOURCE.to_owned(), bytes)],
            "Set the work item source",
        )? {
            return Ok((source, true));
        }
        std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
    }
    Err(contention(&own))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_path_between_two_checkouts_goes_by_name() {
        for (from, to, expected) in [
            ("/w/projects/code", "/w", "../.."),
            ("/w/a", "/w/b", "../b"),
            ("/w", "/w/projects/x", "projects/x"),
        ] {
            assert_eq!(
                relative(Path::new(from), Path::new(to)),
                Path::new(expected)
            );
        }
        assert_eq!(lexical(Path::new("/w/a/./b/../../c")), Path::new("/w/c"));
    }
}
