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
    id:StepId,repo:Repo,scope:Scope,at:Option<Time>,kind:String,text:String,sources:Vec<Source>,
    worktree:Option<String>,change:Option<ChangeId>,operation:Option<OperationId>,
    head:Head,moves:Vec<Move>,left_behind:LeftBehind,gap:Option<String>
});

record!(Timeline {
    repo:Repo,items:Vec<Step>,total:Option<u64>,next_cursor:Option<String>,entries:Vec<Entry>,other_lines:Vec<Other>,gaps:Vec<Gap>
});
record!(Entry {
    time:String,r#ref:String,old:String,new:String,origin:String,message:String,flag:String,group:Option<String>
});
record!(Other {
    time: String,
    r#ref: String,
    old: String,
    new: String,
    context: String,
    worktree: String
});
record!(Gap {
    kind: String,
    r#ref: String,
    text: String
});

record!(Evolog {
    repo:Repo,items:Vec<Step>,total:Option<u64>,next_cursor:Option<String>,source:String,tip:CommitId,r#ref:Option<RefName>,pairs:usize,nodes:Vec<Node>,gaps:Coverage
});
record!(Node {
    depth: usize,
    commit: CommitId,
    subject: String,
    rewritten_by: String,
    time: String,
    flags: String
});
record!(Coverage {
    capture_errors_log:usize,capture_gaps_file:usize,uncovered_rewrites:usize,hook_absent:usize,
    unknown_window:usize,pre_install:usize,compared_with_reflog:Option<RefName>,bad_lines:usize,log_exists:bool,
    unreadable:Vec<Unreadable>
});
record!(Unreadable {
    file: String,
    text: String
});

pub type Operations = super::Page<Operation>;

/// Normalize a recorded RFC 3339 time to UTC, or recover it from microseconds.
pub fn operation_time(started: &str, started_us: u64) -> Option<Time> {
    use time::{format_description::well_known::Rfc3339, OffsetDateTime, UtcOffset};
    let (fallback, seconds) = operation_clock(started, started_us)?;
    if started_us != 0 {
        if let Ok(precise) =
            OffsetDateTime::from_unix_timestamp_nanos(i128::from(started_us) * 1_000)
        {
            if precise.unix_timestamp() == seconds {
                return precise
                    .to_offset(UtcOffset::UTC)
                    .format(&Rfc3339)
                    .ok()
                    .map(Time);
            }
        }
    }
    Some(fallback)
}

/// Order and correlate on exactly the instant displayed, including UTC offsets.
pub fn operation_clock(started: &str, started_us: u64) -> Option<(Time, i64)> {
    use time::{format_description::well_known::Rfc3339, OffsetDateTime, UtcOffset};
    let instant = OffsetDateTime::parse(started, &Rfc3339).ok().or_else(|| {
        (started_us != 0)
            .then(|| OffsetDateTime::from_unix_timestamp_nanos(i128::from(started_us) * 1_000).ok())
            .flatten()
    })?;
    Some((
        Time(instant.to_offset(UtcOffset::UTC).format(&Rfc3339).ok()?),
        instant.unix_timestamp(),
    ))
}

#[cfg(test)]
mod operation_time_tests {
    use super::operation_time;

    #[test]
    fn mismatched_microseconds_do_not_override_the_recorded_instant() {
        let at = operation_time("2024-01-01T00:00:00Z", 1_704_067_201_123_456).unwrap();
        assert_eq!(at.0, "2024-01-01T00:00:00Z");
    }
}
