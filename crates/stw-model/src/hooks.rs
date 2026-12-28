//! Wire representation of oplog hook inspection and changes.
use super::Repo;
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
    repo:Repo, hooks_path:Option<HooksPath>,
    hooks_dir:Option<String>, hooks_dir_is_symlink:Option<bool>, hooks:Vec<Hook>,
    worktrees:Option<usize>, submodules:Option<Vec<Submodule>>, logs:Option<Vec<Log>>,
    executed:bool, refused:Option<bool>, result:Option<String>, notes:Option<Vec<String>>
});

record!(HookWrites { items: Vec<HookWrite> });

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct HookWrite {
    pub dry_run: bool,
    pub changes: Vec<super::WrittenChange>,
    #[serde(flatten)]
    pub report: HooksData,
}
