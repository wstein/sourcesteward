//! A proposal is private review metadata. Only the landing decision is public.
use serde_json::{json, Value};

#[derive(clap::Args, Default)]
pub(crate) struct ChangelogOptions {
    /// One public changelog line for this Change
    #[arg(long, value_name = "TEXT", value_parser = line, conflicts_with = "changelog_skip")]
    changelog: Option<String>,
    /// Omit this Change from the changelog
    #[arg(long)]
    changelog_skip: bool,
}

fn line(text: &str) -> Result<String, &'static str> {
    let text = text.trim_matches(' ');
    if text.is_empty()
        || text.len() > 2000
        || text
            .chars()
            .any(|c| c.is_control() || crate::github::reads::is_invisible(c))
    {
        return Err("expected one nonempty line of at most 2000 bytes without control characters");
    }
    Ok(text.to_owned())
}

impl ChangelogOptions {
    pub(super) fn entry(&self) -> Option<Value> {
        if self.changelog_skip {
            Some(json!({"skip": true}))
        } else {
            self.changelog.as_ref().map(|text| json!({"text": text}))
        }
    }
}

/// Do not let additional fields in a stored proposal become public.
pub(super) fn valid(value: &Value) -> bool {
    value == &json!({"skip": true})
        || value["text"].as_str().is_some_and(|text| {
            value.as_object().is_some_and(|fields| fields.len() == 1)
                && line(text).as_deref() == Ok(text)
        })
}

pub(super) fn display(entry: &Value) -> String {
    if let Some(text) = entry["text"].as_str() {
        super::view::display_text(text)
    } else if entry["skip"] == true {
        "skip".to_owned()
    } else {
        "no entry proposed".to_owned()
    }
}

pub(super) fn report(report: &mut super::Report, entry: Value) {
    use std::fmt::Write as _;
    let _ = writeln!(report.text, "changelog: {}", display(&entry));
    report.field("changelog", entry);
}
