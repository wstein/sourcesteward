//! stw: everyday git and GitHub workflows for agents, on gitoxide, without `git` or `gh` binaries.
// first: textual macro scope, so every module below uses these instead of the std macros
#[macro_use]
mod print;

pub mod absorb;
pub mod absorb_apply;
pub mod absorb_commute;
pub mod attach;
pub mod auth;
pub mod carryover;
mod change;
pub use change::inspect::inspection;
pub mod ci;
#[doc(hidden)]
pub use change::record_conflict;
mod check_runner;
pub mod cli;
pub mod codes;
pub(crate) mod commit_write;
pub(crate) mod conflict_report;
pub mod conflicts;
pub mod dev;
mod diff;
pub mod error;
pub mod git_runner;
pub mod github;
pub(crate) mod http_tls;
pub mod hunk_select;
mod inspect;
pub mod issue_list;
pub mod journal;
/// Landing with an approval given by the caller. Only for the tests of this package: the command line has no
/// way to it.
#[doc(hidden)]
pub mod landing {
    pub use crate::task_storage::store::land::{
        land_with, Approval, Check, Options, Outcome, Request,
    };
}
pub mod lint_files;
pub mod lint_pr;
pub mod lint_pr_cmd;
pub mod oplog;
pub mod output;
/// Tasks and their derived state, for every surface that shows them.
pub mod overview {
    pub use crate::task::domain::{awaits_checkout, phase, Checkout, Phase, Tool};
    pub use crate::task::work::{phase_for, work, Work};
    pub use crate::task_storage::store::read::{tasks, Overview, State, Task};
}
pub mod patch_id;
pub mod patch_rename;
pub mod prove;
pub mod ready_check;
pub(crate) mod record;
mod ref_health;
pub mod replay;
pub mod repo;
pub mod restack_apply;
pub mod restack_plan;
pub mod review;
mod review_body;
mod serve;
pub mod sha256;
pub mod signals;
pub mod status;
pub mod status_all;
pub mod status_ci;
pub mod status_review;
pub mod status_stats;
pub mod sync;
mod task;
pub mod task_storage;
pub mod tidy;
pub mod tidy_apply;
pub mod tidy_explain;
pub mod tidy_history;
pub mod tidy_oracle;
pub mod tidy_rebase;
pub mod tidy_similarity;
pub mod tidy_squash;
pub mod topic;
pub mod topic_apply;
pub mod undo;
pub mod version;
mod wake;
pub mod watch;
pub mod watch_reader;
mod work_item;

pub(crate) mod worktree;

/// The unit tests read no config and no key of whoever runs them.
#[cfg(test)]
#[path = "../tests/common/isolate.rs"]
mod test_isolation;
