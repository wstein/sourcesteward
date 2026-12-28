//! Change projections shared by the CLI and the server.
use super::*;

macro_rules! options {
    ($name:ident { $($variant:ident),* $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all="kebab-case")]
        pub enum $name { $($variant),* }
    };
}

options!(Phase {
    NotRequested,
    Draft,
    AwaitingReview,
    AwaitingReReview,
    AwaitingClear,
    ChangesRequested,
    WaitingForBase,
    ReadyToLand,
    ReadyToPublish,
    Blocked,
    Landed,
    Abandoned,
    Unknown
});
options!(BlockerCode {
    Postponed,
    SeveralWorkHeads,
    CommitsWouldDrop,
    NoCommits,
    WorkHeadMismatch,
    WorkHeadsUnknown,
    Unsaved,
    Conflicted,
    ConflictMarkers,
    InvalidConflictRecord,
    WaitingForBase,
    ReviewOutdated
});
options!(Verdict {
    Clear,
    ClearCarried,
    Findings,
    NoReview,
    UnverifiedAuthor,
    Unknown
});
options!(BehindState {
    Current,
    Behind,
    Rewritten,
    Landed,
    Abandoned,
    Unknown
});
options!(WorktreeState {
    Ok,
    Missing,
    Foreign,
    Landed
});
options!(Status {
    Open,
    Landed,
    Abandoned
});
options!(TargetState { Ok, Missing });
options!(Severity {
    Blocking,
    Nit,
    Info
});
options!(FindingState {
    Open,
    Resolved,
    Skipped,
    Withdrawn
});
options!(Place {
    Unlanded,
    Branch,
    Target
});
options!(RequestState {
    Open,
    Wip,
    Abandoned
});
options!(Deliver { Land, Publish });
options!(FollowKind { Branch, Change });
options!(FollowSource { Recorded, Derived });
options!(NextAction {
    Closed,
    Save,
    Unknown,
    RequestReview,
    FinishWip,
    ReVote,
    FixFindings,
    Ready,
    NeedIndependentClear,
    Review,
    Commit,
    Postponed
});

record!(Blocker {
    code: BlockerCode,
    message: String,
    next: String
});
record!(ChangeWorkflow {owner:String,next_action:NextAction,reviewers:Vec<String>});
record!(Open {
    blocking: usize,
    nit: usize,
    info: usize
});
record!(Review {verdict:Verdict,code_review:Option<i8>,carried:bool,open:Open});
record!(Claim {
    actor: String,
    model: String,
    role: String,
    since: Time
});
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Changelog {
    Text { text: String },
    Skip { skip: bool },
}
record!(Postponed {
    reason: String,
    since: Time,
    by: String
});
record!(Follows {
    kind: FollowKind,
    value: String,
    source: FollowSource
});
record!(Target {
    r#ref: RefName,
    state: TargetState,
    assumed: bool
});
record!(Behind {state:BehindState,commits:Option<u64>});
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct FileStatus {
    #[serde(flatten)]
    pub path: FilePath,
    pub status: String,
}
record!(Files {count:usize,items:Vec<FileStatus>,truncated:bool});
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Worktree {
    #[serde(flatten)]
    pub path: FilePath,
    pub state: WorktreeState,
    pub slot: Option<String>,
    pub files: Known<Files>,
}
record!(Unsaved {
    head: CommitId,
    commits: usize
});
record!(Size {
    commits: usize,
    files: usize,
    added: usize,
    removed: usize
});
record!(Published {
    remote: String,
    branch: String,
    commit: CommitId,
    at: Time
});
record!(Check {
    command: String,
    commit: CommitId,
    ok: bool
});
record!(NoReview { reason: String });
record!(Landing {
    target:Known<RefName>,
    commit:CommitId,
    before:Known<CommitId>,
    after:Known<CommitId>,
    at:Known<Time>,
    by:Known<String>,
    pushed:Known<bool>,
    no_review:Known<Option<NoReview>>,
    checks:Known<Vec<Check>>
});
record!(History {kind:String,value:serde_json::Value,at:Known<Time>,by:Known<String>});
record!(Commit {
    hash: CommitId,
    title: String,
    author: String,
    at: Time
});
record!(Request {
    state:RequestState,
    by:String,
    model:String,
    at:Time,
    title:String,
    deliver:Deliver,
    reviewers:Vec<String>,
    note:Option<String>,
    inherited_from:Option<PatchSetId>
});
record!(Carry {possible:bool,from:Option<PatchSetId>,patch_id:Option<String>,reason:Option<String>});
record!(Vote {
    by:String,
    model:String,
    label:String,
    value:i8,
    at:Time,
    independent:bool,
    carried_from:Option<PatchSetId>,
    text:String
});
record!(Resolution {by:String,at:Time,note:String,commit:Option<CommitId>,change:Option<ChangeId>});
record!(Finding {
    id:FindingId,
    severity:Severity,
    text:String,
    file:Option<String>,
    line:Option<u64>,
    by:String,
    at:Time,
    reply_to:Option<FindingId>,
    state:FindingState,
    resolution:Option<Resolution>
});
record!(PatchSet {
    id:PatchSetId,
    number:usize,
    target:Known<RefName>,
    head:CommitId,
    base:Known<CommitId>,
    predecessor:Known<Option<PatchSetId>>,
    command:Known<String>,
    operation:Known<Option<OperationId>>,
    discarded:bool,
    at:Time,
    by:Known<String>,
    commits:Vec<Commit>,
    patch_id:Option<String>,
    request:Option<Request>,
    verdict:Verdict,
    carry:Option<Carry>,
    place:Place,
    votes:Vec<Vote>,
    findings:Vec<Finding>
});

record!(ChangeItem {
    id:ChangeId,
    short_id:String,
    repo:Repo,
    title:String,
    status:Status,
    head:CommitId,
    phase:Phase,
    blocker:Option<Blocker>,
    workflow:ChangeWorkflow,
    review:Review,
    author:Known<Actor>,
    claim:Option<Claim>,
    work_item:Option<WorkItemId>,
    topic:Option<String>,
    changelog:Option<Changelog>,
    labels:Vec<String>,
    postponed:Option<Postponed>,
    follows:Option<Follows>,
    target:Target,
    current:PatchSetId,
    base:CommitId,
    behind:Option<Behind>,
    worktree:Option<Worktree>,
    unsaved:Option<Unsaved>,
    conflicts:Known<Vec<FilePath>>,
    size:Known<Size>,
    published:Option<Published>,
    closed_reason:Option<String>,
    landing:Option<Landing>,
    created:Time,
    updated:Time
});

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Change {
    #[serde(flatten)]
    pub item: ChangeItem,
    pub patch_sets: Vec<PatchSet>,
    pub history: Vec<History>,
    pub orphaned: Vec<CommitId>,
}
record!(Lookup {
    query:String,
    commit:CommitId,
    title:String,
    via:String,
    trailer_changes:Vec<ChangeId>,
    is_head:bool
});
record!(ShowChange {change:Change,lookup:Option<Lookup>});
record!(ChangePath { change: Change });
