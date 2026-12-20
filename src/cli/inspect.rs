//! CLI arguments, help and handlers for inspect.
use super::*;

#[derive(Subcommand)]
pub(super) enum InspectSource {
    /// Compare a GitHub pull request using its pinned base and head
    Github {
        repo: String,
        #[arg(value_parser = clap::value_parser!(u64).range(1..))]
        pr: u64,
    },
    /// Compare local commits using their merge base
    Git {
        repo: PathBuf,
        base: String,
        head: String,
    },
}
