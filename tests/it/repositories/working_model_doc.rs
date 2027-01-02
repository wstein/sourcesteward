//! The page `docs/working-model.md` names commands and options. Each `stw ...` line in a code span or code block must
//! be a command that `stw --help` knows, with the options that the help of that command lists.
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn stw_help(path: &[&str]) -> Option<String> {
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .args(path)
        .arg("--help")
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8(out.stdout).unwrap())
}

/// The subcommand names that the `Commands:` list of a help text names.
fn subcommands(help: &str) -> Vec<String> {
    help.lines()
        .skip_while(|l| *l != "Commands:")
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| l.split_whitespace().next().map(str::to_string))
        .collect()
}

fn stw_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut in_block = false;
    for line in text.lines() {
        if line.starts_with("```") {
            in_block = !in_block;
            continue;
        }
        if in_block {
            // a diagram has commands behind its lines and arrows; two spaces, ` (` or an arrow end a command there
            if let Some(start) = line.find("stw ") {
                let command = &line[start..];
                let end = ["  ", " (", " -->", " ---"].map(|mark| command.find(mark));
                let end = end.into_iter().flatten().min().unwrap_or(command.len());
                lines.push(command[..end].to_string());
            }
            continue;
        }
        let mut rest = line;
        while let Some(start) = rest.find('`') {
            let after = &rest[start + 1..];
            let Some(end) = after.find('`') else { break };
            if after[..end].starts_with("stw ") {
                lines.push(after[..end].to_string());
            }
            rest = &after[end + 1..];
        }
    }
    lines
}

fn help_contains_option(help: &str, flag: &str) -> bool {
    help.lines()
        .skip_while(|line| *line != "Options:")
        .skip(1)
        .take_while(|line| line.is_empty() || line.starts_with(' '))
        .filter(|line| line.starts_with("  -") || line.starts_with("      --"))
        .any(|line| {
            let mut words = line.split_whitespace();
            let option = words.next().unwrap();
            let long = if option.ends_with(',') {
                words.next()
            } else {
                Some(option)
            };
            long == Some(flag)
        })
}

#[test]
fn a_flag_must_match_a_complete_help_option() {
    let help = "Usage: stw example [--usage-only]\n\nOptions:\n      --reviewed  Review is required\n  -h, --help  Print --description-only\n      --root <PATH>\n";
    assert!(help_contains_option(help, "--reviewed"));
    assert!(help_contains_option(help, "--help"));
    assert!(help_contains_option(help, "--root"));
    assert!(!help_contains_option(help, "--re"));
    assert!(!help_contains_option(help, "--description-only"));
    assert!(!help_contains_option(help, "--usage-only"));
}

#[test]
fn the_working_model_names_only_commands_and_options_of_the_help() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/working-model.md");
    let text = fs::read_to_string(&path).unwrap();
    let lines = stw_lines(&text);
    assert!(
        lines.len() >= 20,
        "found only {} command lines",
        lines.len()
    );
    let mut wrong = Vec::new();
    for line in &lines {
        let words: Vec<&str> = line.split_whitespace().skip(1).collect();
        let mut path: Vec<&str> = Vec::new();
        let mut help = stw_help(&[]).unwrap();
        for word in &words {
            if subcommands(&help).iter().any(|s| s == word) {
                path.push(word);
                help = stw_help(&path).unwrap();
            } else {
                break;
            }
        }
        if path.is_empty() {
            wrong.push(format!("{line}: no command"));
            continue;
        }
        let next = words.get(path.len()).copied().unwrap_or("");
        let lowercase_word = !next.is_empty()
            && next.chars().all(|c| c.is_ascii_lowercase() || c == '-')
            && next.starts_with(|c: char| c.is_ascii_lowercase());
        if lowercase_word && !subcommands(&help).is_empty() {
            wrong.push(format!(
                "{line}: `{}` has no command {next}",
                path.join(" ")
            ));
        }
        for word in words.iter().filter(|w| w.starts_with("--")) {
            let flag = word.split('=').next().unwrap();
            if !help_contains_option(&help, flag) {
                wrong.push(format!("{line}: `{}` has no {flag}", path.join(" ")));
            }
        }
    }
    assert!(wrong.is_empty(), "not in the help:\n{}", wrong.join("\n"));
}

#[test]
fn the_working_model_is_a_page_of_the_site_and_is_linked_from_the_readme() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let pages = fs::read_to_string(root.join("scripts/build-pages.py")).unwrap();
    assert!(pages.contains("\"docs/working-model.md\": \"/docs/working-model/\""));
    let readme = fs::read_to_string(root.join("README.md")).unwrap();
    assert!(readme.contains("(docs/working-model.md)"));
    let index = fs::read_to_string(root.join("site/content/docs/_index.md")).unwrap();
    assert!(index.contains("(working-model/)"));
}

