//! `stw sync --rebase` and `--merge` where Git is set to sign: Git signs, and a signature that fails leaves nothing
//! half done. Every key is made here, in the temp dir of the test.
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::ExitStatusExt as _;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

use crate::common::FixtureCommand as _;
use crate::synchronization::sync_flags::World;

struct D {
    w: World,
    ws: PathBuf,
}

/// `ws` has two local commits and `origin` one new commit: `main` has diverged.
fn diverged() -> D {
    let w = World::new();
    let seed = w.p("seed");
    fs::create_dir(&seed).unwrap();
    w.git(&seed, &["init", "-q"]);
    w.commit(&seed, "base.txt", "base\n");
    w.git(&w.base, &["clone", "-q", "--bare", "seed", "origin.git"]);
    w.git(&w.base, &["clone", "-q", "origin.git", "ws"]);
    let ws = w.p("ws");
    w.git(&ws, &["config", "user.name", "T"]);
    w.git(&ws, &["config", "user.email", "t@example.com"]);
    w.commit(&ws, "one.txt", "one\n");
    w.commit(&ws, "two.txt", "two\n");
    w.git(&w.base, &["clone", "-q", "origin.git", "other"]);
    let other = w.p("other");
    w.commit(&other, "remote.txt", "remote\n");
    w.git(&other, &["push", "-q", "origin", "HEAD:main"]);
    D { w, ws }
}

impl D {
    fn config(&self, path: &std::path::Path, text: &str) {
        fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }

    /// A program that signs with ssh `good` times and then fails.
    fn signer(&self, good: u32) -> PathBuf {
        let program = self.w.p("signer");
        let count = self.w.p("count");
        fs::write(
            &program,
            format!(
                "#!/bin/sh\nn=$(cat '{0}' 2>/dev/null || echo 0); echo $((n + 1)) > '{0}'\n\
                 [ \"$n\" -lt {good} ] || {{ echo refused-by-the-test >&2; exit 1; }}\nexec ssh-keygen \"$@\"\n",
                count.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        program
    }

    /// The text of a config that signs with a new key and the signer that works `good` times.
    fn signing(&self, good: u32) -> String {
        let key = self.w.p("key");
        let out = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "test", "-f"])
            .arg(&key)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        format!(
            "[commit]\n\tgpgsign = true\n[gpg]\n\tformat = ssh\n[gpg \"ssh\"]\n\tprogram = {}\n\
             [user]\n\tsigningkey = {}\n",
            self.signer(good).display(),
            key.display()
        )
    }

    fn global(&self, good: u32) {
        let text = self.signing(good);
        self.config(&self.w.home.join(".gitconfig"), &text);
    }

    fn run(&self, args: &[&str], env: &[(&str, &std::ffi::OsStr)]) -> Output {
        self.run_on(Stdio::null(), args, env)
    }

    fn run_on(&self, stdin: Stdio, args: &[&str], env: &[(&str, &std::ffi::OsStr)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
        // its own group, as at a terminal: what is sent to the group is sent to stw and what runs with it
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        command
            .fixture_env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &self.w.home)
            .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
            .stdin(stdin)
            .current_dir(&self.w.base);
        for (name, value) in env {
            command.env(name, value);
        }
        command
            .arg("sync")
            .args(args)
            .args(["--json", "--root"])
            .arg(&self.ws)
            .output()
            .unwrap()
    }

    fn sync(&self, args: &[&str], env: &[(&str, &std::ffi::OsStr)]) -> (i32, Value) {
        let out = self.run(args, env);
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
        let repo = doc["repos"][0].clone();
        assert!(!repo.is_null(), "{out:?}");
        (out.status.code().unwrap(), repo)
    }

    fn signed(&self, rev: &str) -> bool {
        self.w
            .git(&self.ws, &["cat-file", "commit", rev])
            .contains("\ngpgsig ")
    }

    /// What a failed signature must leave: branch, index, files, stash and no open operation.
    fn state(&self) -> String {
        let git_dir = self.ws.join(".git");
        let open = ["rebase-merge", "rebase-apply", "MERGE_HEAD", "index.lock"]
            .iter()
            .filter(|name| git_dir.join(name).exists())
            .collect::<Vec<_>>();
        [
            self.w.git(&self.ws, &["rev-parse", "HEAD"]),
            self.w.git(&self.ws, &["symbolic-ref", "HEAD"]),
            self.w.git(&self.ws, &["ls-files", "--stage"]),
            self.w.git(&self.ws, &["status", "--porcelain"]),
            self.w.git(&self.ws, &["stash", "list"]),
            fs::read_to_string(self.ws.join("base.txt")).unwrap(),
            format!("{open:?}"),
        ]
        .join("\n")
    }
}

