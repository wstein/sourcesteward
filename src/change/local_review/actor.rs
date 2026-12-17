use serde_json::Value;

use super::{Issue, Result};

pub(super) struct Actor {
    pub id: String,
    pub model: String,
}

pub(super) fn valid_agent(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 40
        && value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c))
}

fn safe_model(value: &str) -> bool {
    let (escaped, truncated) = crate::github::reads::escape_untrusted(value, 80);
    !truncated && value.trim() == value && escaped == value.replace('\\', "\\\\")
}

pub(super) fn sanitize_optional_model(entry: &mut Value) {
    if !entry["model"].as_str().is_some_and(safe_model) {
        if let Some(fields) = entry.as_object_mut() {
            fields.remove("model");
        }
    }
}

impl Actor {
    pub fn from_options(id: Option<String>, model: Option<String>) -> Result<Self> {
        let id = crate::change::claim::claim_agent(id.as_deref())
            .map_err(|error| Issue::new(2, "invalid-agent", error.to_string()))?;
        let model = model
            .or_else(|| std::env::var("STW_MODEL").ok())
            .unwrap_or_default();
        if !safe_model(&model) {
            return Err(Issue::new(
                2,
                "invalid-model",
                "model must be at most 80 printable characters without surrounding whitespace",
            ));
        }
        Ok(Self { id, model })
    }
}
