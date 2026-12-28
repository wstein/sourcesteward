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
    id:OperationId, repo:Repo, worktree:Option<String>, command:String, args:Vec<String>,at:Time,by:Known<String>,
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
