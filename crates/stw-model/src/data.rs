//! Records under refs/stw/data. A read keeps all event fields, including those from other tools.
use super::*;

record!(Decision {
    id: DecisionId,
    date: String,
    by: String,
    status: String,
    scope: String,
    text: String,
    replaces: Vec<DecisionId>,
    replaced_by: Vec<DecisionId>,
    source: String
});
record!(Nit {
    id: NitId,
    repo: Repo,
    file: Option<String>,
    kind: Option<String>,
    state: String,
    text: String,
    source: String,
    private: bool
});
record!(DataRecord {
    category: String,
    id: String
});
pub type DataList = Page<DataRecord>;
record!(DataRead {
    category: String,
    id: String,
    events: Vec<serde_json::Value>,
    decision: Option<Decision>,
    nit: Option<Nit>
});
record!(DataWrite { items: Vec<DataResult> });
record!(DataResult {
    repo: Repo,
    dry_run: bool,
    changes: Vec<WrittenChange>,
    category: Option<String>,
    id: Option<String>,
    event: Option<usize>,
    remote: Option<String>,
    updated: Vec<String>,
    oversized: Vec<String>
});
