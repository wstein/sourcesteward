//! Show a Record by its OID, including Records made outside stw.
use crate::error::{Error, Result};
use gix::bstr::ByteSlice;

#[derive(serde::Serialize)]
pub(crate) struct Record {
    pub oid: String,
    pub parents: Vec<String>,
    pub tree: String,
    pub author: String,
    pub author_time: i64,
    pub author_time_offset: i32,
    pub committer: String,
    pub message: String,
    pub message_exact: bool,
    pub text_exact: bool,
}

pub(crate) fn read(oid: &str) -> Result<Record> {
    let cwd = std::env::current_dir()?;
    let repo = match crate::repo::discover::discover(&cwd) {
        Some(repo) => repo,
        None => {
            use crate::git_runner::{self, Op, WorktreeOp};
            if git_runner::shared()
                .run(&cwd, Op::Worktree(WorktreeOp::ObjectFormat))
                .is_ok_and(|out| out.stdout.trim_ascii() == b"sha256")
            {
                return Err(Error::repository("SHA-256 repositories are not supported"));
            }
            return Err(Error::repository("no Git repository here"));
        }
    };
    let prefix = gix::hash::Prefix::from_hex(oid).map_err(|_| {
        Error::usage("expected a hexadecimal commit OID or prefix of at least four characters")
    })?;
    let mut candidates = std::collections::HashSet::new();
    let found = repo
        .objects
        .lookup_prefix(prefix, Some(&mut candidates))
        .map_err(|e| Error::repository(e.to_string()))?;
    let id = match found {
        Some(Ok(id)) => id,
        None => return Err(Error::repository("no object matches that OID prefix")),
        Some(Err(())) => {
            let mut ids: Vec<_> = candidates.into_iter().map(|id| id.to_string()).collect();
            ids.sort();
            return Err(Error::usage(format!(
                "ambiguous OID prefix; matches: {}",
                ids.join(", ")
            )));
        }
    };
    let commit = repo
        .find_commit(id)
        .map_err(|e| Error::repository(e.to_string()))?;
    let data = commit
        .decode()
        .map_err(|e| Error::repository(e.to_string()))?;
    let author = data
        .author()
        .map_err(|e| Error::repository(e.to_string()))?;
    let committer = data
        .committer()
        .map_err(|e| Error::repository(e.to_string()))?;
    let time = author
        .time()
        .map_err(|e| Error::repository(e.to_string()))?;
    let utf8_encoding = data
        .encoding
        .is_none_or(|enc| enc.eq_ignore_ascii_case(b"UTF-8") || enc.eq_ignore_ascii_case(b"UTF8"));
    let message_exact = utf8_encoding && std::str::from_utf8(data.message.as_ref()).is_ok();
    let text_exact = message_exact
        && [author.name, author.email, committer.name, committer.email]
            .iter()
            .all(|part| std::str::from_utf8(part.as_ref()).is_ok());
    Ok(Record {
        oid: id.to_string(),
        parents: commit.parent_ids().map(|p| p.to_string()).collect(),
        tree: data.tree().to_string(),
        author: format!(
            "{} <{}>",
            author.name.to_str_lossy(),
            author.email.to_str_lossy()
        ),
        author_time: time.seconds,
        author_time_offset: time.offset,
        committer: format!(
            "{} <{}>",
            committer.name.to_str_lossy(),
            committer.email.to_str_lossy()
        ),
        message: data.message.to_str_lossy().into_owned(),
        message_exact,
        text_exact,
    })
}
