//! Results of returning repository refs with undo or redo.
use super::*;

record!(Returns { items: Vec<ReturnResult> });
record!(ReturnResult {
    repo: Repo,
    dry_run: bool,
    changes: Vec<WrittenChange>,
    target: OperationId,
    target_command: String,
    refs: Vec<ReturnedRef>,
    not_undone: Vec<String>,
    published_differs: Option<String>,
    autostash: Vec<ReturnedEdit>
});
record!(ReturnedRef {
    r#ref: RefName,
    from: Option<CommitId>,
    to: Option<CommitId>,
    files: String,
    already: bool,
    left: Option<String>
});
record!(ReturnedEdit {id: String, restored: bool, kept: Option<String>});
