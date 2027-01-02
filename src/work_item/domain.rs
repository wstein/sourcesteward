//! Input rules and fields of a work item, without a repository handle.
use serde::{Deserialize, Serialize};

/// Longest description in bytes, the same as the limit of one stored record.
pub(crate) const DESCRIPTION_LIMIT: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Feature,
    Bug,
    Chore,
    Docs,
}

impl Kind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Feature => "feature",
            Self::Bug => "bug",
            Self::Chore => "chore",
            Self::Docs => "docs",
        }
    }
}

/// `P0` is the most urgent; the order of the variants is the order of a list.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, clap::ValueEnum,
)]
pub(crate) enum Priority {
    #[value(name = "P0", alias = "p0")]
    P0,
    #[value(name = "P1", alias = "p1")]
    P1,
    #[value(name = "P2", alias = "p2")]
    P2,
    #[value(name = "P3", alias = "p3")]
    P3,
}

impl Priority {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::P0 => "P0",
            Self::P1 => "P1",
            Self::P2 => "P2",
            Self::P3 => "P3",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum State {
    Open,
    Closed,
}

impl State {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
        }
    }
}

/// The sections that a description of this kind needs before work starts.
fn required(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Feature => &["Why", "Scope", "Done when"],
        Kind::Bug => &["Why", "Reproduce", "Done when"],
        Kind::Chore | Kind::Docs => &["Why", "Done when"],
    }
}

pub(crate) fn template(kind: Kind) -> String {
    required(kind)
        .iter()
        .map(|name| {
            let list = if *name == "Done when" {
                "\n- [ ]\n"
            } else {
                ""
            };
            format!("## {name}\n{list}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The fence a line starts with: its character, its length and whether nothing follows it.
fn marker(line: &str) -> Option<(char, usize, bool)> {
    let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let rest = line.trim_start_matches(mark);
    let length = line.len() - rest.len();
    (length >= 3).then_some((mark, length, rest.is_empty()))
}

/// The required sections that are absent or hold nothing but empty list items. A section is a `## Name` line
/// outside a fenced code block, up to the next heading of its level or above.
pub(crate) fn missing_sections(kind: Kind, description: &str) -> Vec<&'static str> {
    let mut filled = std::collections::BTreeSet::new();
    let mut section = None;
    let mut fence: Option<(char, usize)> = None;
    for line in description.lines() {
        let line = line.trim();
        match (fence, marker(line)) {
            (None, Some((mark, length, _))) => fence = Some((mark, length)),
            // A block ends at a bare fence of its own kind that is at least as long; a shorter one is its content.
            (Some((open, least)), Some((mark, length, true)))
                if open == mark && length >= least =>
            {
                fence = None
            }
            (None, None) if line.starts_with("# ") || line.starts_with("## ") => {
                section = line
                    .strip_prefix("## ")
                    .map(|name| name.trim().to_lowercase());
                continue;
            }
            _ => {}
        }
        if !matches!(line, "" | "-" | "*" | "- [ ]" | "* [ ]") {
            filled.extend(section.clone());
        }
    }
    required(kind)
        .iter()
        .copied()
        .filter(|name| !filled.contains(&name.to_lowercase()))
        .collect()
}

/// The reference people write, such as `WI-0007`.
pub(crate) fn reference(number: u32) -> String {
    format!("WI-{number:04}")
}

pub(crate) fn number(input: &str) -> Result<u32, String> {
    input
        .get(..3)
        .filter(|prefix| prefix.eq_ignore_ascii_case("WI-"))
        .map(|_| &input[3..])
        .filter(|digits| digits.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|digits| digits.parse().ok())
        .filter(|number| *number > 0)
        .ok_or_else(|| "expected a work item such as WI-0007".to_owned())
}

pub(crate) fn title(input: &str) -> Result<&str, &'static str> {
    if input.chars().any(char::is_control) {
        return Err("control character in work item title");
    }
    let title = input.trim();
    if title.is_empty() {
        return Err("missing work item title");
    }
    Ok(title)
}

pub(crate) fn description(input: &str) -> Result<(), &'static str> {
    if input.contains('\0') {
        return Err("NUL character in the description");
    }
    if input.len() > DESCRIPTION_LIMIT {
        return Err("the description is longer than 1 MiB");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_template_misses_all_its_sections_until_they_hold_something() {
        for kind in [Kind::Feature, Kind::Bug, Kind::Chore, Kind::Docs] {
            let empty = template(kind);
            assert_eq!(missing_sections(kind, &empty), required(kind), "{empty}");
            let filled = empty
                .replace("- [ ]", "- [ ] a result")
                .replace("\n\n##", "\ntext\n\n##")
                .replace("## Why\n", "## Why\ntext\n");
            assert!(missing_sections(kind, &filled).is_empty(), "{filled}");
        }
    }

    #[test]
    fn a_heading_in_a_code_block_is_no_section() {
        let text = "## why\ntext\n```\n## Done when\nx\n```\n# Done when\nx\n";
        assert_eq!(missing_sections(Kind::Chore, text), ["Done when"]);
        // A shorter or labelled fence inside a block does not end it.
        for inner in ["```\n## Done when\nx\n```", "````text\n## Done when\nx"] {
            let text = format!("## Why\ntext\n````\n{inner}\n````\n");
            assert_eq!(
                missing_sections(Kind::Chore, &text),
                ["Done when"],
                "{text}"
            );
        }
        let text = "## Why\ntext\n~~~\nx\n~~~~\n## Done when\nx\n";
        assert!(missing_sections(Kind::Chore, text).is_empty());
    }

    #[test]
    fn a_reference_is_the_prefix_and_a_positive_number() {
        for (input, expected) in [("WI-0007", 7), ("wi-7", 7), ("WI-12345", 12345)] {
            assert_eq!(number(input), Ok(expected), "{input}");
        }
        for input in [
            "",
            "7",
            "WI-",
            "WI-0",
            "WI-+7",
            "WI-7a",
            "W7",
            "é-7",
            "WI-99999999999",
        ] {
            assert!(number(input).is_err(), "{input}");
        }
        assert_eq!(reference(7), "WI-0007");
    }
}