#[test]
fn rebase_and_merge_let_git_sign() {
    for (flag, result) in [("--rebase", "rebased"), ("--merge", "merged")] {
        let d = diverged();
        d.global(100);
        let (code, r) = d.sync(&[flag], &[]);
        assert_eq!((code, r["result"].as_str()), (0, Some(result)), "{r}");
        assert!(d.signed("HEAD"), "{flag}");
        if flag == "--rebase" {
            assert!(d.signed("HEAD~1"));
        }
    }
}

/// Git gets the config file that stw read the setting from.
#[test]
fn a_setting_of_git_config_global_is_the_one_git_signs_with() {
    for flag in ["--rebase", "--merge"] {
        let d = diverged();
        let other = d.w.p("other-config");
        let text = d.signing(100);
        d.config(&other, &text);
        let (code, r) = d.sync(&[flag], &[("GIT_CONFIG_GLOBAL", other.as_os_str())]);
        assert_eq!(code, 0, "{r}");
        assert!(d.signed("HEAD"), "{flag}");
    }
}

/// The signer fails at the first or at the second commit, with open work in the autostash.
#[test]
fn a_signature_that_fails_leaves_the_branch_and_the_open_work_as_they_were() {
    for (flag, good) in [("--rebase", 0), ("--rebase", 1), ("--merge", 0)] {
        let d = diverged();
        d.global(good);
        fs::write(d.ws.join("base.txt"), "edited\n").unwrap();
        let before = d.state();
        let (code, r) = d.sync(&[flag, "--autostash"], &[]);
        assert_eq!((code, r["result"].as_str()), (1, Some("error")), "{r}");
        let error = r["error"].as_str().unwrap();
        assert!(error.starts_with("signing-failed: "), "{flag} {good}: {r}");
        assert!(error.contains("refused-by-the-test"), "{r}");
        assert_eq!(d.state(), before, "{flag} after {good}");
    }
}

#[test]
fn a_signing_program_of_the_repository_or_a_setting_of_the_environment_refuses_the_run() {
    for flag in ["--rebase", "--merge"] {
        for case in ["repository", "environment"] {
            let d = diverged();
            let mut env: Vec<(&str, &std::ffi::OsStr)> = Vec::new();
            if case == "repository" {
                let text = d.signing(100);
                d.config(&d.ws.join(".git/config"), &text);
            } else {
                env.push(("GIT_CONFIG_COUNT", "1".as_ref()));
                env.push(("GIT_CONFIG_KEY_0", "commit.gpgsign".as_ref()));
                env.push(("GIT_CONFIG_VALUE_0", "true".as_ref()));
            }
            let before = d.state();
            let (code, r) = d.sync(&[flag], &env);
            assert_eq!((code, r["result"].as_str()), (1, Some("error")), "{r}");
            assert!(r["error"].as_str().unwrap().starts_with("refused: "), "{r}");
            assert_eq!(d.state(), before, "{flag} {case}");
            assert!(!d.w.p("count").exists(), "no program was started");
        }
    }
}

/// The private pin preserves both layers across a failed signature.
#[test]
fn a_signature_that_fails_keeps_what_was_staged() {
    for flag in ["--rebase", "--merge"] {
        let d = diverged();
        d.global(0);
        fs::write(d.ws.join("base.txt"), "staged\n").unwrap();
        d.w.git(&d.ws, &["add", "base.txt"]);
        fs::write(d.ws.join("base.txt"), "edited again\n").unwrap();
        fs::write(d.ws.join("new.txt"), "new\n").unwrap();
        d.w.git(&d.ws, &["add", "new.txt"]);
        let before = d.state();
        let (code, r) = d.sync(&[flag, "--autostash"], &[]);
        assert_eq!((code, r["result"].as_str()), (1, Some("error")), "{r}");
        assert_eq!(d.state(), before, "{flag}: {r}");
    }
}

