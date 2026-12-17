use serde_json::Value;

use super::{Issue, Result};

pub(super) struct Actor {
    pub id: String,
    pub model: String,
}

pub(super) use crate::change::claim::valid_agent;

pub(super) fn sanitize_optional_model(entry: &mut Value) {
    if !entry["model"]
        .as_str()
        .is_some_and(crate::change::claim::valid_model)
    {
        if let Some(fields) = entry.as_object_mut() {
            fields.remove("model");
        }
    }
}

impl Actor {
    pub fn from_options(id: Option<String>, model: Option<String>) -> Result<Self> {
        let id = crate::change::claim::claim_agent(id.as_deref())
            .map_err(|error| Issue::new(2, "invalid-agent", error.to_string()))?;
        let model = crate::change::claim::claim_model(model.as_deref())
            .map_err(|error| Issue::new(2, "invalid-model", error.to_string()))?
            .unwrap_or_default();
        Ok(Self { id, model })
    }
}
