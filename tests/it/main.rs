// One integration-test binary for all tests without process-global state: fewer links, smaller target/.
// Add tests to the matching thematic module in tests/it/<theme>/mod.rs.
// Separate binaries: slug_cases and review_states (harness = false), snapshots_cli (insta snapshot paths),
// snapshots_symlink (sets TMPDIR/CLAUDE_JOB_DIR for the whole process).
#[path = "../common/mod.rs"]
mod common;

mod absorption;
mod changes;
mod git_operations;
mod harness;
mod history;
mod hosting;
mod observability;
mod repositories;
mod reviews;
mod synchronization;
mod tidying;
