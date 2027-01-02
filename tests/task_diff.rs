//! The public diff is read-only and its patch can be applied to its stated base.
#[path = "common/isolate.rs"]
mod isolate;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn snapshot(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, path: &Path, out: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                walk(root, &path, out);
            } else {
                let bytes = if meta.file_type().is_symlink() {
                    std::fs::read_link(&path)
                        .unwrap()
                        .as_os_str()
                        .as_encoded_bytes()
                        .to_vec()
                } else {
                    std::fs::read(&path).unwrap()
                };
                out.insert(path.strip_prefix(root).unwrap().to_owned(), bytes);
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    walk(root, root, &mut out);
    out
}

struct Fixture {
    _dir: tempfile::TempDir,
    main: PathBuf,
    task: PathBuf,
    id: String,
}

fn git(dir: &Path, args: &[&str], input: Option<&[u8]>) -> Output {
    let mut child = Command::new("git")
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.unwrap_or_default())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    out
}

fn stw(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .args(args)
        .env("STW_ACTOR", "test-diff")
        .env_remove("STW_ROOT")
        .env_remove("STW_TASK_WORKTREES")
        .output()
        .unwrap()
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("repo");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"], None);
        git(&main, &["config", "user.name", "Example"], None);
        git(
            &main,
            &["config", "user.email", "example@example.test"],
            None,
        );
        std::fs::write(main.join("note.txt"), "first\nsecond\n").unwrap();
        git(&main, &["add", "note.txt"], None);
        git(&main, &["commit", "-q", "-m", "initial"], None);
        assert!(stw(&main, &["init"]).status.success());
        let out = stw(
            &main,
            &["task", "create", "diff fixture", "--start", "--json"],
        );
        assert!(out.status.success(), "{out:?}");
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let task = PathBuf::from(doc["worktree"].as_str().unwrap());
        let id = doc["id"].as_str().unwrap().to_owned();
        Self {
            _dir: dir,
            main,
            task,
            id,
        }
    }
}

#[test]
fn current_record_to_worktree_patch_is_read_only_and_applies() {
    let f = Fixture::new();
    std::fs::write(f.task.join("note.txt"), "first\nchanged\n").unwrap();
    std::fs::write(f.task.join("new.txt"), "new file\n").unwrap();
    let before = git(&f.task, &["status", "--porcelain=v1", "-uall"], None).stdout;
    let head = git(&f.task, &["rev-parse", "HEAD"], None).stdout;
    let refs = git(&f.task, &["show-ref"], None).stdout;
    let index = String::from_utf8(git(&f.task, &["rev-parse", "--git-path", "index"], None).stdout)
        .unwrap();
    let index = f.task.join(index.trim());
    let before_index = std::fs::read(&index).unwrap();
    let before_tree = snapshot(f._dir.path());
    let patch = stw(&f.task, &["diff", "--patch"]);
    assert!(patch.status.success(), "{patch:?}");
    assert!(patch.stderr.is_empty(), "{patch:?}");
    assert!(patch.stdout.starts_with(b"diff --git "), "{patch:?}");
    assert_eq!(
        snapshot(f._dir.path()),
        before_tree,
        "diff changed files, refs, index or journal"
    );
    assert_eq!(before_index, std::fs::read(&index).unwrap());
    assert_eq!(
        before,
        git(&f.task, &["status", "--porcelain=v1", "-uall"], None).stdout
    );
    assert_eq!(head, git(&f.task, &["rev-parse", "HEAD"], None).stdout);
    assert_eq!(refs, git(&f.task, &["show-ref"], None).stdout);
    git(&f.main, &["apply", "--check", "-"], Some(&patch.stdout));
    git(&f.main, &["apply", "-"], Some(&patch.stdout));
    assert_eq!(
        std::fs::read(f.main.join("note.txt")).unwrap(),
        b"first\nchanged\n"
    );
    assert_eq!(
        std::fs::read(f.main.join("new.txt")).unwrap(),
        b"new file\n"
    );
}

