//! Answers of `stw serve` under `/api/v1`. Times are Unix seconds; an absent value is not known. No answer carries
//! a path of this machine, except the push command of a waiting repository.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TaskState {
    /// Every Record is on the Stream and the Task is not closed.
    OnStream,
    NotStarted,
    /// No Record, and the checkout is not read yet or cannot be read.
    Unread,
    /// The checkout holds commits that are no Record.
    Unsaved,
    InWork,
    Planned,
    Elsewhere,
    Landed,
    Abandoned,
    Unreadable,
}

/// What the present viewer shows and no command records yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Unavailable {
    Votes,
    Findings,
    ReviewStates,
    NeedsOwner,
    Postponed,
    WorkItem,
    StaleClaim,
    Author,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AgentTool {
    Claude,
    Codex,
    Grok,
    Agy,
}

record!(WebWork {
    /// Changed files that the checkout holds as committed.
    files:Option<u64>,
    /// Files that differ from the last commit, untracked included; none of them counts in `files`.
    unsaved:Option<u64>,
    added:Option<u64>, removed:Option<u64>,
    /// Commits of the checkout that are no Record yet.
    unrecorded:Option<u64>
});

/// Whose commits wait, compared with the configured identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PushIdentity {
    Same,
    Author,
    Committer,
    Both,
    Unknown,
}

record!(WebPush {
    branch:String,
    /// Commits of the local default branch that its upstream does not have.
    count:u64,
    identity:PushIdentity,
    /// The push, without the path and the identity check.
    action:String,
    /// The whole line to paste, only for the own identity. The one answer that names a path of this machine.
    command:Option<String>
});

record!(WebTask {
    id:String,
    /// The shortest prefix of the ID that is unique in its repository, at least four characters.
    short:String,
    title:Option<String>, state:TaskState, stream:Option<String>, holder:Option<String>,
    /// Folder name of the checkout of the claim in this clone.
    worktree:Option<String>, created_at:Option<i64>, claimed_at:Option<i64>,
    /// Since when the Task is in its state.
    since:Option<i64>,
    records:Option<u64>,
    /// The tool that the youngest Record with a known co-author names.
    author:Option<AgentTool>,
    /// The tool of the holder: from its name, else from that co-author.
    tool:Option<AgentTool>,
    /// Absent while it is not read yet.
    work:Option<WebWork>,
    /// When stw recorded something about the Task in the last hour, oldest first.
    activity:Vec<i64>
});

record!(WebRepository {
    /// Of the served folder, stable and its own: two clones of one repository differ only here and in the name.
    key:String,
    /// Folder name; folders of the same name carry their parent folders as far as it takes to differ.
    name:String,
    /// The repository ID, or a stable stand-in without `stw init`.
    id:String,
    /// Whether `stw init` has registered it.
    registered:bool,
    branch:Option<String>,
    /// Paths with uncommitted changes, untracked included.
    files:Option<u64>,
    upstream:Option<String>, ahead:Option<u64>, behind:Option<u64>, fetched_at:Option<i64>,
    /// Why this repository could not be read completely.
    problem:Option<String>,
    push:Option<WebPush>,
    tasks:Vec<WebTask>
});

record!(Overview {
    api:String,
    /// Version of the answering `stw`.
    version:String,
    /// What the page shows elsewhere and this version does not record.
    unavailable:Vec<Unavailable>,
    repositories:Vec<WebRepository>
});
