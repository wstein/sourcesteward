//! CLI arguments, help and handlers for ready check.
use super::*;

#[derive(Args)]
pub(super) struct ReadyCheckArgs {
    /// Pull request number
    pub(super) number: String,
    /// Repository OWNER/NAME (default: the single GitHub repository in the workspace)
    #[arg(long)]
    pub(super) repo: Option<String>,
    /// Print the human list (the default)
    #[arg(long, conflicts_with = "json")]
    pub(super) human: bool,
    /// Print one JSON object
    #[arg(long)]
    pub(super) json: bool,
}

pub(super) fn run_ready_check(a: ReadyCheckArgs) -> Result<u8> {
    let n = a
        .number
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == a.number)
        .ok_or_else(|| Error::usage("NUMBER must be a positive decimal integer"))?;
    let repo = match a.repo {
        Some(r) if lint_pr_cmd::valid_repo(&r) => r,
        Some(_) => return Err(Error::usage("--repo must be OWNER/NAME")),
        None => lint_pr_cmd::workspace_repo(None)?.0,
    };
    let gh = GithubState::discover(false);
    let client = gh.client().ok_or_else(|| {
        Error::github(format!(
            "hosting-api-unavailable: {}",
            gh.note.as_deref().unwrap_or_default()
        ))
    })?;
    let (f, errors) = crate::ready_check::collect(client, &repo, n);
    let doc = crate::ready_check::document(&repo, n, &f, &errors, crate::tidy::now_secs());
    if a.json {
        println!("{doc}");
    } else {
        let head: String = f.head.chars().take(7).collect();
        println!(
            "{}#{} head {}, draft {}",
            repo,
            n,
            if head.is_empty() { "-" } else { &head },
            if f.pull_error.is_empty() {
                f.draft.to_string()
            } else {
                "-".into()
            }
        );
        for c in crate::ready_check::evaluate(&f) {
            println!("  {:<10} {:<7} {}", c.id, c.status.label(), c.evidence);
        }
        for (source, message) in &errors {
            println!(
                "  read error ({}): {}",
                source,
                crate::github::reads::escape_untrusted(message, 300).0
            );
        }
        println!("Ready: {}", if doc["ready"] == true { "yes" } else { "no" });
    }
    Ok(if doc["ready"] == true {
        exit::OK
    } else {
        exit::FAILED
    })
}