#[test]
fn task_worktree_diff_identifies_mutable_content() {
    let f = Fixture::new();
    std::fs::write(f.task.join("note.txt"), "mutable\n").unwrap();
    let out = stw(&f.main, &["diff", "--task", &f.id, "--worktree"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("note.txt") && text.to_ascii_lowercase().contains("worktree"),
        "{text}"
    );
}

#[test]
fn worktree_diff_does_not_read_ignored_secrets_or_symlink_targets() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    std::fs::write(f.main.join(".git/info/exclude"), "ignored.txt\n").unwrap();
    std::fs::write(f.task.join("ignored.txt"), "IGNORED-VALUE\n").unwrap();
    std::fs::write(f.task.join(".env"), "PRIVATE-VALUE\n").unwrap();
    let outside = f._dir.path().join("outside.txt");
    std::fs::write(&outside, "OUTSIDE-VALUE\n").unwrap();
    symlink(&outside, f.task.join("external-link")).unwrap();
    for args in [vec!["diff"], vec!["diff", "--patch"]] {
        let out = stw(&f.task, &args);
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            !text.contains("IGNORED-VALUE") && !text.contains("ignored.txt"),
            "{out:?}"
        );
        assert!(
            !text.contains("PRIVATE-VALUE") && !text.contains("OUTSIDE-VALUE"),
            "{out:?}"
        );
        if args.len() == 1 {
            assert!(out.status.success() && text.contains(".env"), "{out:?}");
        }
    }
}

#[test]
fn record_pair_patch_applies_to_the_first_record() {
    let f = Fixture::new();
    std::fs::write(f.task.join("note.txt"), "first record\n").unwrap();
    git(&f.task, &["commit", "-q", "-am", "first record"], None);
    let first = String::from_utf8(git(&f.task, &["rev-parse", "HEAD"], None).stdout).unwrap();
    std::fs::write(f.task.join("note.txt"), "second record\n").unwrap();
    git(&f.task, &["commit", "-q", "-am", "second record"], None);
    let second = String::from_utf8(git(&f.task, &["rev-parse", "HEAD"], None).stdout).unwrap();
    let out = stw(
        &f.main,
        &["diff", "--records", first.trim(), second.trim(), "--patch"],
    );
    assert!(out.status.success(), "{out:?}");
    let target = f._dir.path().join("apply");
    git(
        &f.main,
        &[
            "clone",
            "--quiet",
            "--shared",
            ".",
            target.to_str().unwrap(),
        ],
        None,
    );
    git(
        &target,
        &["checkout", "--quiet", "--detach", first.trim()],
        None,
    );
    git(&target, &["apply", "-"], Some(&out.stdout));
    assert_eq!(
        std::fs::read(target.join("note.txt")).unwrap(),
        b"second record\n"
    );
}

#[test]
fn saved_revisions_compare_their_immutable_recorded_heads() {
    let f = Fixture::new();
    std::fs::write(f.task.join("note.txt"), "first revision\n").unwrap();
    git(&f.task, &["commit", "-q", "-am", "first revision"], None);
    let first = String::from_utf8(git(&f.task, &["rev-parse", "HEAD"], None).stdout).unwrap();
    let finish = stw(&f.task, &["task", "finish", "--save"]);
    assert!(finish.status.success(), "{finish:?}");
    let second = stw(&f.main, &["task", "create", "other", "--start", "--json"]);
    assert!(second.status.success(), "{second:?}");
    let second: serde_json::Value = serde_json::from_slice(&second.stdout).unwrap();
    let other = PathBuf::from(second["worktree"].as_str().unwrap());
    std::fs::write(other.join("note.txt"), "second revision\n").unwrap();
    git(&other, &["commit", "-q", "-am", "second revision"], None);
    let finish = stw(&other, &["task", "finish", "--save"]);
    assert!(finish.status.success(), "{finish:?}");
    let left = format!("{}/1", f.id);
    let right = format!("{}/1", second["id"].as_str().unwrap());
    let out = stw(&f.main, &["diff", "--revisions", &left, &right, "--patch"]);
    assert!(out.status.success(), "{out:?}");
    let target = f._dir.path().join("apply-revisions");
    git(
        &f.main,
        &[
            "clone",
            "--quiet",
            "--shared",
            ".",
            target.to_str().unwrap(),
        ],
        None,
    );
    git(
        &target,
        &["checkout", "--quiet", "--detach", first.trim()],
        None,
    );
    git(&target, &["apply", "-"], Some(&out.stdout));
    assert_eq!(
        std::fs::read(target.join("note.txt")).unwrap(),
        b"second revision\n"
    );
}

