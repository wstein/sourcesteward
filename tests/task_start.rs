#[path = "common/isolate.rs"]
mod isolate;
use std::process::{Command, Output};

struct Repo(std::path::PathBuf, #[allow(dead_code)] tempfile::TempDir);
impl Repo {
    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(self.0.as_path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out);
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_stw"));
        // A place beside the repository must stay outside any checkout
        // that happens to hold the temporary folder.
        let above = std::fs::canonicalize(self.1.path().parent().unwrap()).unwrap();
        cmd.current_dir(self.0.as_path())
            .env("STW_ACTOR", "starter")
            .env("GIT_CEILING_DIRECTORIES", above)
            .args(args);
        cmd
    }
    fn run(&self, args: &[&str]) -> String {
        let out = self.cmd(args).output().unwrap();
        assert!(out.status.success(), "{:?}", out);
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let mut r = Self(temp.path().join("repo"), temp);
        std::fs::create_dir(&r.0).unwrap();
        // The program names checkouts by their real path, and the temporary folder may be behind a link.
        r.0 = r.0.canonicalize().unwrap();
        r.git(&["init", "-b", "main"]);
        r.git(&["config", "user.name", "Example"]);
        r.git(&["config", "user.email", "example@example.test"]);
        r.git(&["commit", "--allow-empty", "-m", "first"]);
        r.run(&["init"]);
        r
    }
}
fn check(out: Output, repo: &Repo, id: &str) {
    assert!(out.status.success(), "{out:?}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["id"], id);
    let path = doc["worktree"].as_str().unwrap();
    assert_eq!(
        repo.git(&["-C", path, "rev-parse", "HEAD"]),
        repo.git(&["rev-parse", "main"])
    );
    assert_eq!(
        repo.git(&["-C", path, "rev-parse", "--abbrev-ref", "HEAD"]),
        "HEAD"
    );
    assert!(repo
        .git(&["-C", path, "status", "--porcelain", "--ignored"])
        .is_empty());
}
#[test]
fn one_starter_gets_a_fresh_detached_checkout_at_start_time() {
    let r = Repo::new();
    let id = r.run(&["task", "create", "planned"]);
    r.git(&["commit", "--allow-empty", "-m", "second"]);
    std::fs::write(r.0.as_path().join("artifact"), "old").unwrap();
    let args = ["task", "start", &id, "--json"];
    let a = r
        .cmd(&args)
        .env("STW_ACTOR", "other")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let b = r.cmd(&args).output().unwrap();
    let a = a.wait_with_output().unwrap();
    let (winner, loser) = if a.status.success() { (a, b) } else { (b, a) };
    check(winner, &r, &id);
    assert_eq!(loser.status.code(), Some(2));
    assert_eq!(
        r.git(&["worktree", "list", "--porcelain"])
            .matches("worktree ")
            .count(),
        2
    );
}
#[test]
fn combined_start() {
    let r = Repo::new();
    let out = r
        .cmd(&["task", "create", "combined", "--start", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    check(out, &r, doc["id"].as_str().unwrap());
}
#[test]
fn legacy_guard() {
    let r = Repo::new();
    let refused = r
        .cmd(&["change", "start", "--name", "legacy"])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("task create"));
}

#[test]
fn parallel_starts_keep_all_eight_claims() {
    let r = Repo::new();
    let ids: Vec<_> = (0..8)
        .map(|i| r.run(&["task", "create", &format!("job {i}")]))
        .collect();
    let children: Vec<_> = ids
        .iter()
        .map(|id| {
            r.cmd(&["task", "start", id, "--json"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let results: Vec<_> = children
        .into_iter()
        .map(|child| child.wait_with_output().unwrap())
        .collect();
    assert_eq!(
        results.iter().filter(|o| o.status.success()).count(),
        8,
        "{results:?}"
    );
    for (out, id) in results.into_iter().zip(&ids) {
        check(out, &r, id);
        assert!(r
            .git(&["show", &format!("refs/stw/v2/state:claims/{id}.json")])
            .contains("starter"));
    }
}

#[test]
fn parallel_starts_do_not_overlap_git_worktree_add() {
    use std::os::unix::fs::PermissionsExt;

    let r = Repo::new();
    let ids: Vec<_> = (0..8)
        .map(|i| r.run(&["task", "create", &format!("job {i}")]))
        .collect();
    let root = r.0.parent().unwrap();
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .unwrap()
        .canonicalize()
        .unwrap();
    let quote =
        |path: &std::path::Path| format!("'{}'", path.display().to_string().replace('\'', "'\\''"));
    let wrapper = format!(
        "#!/bin/sh\ngate={gate}\ncase \" $* \" in *\" worktree add \"*)\n  if ! mkdir \"$gate\"; then echo 'overlapping worktree add' >&2; exit 1; fi\n  trap 'rmdir \"$gate\"' EXIT\n  sleep 0.3\n  {git} \"$@\"\n  exit $?\n  ;;\nesac\nexec {git} \"$@\"\n",
        gate = quote(&root.join("git-add-active")),
        git = quote(&git),
    );
    let wrapper_path = bin.join("git");
    std::fs::write(&wrapper_path, wrapper).unwrap();
    std::fs::set_permissions(&wrapper_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut paths = vec![bin];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(paths).unwrap();
    let children: Vec<_> = ids
        .iter()
        .map(|id| {
            r.cmd(&["task", "start", id, "--json"])
                .env("PATH", &path)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let results: Vec<_> = children
        .into_iter()
        .map(|child| child.wait_with_output().unwrap())
        .collect();
    for (out, id) in results.into_iter().zip(&ids) {
        check(out, &r, id);
    }
}

#[test]
fn a_busy_worktree_lock_reports_waiting_and_leaves_no_directory_on_interrupt() {
    use std::io::BufRead;
    let r = Repo::new();
    let id = r.run(&["task", "create", "busy"]);
    let path = r.0.join(".git/stw-task-worktree.flock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .unwrap();
    lock.lock().unwrap();
    let mut child = r
        .cmd(&["task", "start", &id, "--json"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut line = String::new();
        std::io::BufReader::new(stderr)
            .read_line(&mut line)
            .unwrap();
        let _ = send.send(line);
    });
    let line = receive.recv_timeout(std::time::Duration::from_secs(8));
    let running = child.try_wait().unwrap().is_none();
    if running {
        child.kill().unwrap();
    }
    child.wait().unwrap();
    reader.join().unwrap();
    let text = line.expect("no progress message while waiting for the worktree lock");
    assert!(running, "start stopped instead of waiting: {text}");
    assert!(
        text.contains("another start") && text.contains(path.to_str().unwrap()),
        "{text}"
    );
    assert!(!std::fs::read_dir(r.0.parent().unwrap())
        .unwrap()
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().starts_with(&id)));
}

#[test]
fn a_failed_start_removes_its_worktree_before_another_add() {
    use std::os::unix::fs::PermissionsExt;

    let r = Repo::new();
    let first = r.run(&["task", "create", "first"]);
    let second = r.run(&["task", "create", "second"]);
    let root = r.0.parent().unwrap();
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .unwrap()
        .canonicalize()
        .unwrap();
    let quote =
        |path: &std::path::Path| format!("'{}'", path.display().to_string().replace('\'', "'\\''"));
    let started = root.join("removing");
    let wrapper = format!(
        "#!/bin/sh\ngate={gate}\ncase \" $* \" in *\" worktree add \"*|*\" worktree remove \"*)\n  if ! mkdir \"$gate\"; then echo 'overlapping worktree operations' >&2; exit 1; fi\n  trap 'rmdir \"$gate\"' EXIT\n  case \" $* \" in *\" worktree remove \"*) touch {started};; esac\n  sleep 1\n  {git} \"$@\"\n  exit $?;;\nesac\nexec {git} \"$@\"\n",
        gate = quote(&root.join("git-active")),
        started = quote(&started),
        git = quote(&git),
    );
    let executable = bin.join("git");
    std::fs::write(&executable, wrapper).unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut paths = vec![bin];
    paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(paths).unwrap();
    std::fs::write(r.0.join(".git/refs/stw/v2/state.lock"), "held").unwrap();
    let spawn = |id: &str| {
        r.cmd(&["task", "start", id])
            .env("PATH", &path)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let mut a = spawn(&first);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !started.exists() {
        if std::time::Instant::now() >= deadline || a.try_wait().unwrap().is_some() {
            let _ = a.kill();
            let out = a.wait_with_output().unwrap();
            panic!("the first start did not reach worktree removal: {out:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let b = spawn(&second);
    for out in [a.wait_with_output().unwrap(), b.wait_with_output().unwrap()] {
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(text.contains("metadata lock"), "{out:?}");
        assert!(!text.contains("overlapping worktree operations"), "{out:?}");
    }
}

fn rejected(mut cmd: Command) -> String {
    let out = cmd.output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    String::from_utf8(out.stderr).unwrap()
}

#[test]
fn shared_claim_has_no_local_path_and_another_clone_can_explain_it() {
    let r = Repo::new();
    let id = r.run(&["task", "create", "local"]);
    let doc: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
    let path = doc["worktree"].as_str().unwrap();
    let raw = r.git(&["show", &format!("refs/stw/v2/state:claims/{id}.json")]);
    assert!(!raw.contains(path), "{raw}");
    let claim: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert!(claim["started_at"].as_u64().unwrap() > 0);
    let args = ["task", "start", &id];
    let own = rejected(r.cmd(&args));
    assert!(own.contains(path) && own.contains("starter"), "{own}");
    let other = Repo::new();
    other.git(&[
        "fetch",
        r.0.as_path().to_str().unwrap(),
        "+refs/stw/v2/state:refs/stw/v2/state",
    ]);
    let mut foreign = other.cmd(&args);
    foreign.env("STW_ACTOR", "visitor");
    let reason = rejected(foreign);
    assert!(
        reason.contains("starter")
            && reason.contains("started elsewhere or interrupted")
            && !reason.contains(path),
        "{reason}"
    );
}

#[test]
fn absent_task_and_unborn_stream_explain_the_blocker() {
    let r = Repo::new();
    assert!(rejected(r.cmd(&["task", "start", "G00000000000000000000"])).contains("no Task"));
    let id = r.run(&["task", "create", "planned"]);
    r.git(&["update-ref", "-d", "refs/heads/main"]);
    assert!(rejected(r.cmd(&["task", "start", &id])).contains("Stream main has no commit here"));
}

#[test]
fn local_worktree_root_by_default_and_an_explicit_parent() {
    let r = Repo::new();
    let path = checkout_in(&r, ".");
    let group = r.0.canonicalize().unwrap().join(".worktrees/repo");
    assert_eq!(path.parent(), Some(group.as_path()));
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    let custom = r.0.parent().unwrap().join("custom worktrees");
    let out = r
        .cmd(&["task", "create", "two", "--start", "--json"])
        .env("STW_TASK_WORKTREES", &custom)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        std::path::Path::new(doc["worktree"].as_str().unwrap()).parent(),
        Some(custom.canonicalize().unwrap().as_path())
    );
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

#[test]
fn starts_in_a_bare_repo_and_an_absorbed_submodule() {
    let r = Repo::new();
    for (kind, name) in [("bare", "bare.git"), ("module", "module")] {
        if kind == "bare" {
            r.git(&["clone", "--bare", ".", name]);
        } else {
            r.git(&[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "./",
                name,
            ]);
        }
        let dir = r.0.as_path().join(name);
        r.git(&["-C", name, "config", "user.name", "Example"]);
        r.git(&["-C", name, "config", "user.email", "example@example.test"]);
        let invoke = |args: &[&str]| {
            let out = r.cmd(args).current_dir(&dir).output().unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        r.git(&[
            "-C",
            name,
            "fetch",
            "origin",
            "refs/stw/v2/state:refs/stw/v2/state",
        ]);
        let doc: serde_json::Value =
            serde_json::from_str(&invoke(&["task", "create", kind, "--start", "--json"])).unwrap();
        assert_eq!(
            r.git(&["-C", doc["worktree"].as_str().unwrap(), "rev-parse", "HEAD"]),
            r.git(&["rev-parse", "main"])
        );
        assert!(!r.0.as_path().join(".git/modules/.worktrees").exists());
    }
}

#[test]
fn metadata_lock_leaves_no_temporary_checkout_or_admin_entry() {
    let r = Repo::new();
    let id = r.run(&["task", "create", "locked"]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let list = r.git(&["worktree", "list", "--porcelain"]);
    let lock = r.0.join(".git/refs/stw/v2/state.lock");
    std::fs::write(&lock, "held").unwrap();
    let out = r.cmd(&["task", "start", &id]).output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("metadata lock"));
    assert_eq!(r.git(&["worktree", "list", "--porcelain"]), list);
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(std::fs::read_to_string(lock).unwrap(), "held");
    assert_eq!(std::fs::read_dir(r.0.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn start_and_twelve_planners_share_one_history() {
    let r = Repo::new();
    let id = r.run(&["task", "create", "starter"]);
    let children: Vec<_> = (0..12)
        .map(|i| {
            r.cmd(&["task", "create", &format!("new {i}")])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let out = r.cmd(&["task", "start", &id, "--json"]).output().unwrap();
    let planned: Vec<_> = children
        .into_iter()
        .map(|child| child.wait_with_output().unwrap())
        .collect();
    check(out, &r, &id);
    for o in planned {
        assert!(o.status.success(), "{o:?}");
        let other = std::str::from_utf8(&o.stdout).unwrap().trim();
        assert_eq!(
            r.git(&[
                "cat-file",
                "-t",
                &format!("refs/stw/v2/state:tasks/{}/{other}.cbor", &other[..2])
            ]),
            "blob"
        );
    }
}

#[test]
fn parent_creation_errors_name_the_requested_directory_and_leave_the_task_open() {
    let r = Repo::new();
    let task = r.run(&["task", "create", "retry"]);
    let blocked = r.0.parent().unwrap().join("not a folder");
    std::fs::write(&blocked, "private").unwrap();
    let requested = blocked.join("work");
    let claims = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let list = r.git(&["worktree", "list", "--porcelain"]);
    let out = r
        .cmd(&["task", "start", &task])
        .env("STW_TASK_WORKTREES", &requested)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(requested.to_str().unwrap()),
        "{out:?}"
    );
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), claims);
    assert_eq!(r.git(&["worktree", "list", "--porcelain"]), list);
    assert_eq!(std::fs::read(blocked).unwrap(), b"private");
    let other = r.0.parent().unwrap().join("available");
    let out = r
        .cmd(&["task", "start", &task, "--json"])
        .env("STW_TASK_WORKTREES", &other)
        .output()
        .unwrap();
    check(out, &r, &task);
}

fn checkout_in(r: &Repo, relative: &str) -> std::path::PathBuf {
    let out = r
        .cmd(&["task", "create", "local", "--start", "--json"])
        .current_dir(r.0.join(relative))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    doc["worktree"].as_str().unwrap().into()
}

fn add_module(r: &Repo, name: &str) {
    r.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "./",
        name,
    ]);
    r.git(&["-C", name, "config", "user.name", "Example"]);
    r.git(&["-C", name, "config", "user.email", "example@example.test"]);
    r.git(&[
        "-C",
        name,
        "fetch",
        "origin",
        "refs/stw/v2/state:refs/stw/v2/state",
    ]);
}

#[test]
fn same_named_modules_share_one_excluded_root_without_sharing_a_folder() {
    let r = Repo::new();
    for path in ["one/lib", "two/lib"] {
        add_module(&r, path);
    }
    r.git(&["commit", "-m", "modules"]);
    let config = r.git(&["config", "--local", "--list"]);
    let exclude = r.0.join(".git/info/exclude");
    std::fs::write(&exclude, "notes.out").unwrap();
    let one = checkout_in(&r, "one/lib");
    let two = checkout_in(&r, "two/lib");
    let expected = r.0.canonicalize().unwrap().join(".worktrees");
    for path in [&one, &two] {
        assert_eq!(
            path.parent().unwrap().parent(),
            Some(expected.as_path()),
            "{path:?}"
        );
        assert!(path
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("lib"));
    }
    assert_ne!(one.parent(), two.parent());
    assert_eq!(r.git(&["status", "--porcelain"]), "");
    assert_eq!(r.git(&["-C", "one/lib", "status", "--porcelain"]), "");
    r.git(&["add", "-A"]);
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "");
    assert_eq!(r.git(&["config", "--local", "--list"]), config);
    assert_eq!(
        std::fs::read_to_string(exclude).unwrap(),
        "notes.out\n.worktrees/\n"
    );
    assert!(!r.0.join(".gitignore").exists());
    assert!(!r.0.join("one/.worktrees").exists());
}

#[test]
fn a_new_default_preserves_an_old_sibling_checkout_by_binding() {
    let r = Repo::new();
    let former = r.0.parent().unwrap().canonicalize().unwrap();
    let id = r.run(&["task", "create", "old"]);
    let out = r
        .cmd(&["task", "start", &id, "--json"])
        .env("STW_TASK_WORKTREES", &former)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let old = std::path::Path::new(doc["worktree"].as_str().unwrap());
    assert_eq!(old.parent(), Some(former.as_path()));
    let new = checkout_in(&r, ".");
    assert_eq!(
        new.parent().unwrap(),
        r.0.canonicalize().unwrap().join(".worktrees/repo")
    );
    let reason = rejected(r.cmd(&["task", "start", &id]));
    assert!(reason.contains(old.to_str().unwrap()), "{reason}");
    assert!(r
        .git(&["worktree", "list", "--porcelain"])
        .contains(old.to_str().unwrap()));
    std::fs::write(old.join("legacy"), "still here").unwrap();
    for args in [vec!["add", "legacy"], vec!["commit", "-m", "old path"]] {
        let out = r.cmd(&args).current_dir(old).output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    assert_eq!(
        r.git(&["-C", old.to_str().unwrap(), "show", "HEAD:legacy"]),
        "still here"
    );
}

#[cfg(unix)]
#[test]
fn symlinked_task_directories_never_redirect_the_checkout_or_exclude() {
    for name in [".worktrees", ".worktrees/repo", ".git/info/exclude"] {
        let r = Repo::new();
        let outside = r.0.parent().unwrap().join("private");
        let link = r.0.join(name);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        if name.ends_with("exclude") {
            std::fs::write(&outside, "protected").unwrap();
            std::fs::remove_file(&link).unwrap();
        } else {
            std::fs::create_dir(&outside).unwrap();
        }
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let id = r.run(&["task", "create", "safety"]);
        let previous = r.git(&["worktree", "list", "--porcelain"]);
        let out = r.cmd(&["task", "start", &id]).output().unwrap();
        assert!(!out.status.success(), "{name}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(link.to_str().unwrap()),
            "{out:?}"
        );
        assert_eq!(r.git(&["worktree", "list", "--porcelain"]), previous);
        if name.ends_with("exclude") {
            assert_eq!(std::fs::read(&outside).unwrap(), b"protected");
        } else {
            assert!(std::fs::read_dir(outside).unwrap().next().is_none());
        }
    }
}

#[test]
fn a_tracked_ignore_override_cannot_expose_task_checkouts_to_git_add() {
    let r = Repo::new();
    std::fs::write(r.0.join(".gitignore"), "!.worktrees/\n").unwrap();
    r.git(&["add", ".gitignore"]);
    r.git(&["commit", "-m", "show worktree folders"]);
    let id = r.run(&["task", "create", "protected"]);
    let worktrees = r.git(&["worktree", "list", "--porcelain"]);
    let out = r.cmd(&["task", "start", &id]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(".worktrees"),
        "{out:?}"
    );
    assert_eq!(r.git(&["worktree", "list", "--porcelain"]), worktrees);
    assert_eq!(
        std::fs::read(r.0.join(".gitignore")).unwrap(),
        b"!.worktrees/\n"
    );
    r.git(&["add", "-A"]);
    assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "");
}

#[test]
#[cfg(unix)]
fn a_read_only_parent_names_the_target_and_keeps_the_claim_free() {
    use std::os::unix::fs::PermissionsExt;
    let r = Repo::new();
    let task = r.run(&["task", "create", "blocked"]);
    let parent = r.0.parent().unwrap().join("read only");
    std::fs::create_dir(&parent).unwrap();
    let permissions = std::fs::metadata(&parent).unwrap().permissions();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o555)).unwrap();
    // Privileged test users can write through mode 0555.
    let can_write = std::fs::create_dir(parent.join("probe")).is_ok();
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let result = r
        .cmd(&["task", "start", &task])
        .env("STW_TASK_WORKTREES", &parent)
        .output();
    std::fs::set_permissions(&parent, permissions).unwrap();
    let out = result.unwrap();
    if can_write {
        assert!(out.status.success(), "{out:?}");
        return;
    }
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(&format!(
            "{}/{task}-",
            parent.canonicalize().unwrap().display()
        )),
        "{out:?}"
    );
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert!(std::fs::read_dir(parent).unwrap().next().is_none());
}

#[test]
fn configured_parents_in_the_checkout_hide_only_the_repository_folder() {
    for (checkout, parent, owner, folder) in [
        (".", "user work", ".", "repo"),
        ("p/lib", "user work", ".", "lib"),
        ("p/lib", "p/lib/user work", "p/lib", "lib"),
        ("p/lib", "p/lib/.worktrees", "p/lib", "lib"),
    ] {
        let r = Repo::new();
        if checkout != "." {
            add_module(&r, checkout);
            r.git(&["commit", "-m", "module"]);
        }
        let cwd = r.0.join(checkout);
        let custom = r.0.canonicalize().unwrap().join(parent);
        let info = r.git(&["-C", owner, "rev-parse", "--absolute-git-dir"]);
        let exclude = std::path::Path::new(&info).join("info/exclude");
        std::fs::write(&exclude, "notes.out").unwrap();
        let out = r
            .cmd(&["task", "create", "configured", "--start", "--json"])
            .current_dir(&cwd)
            .env("STW_TASK_WORKTREES", &custom)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let path = std::path::Path::new(doc["worktree"].as_str().unwrap());
        assert_eq!(path.parent(), Some(custom.join(folder).as_path()));
        let rule = if parent.ends_with(".worktrees") {
            ".worktrees/".to_owned()
        } else {
            format!("/user work/{folder}/")
        };
        assert_eq!(
            std::fs::read_to_string(exclude).unwrap(),
            format!("notes.out\n{rule}\n")
        );
        assert_eq!(r.git(&["-C", checkout, "status", "--porcelain"]), "");
        assert_eq!(r.git(&["status", "--porcelain"]), "");
        r.git(&["add", "-A"]);
        assert_eq!(r.git(&["diff", "--cached", "--name-only"]), "");
        if !parent.ends_with(".worktrees") {
            std::fs::write(custom.join("my notes"), "keep visible").unwrap();
            assert!(r
                .git(&[
                    "-C",
                    owner,
                    "status",
                    "--porcelain",
                    "--untracked-files=all"
                ])
                .contains("my notes"));
        }
    }
}

#[test]
fn a_unique_nested_checkout_uses_its_plain_name() {
    let r = Repo::new();
    add_module(&r, "products/widget");
    r.git(&["commit", "-m", "unique"]);
    let path = checkout_in(&r, "products/widget");
    assert_eq!(
        path.parent(),
        Some(
            r.0.canonicalize()
                .unwrap()
                .join(".worktrees/widget")
                .as_path()
        )
    );
}

#[test]
fn a_direct_module_named_like_the_root_uses_a_stable_disambiguator() {
    let r = Repo::new();
    add_module(&r, "repo");
    r.git(&["commit", "-m", "matching names"]);
    let main = checkout_in(&r, ".");
    let linked = checkout_in(&r, "repo");
    let again = checkout_in(&r, "repo");
    assert_ne!(main.parent(), linked.parent());
    assert_eq!(linked.parent(), again.parent());
    assert_eq!(r.git(&["status", "--porcelain"]), "");
}

#[test]
fn configured_parent_preserves_visible_user_files() {
    let r = Repo::new();
    let dir = r.0.canonicalize().unwrap().join("custom");
    std::fs::create_dir_all(dir.join("repo")).unwrap();
    std::fs::write(dir.join("repo/notes"), "visible").unwrap();
    let out = r
        .cmd(&["task", "create", "existing", "--start"])
        .env("STW_TASK_WORKTREES", dir)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(r
        .git(&["status", "--porcelain", "--untracked-files=all"])
        .contains("custom/repo/notes"));
}

#[test]
fn configured_parent_quotes_wildcards_in_the_local_rule() {
    let r = Repo::new();
    let root = r.0.canonicalize().unwrap();
    let out = r
        .cmd(&["task", "create", "literal", "--start"])
        .env("STW_TASK_WORKTREES", root.join("tasks[12]*?"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    std::fs::create_dir_all(root.join("tasks10/repo")).unwrap();
    std::fs::write(root.join("tasks10/repo/notes"), "visible").unwrap();
    assert_eq!(
        r.git(&["status", "--porcelain", "--untracked-files=all"]),
        "?? tasks10/repo/notes"
    );
}

#[test]
fn configured_parent_checks_a_tracked_negation_after_writing_the_rule() {
    let r = Repo::new();
    std::fs::write(r.0.join(".gitignore"), "!/custom/repo/\n").unwrap();
    r.git(&["add", ".gitignore"]);
    r.git(&["commit", "-m", "expose the configured folder"]);
    let dir = r.0.canonicalize().unwrap().join("custom");
    let out = r
        .cmd(&["task", "create", "negation", "--start"])
        .env("STW_TASK_WORKTREES", &dir)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(std::fs::read_to_string(r.0.join(".git/info/exclude"))
        .unwrap()
        .ends_with("/custom/repo/\n"));
    assert!(!dir.exists());
}

fn start_from_bare(
    r: &Repo,
    parent: &std::path::Path,
    ceiling: Option<&std::path::Path>,
) -> std::path::PathBuf {
    r.git(&["clone", "--bare", ".", "bare.git"]);
    r.git(&["-C", "bare.git", "config", "user.name", "Example"]);
    r.git(&[
        "-C",
        "bare.git",
        "config",
        "user.email",
        "example@example.test",
    ]);
    r.git(&[
        "-C",
        "bare.git",
        "fetch",
        "origin",
        "refs/stw/v2/state:refs/stw/v2/state",
    ]);
    let mut start = r.cmd(&["task", "create", "configured", "--start", "--json"]);
    if let Some(path) = ceiling {
        start.env("GIT_CEILING_DIRECTORIES", path);
    }
    let out = start
        .current_dir(r.0.join("bare.git"))
        .env("STW_TASK_WORKTREES", parent)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    std::path::PathBuf::from(doc["worktree"].as_str().unwrap())
}

#[test]
fn configured_bare_parent_inside_a_checkout_keeps_the_index_clean() {
    let owner = Repo::new();
    let dir = owner.0.canonicalize().unwrap().join("custom");
    let source = Repo::new();
    let path = start_from_bare(&source, &dir, None);
    owner.git(&["add", "-A"]);
    assert_eq!(owner.git(&["diff", "--cached", "--raw"]), "");
    assert_eq!(owner.git(&["status", "--porcelain"]), "");
    assert_eq!(path.parent(), Some(dir.join("bare.git").as_path()));
}

#[test]
fn configured_bare_parent_outside_checkouts_is_used_directly() {
    let external = tempfile::tempdir().unwrap();
    let dir = external.path().canonicalize().unwrap().join("custom");
    let source = Repo::new();
    // TMPDIR may itself be inside a checkout. Keep discovery inside this fixture.
    let path = start_from_bare(&source, &dir, external.path().parent());
    assert_eq!(path.parent(), Some(dir.as_path()));
    assert!(path.join(".git").is_file());
}
