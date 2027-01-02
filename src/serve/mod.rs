//! `stw serve`: the overview page and the part of `/api/v1` it needs. Reads only; loopback only.
mod files;
mod history;
mod http;
mod numbers;
mod records;
mod shown;
mod snapshot;
mod task_page;
mod waits;
mod work_items;

use crate::error::{Error, Result};
use std::path::PathBuf;

pub(crate) const HELP: &str = "\
Shows the Tasks and Work Items of the given repositories on a page at http://127.0.0.1:PORT/. Read-only: GET requests only, and only under the
names 127.0.0.1 and localhost. Stop it with Ctrl-C.";

#[derive(clap::Args)]
pub(crate) struct ServeArgs {
    /// Port on 127.0.0.1; 0 takes a free one
    #[arg(long, default_value_t = 8780)]
    port: u16,
    /// Repositories to show [default: the current directory]
    #[arg(value_name = "DIR")]
    dirs: Vec<PathBuf>,
}

pub(crate) fn run(args: ServeArgs) -> Result<u8> {
    let dirs = if args.dirs.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        args.dirs
    };
    let mut roots = Vec::new();
    for dir in dirs {
        let root = snapshot::root(&dir)
            .ok_or_else(|| Error::preflight(format!("{}: not a Git repository", dir.display())))?;
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    http::serve(args.port, roots)
}
