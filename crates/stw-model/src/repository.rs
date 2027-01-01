//! The repository snapshot shared by workspace readers.
use super::*;
use std::collections::BTreeMap;

macro_rules! options {
    ($name:ident { $($item:ident),* $(,)? }) => {
        #[derive(Debug, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all="kebab-case")]
        pub enum $name { $($item),* }
    };
}

options!(State { Ok, Error });
options!(TreeKind {
    MainCheckout,
    Change,
    Landed,
    ClosedChange,
    Integration,
    Trash,
    Missing,
    Unknown
});
options!(Attention {
    Operation,
    RefUnreadable,
    Conflicts,
    FilesUnknown,
    Dirty,
    Staged,
    Unstaged,
    Untracked,
    Behind,
    NoUpstream,
    Detached,
    MainRed,
    Error,
    Unsaved,
    ChangesRequested,
    AwaitingClear,
    ReadyToLand,
    Blocked,
    ChangeUnknown
});
options!(GitOperation {
    Rebase,
    Merge,
    CherryPick,
    Revert,
    Bisect
});
options!(FetchState {
    NotRun,
    Ok,
    NoRemote,
    UnsupportedRemote,
    Unsupported,
    Failed
});
options!(LinkState {
    Ok,
    Ahead,
    Behind,
    DivergedOrUnknown
});

