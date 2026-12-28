//! Operations outlive a process. History steps and their evidence belong to a single clone.
use super::{ChangeId, CommitId, Known, OperationId, RefName, Repo, StepId, Time};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    Prepared,
    Completed,
    Failed,
}

record!(ChangedRef {
    r#ref:RefName,before:Option<CommitId>,after:Option<CommitId>,state:State,files:String,kind:Option<String>
});

record!(Operation {
    id:OperationId, repo:Repo, worktree:Option<String>, command:String, args:Vec<String>,at:Option<Time>,by:Known<String>,
    state:State, refs:Vec<ChangedRef>,can_undo:String,undone_by:Option<OperationId>,
    undo_of:Option<OperationId>,notes:Vec<String>
});

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    Clone,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    Reflog,
    Stw,
    Hook,
}

record!(Head {old:Option<CommitId>,new:Option<CommitId>});
record!(Move {r#ref:RefName,old:Option<CommitId>,new:Option<CommitId>});
record!(LeftBehind {count:Option<usize>,kind:String});
record!(Step {
    id:StepId,repo:Repo,scope:Scope,at:Time,kind:String,text:String,sources:Vec<Source>,
    worktree:Option<String>,change:Option<ChangeId>,operation:Option<OperationId>,
    head:Head,moves:Vec<Move>,left_behind:LeftBehind,gap:Option<String>
});

record!(Operations {operations:Vec<Operation>,total:usize});

/// Normalize a recorded RFC 3339 time to UTC, or recover it from microseconds.
pub fn operation_time(started: &str, started_us: u64) -> Option<Time> {
    use time::{format_description::well_known::Rfc3339, OffsetDateTime, UtcOffset};
    let instant = OffsetDateTime::parse(started, &Rfc3339).ok().or_else(|| {
        (started_us != 0)
            .then(|| OffsetDateTime::from_unix_timestamp_nanos(i128::from(started_us) * 1_000).ok())
            .flatten()
    })?;
    Some(Time(
        instant.to_offset(UtcOffset::UTC).format(&Rfc3339).ok()?,
    ))
}
