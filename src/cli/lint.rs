//! CLI arguments, help and handlers for lint.
use super::*;

#[derive(Subcommand)]
pub(super) enum LintCommand {
    /// Check the commits, text and comments of a pull request against the machine-checkable working rules (read-only)
    #[command(after_help = LINT_PR_HELP)]
    Pr(LintPrArgs),
    /// Check the text of a review comment from a file against the review line rules (read-only, no network)
    #[command(after_help = LINT_REVIEW_HELP)]
    Review(LintReviewArgs),
    /// Check the text of a pull request from a file: length, Blocker line, attribution line, session link (read-only, no network)
    #[command(name = "pr-text", after_help = LINT_PR_TEXT_HELP)]
    PrText(LintPrTextArgs),
}

pub(super) const LINT_PR_HELP: &str = "\
Read-only (GET only). Reads one pull request, its commits (up to 300) and its conversation comments (up to 300) and
reports one finding per violated rule with the rule ID, the severity and the location (PR title or text, comment ID,
commit SHA, line). Rules: no session link (Claude session trailer or code-session URL) in commit messages, PR title, PR
text and comments; author and committer of every commit is an owner identity; Co-Authored-By trailer; Conventional
Commit subjects; PR text about 25 lines (warning above 25, error above 30), a Blocker line and an Author agent line; the
first line of a review comment follows `Review: <CLEAR|FINDINGS> head=<40 hex> patch-id=<40 hex> pr=<n>` (or the
Carried-over form) for this pull request; a review comment has at most 15 lines. `--json` lists the rule table.
The repository is --repo or, without it, the single GitHub repository of the workspace of PATH (default: the current
directory). Owner identities are --owner-identity (repeatable), else user.name and user.email of the Git configuration
read from the workspace (or the current directory with --repo); without any, usage error. The token is the one of the
other commands. Nothing is written to disk or to the forge.

Exit codes:
  0  no finding of severity error (warnings do not fail)
  1  a read failed or there is no GitHub token (no output)
  2  usage error
  3  at least one error finding, or a list was cut at its bound (the output is printed; the result is not a pass)";

#[derive(Args)]
pub(super) struct LintPrArgs {
    /// Pull request number
    #[arg(value_name = "PR")]
    pub(super) pr: String,
    /// Workspace whose single GitHub repository is meant [default: the current directory]
    #[arg(value_name = "PATH")]
    pub(super) path: Option<String>,
    /// Pull request repository [default: the single GitHub repository of the workspace]
    #[arg(long = "repo", value_name = "OWNER/NAME")]
    pub(super) repo: Option<String>,
    /// Owner identity for the author and committer rules (repeatable) [default: user.name and user.email of the Git configuration]
    #[arg(long = "owner-identity", value_name = "NAME <EMAIL>")]
    pub(super) owners: Vec<String>,
    /// Print the human list (the default)
    #[arg(long)]
    pub(super) human: bool,
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
}

pub(super) const LINT_REVIEW_HELP: &str = "\
New in stw (no Go counterpart). Reads the text of one review comment from FILE (UTF-8) and reports one finding per
violated rule with the rule ID, the severity and the line. Rules: the first line is exactly
`Review: <CLEAR|FINDINGS> head=<40 hex> patch-id=<40 hex> pr=<n|none>` or
`Carried-over: from=<40 hex> to=<40 hex> patch-id=<40 hex> pr=<n|none>` (fixed keys and order, lower-case hex, read by the
strict parser of `review lines`); at most 15 lines; no carriage return anywhere; no session link. With --pr the `pr=` field must equal it. With --base and --head (both) the patch-id of
`BASE...HEAD` is computed by git (`git diff BASE...HEAD | git patch-id --stable`, first field; a tag is peeled to its
commit, no merge base is a usage error) and compared with `patch-id=`, and `head=` (`to=` of the Carried-over form) is compared with the id HEAD
resolves to. The repository is --checkout or the one around the current directory. Reads FILE and the repository only;
no network, nothing is written; `git` runs only for --base and --head. `--json` lists the rule table.

Exit codes:
  0  no finding of severity error
  3  at least one error finding (the output is printed)
  2  usage error (also: FILE not readable or not UTF-8, a revision that does not resolve, no merge base)";

