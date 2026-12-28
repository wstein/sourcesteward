//! Reports for changes to local Change and review records.
use super::{change::*, *};

/// A write always has one result per repository, including hooks with no Change.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Updates<T> {
    pub items: Vec<UpdatedRepo<T>>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct UpdatedRepo<T> {
    pub repo: Repo,
    pub dry_run: bool,
    pub changes: Vec<T>,
}

// As with LandedChange, the closed contract needs the five common fields inline.
macro_rules! update {
    ($name:ident { $($key:ident:$ty:ty),* $(,)? }) => {
        record!($name {
            change: ChangeId,
            before: Option<CommitId>,
            after: Option<CommitId>,
            base: Option<CommitId>,
            patch_set: Option<PatchSetId>,
            $($key:$ty),*
        });
    };
}

update!(Set {
    title:String, work_item:Option<WorkItemId>, topic:Option<String>,
    postponed:Option<Postponed>, follows:Option<Follows>, labels:Vec<String>
});
update!(Label {labels: Vec<String>});
record!(Pair {
    old: CommitId,
    new: CommitId
});
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Stamp {
    Planned(CommitId),
    Written(Pair),
}
record!(Transferred {
    carried:bool, from:Option<CommitId>, head:Option<CommitId>, patch_id:Option<String>,
    reviewer:Option<String>, carrier:Option<String>, reason:Option<String>, detail:Option<String>
});
record!(Dropped {
    id: CommitId,
    title: String,
    author: String
});
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Affected {
    Id(CommitId),
    Commit(Dropped),
}
record!(Warning {
    code:String, message:String, commits:Option<Vec<Affected>>, base:Option<CommitId>,
    suggested_base:Option<CommitId>, head:Option<CommitId>, previous_head:Option<CommitId>
});
update!(Save {
    first_commit:Option<CommitId>, predecessors:Option<Vec<CommitId>>, worktree_state:Option<String>,
    kind:Option<String>, stamped:Vec<Stamp>, backup_ref:Option<RefName>,
    explicit_base:Option<CommitId>,recorded_base:Option<CommitId>, carry:Option<Transferred>, warnings:Vec<Warning>
});
record!(Edge {
    old: CommitId,
    new: CommitId,
    kind: String,
    supersedes_before: bool,
    supersedes_after: bool,
    evidence: String
});
record!(LinkIssue {
    code: String,
    message: String
});
record!(Discarded {
    commit: CommitId,
    subject: String
});
update!(Repair {
    edges:Option<Vec<Edge>>, work_heads_before:Option<Vec<CommitId>>,work_heads_after:Option<Vec<CommitId>>,
    link_refusal:Option<LinkIssue>, follows:Option<Follows>, discarded:Option<Vec<Discarded>>,
    backup_ref:Option<RefName>, warnings:Vec<Warning>
});

record!(Hook {
    repo:Repo,dry_run:bool,changes:Vec<WrittenChange>,state:String,
    hooks_path:Option<String>,file:Option<String>,chained:Option<bool>,reason:Option<String>
});
record!(HookOutput {items:Vec<Hook>});

record!(Pin {
    r#ref: RefName,
    oid: CommitId
});
record!(Recovery {
    repo:Repo,dry_run:bool,changes:Vec<Recover>,owner:Option<String>,
    pins:Option<Vec<Pin>>, r#ref:Option<RefName>,oid:Option<CommitId>,
    worktree:Option<String>,head:Option<CommitId>
});
record!(RecoveryOutput {items:Vec<Recovery>});
update!(Recover { pins:Option<Vec<Pin>>, r#ref:Option<RefName>,oid:Option<CommitId>,worktree:Option<String> });
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ConflictFile {
    pub path: String,
    pub markers: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub non_regular: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_parent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub damaged: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unreadable: Option<bool>,
}
record!(Moved {to:String,names:Vec<String>});
record!(Conflict {commit:CommitId,files:Vec<String>,change:ChangeId});
update!(Resolve {
    commit:Option<CommitId>,files:Option<Vec<ConflictFile>>,resolved_by_rerere:Option<usize>,
    rerere_files:Option<Vec<String>>,rerere_refusal:Option<LinkIssue>,moved:Option<Vec<Moved>>,
    kept:Option<CommitId>,left:Option<Vec<String>>,left_behind:Option<Vec<ChangeId>>,
    next_conflict:Option<Conflict>,undo_worktree:Option<String>
});
update!(Reconciled {
    state:String,code:Option<String>,message:String,target_ref:Option<RefName>,
    target_tip:Option<CommitId>,evidence:Vec<String>,commits:Option<usize>
});
record!(ReconcileResult {repo:Repo,dry_run:bool,changes:Vec<Reconciled>,reconciled:usize});
record!(Reconcile { items:Vec<ReconcileResult> });
record!(RemoteBranch {
    remote: String,
    branch: String
});
update!(Abandon {
    reason:Option<String>, trash:Option<String>,uncommitted:Vec<String>,conflicts:Option<Vec<String>>,
    resolve_kept:Option<CommitId>,kept_commits:Option<Vec<CommitId>>,process_check:Option<String>,
    worktree_removed:Option<bool>,expires_at:Option<Time>,recovery_ref:Option<RefName>,
    remote_branch:Option<RemoteBranch>,unlisted:Option<Vec<String>>,claim_released:Option<Claim>
});
update!(Reopen {
    status:String,worktree:String,from:String,trash:Option<String>,ignored_restored:usize,
    skipped:Vec<String>,copy:Option<String>
});
update!(Comment { finding: Finding });
update!(ReviewAbandon {state:RequestState,by:String,at:Time,note:String,model:Option<String>});
