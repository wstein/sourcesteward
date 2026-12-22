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
        .arg("--no-optional-locks")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_metadata_status_preserves_the_index_bytes() {
        crate::isolated_metadata_case(
            "build_script::tests::build_metadata_status_preserves_the_index_bytes",
            |dir| {
                git(dir, &["init", "--quiet"]).expect("metadata fixture initialization");
                let selected = git(dir, &["rev-parse", "--show-toplevel"])
                    .expect("metadata fixture repository selection");
                assert_eq!(
                    std::fs::canonicalize(selected.trim()).unwrap(),
                    std::fs::canonicalize(dir).unwrap(),
                    "metadata fixture repository selection escaped"
                );
                assert!(
                    !dir.join(".git/leaked-template").exists(),
                    "metadata fixture inherited global template configuration"
                );
                let tracked = dir.join("tracked");
                std::fs::write(&tracked, "one\n").unwrap();
                git(dir, &["add", "tracked"]).unwrap();
                let index = dir.join(".git/index");
                let before = std::fs::read(&index).unwrap();
                let future = std::time::SystemTime::now() + std::time::Duration::from_secs(30);
                std::fs::File::options()
                    .write(true)
                    .open(&tracked)
                    .unwrap()
                    .set_times(std::fs::FileTimes::new().set_modified(future))
                    .unwrap();
                let status = git(dir, &["status", "--porcelain"]).unwrap();
                assert!(status.contains("tracked"), "{status}");
                assert_eq!(
                    std::fs::read(index).unwrap(),
                    before,
                    "build metadata refreshed the index"
                );
            },
        );
    }

    #[test]
    fn build_metadata_finds_the_plain_repository_gitdir() {
        let tmp = tempfile::tempdir().unwrap();
        let dot_git = tmp.path().join(".git");
        std::fs::create_dir(&dot_git).unwrap();
        assert_eq!(git_dir(tmp.path()), Some(dot_git));
    }

    #[test]
    fn build_metadata_resolves_relative_and_absolute_worktree_gitdirs() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("worktree");
        let metadata = tmp.path().join("metadata");
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(&metadata).unwrap();
        for path in [PathBuf::from("../metadata"), metadata.clone()] {
            std::fs::write(dir.join(".git"), format!("gitdir: {}\n", path.display())).unwrap();
            assert_eq!(
                std::fs::canonicalize(git_dir(&dir).unwrap()).unwrap(),
                std::fs::canonicalize(&metadata).unwrap()
            );
        }
    }

    #[test]
    fn build_metadata_refuses_missing_or_malformed_gitdirs() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert_eq!(git_dir(dir), None);
        for value in ["not a gitdir\n", "gitdir: absent\n", "gitdir: a-file\n"] {
            std::fs::write(dir.join("a-file"), "file").unwrap();
            std::fs::write(dir.join(".git"), value).unwrap();
            assert_eq!(git_dir(dir), None, "{value}");
        }
    }
}
