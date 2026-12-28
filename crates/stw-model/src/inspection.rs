//! Immutable commit data stays separate from a checkout's changing associations.
use super::{ChangeId, CommitId, FilePath, RefName, Repo, Time};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

macro_rules! commits {
    ($($field:ident:$ty:ty),* $(,)?) => {
        record!(CommitBrief { $($field:$ty),* });
        record!(Commit { $($field:$ty,)* files:Vec<FileChange> });
        impl CommitBrief {
            pub fn with_files(self, files:Vec<FileChange>)->Commit {
                Commit { $($field:self.$field,)* files }
            }
        }
    };
}

commits! {
    repo: Repo, hash: CommitId, parents: Vec<CommitId>,
    title: String, body: String, author: String, committer: String,
    authored_at: Time, committed_at: Time, co_authors: Vec<String>,
    trailer_change: Option<ChangeId>,
}

record!(CommitItem {commit: Commit,change: Option<ChangeId>,refs: Vec<RefName>});

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    File,
    Link,
    Repository,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Added,
    Deleted,
    Modified,
    Renamed,
    Mode,
    TypeChanged,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct FileChange {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_bytes: Option<String>,
    pub old_path: Option<FilePath>,
    pub kind: Kind,
    pub status: Status,
    pub old: Option<String>,
    pub new: Option<String>,
    pub added: Option<u64>,
    pub removed: Option<u64>,
    pub binary: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

record!(Line {
    kind: LineKind,
    text: String
});
record!(Hunk { old_start:u32, new_start:u32, lines:Vec<Line> });
record!(Diff { from:Option<CommitId>,to:CommitId,files:Vec<FileChange>,hunks:Vec<Hunk>,cut:bool });