record!(Head {r#ref:Option<RefName>,commit:Option<CommitId>});
record!(Tracking {r#ref:RefName,ahead:Option<usize>,behind:Option<usize>,gone:bool});
record!(Files {
    staged: usize,
    unstaged: usize,
    untracked: usize,
    conflicts: usize
});
record!(Changes {
    total:Option<usize>,phases:BTreeMap<String,usize>,items:Vec<change::ChangeItem>,
    landed_unpushed:Known<usize>
});
record!(Branches {local:Option<usize>,remote:Option<usize>});
record!(IssueCounts {
    open: usize,
    bug: usize,
    truncated: bool
});
record!(PullCounts {
    open: usize,
    bot: usize,
    truncated: bool
});
record!(Counts {
    branches:Branches,worktrees:Option<usize>,stashes:Option<usize>,
    issues:Option<Known<IssueCounts>>,pull_requests:Option<Known<PullCounts>>
});

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Worktree {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_bytes: Option<String>,
    pub kind: TreeKind,
    pub change: Option<ChangeId>,
    pub head: Option<CommitId>,
    pub branch: Option<RefName>,
    pub detached: bool,
    pub files: Known<usize>,
    pub unsaved: Option<bool>,
    pub last_used: Option<Time>,
    pub locked: Option<String>,
    pub prunable: bool,
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Hotspot {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_bytes: Option<String>,
    pub count: usize,
    pub kind: String,
    pub partial: bool,
}
record!(Gitlink {
    commit: CommitId,
    state: LinkState
});
record!(Fetch {state:FetchState,via:Option<String>,error:Option<String>});
record!(Hooks {state:String,reason:Option<String>,missing:Vec<String>});
record!(Evidence {
    source: String,
    value: CommitId
});
record!(BrokenRef {r#ref:String,head:bool,reason:String,known:Vec<Evidence>,repair:Option<String>,message:String});
record!(BranchCi {
    branch: String,
    commit: CommitId,
    class: Class,
    source: String
});
record!(Issue {
    id:IssueId,number:i64,title:String,url:String,updated:String,labels:Vec<String>,assignees:Vec<String>
});
record!(Issues {coverage:String,items:Vec<Issue>});
record!(Retarget {
    parent: u64,
    target: String
});
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum PullRef {
    Number(u64),
    None(String),
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum EvidenceLine {
    Review {
        verdict: String,
        head: String,
        patch_id: String,
        pr: PullRef,
    },
    Carried {
        from: String,
        to: String,
        patch_id: String,
        pr: PullRef,
    },
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ReviewEvidence {
    pub author: String,
    pub created_at: String,
    pub updated_at: String,
    pub edited: bool,
    pub kind: String,
    pub line: EvidenceLine,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_id: Option<u64>,
}
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ReviewFinding {
    pub kind: String,
    pub author: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comment_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_id: Option<u64>,
}
record!(ReviewState {
    version:usize,pr:String,head:String,status:String,decisive:Option<ReviewEvidence>,
    chain:Vec<ReviewEvidence>,findings:Vec<ReviewFinding>,reasons:Vec<String>,read_error:Option<String>
});
record!(PullRequest {
    id:PullRequestId,number:u64,title:String,head:String,base:Option<String>,draft:bool,author:String,
    merge_state:Option<String>,review:Option<String>,review_state:Option<ReviewState>,
    hints:Option<Vec<String>>,retarget:Option<Retarget>,retarget_reason:Option<String>,default_branch:Option<String>
});
record!(ReviewStates {
    clear: usize,
    clear_carried: usize,
    findings: usize,
    no_review: usize,
    unverified_author: usize,
    unknown: usize
});
record!(Hints {
    clear_not_ready: usize,
    base_not_default: usize,
    parent_merged_retarget: usize
});
record!(ReviewCounts {
    states: ReviewStates,
    hints: Hints,
    not_read: usize,
    limit: usize
});
record!(PullRequests {items:Vec<PullRequest>,review:Option<ReviewCounts>});
record!(Stack {chain:Option<Vec<String>>,links:usize,cycle_at:Option<String>});
record!(Edit {
    id: String,
    r#ref: String,
    oid: CommitId
});
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Repository {
    pub edits: Vec<Edit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stack: Option<Stack>,
    pub repo: Repo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_bytes: Option<String>,
    pub name: String,
    pub default_branch: Option<RefName>,
    pub state: State,
    pub error: Option<String>,
    pub github: Option<String>,
    pub head: Head,
    pub upstream: Option<Tracking>,
    pub files: Known<Files>,
    pub changes: Changes,
    pub counts: Counts,
    pub worktrees: Vec<Worktree>,
    pub hotspots: Vec<Hotspot>,
    pub git_operation: Option<GitOperation>,
    pub gitlink: Option<Gitlink>,
    pub fetch: Fetch,
    pub oplog_hooks: Option<Hooks>,
    pub broken_refs: Vec<BrokenRef>,
    pub cleared_refs: Vec<String>,
    pub ci: Option<Known<BranchCi>>,
    pub issues: Option<Known<Issues>>,
    pub pull_requests: Option<Known<PullRequests>>,
    pub attention: Vec<Attention>,
}
record!(Github {read:bool,auth:Option<String>,note:Option<String>});
record!(Summary {
    total: usize,
    attention: usize
});
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Options {
    pub fetch: bool,
    pub worktrees: bool,
    pub review: bool,
    pub paths: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
}
record!(Stats {
    requests:usize,rate_limit_limit:Option<u64>,rate_limit_remaining:Option<u64>,
    rate_limit_reset:Option<Time>,duration_ms:u64
});
record!(RejectedPath {
    path: String,
    reason: String
});
record!(RuleCommit {
    sha: String,
    subject: String,
    author: String,
    committer: String
});
record!(AgentRules {
    path:Option<String>,state:String,branch:Option<String>,default_ref:Option<String>,
    ahead:Option<usize>,behind:Option<usize>,dirty_files:usize,fetch:String,last_fetch:Option<Time>,
    requested:bool,head:Option<CommitId>,detached:bool,submodule:bool,foreign_authors:Vec<String>,
    action:String,reason:String,commits:Vec<RuleCommit>,files:Vec<String>,flagged_files:Vec<String>,
    updated:bool,via:Option<String>
});
record!(Workspace {
    root:String,options:Options,engine:String,github:Github,summary:Summary,
    totals:Counts,repos:Vec<Repository>,agent_rules:AgentRules,rejected_paths:Vec<RejectedPath>,
    stats:Option<Stats>
});

/// A workspace scan, local status in a registered checkout, or an explicit
/// file listing in a plain Git checkout. Each uses the status envelope.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum StatusResponse {
    Workspace(Box<Workspace>),
    Local(Box<LocalStatus>),
    Files(LocalFiles),
}

record!(LocalFile {
    path: String,
    status: String
});
record!(LocalFiles { files: Vec<LocalFile> });
record!(LocalStatus {
    repository: String,
    tasks: Vec<TaskSummary>,
    task: Option<CurrentTask>,
    files: Vec<LocalFile>
});
record!(TaskSummary {
    id: String,
    title: Option<String>,
    state: String,
    stream: Option<String>,
    holder: Option<String>,
    records: Option<Vec<String>>,
    base: Option<String>
});

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct CurrentTask {
    #[serde(flatten)]
    pub summary: TaskSummary,
    /// Null when this worktree has an unborn HEAD.
    pub head: Option<String>,
    pub checkout_base: Option<String>,
    pub stream_tip: Option<String>,
    pub unrecorded: Option<Vec<String>>,
    pub rewritten_records: Option<usize>,
    /// Saved Record IDs absent from the current HEAD history, including undone Records.
    pub missing_records: Vec<String>,
    /// Missing Records removed by an undo in this Task worktree journal.
    pub undone_records: Vec<String>,
    pub review_impact: Option<String>,
    /// Facts that impose no restriction on proceeding.
    pub info: Vec<String>,
    /// Proceeding is possible but carries a relevant risk.
    pub warnings: Vec<String>,
    /// Operations with nothing to do (commit or finish), also reported as info.
    #[serde(default)]
    pub no_op: Vec<String>,
    /// Each reason names an operation that needs action before proceeding.
    pub blockers: Vec<String>,
}