#[derive(Args)]
pub(super) struct LintReviewArgs {
    /// File with the text of the review comment
    #[arg(value_name = "FILE")]
    pub(super) file: PathBuf,
    /// Base revision of the patch-id (with --head)
    #[arg(long, value_name = "REV")]
    pub(super) base: Option<String>,
    /// Head revision: patch-id of BASE...HEAD and the head= field are compared (with --base)
    #[arg(long, value_name = "REV")]
    pub(super) head: Option<String>,
    /// The pr= field must be this pull request number, or none
    #[arg(long, value_name = "NUMBER|none")]
    pub(super) pr: Option<String>,
    /// Repository or worktree for --base and --head [default: the repository of the current directory]
    #[arg(long, value_name = "PATH")]
    pub(super) checkout: Option<PathBuf>,
    /// Print the human list (the default)
    #[arg(long)]
    pub(super) human: bool,
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
}

pub(super) const LINT_PR_TEXT_HELP: &str = "\
New in stw (no Go counterpart). Reads the text of one pull request from FILE (UTF-8) and reports one finding per violated
rule with the rule ID, the severity and the line. Rules: the text is about 25 lines (warning above 25, error above 30,
the limits of `lint pr`); exactly one Blocker line of the form `Blocker: <text>` (a Draft names its blocker) or, with
--ready, exactly `Blocker: None.`; the last non-blank line is `🤖 Generated with [Claude Code](https://claude.com/claude-code)`;
no session link; no carriage return. A reference `#n` to the wrong repository is not checked. Reads FILE only; no network,
nothing is written. `--json` lists the rule table.

Exit codes:
  0  no finding of severity error (warnings do not fail)
  3  at least one error finding (the output is printed)
  2  usage error (also: FILE not readable or not UTF-8)";

#[derive(Args)]
pub(super) struct LintPrTextArgs {
    /// File with the text of the pull request
    #[arg(value_name = "FILE")]
    pub(super) file: PathBuf,
    /// The pull request is to be set Ready: `Blocker: None.` is required (without it, a Draft: a named blocker is required)
    #[arg(long)]
    pub(super) ready: bool,
    /// Print the human list (the default)
    #[arg(long, conflicts_with = "json")]
    pub(super) human: bool,
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
}

pub(super) fn run_lint_pr_text(a: LintPrTextArgs) -> Result<u8> {
    let text = lint_files::read_text(&a.file)?;
    let report = lint_files::Report {
        command: "lint pr-text",
        file: a.file.display().to_string(),
        lines: lint_pr::line_count(&text),
        rule_ids: &lint_files::PR_TEXT_RULE_IDS,
        options: json!({"ready": a.ready}),
        findings: lint_files::lint_pr_text(&text, a.ready),
    };
    Ok(print_file_report(&report, a.json))
}

/// Prints a file report and returns the exit status: 0 without an error finding, 3 with one (as `lint pr`).
pub(super) fn print_file_report(r: &lint_files::Report, json: bool) -> u8 {
    if json {
        print_json(&r.to_json(tidy::now_secs()));
    } else {
        print!("{}", r.render_human());
    }
    if r.passed() {
        exit::OK
    } else {
        lint_pr_cmd::EXIT_FINDINGS
    }
}

pub(super) fn run_lint_review(a: LintReviewArgs) -> Result<u8> {
    if a.human && a.json {
        return Err(Error::usage("--human and --json cannot be combined"));
    }
    let pr =
        a.pr.as_deref()
            .map(|p| carryover::parse_pr(p).map_err(|e| Error::usage(e.to_string())))
            .transpose()?;
    let expect = match (&a.base, &a.head) {
        (Some(b), Some(h)) => Some(lint_files::expectation(a.checkout.as_deref(), b, h)?),
        (None, None) if a.checkout.is_none() => None,
        _ => {
            return Err(Error::usage(
                "--base and --head go together, and --checkout needs them",
            ));
        }
    };
    let text = lint_files::read_text(&a.file)?;
    let findings = lint_files::lint_review(
        &text,
        &lint_files::ReviewOpts {
            pr,
            expect: expect.clone(),
        },
    );
    let report = lint_files::Report {
        command: "lint review",
        file: a.file.display().to_string(),
        lines: lint_pr::line_count(&text),
        rule_ids: &lint_files::REVIEW_RULE_IDS,
        options: json!({
            "pr": a.pr,
            "base": a.base,
            "head": a.head,
            "resolved_head": expect.as_ref().map(|e| e.head.clone()),
            "computed_patch_id": expect.as_ref().map(|e| e.patch_id.clone()),
        }),
        findings,
    };
    Ok(print_file_report(&report, a.json))
}

pub(super) fn run_lint_pr(a: LintPrArgs) -> Result<u8> {
    let p = lint_pr_cmd::prepare(&lint_pr_cmd::Flags {
        pr: a.pr,
        repo: a.repo,
        path: a.path,
        owners: a.owners,
        human: a.human,
        json: a.json,
    })?;
    lint_pr_cmd::run(&p)
}