/// What the signer prints is no word of Git about the object store.
#[test]
fn a_signer_that_speaks_of_writing_is_still_a_signing_failure() {
    for flag in ["--rebase", "--merge"] {
        let d = diverged();
        d.global(0);
        fs::write(
            d.w.p("signer"),
            "#!/bin/sh\necho 'unable to write the signature' >&2\nexit 1\n",
        )
        .unwrap();
        let before = d.state();
        let (code, r) = d.sync(&[flag], &[]);
        assert_eq!((code, r["result"].as_str()), (1, Some("error")), "{r}");
        let error = r["error"].as_str().unwrap();
        assert!(error.starts_with("signing-failed: "), "{flag}: {r}");
        assert_eq!(d.state(), before, "{flag}");
    }
}

/// Ctrl-C at a terminal reaches stw, Git and the signer: stw takes the rebase or merge back and says so.
#[test]
fn an_interrupt_while_the_signer_waits_is_taken_back() {
    for flag in ["--rebase", "--merge"] {
        let d = diverged();
        // stw first: it must have the signal when Git ends
        let before = d.interrupting("kill -INT $p; kill -INT $below\n");
        let out = d.run(&[flag, "--autostash"], &[]);
        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.signal(), Some(2), "{out:?}");
        assert!(said.contains("interrupted"), "{said}");
        assert!(said.contains("nothing was changed"), "{said}");
        assert_eq!(d.state(), before, "{flag}: {said}");
    }
}

/// Find the stw ancestor of the signer. ps reports a name on Linux and a path on macOS.
const CTRL_C: &str = r#"#!/bin/sh
p=$PPID
below=
while :; do
    case "$(ps -o comm= -p "$p")" in
        stw|*/stw) break ;;
    esac
    below="$below $p"
    p=$(ps -o ppid= -p "$p" | tr -d ' ')
    [ "$p" -gt 1 ] || exit 3
done
"#;

impl D {
    /// A `git` in front of the real one that runs `python` (with `git` naming the real one) before an `--abort`, and
    /// the `PATH` that finds it.
    fn wrapped(&self, python: &str) -> std::ffi::OsString {
        self.wrapped_when("'--abort' in sys.argv", python)
    }