#[test]
fn binary_worktree_patch_round_trips_through_git_apply() {
    let f = Fixture::new();
    let bytes = b"binary\0with\xffbytes\n";
    std::fs::write(f.task.join("binary.dat"), bytes).unwrap();
    let out = stw(&f.task, &["diff", "--patch"]);
    assert!(out.status.success(), "{out:?}");
    git(&f.main, &["apply", "-"], Some(&out.stdout));
    assert_eq!(std::fs::read(f.main.join("binary.dat")).unwrap(), bytes);
}

#[test]
fn task_recorded_stand_excludes_later_worktree_edits() {
    let f = Fixture::new();
    std::fs::write(f.task.join("note.txt"), "recorded\n").unwrap();
    let commit = stw(&f.task, &["commit", "-m", "change note"]);
    assert!(commit.status.success(), "{commit:?}");
    std::fs::write(f.task.join("note.txt"), "unrecorded\n").unwrap();
    let out = stw(&f.main, &["diff", "--task", &f.id, "--patch"]);
    assert!(out.status.success(), "{out:?}");
    git(&f.main, &["apply", "-"], Some(&out.stdout));
    assert_eq!(
        std::fs::read(f.main.join("note.txt")).unwrap(),
        b"recorded\n"
    );
    assert_eq!(
        std::fs::read(f.task.join("note.txt")).unwrap(),
        b"unrecorded\n"
    );
}

#[test]
fn patch_preserves_mode_and_a_path_with_quotes_without_final_newline() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let path = "space and \"quote\".txt";
    std::fs::write(f.task.join(path), b"last line without newline").unwrap();
    std::fs::set_permissions(f.task.join(path), std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = stw(&f.task, &["diff", "--patch"]);
    assert!(out.status.success(), "{out:?}");
    git(&f.main, &["apply", "-"], Some(&out.stdout));
    assert_eq!(
        std::fs::read(f.main.join(path)).unwrap(),
        b"last line without newline"
    );
    assert_ne!(
        std::fs::metadata(f.main.join(path))
            .unwrap()
            .permissions()
            .mode()
            & 0o100,
        0
    );
}

#[test]
fn patch_includes_a_large_untracked_binary_without_writing_the_index() {
    let f = Fixture::new();
    let mut bytes = vec![b'x'; 1024 * 1024 + 17];
    bytes[0] = 0;
    std::fs::write(f.task.join("large.bin"), &bytes).unwrap();
    let out = stw(&f.task, &["diff", "--patch"]);
    assert!(out.status.success(), "{out:?}");
    git(&f.main, &["apply", "-"], Some(&out.stdout));
    assert_eq!(std::fs::read(f.main.join("large.bin")).unwrap(), bytes);
}

#[test]
fn unregistered_directory_cannot_borrow_a_worktree_git_file() {
    let f = Fixture::new();
    let fake = f._dir.path().join("unregistered");
    std::fs::create_dir(&fake).unwrap();
    std::fs::copy(f.task.join(".git"), fake.join(".git")).unwrap();
    std::fs::write(fake.join("outside.txt"), "not a registered checkout\n").unwrap();
    let out = stw(&fake, &["diff", "--patch"]);
    assert!(!out.status.success(), "{out:?}");
    assert!(!String::from_utf8_lossy(&out.stdout).contains("not a registered checkout"));
}

#[test]
fn a_registered_detached_worktree_can_be_read() {
    let f = Fixture::new();
    let detached = f._dir.path().join("detached");
    git(
        &f.main,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            detached.to_str().unwrap(),
        ],
        None,
    );
    std::fs::write(detached.join("note.txt"), "detached edit\n").unwrap();
    let out = stw(&detached, &["diff", "--patch"]);
    assert!(out.status.success(), "{out:?}");
    git(&f.main, &["apply", "-"], Some(&out.stdout));
    assert_eq!(
        std::fs::read(f.main.join("note.txt")).unwrap(),
        b"detached edit\n"
    );
}

