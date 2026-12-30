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
record!(ChangeWorkflow {owner:Option<String>,next_action:NextAction,reviewers:Vec<String>});
record!(Open {
    blocking: usize,
    nit: usize,
    info: usize
});
record!(Review {verdict:Verdict,code_review:Option<i8>,carried:bool,open:Open});
record!(Claim {
    actor: String,
    model: Option<String>,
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
    by: Option<String>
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
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_bytes: Option<String>,
    pub status: String,
}
record!(Files {count:usize,items:Vec<FileStatus>,truncated:bool});
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Worktree {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_bytes: Option<String>,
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
record!(LandingVote { reviewer: String, patch_set: usize, chain: Vec<usize> });
record!(LandingReview { votes: Vec<LandingVote> });
record!(Landing {
    target:Known<RefName>,
    commit:CommitId,
    before:Known<CommitId>,
    after:Known<CommitId>,
    at:Known<Time>,
    by:Known<String>,
    pushed:Known<bool>,
    no_review:Known<Option<NoReview>>,
    checks:Known<Vec<Check>>,
    review:Known<LandingReview>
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
    model:Option<String>,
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

// A single field declaration expands into both schema objects. Flatten would
// hide fields from the closed producer validation.
macro_rules! change_shape {
    ($($field:ident : $ty:ty),* $(,)?)=>{
        record!(ChangeItem {#[serde(skip_serializing_if="Option::is_none")] repo_bytes:Option<String>, $($field:$ty),*});
        record!(Change {#[serde(skip_serializing_if="Option::is_none")] repo_bytes:Option<String>, $($field:$ty,)*patch_sets:Vec<PatchSet>,history:Vec<History>,orphaned:Vec<CommitId>});
        impl ChangeItem {
            pub fn with_details(self,patch_sets:Vec<PatchSet>,history:Vec<History>,orphaned:Vec<CommitId>)->Change {
                Change{repo_bytes:self.repo_bytes,$($field:self.$field,)*patch_sets,history,orphaned}
            }
        }
        impl Change {
            pub fn into_item(self)->ChangeItem {
                ChangeItem{repo_bytes:self.repo_bytes,$($field:self.$field),*}
            }
        }
    };
}

change_shape! {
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
    current:Option<PatchSetId>,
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
}
record!(Lookup {
    query:String,
    commit:CommitId,
    title:String,
    via:Vec<String>,
    trailer_changes:Vec<ChangeId>,
    is_head:bool
});
record!(ShowChange {change:Change,lookup:Option<Lookup>});
record!(ChangePath { change: Change });

options!(InboxKind {
    RequestReview,
    FinishWip,
    FixFindings,
    WaitingForBase,
    ReadyToPublish,
    ReadyToLand,
    ReReview,
    ReviewRequested,
    ReviewAvailable
});
record!(InboxEntry {
    kind: InboxKind,
    id: ChangeId,
    short_id: String,
    title: String,
    patch_set: PatchSetId,
    head: CommitId,
    base: Option<CommitId>,
    since: Option<Time>,
    findings: Vec<FindingId>,
    model: Option<String>,
    next: Vec<Next>
});
record!(Message {
    id: MessageId,
    from: String,
    to: String,
    at: Time,
    preview: String
});
record!(Inbox {
    actor: String,
    items: Vec<InboxEntry>,
    messages: Vec<Message>
});

record!(RebasePair {
    before: CommitId,
    after: CommitId
});

record!(LandingProof {
    kind:String,
    against:Option<CommitId>,
    commits:Option<usize>,
    paths:Vec<String>,
    proofs:Vec<LandingProof>
});

record!(LandingCheck {
    command:String,
    commit:Option<CommitId>,
    ok:Option<bool>
});
record!(LandingStep {
    target: RefName,
    checks: Vec<LandingCheck>,
    work_heads: Vec<CommitId>,
    lease_apply_supported:Option<bool>,
    worktree_removed:Option<bool>
});

record!(SavedVote {
    carried: bool,
    from: Option<CommitId>,
    head: Option<CommitId>,
    patch_id: Option<String>,
    reviewer: Option<String>,
    carrier: Option<String>,
    reason: Option<String>,
    detail: Option<String>
});

record!(AutoSave {
    previous_head:CommitId,
    new_head:CommitId,
    kind:String,
    carry:Option<SavedVote>,
    line:String
});

record!(SavedBeforeRefusal {
    change: ChangeId,
    auto_save: AutoSave
});

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum LandingEntry {
    Landed(Box<LandedChange>),
    Saved(Box<SavedBeforeRefusal>),
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct LandedChange {
    pub auto_save: Option<AutoSave>,
    pub change: ChangeId,
    pub before: Option<CommitId>,
    pub after: Option<CommitId>,
    pub base: Option<CommitId>,
    pub patch_set: Option<PatchSetId>,
    pub landing: LandingStep,
    pub commits: Vec<Commit>,
    pub carry: Option<LandingProof>,
    pub changelog: Option<Changelog>,
    pub upstream: Option<RefName>,
    pub unowned_commits: usize,
    pub unlisted: Option<Vec<CommitId>>,
    pub left_out: Vec<ChangeId>,
    pub claim_released: Option<Claim>,
    pub disposition: String,
    pub rebased: Vec<RebasePair>,
    pub rebase_needed: bool,
    pub other_heads_kept: bool,
}

record!(LandResult {repo:Repo,dry_run:bool,changes:Vec<LandingEntry>});
record!(Land {items:Vec<LandResult>});
