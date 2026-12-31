//! CLI arguments, help and handler for repo attach.
use super::*;

#[derive(Args)]
pub(super) struct AttachArgs {
    /// OWNER/REPO of an existing repository, or REPO (the owner of the workspace's GitHub origin is used)
    pub(super) spec: String,
    /// Where the project goes, relative to the workspace [default: projects/REPO]
    pub(super) path: Option<String>,
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
    /// Run every check and change nothing
    #[arg(long)]
    pub(super) dry_run: bool,
    /// Workspace root, the top level of its git repository [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    pub(super) root: Option<PathBuf>,
}

pub(super) fn run(a: AttachArgs) -> Result<u8> {
    let cwd = std::env::current_dir().unwrap_or_default();
    let root = a
        .root
        .clone()
        .or_else(|| repo::add_root(&cwd))
        .ok_or_else(|| {
            Error::usage(
                "no workspace root: pass --root PATH, run inside the workspace, or set STW_ROOT",
            )
        })?;
    let root = attach::absolute_root(&root)?;
    let origin_owner = repo::open_isolated(&root)
        .ok()
        .and_then(|r| repo::slug(&r))
        .and_then(|slug| slug.split('/').next().map(str::to_string));
    let req = attach::parse_request(&a.spec, a.path.as_deref(), origin_owner.as_deref())?;
    let github = GithubState::discover(false);
    let cloner = attach::GixCloner {
        credentials: github.client().map(|c| c.basic_auth()),
    };
    let report = match attach::attach(&root, &req, &cloner, git_runner::shared(), a.dry_run) {
        Ok(report) => report,
        Err(e) => match e.refusal() {
            Some(r) if a.json => {
                print_json(&serde_json::json!({
                    "schema_version": 2, "command": "repo attach", "outcome": "refused",
                    "error": {"code": r.code, "message": r.message, "next": r.next},
                }));
                eprintln!("stw: {e}");
                return Ok(if e.kind() == Kind::Usage {
                    exit::USAGE
                } else {
                    exit::FAILED
                });
            }
            _ => return Err(e),
        },
    };
    if a.json {
        print_json(&report.to_json(&output::p2s(&root)));
    } else if report.dry_run {
        println!(
            "would add {}/{} as {} in {} (dry run, nothing changed)",
            report.owner,
            report.repo,
            report.path,
            output::p2s(&root)
        );
    } else {
        println!(
            "added {}/{} as {} in {}: commit {} records {}",
            report.owner,
            report.repo,
            report.path,
            output::p2s(&root),
            output::short(report.commit.as_deref().unwrap_or("")),
            output::short(report.gitlink.as_deref().unwrap_or(""))
        );
    }
    Ok(exit::OK)
}