#[test]
fn task_worktree_equal_to_base_emits_no_patch() {
    let f = Fixture::new();
    std::fs::write(f.task.join("note.txt"), "recorded\n").unwrap();
    let commit = stw(&f.task, &["commit", "-m", "change note"]);
    assert!(commit.status.success(), "{commit:?}");
    std::fs::write(f.task.join("note.txt"), "first\nsecond\n").unwrap();
    let out = stw(&f.main, &["diff", "--task", &f.id, "--worktree", "--patch"]);
    assert!(out.status.success(), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
}

#[test]
fn a_filter_refuses_the_whole_patch_without_running_a_program() {
    let f = Fixture::new();
    let marker = f._dir.path().join("filter-ran");
    let command = format!("touch {}", marker.display());
    git(&f.main, &["config", "filter.test.clean", &command], None);
    std::fs::write(f.task.join(".gitattributes"), "note.txt filter=test\n").unwrap();
    std::fs::write(f.task.join("note.txt"), "filtered\n").unwrap();
    std::fs::write(f.task.join("safe.txt"), "safe change\n").unwrap();
    let out = stw(&f.task, &["diff", "--patch"]);
    assert!(!out.status.success(), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(!marker.exists());
}

#[test]
fn an_unknown_revision_is_refused_without_a_partial_patch() {
    let f = Fixture::new();
    let missing = format!("{}/999", f.id);
    let out = stw(
        &f.main,
        &["diff", "--revisions", &missing, &missing, "--patch"],
    );
    assert!(!out.status.success(), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
}

#[test]
fn a_symlink_patch_records_the_link_without_reading_its_target() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let target = f._dir.path().join("outside-target");
    std::fs::write(&target, b"PRIVATE-TARGET-CONTENT\n").unwrap();
    symlink(&target, f.task.join("link")).unwrap();
    let out = stw(&f.task, &["diff", "--patch"]);
    assert!(out.status.success(), "{out:?}");
    assert!(!String::from_utf8_lossy(&out.stdout).contains("PRIVATE-TARGET-CONTENT"));
    git(&f.main, &["apply", "-"], Some(&out.stdout));
    assert_eq!(std::fs::read_link(f.main.join("link")).unwrap(), target);
}

#[test]
fn a_deleted_tracked_file_is_in_the_patch() {
    let f = Fixture::new();
    std::fs::remove_file(f.task.join("note.txt")).unwrap();
    let out = stw(&f.task, &["diff", "--patch"]);
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("deleted file mode"));
    git(&f.main, &["apply", "-"], Some(&out.stdout));
    assert!(!f.main.join("note.txt").exists());
}

#[test]
fn repeated_endpoint_pairs_are_refused_without_patch_output() {
    let f = Fixture::new();
    std::fs::write(f.task.join("note.txt"), "first revision\n").unwrap();
    git(&f.task, &["commit", "-q", "-am", "first revision"], None);
    let first = String::from_utf8(git(&f.task, &["rev-parse", "HEAD"], None).stdout).unwrap();
    let finish = stw(&f.task, &["task", "finish", "--save"]);
    assert!(finish.status.success(), "{finish:?}");
    let other = stw(&f.main, &["task", "create", "other", "--start", "--json"]);
    assert!(other.status.success(), "{other:?}");
    let other: serde_json::Value = serde_json::from_slice(&other.stdout).unwrap();
    let tree = PathBuf::from(other["worktree"].as_str().unwrap());
    std::fs::write(tree.join("note.txt"), "second revision\n").unwrap();
    git(&tree, &["commit", "-q", "-am", "second revision"], None);
    let second = String::from_utf8(git(&tree, &["rev-parse", "HEAD"], None).stdout).unwrap();
    let finish = stw(&tree, &["task", "finish", "--save"]);
    assert!(finish.status.success(), "{finish:?}");
    let left = format!("{}/1", f.id);
    let right = format!("{}/1", other["id"].as_str().unwrap());
    for args in [
        vec![
            "diff",
            "--records",
            first.trim(),
            second.trim(),
            "--records",
            second.trim(),
            first.trim(),
            "--patch",
        ],
        vec![
            "diff",
            "--revisions",
            &left,
            &right,
            "--revisions",
            &right,
            &left,
            "--patch",
        ],
    ] {
        let out = stw(&f.main, &args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
    }
}

#[test]
fn a_secret_after_a_normal_file_refuses_without_partial_stdout() {
    let f = Fixture::new();
    std::fs::write(f.task.join("a-safe.txt"), "visible\n").unwrap();
    std::fs::write(f.task.join("secrets.zzz"), "PRIVATE-VALUE\n").unwrap();
    let out = stw(&f.task, &["diff", "--patch"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(!String::from_utf8_lossy(&out.stderr).contains("PRIVATE-VALUE"));
}

#[test]
fn file_and_symlink_type_changes_apply_in_both_directions() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    for old_is_link in [false, true] {
        for same_bytes in [false, true] {
            for recorded in [false, true] {
                let f = Fixture::new();
                let note = f.task.join("note.txt");
                let old_value = if same_bytes { "target" } else { "before" };
                let new_value = if same_bytes { "target" } else { "after" };
                std::fs::remove_file(&note).unwrap();
                if old_is_link {
                    symlink(old_value, &note).unwrap();
                } else {
                    std::fs::write(&note, old_value).unwrap();
                }
                git(&f.task, &["add", "note.txt"], None);
                git(&f.task, &["commit", "-q", "-m", "old type"], None);
                let old =
                    String::from_utf8(git(&f.task, &["rev-parse", "HEAD"], None).stdout).unwrap();
                std::fs::remove_file(&note).unwrap();
                if old_is_link {
                    std::fs::write(&note, new_value).unwrap();
                } else {
                    symlink(new_value, &note).unwrap();
                }
                let out = if recorded {
                    git(&f.task, &["add", "note.txt"], None);
                    git(&f.task, &["commit", "-q", "-m", "new type"], None);
                    let new = String::from_utf8(git(&f.task, &["rev-parse", "HEAD"], None).stdout)
                        .unwrap();
                    stw(
                        &f.main,
                        &["diff", "--records", old.trim(), new.trim(), "--patch"],
                    )
                } else {
                    stw(&f.task, &["diff", "--patch"])
                };
                assert!(
                    out.status.success(),
                    "{old_is_link} {same_bytes} {recorded}: {out:?}"
                );
                for index in [false, true] {
                    let target = f._dir.path().join(if index {
                        "apply-index"
                    } else {
                        "apply-worktree"
                    });
                    git(
                        &f.main,
                        &[
                            "clone",
                            "--quiet",
                            "--shared",
                            ".",
                            target.to_str().unwrap(),
                        ],
                        None,
                    );
                    git(
                        &target,
                        &["checkout", "--quiet", "--detach", old.trim()],
                        None,
                    );
                    if index {
                        git(&target, &["apply", "--index", "-"], Some(&out.stdout));
                    } else {
                        git(&target, &["apply", "-"], Some(&out.stdout));
                    }
                    let actual = target.join("note.txt");
                    let metadata = std::fs::symlink_metadata(&actual).unwrap();
                    assert_eq!(metadata.file_type().is_symlink(), !old_is_link);
                    if old_is_link {
                        assert_eq!(metadata.permissions().mode() & 0o111, 0);
                    }
                    let bytes = if old_is_link {
                        std::fs::read(&actual).unwrap()
                    } else {
                        std::fs::read_link(&actual)
                            .unwrap()
                            .as_os_str()
                            .as_encoded_bytes()
                            .to_vec()
                    };
                    assert_eq!(bytes, new_value.as_bytes());
                    if index {
                        let stage = String::from_utf8(
                            git(&target, &["ls-files", "--stage", "--", "note.txt"], None).stdout,
                        )
                        .unwrap();
                        assert!(
                            stage.starts_with(if old_is_link { "100644 " } else { "120000 " }),
                            "{stage}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn recorded_rename_followed_by_worktree_edits_produces_the_final_tree() {
    for case in ["restore-source", "delete-destination", "move-back"] {
        let f = Fixture::new();
        let old = String::from_utf8(git(&f.main, &["rev-parse", "HEAD"], None).stdout).unwrap();
        git(&f.task, &["mv", "note.txt", "renamed.txt"], None);
        git(&f.task, &["commit", "-q", "-m", "rename"], None);
        match case {
            "restore-source" => {
                std::fs::write(f.task.join("note.txt"), b"first\nsecond\n").unwrap()
            }
            "delete-destination" => std::fs::remove_file(f.task.join("renamed.txt")).unwrap(),
            "move-back" => {
                std::fs::rename(f.task.join("renamed.txt"), f.task.join("note.txt")).unwrap()
            }
            _ => unreachable!(),
        }
        let out = stw(&f.main, &["diff", "--task", &f.id, "--worktree", "--patch"]);
        assert!(out.status.success(), "{case}: {out:?}");
        for index in [false, true] {
            let target = f._dir.path().join(if index {
                "rename-index"
            } else {
                "rename-worktree"
            });
            git(
                &f.main,
                &[
                    "clone",
                    "--quiet",
                    "--shared",
                    ".",
                    target.to_str().unwrap(),
                ],
                None,
            );
            git(
                &target,
                &["checkout", "--quiet", "--detach", old.trim()],
                None,
            );
            if index {
                git(
                    &target,
                    &["apply", "--index", "--allow-empty", "-"],
                    Some(&out.stdout),
                );
            } else {
                git(&target, &["apply", "--allow-empty", "-"], Some(&out.stdout));
            }
            let original = target.join("note.txt");
            let renamed = target.join("renamed.txt");
            assert_eq!(
                original.exists(),
                case != "delete-destination",
                "{case}, index={index}"
            );
            assert_eq!(
                renamed.exists(),
                case == "restore-source",
                "{case}, index={index}"
            );
            for path in [original, renamed] {
                if path.exists() {
                    assert_eq!(std::fs::read(path).unwrap(), b"first\nsecond\n");
                }
            }
        }
    }
}

/// A fixture whose Task starts after `files` are on the Stream.
fn based_on(files: &[&str]) -> Fixture {
    let mut f = Fixture::new();
    for name in files {
        let path = f.main.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let lines: String = (0..40).map(|n| format!("{name} line {n}\n")).collect();
        std::fs::write(path, lines).unwrap();
    }
    git(&f.main, &["add", "-A", "--", "."], None);
    git(&f.main, &["commit", "-q", "-m", "files"], None);
    let out = stw(&f.main, &["task", "create", "based", "--start", "--json"]);
    assert!(out.status.success(), "{out:?}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    f.task = doc["worktree"].as_str().unwrap().into();
    f.id = doc["id"].as_str().unwrap().to_owned();
    f
}

/// Apply `patch` to the untouched base in the main checkout and compare the two trees, modes included.
fn applies_to_the_checkout(f: &Fixture, patch: &[u8]) {
    git(&f.main, &["apply", "--index", "-"], Some(patch));
    git(&f.task, &["add", "-A"], None);
    assert_eq!(
        String::from_utf8(git(&f.main, &["write-tree"], None).stdout).unwrap(),
        String::from_utf8(git(&f.task, &["write-tree"], None).stdout).unwrap(),
        "{}",
        String::from_utf8_lossy(patch)
    );
    git(&f.main, &["reset", "-q", "--hard"], None);
    git(&f.main, &["clean", "-qfd", "-e", ".worktrees"], None);
}

#[test]
fn an_edit_to_one_renamed_file_keeps_the_other_renames() {
    let f = based_on(&["old/f1", "old/f2", "old/f3"]);
    std::fs::create_dir(f.task.join("new")).unwrap();
    for n in ["f1", "f2", "f3"] {
        git(
            &f.task,
            &["mv", &format!("old/{n}"), &format!("new/{n}")],
            None,
        );
    }
    git(&f.task, &["commit", "-q", "-m", "move"], None);
    let diff = |renames: &[&str]| {
        let args = ["diff", "--task", &f.id, "--worktree", "--patch"];
        let out = stw(&f.task, &args);
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let found: Vec<_> = (text.lines())
            .filter_map(|line| line.strip_prefix("rename from old/"))
            .collect();
        assert_eq!(found, renames, "{text}");
        out.stdout
    };
    let append = |path: &str| {
        let mut text = std::fs::read(f.task.join(path)).unwrap();
        text.extend_from_slice(b"one more\n");
        std::fs::write(f.task.join(path), text).unwrap();
    };
    append("new/f1");
    let patch = diff(&["f1", "f2", "f3"]);
    applies_to_the_checkout(&f, &patch);
    git(&f.task, &["reset", "-q"], None);

    // The source of f2 exists again and the destination of f3 is gone: only those two are no renames.
    std::fs::create_dir_all(f.task.join("old")).unwrap();
    std::fs::write(f.task.join("old/f2"), "back\n").unwrap();
    std::fs::remove_file(f.task.join("new/f3")).unwrap();
    let patch = diff(&["f1"]);
    applies_to_the_checkout(&f, &patch);
}

#[test]
fn a_nested_repository_is_named_and_refuses_a_patch() {
    for commit in [false, true] {
        let f = Fixture::new();
        std::fs::write(f.task.join("plain"), "plain\n").unwrap();
        let nest = f.task.join("ne\nst");
        std::fs::create_dir(&nest).unwrap();
        git(&nest, &["init", "-q"], None);
        std::fs::write(nest.join("inner"), "inner\n").unwrap();
        if commit {
            git(&nest, &["add", "inner"], None);
            let identity = ["-c", "user.name=E", "-c", "user.email=e@example.test"];
            git(
                &nest,
                &[&identity[..], &["commit", "-q", "-m", "inner"]].concat(),
                None,
            );
        }
        let out = stw(&f.task, &["diff"]);
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.contains("\"ne\\nst\": nested repository"), "{text}");
        let out = stw(&f.task, &["diff", "--patch"]);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        let said = String::from_utf8(out.stderr).unwrap();
        assert!(said.contains("\"ne\\nst\": a nested repository"), "{said}");
    }
}

#[test]
fn file_names_in_messages_are_quoted() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    std::fs::write(f.task.join(".env\x1b[31m"), "value\n").unwrap();
    for (args, code) in [(&["diff"][..], 0), (&["diff", "--patch"][..], 2)] {
        let out = stw(&f.task, args);
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        let said = [out.stdout, out.stderr].concat();
        assert!(!said.contains(&0x1b), "{}", String::from_utf8_lossy(&said));
        assert!(String::from_utf8_lossy(&said).contains("\".env\\033[31m\""));
    }
    std::fs::remove_file(f.task.join(".env\x1b[31m")).unwrap();
    let closed = f.task.join("closed\x1b");
    std::fs::write(&closed, "closed\n").unwrap();
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0)).unwrap();
    if std::fs::read(&closed).is_err() {
        let out = stw(&f.task, &["diff", "--patch"]);
        assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(!out.stderr.contains(&0x1b), "{said}");
        assert!(
            said.contains("\"closed\\033\": Permission denied"),
            "{said}"
        );
    }
}

#[test]
fn a_missing_revision_and_a_tree_are_named_as_such() {
    let f = Fixture::new();
    let none = format!("{}/7", f.id);
    let out = stw(&f.main, &["diff", "--revisions", &none, &none]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains(&format!("no Revision {none}")), "{said}");
    let tree = String::from_utf8(git(&f.main, &["rev-parse", "HEAD^{tree}"], None).stdout).unwrap();
    let head = String::from_utf8(git(&f.main, &["rev-parse", "HEAD"], None).stdout).unwrap();
    let out = stw(&f.main, &["diff", "--records", tree.trim(), head.trim()]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("is no Record"), "{said}");
}

#[test]
fn a_reader_that_stops_early_ends_the_patch_quietly() {
    let f = Fixture::new();
    std::fs::write(f.task.join("long"), "line\n".repeat(200_000)).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&f.task)
        .env("STW_ACTOR", "test-diff")
        .args(["diff", "--patch"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
}

#[test]
fn a_changed_mode_and_a_renamed_name_with_a_line_break_apply() {
    use std::os::unix::fs::PermissionsExt;
    let f = based_on(&["tool", "plain"]);
    let tool = f.task.join("tool");
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&f.task, &["mv", "plain", "a \"quoted\"\nname"], None);
    git(&f.task, &["commit", "-q", "-am", "mode and name"], None);
    let revs =
        String::from_utf8(git(&f.task, &["rev-parse", "HEAD~1", "HEAD"], None).stdout).unwrap();
    let mut revs = revs.lines();
    let args = [
        "diff",
        "--records",
        revs.next().unwrap(),
        revs.next().unwrap(),
        "--patch",
    ];
    let out = stw(&f.task, &args);
    assert!(out.status.success(), "{out:?}");
    applies_to_the_checkout(&f, &out.stdout);
}
