//! The `--check` commands of `stw change land`: the one place besides `git_runner` that may start a
//! process. The command is what the user typed; stw never builds one. It runs with `/bin/sh -c` in the
//! workspace, with the environment of stw without the variables that would point git elsewhere. Its
//! output goes to stderr, so that `--json` stays one object.
use std::os::fd::AsFd;
use std::path::Path;
use std::process::{Command, Stdio};

/// The exit code of the command; `None` when a signal ended it.
pub fn run(workspace: &Path, command: &str) -> std::io::Result<Option<i32>> {
    let stderr = std::io::stderr().as_fd().try_clone_to_owned()?;
    let mut child = Command::new("/bin/sh");
    child
        .arg("-c")
        .arg(command)
        .current_dir(workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stderr));
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_NAMESPACE",
    ] {
        child.env_remove(name);
    }
    Ok(child.status()?.code())
}
