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

// Status and write items share the same fields. Declare them on each record
// so the closed producer schema can check the whole item.
macro_rules! hook_reports {
    ($($field:ident: $ty:ty),* $(,)?) => {
        record!(HooksData { $($field: $ty),* });
        record!(HookWrite {
            dry_run: bool,
            changes: Vec<super::WrittenChange>,
            $($field: $ty),*
        });

        impl HookWrite {
            pub fn from_data(data: HooksData, dry_run: bool) -> Self {
                Self {
                    dry_run,
                    changes: Vec::new(),
                    $($field: data.$field),*
                }
            }
        }
    };
}

hook_reports!(
    repo:Repo, hooks_path:Option<HooksPath>,
    hooks_dir:Option<String>, hooks_dir_is_symlink:Option<bool>, hooks:Vec<Hook>,
    worktrees:Option<usize>, submodules:Option<Vec<Submodule>>, logs:Option<Vec<Log>>,
    executed:bool, refused:Option<bool>, result:Option<String>, notes:Option<Vec<String>>
);

record!(HookWrites { items: Vec<HookWrite> });
