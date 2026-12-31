//! Shared wire types. Git discovery and presentation belong to the caller.
use base64::{engine::general_purpose::STANDARD, Engine};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

macro_rules! record {
    ($name:ident { $($(#[$attr:meta])* $field:ident: $ty:ty),* $(,)? }) => {
        #[derive(Debug, Serialize, Deserialize, JsonSchema)]
        pub struct $name { $($(#[$attr])* pub $field: $ty),* }
    };
}

macro_rules! ids {
    ($($name:ident),*) => {$(
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
        pub struct $name(pub String);
    )*};
}
ids!(
    Repo,
    ChangeId,
    PatchSetId,
    FindingId,
    CommitId,
    RefName,
    StepId,
    OperationId,
    WorkItemId,
    IssueId,
    PullRequestId,
    DecisionId,
    NitId,
    MessageId,
    Address
);

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct Time(#[schemars(with = "String")] String);

impl Time {
    pub fn from_seconds(seconds: i64) -> Result<Self, time::error::Error> {
        let instant = OffsetDateTime::from_unix_timestamp(seconds)?;
        Ok(Self(instant.format(&Rfc3339)?))
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct FilePath {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_bytes: Option<String>,
}

impl FilePath {
    /// Both arguments are normalized absolute paths.
    pub fn new(root: &Path, absolute: &Path) -> Self {
        let path = absolute.strip_prefix(root).unwrap_or(absolute);
        let path = if path.as_os_str().is_empty() {
            Path::new(".")
        } else {
            path
        };
        Self::from_bytes(path.as_os_str().as_encoded_bytes())
    }

    /// Keep a relative path from a Git record, including directory markers.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let path = String::from_utf8_lossy(bytes);
        Self {
            path_bytes: matches!(path, std::borrow::Cow::Owned(_)).then(|| STANDARD.encode(bytes)),
            path: path.into_owned(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum Known<T> {
    Ok { value: T },
    Unknown { reason: Reason },
    Loading,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    NotRecorded,
    NotRead,
    TimeBudget,
    Limit,
    GithubNoToken,
    Unauthorized,
    Forbidden,
    RateLimited,
    Shallow,
    Unreadable,
    Failed,
    GitFailed,
    RecordsIncomplete,
    ForeignCommit,
    MergeCommit,
    WorkHeadsUnknown,
    NoCommits,
    WorkHeadMismatch,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: Option<u64>,
    pub next_cursor: Option<String>,
}

record!(Actor {
    actor: String,
    model: Option<String>
});
record!(Next {
    command: String,
    why: String
});
record!(Error {code: String, message: String, next: Vec<Next>, repo: Option<Repo>});
record!(Notice {code: String, message: String, source: String, repos: Vec<Repo>, changes: Vec<ChangeId>, count: Option<u64>});
record!(WrittenChange {change: ChangeId, before: Option<CommitId>, after: Option<CommitId>, base: Option<CommitId>, patch_set: Option<PatchSetId>});
record!(WriteResult {repo: Repo, dry_run: bool, changes: Vec<WrittenChange>});

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Done,
    Shown,
    Listed,
    Opened,
    Ok,
    Planned,
    Aborted,
    Refused,
    Failed,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Envelope<T> {
    #[schemars(range(min = 5, max = 5))]
    pub schema_version: u8,
    pub command: String,
    pub outcome: Outcome,
    pub data: Option<T>,
    pub writes: Vec<String>,
    pub operation: Option<OperationId>,
    pub next: Vec<Next>,
    pub notices: Vec<Notice>,
    pub error: Option<Error>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Class {
    Green,
    Red,
    Pending,
    None,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    CheckRuns,
    ActionsRuns,
}

record!(Job {
    name: String, status: String, conclusion: Option<String>, created_at: String,
    started_at: Option<String>, completed_at: Option<String>, waited_seconds: Option<i64>,
    never_started: Option<bool>, no_runner: Option<bool>,
});
record!(Workflow {
    name: String, event: String, status: String, conclusion: Option<String>, attempt: u64,
    url: Option<String>, created_at: String, updated_at: String, jobs: Option<Vec<Job>>,
    jobs_error: Option<String>, jobs_not_read: bool,
});
record!(TestedCommit {
    commit: CommitId, class: Known<Class>, source: Option<Source>, reason: Option<String>,
    change: Option<ChangeId>, workflows: Vec<Workflow>,
});
record!(Ci {
    repo: Repo,
    github: Option<String>, branch: Option<String>, truncated: Option<String>,
    read_at: Time, requests: usize, commits: Known<Vec<TestedCommit>>,
});

pub mod change;
pub mod history;
pub mod hooks;
pub mod inspection;
pub mod message;
pub mod return_report;
pub mod update;
pub use change::{ChangeItem, ShowChange};
pub mod checkpoint;
pub mod data;
pub mod repository;
pub mod schema;
pub mod setup;
pub mod watch;
pub mod web;
