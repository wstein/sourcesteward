//! Schema 5 reports for worktree checkpoint, inspect and resume.
use super::*;

record!(Plan {
    format:String, task:String, base:CommitId, observed_checkpoint:Option<CommitId>,
    included:Vec<String>
});

record!(CheckpointItem {
    repo:Repo, dry_run:bool, changes:Vec<WrittenChange>, via:String,
    base:Option<CommitId>, checkpoint:Option<CommitId>, published:Option<bool>,
    included:Option<Vec<String>>, omitted:Option<Vec<String>>, plan:Option<Plan>,
    destination:Option<String>, marker:Option<String>, restored:Option<bool>,
    incomplete:Option<bool>, next:Option<String>
});

record!(CheckpointOutput {items:Vec<CheckpointItem>});

record!(Inspection {
    repo:Repo, via:String, base:CommitId, checkpoint:CommitId, published:bool,
    included:Vec<String>, omitted:Vec<String>, next:Option<String>
});