#[test]
fn the_glossary_is_one_list_in_alphabetical_order() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/glossary.md");
    let text = fs::read_to_string(path).unwrap();
    assert!(!text.lines().any(|line| line.starts_with("## ")));
    let terms: Vec<String> = text
        .lines()
        .filter_map(|line| line.strip_prefix("- **")?.split_once("**"))
        .map(|(term, _)| term.to_lowercase())
        .collect();
    assert!(terms.len() >= 20, "found only {} terms", terms.len());
    let mut sorted = terms.clone();
    sorted.sort();
    assert_eq!(terms, sorted);
}

/// The text blocks of the section under the heading `## title`.
fn diagrams_of(text: &str, title: &str) -> String {
    let heading = format!("## {title}");
    let section: Vec<&str> = text
        .lines()
        .skip_while(|line| *line != heading)
        .skip(1)
        .take_while(|line| !line.starts_with("## "))
        .collect();
    section
        .join("\n")
        .split("```")
        .skip(1)
        .step_by(2)
        .filter(|block| block.starts_with("text\n"))
        .collect()
}

#[test]
fn the_working_model_draws_the_life_of_a_commit_and_of_a_change() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/working-model.md");
    let text = fs::read_to_string(path).unwrap();
    let drawn = diagrams_of(&text, "The life of a commit and of a Change");
    for step in [
        "uncommitted",
        "committed, not saved",
        "stw commit",
        "stw change save",
        "patch set",
        "stw review start",
        "findings",
        "CLEAR",
        "stw change land",
        "stw push",
        "open",
        "landed",
        "abandoned",
        "stw change reopen",
    ] {
        assert!(drawn.contains(step), "the diagrams lack `{step}`");
    }
}

#[test]
fn the_glossary_explains_save_and_links_the_diagrams() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/glossary.md");
    let text = fs::read_to_string(path).unwrap();
    let entry: String = text
        .lines()
        .skip_while(|line| !line.starts_with("- **save**:"))
        .enumerate()
        .take_while(|(row, line)| *row == 0 || line.starts_with("  "))
        .map(|(_, line)| format!("{} ", line.trim()))
        .collect();
    for part in [
        "patch set",
        "stw change save",
        "(working-model.md#the-life-of-a-commit-and-of-a-change)",
    ] {
        assert!(
            entry.contains(part),
            "the entry of save lacks `{part}`: {entry}"
        );
    }
}

/// `--reviewed` is refused by the command line without the exact head and target.
#[test]
fn a_reviewed_landing_is_written_with_its_head_and_target() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/working-model.md");
    let text = fs::read_to_string(path).unwrap();
    for line in stw_lines(&text) {
        if line.starts_with("stw change land ID") && line.contains("--reviewed") {
            assert!(
                line.contains("--expect-head") && line.contains("--expect-target"),
                "incomplete: {line}"
            );
        }
    }
}

#[test]
fn review_and_watch_examples_supply_the_required_mode_flags() {
    let text =
        fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/working-model.md"))
            .unwrap();
    assert!(text.contains("stw review resolve FINDING --head SHA --resolved --by-head SHA"));
    assert!(text.contains("stw review resolve FINDING --head SHA --withdrawn --note TEXT"));
    assert!(text.contains("`stw watch --changes --stream` streams"));
    let resolve = stw_help(&["review", "resolve"]).unwrap();
    assert!(help_contains_option(&resolve, "--by-head"));
    let watch = stw_help(&["watch"]).unwrap();
    assert!(help_contains_option(&watch, "--stream"));
}

#[test]
fn documentation_binds_a_finding_confirmation_to_one_revision() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for file in ["docs/working-model.md", "docs/native-review-storage.md"] {
        let text = fs::read_to_string(root.join(file)).unwrap();
        assert!(
            text.contains(
                "A finding confirmation applies only to the Revision in which it was recorded"
            ),
            "{file}"
        );
        assert!(
            text.contains("confirm the finding again in a review session of that Revision"),
            "{file}"
        );
    }
}

#[test]
fn the_readme_describes_reviewed_task_landing_as_available() {
    let text =
        fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("README.md")).unwrap();
    assert!(!text.contains("refuses every Task"));
    let landing = text
        .lines()
        .find(|line| line.starts_with("stw land "))
        .unwrap();
    assert!(landing.contains("# on main"), "{landing}");
    let planned = text
        .lines()
        .find(|line| line.starts_with("| Planned |"))
        .unwrap();
    assert!(!planned.contains("Review a Revision"), "{planned}");
    assert!(planned.contains("Topic"), "{planned}");
}

#[test]
fn development_describes_reviewed_task_landing_as_available() {
    let text =
        fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/development.md"))
            .unwrap();
    let intro = text.split("See the [command reference]").next().unwrap();
    assert!(!intro.contains("planned review"));
    assert!(!intro.contains("refuses every"));
    assert!(intro.contains("effective independent review"), "{intro}");
}
