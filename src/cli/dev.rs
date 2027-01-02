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

    /// Replace the full list of exit codes below `stw` by the part of each command.
    fn fit_exit_codes(command: clap::Command, top: &str) -> clap::Command {
        let full = command
            .get_after_help()
            .is_some_and(|help| help.to_string() == EXIT_CODES);
        let command = if full {
            let json = command
                .get_arguments()
                .any(|arg| arg.get_long() == Some("json"));
            command.after_help(exit_help(top, json))
        } else {
            command
        };
        command.mut_subcommands(|child| fit_exit_codes(child, top))
    }

    // clap takes a `&'static str` (feature `string` is off); the command is built once or twice per run
    let version: &'static str = Box::leak(crate::output::version_text().into_boxed_str());
    let command = Cli::command().version(version).mut_subcommands(|child| {
        let top = child.get_name().to_owned();
        fit_exit_codes(child, &top)
    });
    add_agent_help(command)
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

#[cfg(test)]
mod help_tests {
    use super::*;

    /// Visit every command with its path, its long help and whether it has `--json`.
    fn walk(command: &mut clap::Command, path: &str, visit: &mut impl FnMut(&str, String, bool)) {
        let json = command
            .get_arguments()
            .any(|arg| arg.get_long() == Some("json"));
        visit(path, command.render_long_help().to_string(), json);
        for child in command.get_subcommands_mut() {
            if child.get_name() != "help" {
                let path = format!("{path} {}", child.get_name()).trim().to_owned();
                walk(child, &path, visit);
            }
        }
    }

    #[test]
    fn a_help_names_json_and_other_commands_only_where_they_apply() {
        let mut command = cli_command();
        command.build();
        let mut wrong = Vec::new();
        let mut footers = 0;
        walk(&mut command, "", &mut |path, help, json| {
            let line = help.contains("--json prints one JSON object");
            if line && !json {
                wrong.push(format!("stw {path}: the --json line without the option"));
            }
            let Some((_, codes)) = help.split_once("Exit codes:") else {
                return;
            };
            footers += 1;
            // The footer that the builder fits to a command names the option whenever it is there.
            let fitted = codes.contains("everything asked for worked");
            if fitted && !path.is_empty() && json != line {
                wrong.push(format!("stw {path}: the option without the --json line"));
            }
            for other in ["sync", "tidy"] {
                if fitted
                    && !path.is_empty()
                    && !path.starts_with(other)
                    && codes.contains(&format!("`{other} "))
                {
                    wrong.push(format!("stw {path}: exit codes of {other}"));
                }
            }
        });
        assert!(footers > 20, "{footers}");
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}
