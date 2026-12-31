//! Answers of `stw serve` under `/api/v1`. Times are Unix seconds; an absent value is not known. No answer carries
//! a path of this machine.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TaskState {
    Created,
    Active,
    Elsewhere,
    Landed,
    Abandoned,
    Unknown,
}

/// What the present viewer shows and no command records yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Unavailable {
    Votes,
    Findings,
    NeedsOwner,
    Author,
    FilesAndLines,
    Focus,
}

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
