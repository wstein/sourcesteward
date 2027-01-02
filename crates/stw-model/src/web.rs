//! Answers of `stw serve` under `/api/v1`. Times are Unix seconds; an absent value is not known. No answer carries
//! a path of this machine, except the push command of a waiting repository and the checkout in the page of one Task.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TaskState {
    /// Every Record is on the Stream and the Task is not finished.
    OnStream,
    NotStarted,
    /// No Record, and the checkout is not read yet or cannot be read.
    Unread,
    /// The checkout holds Records not assigned to the Task.
    Unsaved,
    InWork,
    Planned,
    Elsewhere,
    Finished,
    /// Finished with every Record on the Stream: done, though no landing is recorded.
    FinishedOnStream,
    /// Finished, but the Stream could not be read far enough to classify its Records.
    FinishedStreamUnknown,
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
    /// Commits of the checkout not assigned to the Task yet.
    unassigned:Option<u64>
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
    command:Option<String>,
    /// The line for the clipboard, with the real names; absent when a name holds a control character.
    command_copy:Option<String>
});

record!(WebBase {
    /// The commit the Task started from.
    commit:String,
    /// Whether that commit is on the Stream; absent when the history cannot be read to its end.
    on_stream:Option<bool>,
    /// The Task it stands on: the one whose Record that commit is, or for a commit on the Stream the one of the
    /// nearest Record or copy of one below it. Absent when none is found or it is not certain.
    task:Option<String>
});

record!(WebTask {
    id:String,
    /// The shortest prefix of the ID that is unique in its repository, at least four characters.
    short:String,
    title:Option<String>, state:TaskState, stream:Option<String>, holder:Option<String>, finished_by:Option<String>,
    /// Folder name of the checkout of the claim in this clone.
    worktree:Option<String>, created_at:Option<i64>, claimed_at:Option<i64>,
    /// Since when the Task is in its state.
    since:Option<i64>,
    records:Option<u64>,
    /// Finished, and on the Stream only as copies of the Records, with other IDs.
    copied:bool,
    /// What a Task that is neither landed nor abandoned stands on; absent before it has a base.
    base:Option<WebBase>,
    /// The youngest Record.
    record:Option<String>, record_at:Option<i64>,
    /// The tool that the youngest Record with a known co-author names.
    author:Option<AgentTool>,
    /// The tool of the holder: from its name, else from that co-author.
    tool:Option<AgentTool>,
    /// Absent while it is not read yet.
    work:Option<WebWork>,
    /// When stw recorded something about the Task in the last hour, oldest first.
    activity:Vec<i64>
});

record!(WebEnd {
    /// The `key` of the repository and the ID of the Task.
    repository: String,
    task: String,
    /// When the Task landed or was abandoned, in Unix seconds.
    at: i64
});

record!(WebEnds { api:String, ends:Vec<WebEnd> });

record!(WebRepository {
    /// Of the served folder, stable and its own: two clones of one repository differ only here and in the name.
    key:String,
    /// Folder name; folders of the same name carry their parent folders as far as it takes to differ.
    name:String,
    /// The repository ID, or a stable stand-in without `stw init`.
    id:String,
    /// Whether `stw init` has registered it.
    registered:bool,
    /// Opaque key of the readable fixed place of Work Items; two clones differ. No path is sent.
    work_item_source:Option<String>,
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
    /// The folder of the served repository that holds all others; absent when none does.
    workspace:Option<String>,
    /// Version of the answering `stw`.
    version:String,
    /// What the page shows elsewhere and this version does not record.
    unavailable:Vec<Unavailable>,
    repositories:Vec<WebRepository>
});

// A Record of a Task, one not assigned to it yet, or its base.
record!(WebCommit {
    id:String,
    subject:String,
    author:String,
    /// Committer time.
    time:i64,
    /// Changed files and lines against its first parent; absent when not read.
    files:Option<u64>, added:Option<u64>, removed:Option<u64>,
    /// The tool that its `Co-Authored-By` line names.
    tool:Option<AgentTool>,
    /// Whether the Stream of the Task holds it.
    on_stream:bool
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
}

/// Whether a file has lines to show, and if not, why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FileKind {
    Text,
    Binary,
    /// Larger than the limit.
    Large,
    Submodule,
    /// A secret name in a checkout: not read.
    Secret,
    /// Stored through a filter program, which is not run.
    Filtered,
    /// Not read in time.
    Unread,
}

