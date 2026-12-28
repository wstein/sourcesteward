//! Wire representation of oplog hook inspection and changes.
use super::{Next, Notice, OperationId, Outcome, Repo};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

record!(HooksPath {
    value: String,
    origin: String
});
record!(Hook {
    name:String, file:String, header:String, state:String,
    executable:Option<bool>, action:String
});
record!(Submodule { name:String, hooks:Vec<String> });
record!(Log { file:String, bytes:Option<u64> });
record!(HooksData {
    engine:String, repo:Repo, hooks_path:Option<HooksPath>,
    hooks_dir:Option<String>, hooks_dir_is_symlink:Option<bool>, hooks:Vec<Hook>,
    worktrees:Option<usize>, submodules:Option<Vec<Submodule>>, logs:Option<Vec<Log>>,
    executed:bool, refused:Option<bool>, result:Option<String>, notes:Option<Vec<String>>
});
record!(HooksError {
    code:String, message:String, next:Vec<Next>, repo:Option<Repo>, details:HooksData
});

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct HooksEnvelope {
    #[schemars(range(min = 5, max = 5))]
    pub schema_version: u8,
    pub command: String,
    pub outcome: Outcome,
    pub data: Option<HooksData>,
    pub writes: Vec<String>,
    pub operation: Option<OperationId>,
    pub next: Vec<Next>,
    pub notices: Vec<Notice>,
    pub error: Option<HooksError>,
}
