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
        let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
        command
            .fixture_env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &self.w.home)
            .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
            .stdin(Stdio::null())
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

/// The autostash of git gives back the files, not what was staged: stw puts the index back.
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
        d.global(0);
        // stw first: it must have the signal when Git ends
        fs::write(
            d.w.p("signer"),
            "#!/bin/sh\np=$PPID; below=\nwhile [ \"$(ps -o comm= -p $p)\" != stw ]; do\n  below=\"$below $p\"\n  \
             p=$(ps -o ppid= -p $p | tr -d ' '); [ \"$p\" -gt 1 ] || exit 3\ndone\nkill -INT $p; kill -INT $below\n\
             exit 1\n",
        )
        .unwrap();
        fs::write(d.ws.join("base.txt"), "staged\n").unwrap();
        d.w.git(&d.ws, &["add", "base.txt"]);
        let before = d.state();
        let out = d.run(&[flag, "--autostash"], &[]);
        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.signal(), Some(2), "{out:?}");
        assert!(said.contains("interrupted"), "{said}");
        assert!(said.contains("nothing was changed"), "{said}");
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
