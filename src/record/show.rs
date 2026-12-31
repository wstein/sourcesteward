//! Read a single Git commit, including commits made outside stw.
use crate::error::{Error, Result};
use gix::bstr::ByteSlice;

#[derive(serde::Serialize)]
pub(crate) struct Record {
    pub oid: String,
    pub parents: Vec<String>,
    pub tree: String,
    pub author: String,
    pub message: String,
}

pub(crate) fn read(oid: &str) -> Result<Record> {
    let id = gix::ObjectId::from_hex(oid.as_bytes())
        .map_err(|_| Error::usage("expected a full commit OID"))?;
    let repo = crate::repo::discover::discover(&std::env::current_dir()?)
        .ok_or_else(|| Error::repository("no Git repository here"))?;
    let commit = repo
        .find_commit(id)
        .map_err(|e| Error::repository(e.to_string()))?;
    let data = commit
        .decode()
        .map_err(|e| Error::repository(e.to_string()))?;
    let author = data
        .author()
        .map_err(|e| Error::repository(e.to_string()))?;
    Ok(Record {
        oid: id.to_string(),
        parents: commit.parent_ids().map(|p| p.to_string()).collect(),
        tree: data.tree().to_string(),
        author: format!(
            "{} <{}>",
            author.name.to_str_lossy(),
            author.email.to_str_lossy()
        ),
        message: data.message.to_str_lossy().into_owned(),
    })
}
