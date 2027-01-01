//! CLI arguments, help and handlers for dev.
use super::*;

#[derive(Subcommand)]
pub(super) enum DevCommand {
    /// Generate Markdown for the public command tree
    CommandReference {
        /// Write the generated Markdown to this path instead of stdout
        #[arg(long, value_name = "PATH")]
        write: Option<PathBuf>,
    },
    PatchId {
        repo: PathBuf,
        revs: Vec<String>,
    },
}

pub(super) fn cli_command() -> clap::Command {
    fn with_agent_footer(existing: Option<&clap::builder::StyledStr>) -> clap::builder::StyledStr {
        let mut footer = existing.cloned().unwrap_or_default();
        if existing.is_some() {
            footer.push_str("\n\n");
        }
        footer.push_str(AGENT_HELP);
        footer
    }

    fn add_agent_help(command: clap::Command) -> clap::Command {
        let short = with_agent_footer(command.get_after_help().or(command.get_after_long_help()));
        let long = with_agent_footer(command.get_after_long_help().or(command.get_after_help()));
        command
            .after_help(short)
            .after_long_help(long)
            .mut_subcommands(add_agent_help)
    }

    // clap takes a `&'static str` (feature `string` is off); the command is built once or twice per run
    let version: &'static str = Box::leak(crate::output::version_text().into_boxed_str());
    add_agent_help(Cli::command().version(version))
}

/// Generate the reference from the same command graph used by the CLI.
pub(super) fn command_reference() -> String {
    use std::fmt::Write as _;
    fn render(command: &mut clap::Command, path: &str, output: &mut String) {
        writeln!(output, "## `{path}`\n\n```text").expect("writing to String cannot fail");
        for line in command.render_long_help().to_string().trim_end().lines() {
            writeln!(output, "{}", line.trim_end()).expect("writing to String cannot fail");
        }
        output.push_str("```\n\n");
        for child in command.get_subcommands_mut() {
            if child.is_hide_set() || child.get_name() == "help" {
                continue;
            }
            let path = format!("{path} {}", child.get_name());
            render(child, &path, output);
        }
    }

    let mut command = cli_command();
    command.build();
    let mut output = String::from(
        "# Source Steward command reference\n\nGenerated from the Rust CLI by `stw dev command-reference`.\n\n",
    );
    render(&mut command, "stw", &mut output);
    output.pop();
    output
}
