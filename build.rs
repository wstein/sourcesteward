//! Sets `STW_BUILD_REV` for `src/version.rs`: the git hash (8 digits, `.dirty` with unsaved work) as build metadata.
//! Order: the environment variable `STW_BUILD_REV` (builds from a `git archive` copy have no `.git`), then `git` in the
//! manifest directory when it holds a `.git`, else nothing. A failing `git` never stops the build.
use std::path::{Path, PathBuf};
use std::process::Command;

#[allow(dead_code)]
#[path = "src/version.rs"]
mod version;

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn rev_from_git(dir: &Path) -> Option<String> {
    let head = git(dir, &["rev-parse", "--short=8", "HEAD"])?;
    let dirty = !git(dir, &["status", "--porcelain"])?.trim().is_empty();
    version::rev_from_git(&head, dirty)
}

/// The git directory of the package: `.git` itself, or the one a linked worktree names in its `.git` file.
fn git_dir(dir: &Path) -> Option<PathBuf> {
    let dot_git = dir.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let path = PathBuf::from(text.strip_prefix("gitdir:")?.trim());
    let path = if path.is_absolute() {
        path
    } else {
        dir.join(path)
    };
    path.is_dir().then_some(path)
}

fn watch(path: &Path) {
    if path.exists() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=STW_BUILD_REV");
    let dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    for own in ["build.rs", "Cargo.toml", "Cargo.lock", "src"] {
        watch(&dir.join(own));
    }
    let from_env = std::env::var("STW_BUILD_REV")
        .ok()
        .filter(|v| version::valid_rev(v));
    let rev = match from_env {
        Some(rev) => Some(rev),
        None => git_dir(&dir).and_then(|git_dir| {
            watch(&git_dir.join("HEAD"));
            watch(&git_dir.join("index"));
            if let Ok(head) = std::fs::read_to_string(git_dir.join("HEAD")) {
                if let Some(name) = head.trim().strip_prefix("ref:") {
                    watch(&git_dir.join(name.trim()));
                }
            }
            rev_from_git(&dir)
        }),
    };
    if let Some(rev) = rev {
        println!("cargo:rustc-env=STW_BUILD_REV={rev}");
    }
}