    fn wrapped_when(&self, condition: &str, python: &str) -> std::ffi::OsString {
        let path = std::env::var_os("PATH").unwrap();
        let real = std::env::split_paths(&path)
            .map(|dir| dir.join("git"))
            .find(|git| git.is_file())
            .unwrap();
        let bin = self.w.p("bin");
        fs::create_dir_all(&bin).unwrap();
        let program = bin.join("git");
        fs::write(
            &program,
            format!(
                "#!/usr/bin/env python3\nimport os, signal, subprocess, sys, time\ngit = {real:?}\n\
                 if {condition}:\n{python}\nos.execv(git, [git] + sys.argv[1:])\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path))).unwrap()
    }

    /// `staged` in `base.txt` and a signer that runs `after` once it has found stw.
    fn interrupting(&self, after: &str) -> String {
        self.global(0);
        fs::write(self.w.p("signer"), format!("{CTRL_C}{after}exit 1\n")).unwrap();
        fs::write(self.ws.join("base.txt"), "staged\n").unwrap();
        self.w.git(&self.ws, &["add", "base.txt"]);
        self.state()
    }
}

/// A second Ctrl-C while stw takes the run back reaches stw, not the Git that does it.
#[test]
fn a_second_interrupt_does_not_stop_the_take_back() {
    for flag in ["--rebase", "--merge"] {
        let d = diverged();
        let before = d.interrupting("kill -INT $p; kill -INT $below\n");
        let path = d.wrapped(
            "    signal.signal(signal.SIGINT, signal.SIG_DFL)\n    \
             os.killpg(os.getppid(), signal.SIGINT)\n    time.sleep(0.3)",
        );
        // at a terminal Git runs in the group of stw
        let (_master, terminal) = crate::git_operations::remote_kinds::pty();
        let out = d.run_on(terminal.into(), &[flag, "--autostash"], &[("PATH", &path)]);
        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.signal(), Some(2), "{out:?}");
        assert!(said.contains("nothing was changed"), "{flag}: {said}");
        assert_eq!(d.state(), before, "{flag}: {said}");
    }
}

/// An interrupt that arrives while a failed run is taken back ends neither stw nor the Git that does it, also when
/// none arrived before.
#[test]
fn a_first_interrupt_during_the_take_back_ends_neither_stw_nor_its_git() {
    for flag in ["--rebase", "--merge"] {
        let d = diverged();
        let before = d.interrupting("");
        // to stw, then to this Git; Python leaves an ignored SIGINT alone and ends on one that is not
        let path = d.wrapped(
            "    os.kill(os.getppid(), signal.SIGINT)\n    os.kill(os.getpid(), signal.SIGINT)\n    \
             time.sleep(0.1)",
        );
        let (code, r) = d.sync(&[flag, "--autostash"], &[("PATH", &path)]);
        assert_eq!((code, r["result"].as_str()), (1, Some("error")), "{r}");
        let open = [".git/rebase-merge", ".git/MERGE_HEAD"].map(|p| d.ws.join(p).exists());
        assert_eq!(open, [false, false], "the abort did not run, {flag}: {r}");
        assert_eq!(d.state(), before, "{flag}: {r}");
    }
}

/// The saved index survives a checkout conversion.
#[test]
fn a_take_back_that_converts_line_endings_keeps_the_index() {
    for flag in ["--rebase", "--merge"] {
        let d = diverged();
        fs::write(
            d.ws.join(".git/info/attributes"),
            "base.txt text eol=crlf\n",
        )
        .unwrap();
        d.interrupting("");
        let (code, r) = d.sync(&[flag, "--autostash"], &[]);
        assert_eq!((code, r["result"].as_str()), (1, Some("error")), "{r}");
        assert_eq!(
            fs::read(d.ws.join("base.txt")).unwrap(),
            b"staged\r\n",
            "{r}"
        );
        assert_eq!(d.w.git(&d.ws, &["show", ":base.txt"]).trim(), "staged");
        assert!(d.w.git(&d.ws, &["stash", "list"]).is_empty(), "{flag}: {r}");
    }
}

#[test]
fn sync_leaves_the_checkout_alone_while_edits_are_locked() {
    let d = diverged();
    let locks = d.ws.join(".git/stw/changes");
    fs::create_dir_all(&locks).unwrap();
    let lock = fs::File::create(locks.join("sync.flock")).unwrap();
    lock.lock().unwrap();
    fs::write(d.ws.join("base.txt"), "pending\n").unwrap();
    let before = d.state();
    let (code, r) = d.sync(&["--merge", "--autostash"], &[]);
    assert_eq!((code, r["result"].as_str()), (1, Some("error")), "{r}");
    assert!(
        r["error"].as_str().unwrap().contains("another stw command"),
        "{r}"
    );
    assert_eq!(d.state(), before);
    assert!(d
        .w
        .git(&d.ws, &["for-each-ref", "refs/stw/autostash"])
        .is_empty());
}

/// An edit during abort must survive. Keep the original edits pinned.
#[test]
fn an_edit_during_abort_keeps_the_pin() {
    for flag in ["--rebase", "--merge"] {
        let d = diverged();
        d.interrupting("");
        let path = d.wrapped(
            "    done = subprocess.call([git] + sys.argv[1:])\n    \
             open('base.txt', 'w').write('late edit\\n')\n    sys.exit(done)",
        );
        let (code, r) = d.sync(&[flag, "--autostash"], &[("PATH", &path)]);
        assert_eq!((code, r["result"].as_str()), (1, Some("error")), "{r}");
        let error = r["error"].as_str().unwrap();
        assert!(!error.contains("nothing was changed"), "{flag}: {r}");
        assert!(
            error.contains("git stash apply --index refs/stw/autostash/"),
            "{flag}: {r}"
        );
        assert_eq!(
            fs::read_to_string(d.ws.join("base.txt")).unwrap(),
            "late edit\n"
        );
        let staged = d.w.git(&d.ws, &["diff", "--cached", "--name-only"]);
        assert!(staged.trim().is_empty(), "{flag}: {staged}");
    }
}

/// A stopped unsigned Git process leaves the original edits in the checkout or a named pin.
#[test]
fn an_unsigned_interrupt_reports_or_restores_the_parked_edits() {
    for flag in ["--rebase", "--merge"] {
        for signal in [2, 15] {
            let d = diverged();
            fs::write(d.ws.join("base.txt"), "pending\n").unwrap();
            let before = d.state();
            let path = d.wrapped_when(
                "'--no-autostash' in sys.argv",
                &format!(
                    "    signal.signal({signal}, signal.SIG_DFL)\n    \
                     os.kill(os.getppid(), {signal})\n    os.kill(os.getpid(), {signal})"
                ),
            );
            let out = d.run(&[flag, "--autostash"], &[("PATH", &path)]);
            let said = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.signal(), Some(signal), "{out:?}");
            assert!(said.contains("interrupted"), "{flag}: {said}");
            assert_eq!(d.state(), before, "{flag}: {said}");
            assert!(d
                .w
                .git(&d.ws, &["for-each-ref", "refs/stw/autostash"])
                .is_empty());
        }
    }
}

