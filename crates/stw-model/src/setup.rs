//! Repository setup and workspace gitlink updates.
use super::*;

record!(Clones {items: Vec<Cloned>});
record!(Cloned {
    repo: Repo,
    dry_run: bool,
    changes: Vec<WrittenChange>,
    dir: FilePath,
    remote: String,
    updated: Vec<String>,
    oversized: Vec<String>,
    warnings: Vec<String>
});

record!(Bumps {items: Vec<Bumped>});
record!(Bumped {
    repo: Repo,
    dry_run: bool,
    changes: Vec<WrittenChange>,
    before: CommitId,
    after: CommitId,
    branch: RefName,
    tip: CommitId,
    ci: String,
    commit: Option<CommitId>
});