record!(WebFile {
    path:String,
    /// The former path of a rename.
    old_path:Option<String>, similarity:Option<u64>,
    status:FileStatus, kind:FileKind,
    added:Option<u64>, removed:Option<u64>,
    /// `100644 → 100755`, only when the mode changed.
    mode:Option<String>,
    /// The checkout differs from its last commit here, or does not track it.
    unsaved:bool, untracked:bool
});

record!(WebFiles {
    /// At most 1000, by path.
    files:Vec<WebFile>,
    total:u64
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum LineKind {
    /// The header of a hunk.
    Hunk,
    Context,
    Added,
    Removed,
    /// A remark of Git about the line before.
    Note,
}

record!(WebLine {
    kind:LineKind,
    old:Option<u32>, new:Option<u32>,
    /// File content, to be shown as text.
    text:String
});

record!(WebSubject {
    id: String,
    subject: String
});

// Where an open Task stands against its Stream: its checkout, without one the youngest Record.
record!(WebSync {
    /// Absent without `origin/<stream>`.
    pushed:Option<bool>,
    /// Records of that head that the Stream lacks, and of the Stream that it lacks.
    ahead:u64, behind:u64,
    /// The checkout is on the Stream and not all Records are: ahead and behind are the checkout's, pushed theirs.
    records_apart:bool
});

record!(WebRelease {
    /// False when the Record is not on the Stream or the tags were not read in time.
    known:bool,
    /// The oldest tag that holds the Record.
    tag:Option<String>
});

record!(WebDiff {
    path:String,
    kind:FileKind,
    lines:Vec<WebLine>,
    /// Lines beyond the limit are left out, or a long line is shortened.
    cut:bool,
    /// The Records of a submodule.
    old_record:Option<String>, new_record:Option<String>,
    /// The Records of a raised submodule, at most 20; absent when it is not read.
    records:Option<Vec<WebSubject>>, more:bool
});

record!(WebCommitPage {
    record:WebCommit,
    message:String, message_cut:bool,
    parents:Vec<String>,
    files:Option<WebFiles>
});

record!(WebTaskPage {
    api:String,
    task:WebTask,
    base:Option<WebCommit>,
    predecessor:Option<String>,
    /// Local branches that hold the youngest Record, at most 20.
    branches:Vec<String>,
    sync:Option<WebSync>,
    /// Of a landed Task.
    release:Option<WebRelease>,
    /// The checkout of the claim in this clone, the one path that names this machine here.
    checkout:Option<String>,
    /// The path for the clipboard; absent when it holds a control character.
    checkout_copy:Option<String>,
    /// The youngest first, at most 200; absent for a Task without Records or unreadable.
    records:Option<Vec<WebCommit>>,
    /// Commits of the checkout not assigned to the Task yet, at most 50; absent without a checkout.
    unassigned:Option<Vec<WebCommit>>,
    /// The body of the youngest Record.
    description:Option<String>,
    /// From the base to the checkout, without one to the youngest Record; absent when not read.
    files:Option<WebFiles>
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum LabelKind {
    Head,
    Stream,
    Branch,
    Tag,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WebLabel {
    pub name: String,
    pub kind: LabelKind,
}

/// The Task a Record or an unassigned commit belongs to.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WebRecordTask {
    pub id: String,
    pub short: String,
    pub title: Option<String>,
    pub abandoned: bool,
}

record!(WebRecordRow {
    id:String,
    parents:Vec<String>,
    subject:String,
    author:String,
    /// Committer time.
    time:i64,
    tool:Option<AgentTool>,
    labels:Vec<WebLabel>,
    /// Absent for a Record of no Task, which is complete as it is.
    task:Option<WebRecordTask>,
    /// A commit of the Task's checkout that is not assigned to it yet.
    unassigned:bool,
    /// A Stream holds it; absent when it is not known, which it can be past the limit of the list.
    on_stream:Option<bool>,
    /// No listed commit follows it.
    tip:bool
});

/// What a Task's checkout holds beyond its Records: files not committed and commits not assigned yet.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WebUncommitted {
    pub task: WebRecordTask,
    pub head: Option<String>,
    pub files: Option<u64>,
    pub unassigned: u64,
}

record!(WebRecords {
    api:String,
    repository:String,
    name:String,
    records:Vec<WebRecordRow>,
    /// How many Records the filter lets through; the page holds those from `from` on.
    total:u64,
    from:u64,
    uncommitted:Vec<WebUncommitted>,
    /// Streams of the repository, by name.
    streams:Vec<WebLabelled>,
    /// The history is longer than is read.
    cut:bool,
    /// Older Records are not here, as in a shallow clone.
    shallow:bool,
    /// Why Tasks and their Records are missing.
    problem:Option<String>
});

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WebLabelled {
    pub name: String,
    pub record: String,
}

record!(WebRecordPage {
    api:String,
    repository:String,
    name:String,
    record:WebCommit,
    message:String,
    message_cut:bool,
    /// Who committed it, where that is not the author.
    committer:Option<String>,
    patch_id:Option<String>,
    parents:Vec<String>,
    children:Vec<String>,
    labels:Vec<WebLabel>,
    task:Option<WebRecordTask>,
    unassigned:bool,
    files:Option<WebFiles>
});

// One file of a Record in the list of its files.
record!(WebTreeEntry {
    /// From the top of the repository, with `/` between the names.
    path:String,
    /// The Record of another repository that stands at this path.
    submodule:Option<String>,
    /// A secret name: the name is listed, the content is not shown.
    secret:bool,
    /// The name holds a control or direction character: it shows with a sign in its place and cannot be asked for.
    odd:bool
});

// The files of one Record. Symbolic links and files that are never text, by their ending, are not listed.
record!(WebTree {
    api:String,
    repository:String,
    name:String,
    /// The Record whose files these are; absent in a repository without one.
    at:Option<String>,
    /// Streams of the repository, by name.
    streams:Vec<WebLabelled>,
    entries:Vec<WebTreeEntry>,
    /// More files than are listed.
    cut:bool,
    /// Files whose names are not UTF-8; they are not listed.
    unnamed:u64
});

/// Whether a file of a Record has text to show, and if not, why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ContentKind {
    Text,
    Secret,
    Binary,
    /// More than 1 MiB or 10,000 lines.
    Large,
    Submodule,
    /// A symbolic link.
    Link,
    /// No file of this Record has the path.
    Missing,
    /// The content cannot be read here.
    Unread,
}

// One file of a Record.
record!(WebContent {
    api:String,
    repository:String,
    name:String,
    /// The Record the file is read from.
    at:String,
    path:String,
    kind:ContentKind,
    /// The content of a text file.
    body:Option<String>,
    /// For a submodule, the Record of the other repository.
    submodule:Option<String>
});

// The lines that one Record brought into a file, one after the other.
record!(WebBlameBlock {
    start: u64,
    len: u64,
    record: String,
    author: String,
    time: i64,
    subject: String
});

// The text of a file with the Record that brought each line. Lines moved within or between files are not
// followed to where they were written.
record!(WebAnnotation {
    api:String,
    repository:String,
    name:String,
    at:String,
    path:String,
    kind:ContentKind,
    body:Option<String>,
    /// In the order of the lines; empty for a file that is not text.
    blocks:Vec<WebBlameBlock>,
    /// The text is shown without its Records: they cannot be read, or finding them took too long.
    unavailable:bool
});

// One Record in the history of a file.
record!(WebHistoryEntry {
    record:String,
    time:i64,
    author:String,
    /// The agent the message names.
    tool:Option<AgentTool>,
    subject:String,
    change:FileChange,
    /// The name of the file after this Record.
    path:String,
    /// The name it had before, for a rename or a copy.
    from:Option<String>,
    task:Option<WebRecordTask>
});

// The Records that changed a file, newest first, through its renames and copies.
record!(WebHistory {
    api:String,
    repository:String,
    name:String,
    at:String,
    path:String,
    entries:Vec<WebHistoryEntry>,
    /// Older Records changed the file too.
    more:bool,
    /// The search ended before the beginning of the history.
    stopped:bool,
    /// Records are missing here, so the history ends early.
    unread:bool
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FileChange {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
}

record!(WebWorkItem {
    number:u32,
    id:Option<String>, title:Option<String>, state:Option<String>, priority:Option<String>,
    description:Option<String>, problem:Option<String>
});
record!(WebWorkItems {
    api:String, source:Option<String>, items:Option<Vec<WebWorkItem>>, problem:Option<String>
});
record!(WebItemTask {
    repository:String, repository_name:String, task:String, short:String, title:Option<String>, state:TaskState
});
record!(WebWorkItemPage {
    api:String, source:Option<String>, item:WebWorkItem,
    /// Only Tasks of the repositories served by this process.
    tasks:Vec<WebItemTask>, tasks_problem:Option<String>
});
record!(WebTaskItem {
    id:String, number:Option<u32>, title:Option<String>, changed:Option<bool>
});
record!(WebTaskItems { api:String, items:Vec<WebTaskItem> });
