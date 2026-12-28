//! CLI arguments, help and handler for ci.
use super::*;

#[derive(Args)]
pub(super) struct CiArgs {
    /// A directory of the repository [default: the current directory]
    #[arg(value_name = "PATH")]
    path: Option<PathBuf>,
    /// The most tested commits, 1 to 20
    #[arg(long, value_name = "N", default_value_t = 5, value_parser = clap::value_parser!(u32).range(1..=20))]
    limit: u32,
    /// Which runs get their job list: needed (not completed or not successful) or all
    #[arg(long, value_name = "WHICH", default_value = "needed", value_parser = ["needed", "all"])]
    jobs: String,
    /// Do not talk to GitHub: the CI is then unknown
    #[arg(long)]
    offline: bool,
    /// Print one JSON object
    #[arg(long)]
    json: bool,
}

/// The overall deadline of the reads.
const DEADLINE: Duration = Duration::from_secs(90);

pub(super) fn run_ci(a: CiArgs) -> Result<u8> {
    let path = a.path.unwrap_or_else(|| PathBuf::from("."));
    let top = std::fs::canonicalize(&path)
        .ok()
        .and_then(|p| repo::top_level(&p))
        .ok_or_else(|| Error::usage("PATH is not inside a repository"))?;
    let repository = repo::open(&top)?;
    let slug = repo::slug(&repository);
    let gh = GithubState::discover(a.offline);
    if let Some(client) = gh.client() {
        client.arm_deadline(DEADLINE);
    }
    let client = gh
        .client()
        .ok_or_else(|| gh.note.clone().unwrap_or_default());
    let doc = crate::ci::document(
        &top,
        slug.as_deref(),
        client,
        &crate::ci::Ask {
            limit: a.limit as usize,
            all_jobs: a.jobs == "all",
        },
        crate::tidy::now_secs(),
    );
    if a.json {
        let report = crate::ci::report(
            &doc,
            crate::output::model_repo(&repository)?,
            gh.note_code(),
            gh.client().is_some_and(|c| c.rate_limited()),
        )?;
        crate::output::print_report(&report);
    } else {
        print!("{}", crate::ci::render(&doc));
    }
    // unknown because `--offline` was asked for is no failure
    Ok(if doc["read"] == true || a.offline {
        exit::OK
    } else {
        exit::FAILED
    })
}