/// A signal to stw alone lets Git finish. Return edits on the updated branch before exiting.
#[test]
fn an_unsigned_interrupt_to_stw_alone_finishes_git_then_restores_the_layers() {
    for flag in ["--rebase", "--merge"] {
        let d = diverged();
        fs::write(d.ws.join("base.txt"), "staged\n").unwrap();
        d.w.git(&d.ws, &["add", "base.txt"]);
        fs::write(d.ws.join("base.txt"), "pending\n").unwrap();
        let path = d.wrapped_when(
            "'--no-autostash' in sys.argv",
            "    os.kill(os.getppid(), signal.SIGTERM)",
        );
        let out = d.run(&[flag, "--autostash"], &[("PATH", &path)]);
        assert_eq!(out.status.signal(), Some(15), "{out:?}");
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(
            said.contains("interrupted") && said.contains("was done"),
            "{said}"
        );
        assert_eq!(
            fs::read_to_string(d.ws.join("remote.txt")).unwrap(),
            "remote\n"
        );
        assert_eq!(
            fs::read_to_string(d.ws.join("base.txt")).unwrap(),
            "pending\n"
        );
        assert_eq!(d.w.git(&d.ws, &["show", ":base.txt"]).trim(), "staged");
        assert!(d
            .w
            .git(&d.ws, &["for-each-ref", "refs/stw/autostash"])
            .is_empty());
        assert!(d.w.git(&d.ws, &["stash", "list"]).is_empty());
    }
}

#[test]
fn an_interrupt_during_stash_apply_exits_by_signal_after_both_layers_return() {
    for flag in ["--merge", "--rebase"] {
        let d = diverged();
        fs::write(d.ws.join("base.txt"), "staged\n").unwrap();
        d.w.git(&d.ws, &["add", "base.txt"]);
        fs::write(d.ws.join("base.txt"), "pending\n").unwrap();
        let path = d.wrapped_when(
            "'stash' in sys.argv and 'apply' in sys.argv",
            "    os.kill(os.getppid(), signal.SIGINT)",
        );
        let out = d.run(&[flag, "--autostash"], &[("PATH", &path)]);
        assert_eq!(out.status.signal(), Some(2), "{out:?}");
        assert_eq!(d.w.git(&d.ws, &["show", ":base.txt"]).trim(), "staged");
        assert_eq!(
            fs::read_to_string(d.ws.join("base.txt")).unwrap(),
            "pending\n"
        );
        assert!(d
            .w
            .git(&d.ws, &["for-each-ref", "refs/stw/autostash"])
            .is_empty());
    }
}

/// Git ends by the signal and stw sees it a moment later.
#[test]
fn an_interrupt_that_reaches_stw_after_git_has_ended_is_taken_back() {
    for flag in ["--rebase", "--merge"] {
        let d = diverged();
        let before =
            d.interrupting("kill -INT $below\n(sleep 0.2; kill -INT $p) >/dev/null 2>&1 &\n");
        let out = d.run(&[flag, "--autostash"], &[]);
        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.signal(), Some(2), "{out:?}");
        assert!(said.contains("nothing was changed"), "{flag}: {said}");
        assert_eq!(d.state(), before, "{flag}: {said}");
    }
}

/// A conflict is still a conflict when Git signs: it stays in progress.
#[test]
fn a_conflict_with_signing_on_is_left_in_progress() {
    for flag in ["--rebase", "--merge"] {
        let d = diverged();
        d.w.commit(&d.ws, "remote.txt", "mine\n");
        d.global(100);
        let (code, r) = d.sync(&[flag], &[]);
        assert_eq!((code, r["result"].as_str()), (1, Some("conflict")), "{r}");
    }
}
