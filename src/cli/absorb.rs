//! The top-level `stw absorb` was removed: `stw change absorb` does its work. The name stays, hidden, so that an old
//! call gets a typed refusal with the new command instead of "unrecognized subcommand".
use std::ffi::OsString;

use super::*;

#[derive(Args)]
pub(super) struct AbsorbArgs {
    /// Everything an old call may have passed; none of it is read, except `--json`
    #[arg(
        value_name = "ARGS",
        trailing_var_arg = true,
        allow_hyphen_values = true
    )]
    args: Vec<OsString>,
}

pub(super) fn run_absorb(a: AbsorbArgs) -> Result<u8> {
    let message = "`stw absorb` was removed; use `stw change absorb`. Nothing was changed";
    eprintln!("stw absorb: command-removed: {message}");
    if a.args.iter().any(|arg| arg == "--json") {
        print_json(
            &serde_json::json!({"schema_version": absorb::SCHEMA_VERSION, "command": "absorb",
            "error": {"code": "command-removed", "message": message, "next": "stw change absorb"}}),
        );
    }
    Ok(exit::USAGE)
}
