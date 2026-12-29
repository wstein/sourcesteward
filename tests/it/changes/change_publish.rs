//! `stw change publish`, against local bare repositories as remotes.
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::json as j;

use super::change::*;
use super::change_close::{put, repo};
use crate::common::Fx;

/// A fixture with a bare repository as `origin`.
fn published_repo() -> (Fx, tempfile::TempDir, PathBuf) {
    let fx = repo();
    let dir = crate::common::tempdir();
    let bare = dir.path().join("remote.git");
    git(&fx.path, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    fx.set_origin_url(bare.to_str().unwrap());
    (fx, dir, bare)
}

fn named(fx: &Fx, name: &str) -> (String, PathBuf) {
    let doc = json(&fx.path, &["start", "--name", name], 0);
    (
        text(&doc["change"]["id"]),
        PathBuf::from(text(&doc["change"]["worktree"])),
    )
}

fn review(fx: &Fx, agent: &str, args: &[&str], exit: i32) -> serde_json::Value {
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env_remove("STW_MODEL")
        .arg("review")
        .args(args)
        .args(["--as", agent, "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(exit), "{args:?} {output:?}");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"))
}

/// Save the work and give its head an independent CLEAR (the gate of `publish`). `start` opens the
/// review request; later heads of the same change are voted on directly.
fn cleared(fx: &Fx, id: &str, dir: &Path, head: &str, start: bool) {
    json(dir, &["save", id], 0);
    if start {
        review(fx, "author-1", &["start", id], 0);
    }
    let why = fx.path.join(format!("why-{head}.txt"));
    std::fs::write(&why, "Checked the head.").unwrap();
    review(
        fx,
        "rev-1",
        &[
            "post",
            "--head",
            head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            why.to_str().unwrap(),
        ],
        0,
    );
}

#[test]
fn the_suggested_pull_request_title_keeps_emoji_sequences() {
    let title = "Fix \u{2764}\u{fe0f} and \u{1f469}\u{200d}\u{1f4bb}";
    let suggested = format!("gh pr create --head 'fix-emoji' --base main --title '{title}'");
    for as_json in [true, false] {
        let (fx, _dir, bare) = published_repo();
        let (id, ws) = named(&fx, title);
        let head = commit(&ws, "one", "one\n", "work");
        cleared(&fx, &id, &ws, &head, true);
        let args = ["publish", &id, "--branch", "fix-emoji"];
        if as_json {
            let doc = json(&fx.path, &args, 0);
            assert_eq!(doc["gh"], suggested, "{doc}");
        } else {
            let out = stw(&fx.path, &args);
            assert!(out.status.success(), "{out:?}");
            let shown = String::from_utf8(out.stdout).unwrap();
            assert!(shown.contains(&suggested), "{shown}");
        }
        assert_eq!(git(&bare, &["rev-parse", "fix-emoji"]), head);
    }
}

#[test]
fn publish_pushes_the_work_without_a_local_branch_and_states_the_gh_step() {
    let (fx, _dir, bare) = published_repo();
    let (id, ws) = named(&fx, "Fix it: don't $(touch pwned)");
    let one = commit(&ws, "one", "1\n", "one");
    cleared(&fx, &id, &ws, &one, true);
    let doc = json(
        &fx.path,
        &[
            "publish",
            &id,
            "--branch",
            "fix-it-don-t-touch-pwned",
            "--dry-run",
        ],
        0,
    );
    assert_eq!(doc["outcome"], "planned", "{doc}");
    assert_eq!(git(&bare, &["for-each-ref"]), "");

    let doc = json(
        &fx.path,
        &["publish", &id, "--branch", "fix-it-don-t-touch-pwned"],
        0,
    );
    assert_eq!(doc["branch"], "fix-it-don-t-touch-pwned", "{doc}");
    assert_eq!(doc["kind"], "create");
    assert_eq!(git(&bare, &["rev-parse", "fix-it-don-t-touch-pwned"]), one);
    assert_eq!(
        git(&fx.path, &["branch", "--format=%(refname)"]),
        "refs/heads/main"
    );
    assert_eq!(
        doc["gh"],
        r"gh pr create --head 'fix-it-don-t-touch-pwned' --base main --title 'Fix it: don'\''t $(touch pwned)'"
    );
    assert!(doc["writes"].as_array().unwrap().contains(&j!("remote")));
    // published is a fact beside the status: the change stays open
    let doc = json(&fx.path, &["show", &id], 0);
    assert_eq!(doc["data"]["change"]["status"], "open", "{doc}");
    let fact = &doc["data"]["change"]["published"];
    assert_eq!(fact["remote"], "origin", "{doc}");
    assert_eq!(fact["branch"], "fix-it-don-t-touch-pwned", "{doc}");
    assert_eq!(fact["commit"], one.as_str(), "{doc}");
    assert!(fact["at"].as_str().unwrap().ends_with('Z'), "{doc}");
    let out = stw(&fx.path, &["show", &id]);
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(
        shown.contains(&format!(
            "  published       origin/fix-it-don-t-touch-pwned at {}",
            &one[..7]
        )),
        "{shown}"
    );

    // again, after an amend, saved and cleared: the lease is the last push
    wamend(&ws, "one, again");
    let two = git(&ws, &["rev-parse", "HEAD"]);
    cleared(&fx, &id, &ws, &two, false);
    let doc = json(
        &fx.path,
        &["publish", &id, "--branch", "fix-it-don-t-touch-pwned"],
        0,
    );
    assert_eq!(doc["kind"], "update", "{doc}");
    assert_eq!(git(&bare, &["rev-parse", "fix-it-don-t-touch-pwned"]), two);
}

#[test]
fn publish_never_writes_over_what_it_did_not_push() {
    let (fx, _dir, bare) = published_repo();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    git(
        &fx.path,
        &["push", "-q", "origin", "HEAD~1:refs/heads/taken"],
    );
    // fetched and therefore known here: still not something this change pushed
    let old = git(&fx.path, &["rev-parse", "HEAD~1"]);
    git(&fx.path, &["update-ref", "refs/remotes/origin/taken", &old]);
    let (id, ws) = named(&fx, "one");
    let one = commit(&ws, "one", "1\n", "one");
    cleared(&fx, &id, &ws, &one, true);
    let doc = json(&fx.path, &["publish", &id, "--branch", "taken"], 1);
    assert_eq!(doc["error"]["code"], "lease-rejected", "{doc}");
    assert_ne!(git(&bare, &["rev-parse", "taken"]), one);

    json(&fx.path, &["publish", &id, "--branch", "one"], 0);
    // somebody else moved the branch
    git(&bare, &["update-ref", "refs/heads/one", &base]);
    let two = commit(&ws, "two", "2\n", "two");
    cleared(&fx, &id, &ws, &two, false);
    let doc = json(&fx.path, &["publish", &id, "--branch", "one"], 1);
    assert_eq!(doc["error"]["code"], "lease-rejected", "{doc}");
    assert_eq!(git(&bare, &["rev-parse", "one"]), base);
}

#[test]
fn publish_refuses_names_and_remotes_before_anything() {
    let (fx, _dir, bare) = published_repo();
    let (id, ws) = named(&fx, "x");
    let doc = json(&fx.path, &["publish", &id, "--branch", "x"], 2);
    assert_eq!(doc["error"]["code"], "no-commits", "{doc}");
    let one = commit(&ws, "one", "1\n", "one");
    for (index, branch) in ["-f", "+x", "refs/heads/x", "stw/x", "HEAD", "a..b", "x/"]
        .iter()
        .enumerate()
    {
        let doc = json(
            &fx.path,
            &["publish", &id, &format!("--branch={branch}")],
            if index == 0 { 1 } else { 2 },
        );
        assert_eq!(doc["error"]["code"], "bad-branch", "{branch}: {doc}");
        assert_eq!(
            doc["writes"],
            if index == 0 {
                j!(["local-ref", "file"])
            } else {
                j!([])
            }
        );
    }
    for remote in ["elsewhere", "/tmp", "--all"] {
        let doc = json(
            &fx.path,
            &[
                "publish",
                &id,
                "--branch",
                "x",
                &format!("--remote={remote}"),
            ],
            2,
        );
        assert_eq!(doc["error"]["code"], "unknown-remote", "{doc}");
    }
    git(&ws, &["switch", "-qc", "mine"]);
    let doc = json(&fx.path, &["publish", &id, "--branch", "x"], 2);
    assert_eq!(doc["error"]["code"], "worktree-on-branch", "{doc}");
    assert_eq!(git(&bare, &["for-each-ref"]), "");

    // a key of the repository that would run a program
    git(&ws, &["switch", "-q", "--detach"]);
    cleared(&fx, &id, &ws, &one, true);
    git_config(&fx, "[core]\n\tsshCommand = touch no\n");
    let doc = json(&fx.path, &["publish", &id, "--branch", "x"], 2);
    assert_eq!(doc["error"]["code"], "push-failed", "{doc}");
    assert_eq!(git(&bare, &["for-each-ref"]), "");
}

#[test]
fn a_named_remote_is_used_and_remembered_and_closing_names_its_branch() {
    let (fx, dir, origin) = published_repo();
    let fork = dir.path().join("fork.git");
    git(&fx.path, &["init", "-q", "--bare", fork.to_str().unwrap()]);
    git(&fx.path, &["remote", "add", "fork", fork.to_str().unwrap()]);
    let (id, ws) = named(&fx, "x");
    let one = commit(&ws, "one", "1\n", "one");
    cleared(&fx, &id, &ws, &one, true);
    json(
        &fx.path,
        &["publish", &id, "--branch", "x", "--remote", "fork"],
        0,
    );
    let two = commit(&ws, "two", "2\n", "two");
    cleared(&fx, &id, &ws, &two, false);
    json(&fx.path, &["publish", &id, "--branch", "x"], 0);
    assert_eq!(git(&fork, &["rev-parse", "x"]), two);
    assert_eq!(git(&origin, &["for-each-ref"]), "");
    put(&ws, ".env", "y");
    let doc = json(&fx.path, &["abandon", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["remote_branch"],
        j!({"remote": "fork", "branch": "x"}),
        "{doc}"
    );
    assert_eq!(git(&fork, &["rev-parse", "x"]), two);
    let doc = json(&fx.path, &["reopen", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["status"], "open",
        "{doc}"
    );
}

#[test]
fn publish_pushes_the_work_not_where_the_worktree_points_now() {
    let (fx, _dir, bare) = published_repo();
    let (id, ws) = named(&fx, "x");
    let work = commit(&ws, "one", "1\n", "one");
    cleared(&fx, &id, &ws, &work, true);
    commit(&fx.path, "m", "m\n", "m");
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    json(&fx.path, &["publish", &id, "--branch", "x"], 0);
    assert_eq!(git(&bare, &["rev-parse", "x"]), work);
    // two commits beside each other: stw does not pick one
    commit(&ws, "two", "2\n", "two");
    let doc = json(&fx.path, &["publish", &id, "--branch", "x"], 1);
    assert_eq!(doc["error"]["code"], "several-work-heads", "{doc}");
}

#[test]
fn a_program_that_the_repository_names_for_any_remote_stops_the_push() {
    let (fx, dir, _) = published_repo();
    let fork = dir.path().join("fork.git");
    git(&fx.path, &["init", "-q", "--bare", fork.to_str().unwrap()]);
    git(&fx.path, &["remote", "add", "fork", fork.to_str().unwrap()]);
    let (id, ws) = named(&fx, "x");
    let one = commit(&ws, "one", "1\n", "one");
    cleared(&fx, &id, &ws, &one, true);
    git(
        &fx.path,
        &[
            "config",
            "remote.fork.receivepack",
            "touch no; git-receive-pack",
        ],
    );
    let doc = json(
        &fx.path,
        &["publish", &id, "--branch", "x", "--remote", "fork"],
        2,
    );
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("receivepack"),
        "{doc}"
    );
    assert_eq!(git(&fork, &["for-each-ref"]), "");
}

fn assert_publish_refused(
    fx: &Fx,
    bare: &std::path::Path,
    args: &[&str],
    code: &str,
    exit: i32,
) -> serde_json::Value {
    // S1: publish first saves the clean work of the worktree; the refusal after it leaves that save
    stw(&fx.path, &["save", args[1]]);
    let before = git(&fx.path, &["for-each-ref"]);
    let remote_before = git(bare, &["for-each-ref"]);
    let local = fx
        .path
        .join(".git/stw/changes")
        .join(format!("{}.json", args[1]));
    let local_before = std::fs::read(&local).unwrap();
    let doc = json(&fx.path, args, exit);
    assert_eq!(doc["error"]["code"], code, "{args:?}: {doc}");
    assert_eq!(doc["writes"], j!([]), "{doc}");
    assert_eq!(git(&fx.path, &["for-each-ref"]), before);
    assert_eq!(git(bare, &["for-each-ref"]), remote_before);
    assert_eq!(std::fs::read(local).unwrap(), local_before);
    doc
}

#[test]
fn invalid_full_branch_advice_respects_the_integration_destination() {
    let (fx, _dir, bare) = published_repo();
    let (id, ws) = named(&fx, "work");
    commit(&ws, "one", "1\n", "one");
    git(
        &fx.path,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ],
    );
    for (branch, suggests_short_name) in [
        ("refs/heads/main", false),
        ("refs/heads/trunk", false),
        ("refs/heads/topic/work", true),
    ] {
        let doc = assert_publish_refused(
            &fx,
            &bare,
            &["publish", &id, "--branch", branch, "--dry-run"],
            "bad-branch",
            2,
        );
        let message = doc["error"]["message"].as_str().unwrap();
        assert_eq!(
            message.contains("give the branch without refs/heads/"),
            suggests_short_name,
            "{doc}"
        );
        assert!(!message.contains("refs/stw/ is local state"), "{doc}");
    }
}

#[test]
fn publish_refuses_stw_targets_in_every_form() {
    let (fx, _dir, bare) = published_repo();
    let (id, ws) = named(&fx, "!!!");
    commit(&ws, "one", "1\n", "one");
    for branch in [
        "refs/stw/changes/X/meta",
        "refs/stw/*",
        "refs/stw/x",
        "+refs/stw/x",
        "HEAD:refs/stw/x",
        "x:refs/stw/y",
        "refs/heads/x:refs/stw/y",
        ":refs/stw/x",
        "*",
        "refs/*:refs/*",
        "stw",
        "stw/x",
        "Refs/stw/x",
        "REFS/STW/X",
        "refs/stw",
        "bad\tname",
        "bad\nname",
        "bad name",
        "",
        &"a".repeat(256),
    ] {
        for dry_run in [false, true] {
            let option = format!("--branch={branch}");
            let mut args = vec!["publish", &id, &option];
            if dry_run {
                args.push("--dry-run");
            }
            let doc = assert_publish_refused(&fx, &bare, &args, "bad-branch", 2);
            let lower = branch.to_ascii_lowercase();
            let message = doc["error"]["message"].as_str().unwrap();
            let is_stw = lower == "refs/stw"
                || lower.starts_with("refs/stw/")
                || lower == "stw"
                || lower.starts_with("stw/");
            assert_eq!(
                message.contains("refs/stw/ is local state and never pushed"),
                is_stw,
                "{doc}"
            );
        }
    }
    for remote in ["refs/stw/x", "--mirror"] {
        let option = format!("--remote={remote}");
        assert_publish_refused(
            &fx,
            &bare,
            &["publish", &id, "--branch", "safe", &option],
            "unknown-remote",
            2,
        );
    }
    assert_eq!(git(&bare, &["for-each-ref"]), "");
}

#[test]
fn publish_without_branch_is_refused_even_with_a_published_fact() {
    let (fx, _dir, bare) = published_repo();
    let (id, ws) = named(&fx, "A slug must not be used");
    let head = commit(&ws, "one", "1\n", "one");
    for dry_run in [false, true] {
        let mut args = vec!["publish", &id];
        if dry_run {
            args.push("--dry-run");
        }
        let doc = assert_publish_refused(&fx, &bare, &args, "bad-branch", 2);
        assert!(
            doc["error"]["message"]
                .as_str()
                .unwrap()
                .contains("name the branch with --branch"),
            "{doc}"
        );
    }
    assert_eq!(git(&bare, &["for-each-ref"]), "");
    cleared(&fx, &id, &ws, &head, true);
    json(&fx.path, &["publish", &id, "--branch", "explicit"], 0);
    assert_eq!(
        git(
            &bare,
            &["for-each-ref", "--format=%(refname) %(objectname)"]
        ),
        format!("refs/heads/explicit {head}")
    );
    // The existing published branch is also not a default.
    commit(&ws, "two", "2\n", "two");
    for dry_run in [false, true] {
        let mut args = vec!["publish", &id];
        if dry_run {
            args.push("--dry-run");
        }
        assert_publish_refused(&fx, &bare, &args, "bad-branch", 2);
    }
}

#[test]
fn publish_refuses_stw_target_from_recorded_fact() {
    let (fx, _dir, bare) = published_repo();
    let (id, ws) = named(&fx, "x");
    let head = commit(&ws, "one", "1\n", "one");
    let reference = format!("refs/stw/changes/{id}/meta");
    let mut meta: serde_json::Value =
        serde_json::from_str(&git(&fx.path, &["cat-file", "blob", &reference])).unwrap();
    meta["facts"]
        .as_array_mut()
        .unwrap()
        .push(j!({"k":"published","remote":"origin","branch":"refs/stw/x","sha":head,"at":1}));
    let file = fx.path.join(".git/forged-meta.json");
    std::fs::write(&file, serde_json::to_vec(&meta).unwrap()).unwrap();
    let oid = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&fx.path, &["update-ref", &reference, &oid]);
    for args in [
        vec!["publish", &id, "--branch", "explicit"],
        vec!["publish", &id, "--branch", "explicit", "--dry-run"],
    ] {
        let doc = assert_publish_refused(&fx, &bare, &args, "bad-branch", 2);
        assert!(
            doc["error"]["message"]
                .as_str()
                .unwrap()
                .contains("refs/stw/ is local state and never pushed"),
            "{doc}"
        );
    }
    assert_eq!(git(&bare, &["for-each-ref"]), "");
}

#[test]
fn publish_refuses_hostile_push_config_before_writes() {
    for config in [
        "[remote \"origin\"]\n mirror = true\n",
        "[remote \"origin\"]\n push = +refs/stw/*:refs/stw/*\n",
        "[url \"file:///invalid\"]\n pushInsteadOf = unused\n",
    ] {
        let (fx, _dir, bare) = published_repo();
        let (id, ws) = named(&fx, "x");
        commit(&ws, "one", "1\n", "one");
        git_config(&fx, config);
        for dry_run in [false, true] {
            let mut args = vec!["publish", &id, "--branch", "explicit"];
            if dry_run {
                args.push("--dry-run");
            }
            assert_publish_refused(&fx, &bare, &args, "push-failed", 2);
        }
        assert_eq!(git(&bare, &["for-each-ref"]), "");
    }
}

#[test]
fn publish_uses_only_explicit_ref_under_push_default_and_pushurl() {
    let (fx, dir, bare) = published_repo();
    let fork = dir.path().join("push.git");
    git(&fx.path, &["init", "-q", "--bare", fork.to_str().unwrap()]);
    git_config(
        &fx,
        &format!(
            "[push]\n default = matching\n[remote \"origin\"]\n pushurl = {}\n",
            fork.display()
        ),
    );
    let (id, ws) = named(&fx, "x");
    let head = commit(&ws, "one", "1\n", "one");
    cleared(&fx, &id, &ws, &head, true);
    json(&fx.path, &["publish", &id, "--branch", "explicit"], 0);
    assert_eq!(git(&bare, &["for-each-ref"]), "");
    assert_eq!(
        git(
            &fork,
            &["for-each-ref", "--format=%(refname) %(objectname)"]
        ),
        format!("refs/heads/explicit {head}")
    );
}

/// An http server on a local port that answers every request with `401`, so that git asks its credential helper.
fn challenge_server() -> (u16, std::sync::Arc<std::sync::atomic::AtomicBool>) {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if flag.load(Ordering::SeqCst) {
                break;
            }
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(
                b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"t\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    (port, stop)
}

#[test]
fn the_push_gives_the_credential_helper_the_workspace_name_but_no_token() {
    use std::os::unix::fs::PermissionsExt;
    let (fx, dir, _bare) = published_repo();
    let (id, ws) = named(&fx, "x");
    let one = commit(&ws, "one", "1\n", "one");
    cleared(&fx, &id, &ws, &one, true);
    let (port, stop) = challenge_server();
    fx.set_origin_url(&format!("http://127.0.0.1:{port}/o/r.git"));
    // a helper in the user's global config, like `whr-gh-token`: it reads the workspace name from its environment
    let home = dir.path().join("home");
    std::fs::create_dir_all(home.join(".config/git")).unwrap();
    let seen = dir.path().join("seen");
    let helper = dir.path().join("helper.sh");
    std::fs::write(
        &helper,
        format!(
            "#!/bin/sh\ncat >/dev/null\n{{ echo \"name=${{WHR_WORKSPACE_NAME:-}}\"; echo \"token=${{GH_TOKEN:-}}\"; }} >> '{}'\n\
             printf 'username=u\\npassword=p\\n'\n",
            seen.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        home.join(".config/git/config"),
        format!("[credential]\n\thelper = !{}\n", helper.display()),
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("HOME", &home)
        // the host may set XDG_CONFIG_HOME (CI runners do), which hides `$HOME/.config/git/config`
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env_remove("GIT_CONFIG_GLOBAL")
        .env_remove("GIT_CONFIG_NOSYSTEM")
        .env("WHR_WORKSPACE_NAME", "the-workspace")
        .env("GH_TOKEN", "SECRET-VALUE")
        .stdin(std::process::Stdio::null())
        .args(["change", "publish", &id, "--branch", "explicit", "--json"])
        .env("STW_ACTOR", "script")
        .output()
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = std::net::TcpStream::connect(("127.0.0.1", port));
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let seen = std::fs::read_to_string(&seen).expect("the helper was not called");
    assert!(seen.contains("name=the-workspace\n"), "{seen}");
    assert!(
        seen.contains("token=\n"),
        "token reached the helper: {seen}"
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains("SECRET-VALUE"));
}

/// The push is refused by the lease: the exit code, the code, and the remote refs unchanged.
fn lease_rejected(
    fx: &Fx,
    bare: &std::path::Path,
    args: &[&str],
    code: &str,
    exit: i32,
) -> serde_json::Value {
    let remote_before = git(bare, &["for-each-ref"]);
    let doc = json(&fx.path, args, exit);
    assert_eq!(doc["error"]["code"], code, "{args:?}: {doc}");
    assert_eq!(git(bare, &["for-each-ref"]), remote_before);
    doc
}

/// A change with a commit pushed by hand to `ext` of the bare remote, and a newer commit after it.
fn change_with_foreign_branch() -> (Fx, tempfile::TempDir, PathBuf, String, String, String) {
    let (fx, dir, bare) = published_repo();
    let (id, ws) = named(&fx, "x");
    let old = commit(&ws, "one", "1\n", "one");
    git(
        &ws,
        &[
            "push",
            "-q",
            bare.to_str().unwrap(),
            &format!("{old}:refs/heads/ext"),
        ],
    );
    let new = commit(&ws, "two", "2\n", "two");
    cleared(&fx, &id, &ws, &new, true);
    (fx, dir, bare, id, old, new)
}

#[test]
fn expect_updates_an_existing_remote_branch_at_the_named_commit() {
    let (fx, _dir, bare, id, old, new) = change_with_foreign_branch();
    // without the option: the branch exists, the lease expects none
    lease_rejected(
        &fx,
        &bare,
        &["publish", &id, "--branch", "ext"],
        "lease-rejected",
        1,
    );
    assert_eq!(git(&bare, &["rev-parse", "ext"]), old);

    let doc = json(
        &fx.path,
        &[
            "publish",
            &id,
            "--branch",
            "ext",
            "--expect",
            &old,
            "--dry-run",
        ],
        0,
    );
    assert_eq!(doc["outcome"], "planned", "{doc}");
    assert_eq!(doc["expect"], old.as_str(), "{doc}");
    assert_eq!(doc["kind"], "update");
    assert_eq!(git(&bare, &["rev-parse", "ext"]), old);

    let doc = json(
        &fx.path,
        &["publish", &id, "--branch", "ext", "--expect", &old],
        0,
    );
    assert_eq!(doc["kind"], "update", "{doc}");
    assert_eq!(doc["expect"], old.as_str());
    assert_eq!(git(&bare, &["rev-parse", "ext"]), new);
}

#[test]
fn expect_with_another_commit_or_a_missing_branch_is_lease_rejected() {
    let (fx, _dir, bare, id, old, new) = change_with_foreign_branch();
    // the remote is at `old`; the caller believes it is at `new`
    let doc = lease_rejected(
        &fx,
        &bare,
        &["publish", &id, "--branch", "ext", "--expect", &new],
        "lease-rejected",
        1,
    );
    assert!(
        doc["error"]["message"].as_str().unwrap().contains(&new),
        "{doc}"
    );
    assert_eq!(git(&bare, &["rev-parse", "ext"]), old);
    // a branch the remote does not have: the lease holds there too
    lease_rejected(
        &fx,
        &bare,
        &["publish", &id, "--branch", "absent", "--expect", &old],
        "lease-rejected",
        1,
    );
    assert_eq!(
        git(&bare, &["for-each-ref", "--format=%(refname)"]),
        "refs/heads/ext"
    );
}

#[test]
fn expect_refuses_anything_but_a_full_lower_case_sha_before_anything() {
    let (fx, _dir, bare, id, old, _new) = change_with_foreign_branch();
    let upper = old.to_ascii_uppercase();
    for bad in ["", "abc", &old[..39], &format!("{old}0"), &upper, "main"] {
        for dry_run in [false, true] {
            let mut args = vec!["publish", &id, "--branch", "ext", "--expect", bad];
            if dry_run {
                args.push("--dry-run");
            }
            let out = stw(&fx.path, &[&args[..], &["--json"]].concat());
            let doc: serde_json::Value = serde_json::from_slice(&out.stdout)
                .unwrap_or_else(|e| panic!("{bad:?}: {e}: {out:?}"));
            assert_eq!(doc["error"]["code"], "bad-expect", "{bad:?}: {doc}");
            assert_ne!(out.status.code(), Some(0));
            assert_eq!(doc["writes"], j!([]), "{doc}");
        }
    }
    assert_eq!(git(&bare, &["rev-parse", "ext"]), old);
}

#[test]
fn without_expect_the_recorded_push_is_still_the_lease() {
    let (fx, _dir, bare) = published_repo();
    let (id, ws) = named(&fx, "x");
    let one = commit(&ws, "one", "1\n", "one");
    cleared(&fx, &id, &ws, &one, true);
    json(&fx.path, &["publish", &id, "--branch", "b"], 0);
    let two = commit(&ws, "two", "2\n", "two");
    cleared(&fx, &id, &ws, &two, false);
    let doc = json(&fx.path, &["publish", &id, "--branch", "b"], 0);
    assert_eq!(doc["kind"], "update", "{doc}");
    assert!(doc.get("expect").is_none(), "{doc}");
    assert_eq!(git(&bare, &["rev-parse", "b"]), two);
    // an explicit expectation replaces the recorded one: `one` is no longer there
    let three = commit(&ws, "three", "3\n", "three");
    cleared(&fx, &id, &ws, &three, false);
    lease_rejected(
        &fx,
        &bare,
        &["publish", &id, "--branch", "b", "--expect", &one],
        "lease-rejected",
        1,
    );
    json(
        &fx.path,
        &["publish", &id, "--branch", "b", "--expect", &two],
        0,
    );
    assert_eq!(git(&bare, &["rev-parse", "b"]), three);
}

#[test]
fn publish_needs_a_clear_of_the_exact_saved_head_and_sends_nothing_without() {
    let (fx, _dir, bare) = published_repo();
    let (id, ws) = named(&fx, "gate");
    let one = commit(&ws, "one", "1\n", "one");
    let publish = ["publish", id.as_str(), "--branch", "gate"];
    // never saved (a dirty worktree is not saved first), never reviewed
    std::fs::write(ws.join("stray"), "x\n").unwrap();
    let doc = json(&fx.path, &publish, 2);
    assert_eq!(doc["error"]["code"], "unsaved-commits", "{doc}");
    std::fs::remove_file(ws.join("stray")).unwrap();
    json(&fx.path, &["save", &id], 0);
    let doc = json(&fx.path, &publish, 2);
    assert_eq!(doc["error"]["code"], "review-required", "{doc}");
    let doc = json(&fx.path, &[publish.as_slice(), &["--dry-run"]].concat(), 2);
    assert_eq!(doc["error"]["code"], "review-required", "{doc}");
    // a request without a vote
    review(&fx, "author-1", &["start", &id], 0);
    let doc = json(&fx.path, &publish, 2);
    assert_eq!(doc["error"]["code"], "review-required", "{doc}");
    // the author's own vote is no independent review
    let why = fx.path.join("why.txt");
    std::fs::write(&why, "Checked the head.").unwrap();
    review(
        &fx,
        "author-1",
        &[
            "post",
            "--head",
            &one,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            why.to_str().unwrap(),
        ],
        0,
    );
    let doc = json(&fx.path, &publish, 2);
    assert_eq!(doc["error"]["code"], "review-required", "{doc}");
    assert_eq!(git(&bare, &["for-each-ref"]), "");
    let doc = json(&fx.path, &["show", &id], 0);
    assert_eq!(
        doc["data"]["change"]["published"],
        serde_json::Value::Null,
        "{doc}"
    );

    // CLEAR of the head, then a new head: the new head has none
    cleared(&fx, &id, &ws, &one, false);
    let two = commit(&ws, "two", "2\n", "two");
    json(&fx.path, &["save", &id], 0);
    let doc = json(&fx.path, &publish, 2);
    assert_eq!(doc["error"]["code"], "review-required", "{doc}");
    assert_eq!(git(&bare, &["for-each-ref"]), "");
    cleared(&fx, &id, &ws, &two, false);
    json(&fx.path, &publish, 0);
    assert_eq!(git(&bare, &["rev-parse", "gate"]), two);
}

#[test]
fn a_rejected_push_records_no_published_fact() {
    let (fx, _dir, _bare) = published_repo();
    git(&fx.path, &["push", "-q", "origin", "HEAD~1:refs/heads/x"]);
    let (id, ws) = named(&fx, "x");
    let one = commit(&ws, "one", "1\n", "one");
    cleared(&fx, &id, &ws, &one, true);
    let doc = json(&fx.path, &["publish", &id, "--branch", "x"], 1);
    assert_eq!(doc["error"]["code"], "lease-rejected", "{doc}");
    let doc = json(&fx.path, &["show", &id], 0);
    assert_eq!(
        doc["data"]["change"]["published"],
        serde_json::Value::Null,
        "{doc}"
    );
    assert_eq!(doc["data"]["change"]["status"], "open", "{doc}");
}

#[test]
fn a_landed_change_is_published_from_its_closed_record_and_stays_landed() {
    let (fx, _dir, bare) = published_repo();
    let (id, ws) = named(&fx, "landed work");
    let one = commit(&ws, "one", "1\n", "one");
    cleared(&fx, &id, &ws, &one, true);
    json(&fx.path, &["land", &id], 0);
    assert!(ws.is_dir());

    let doc = json(
        &fx.path,
        &["publish", &id, "--branch", "landed-work", "--dry-run"],
        0,
    );
    assert_eq!(doc["outcome"], "planned", "{doc}");
    assert_eq!(doc["sha"], one.as_str(), "{doc}");
    assert_eq!(git(&bare, &["for-each-ref"]), "");

    let doc = json(&fx.path, &["publish", &id, "--branch", "landed-work"], 0);
    assert_eq!(doc["kind"], "create", "{doc}");
    assert_eq!(git(&bare, &["rev-parse", "landed-work"]), one);
    // the fact lands in the closed record; the status stays
    let doc = json(&fx.path, &["show", &id], 0);
    assert_eq!(doc["data"]["change"]["status"], "landed", "{doc}");
    let fact = &doc["data"]["change"]["published"];
    assert_eq!(fact["remote"], "origin", "{doc}");
    assert_eq!(fact["branch"], "landed-work", "{doc}");
    assert_eq!(fact["commit"], one.as_str(), "{doc}");
    let out = stw(&fx.path, &["show", &id]);
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(
        shown.contains(&format!(
            "  published       origin/landed-work at {}",
            &one[..7]
        )),
        "{shown}"
    );
    assert!(!git(&fx.path, &["for-each-ref", "refs/stw/recovery"]).is_empty());
    assert_eq!(git(&fx.path, &["for-each-ref", "refs/stw/changes"]), "");

    // the lease is the recorded push: the same branch again is an update
    let doc = json(&fx.path, &["publish", &id, "--branch", "landed-work"], 0);
    assert_eq!(doc["kind"], "update", "{doc}");
    assert_eq!(
        json(&fx.path, &["show", &id], 0)["data"]["change"]["status"],
        "landed"
    );
}

#[test]
fn a_change_rebased_at_land_needs_review_of_the_landed_head() {
    let (fx, _dir, bare) = published_repo();
    let (id, ws) = named(&fx, "landed work");
    let old = commit(&ws, "work", "work\n", "work");
    cleared(&fx, &id, &ws, &old, true);
    commit(&fx.path, "upstream", "upstream\n", "upstream");
    let landed = json(&fx.path, &["land", &id], 0);
    assert_eq!(
        landed["data"]["items"][0]["changes"][0]["rebased"][0]["before"], old,
        "{landed}"
    );
    assert_ne!(git(&fx.path, &["rev-parse", "main"]), old);
    let refused = json(&fx.path, &["publish", &id, "--branch", "x"], 2);
    assert_eq!(refused["error"]["code"], "review-required", "{refused}");
    assert_eq!(git(&bare, &["for-each-ref"]), "");
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(shown["data"]["change"]["status"], "landed", "{shown}");
    assert_eq!(shown["data"]["change"]["published"], j!(null), "{shown}");
}

#[test]
fn a_landed_change_without_an_independent_clear_is_not_published() {
    let (fx, _dir, bare) = published_repo();
    let (id, ws) = named(&fx, "unreviewed");
    commit(&ws, "one", "1\n", "one");
    json(&ws, &["save", &id], 0);
    json(&fx.path, &["land", &id], 0);
    let doc = json(&fx.path, &["publish", &id, "--branch", "x"], 2);
    assert_eq!(doc["error"]["code"], "review-required", "{doc}");
    assert_eq!(git(&bare, &["for-each-ref"]), "");
    assert_eq!(
        json(&fx.path, &["show", &id], 0)["data"]["change"]["published"],
        j!(null)
    );
}

#[test]
fn an_abandoned_change_is_not_published() {
    let (fx, _dir, bare) = published_repo();
    let (id, ws) = named(&fx, "dropped");
    let one = commit(&ws, "one", "1\n", "one");
    cleared(&fx, &id, &ws, &one, true);
    json(&fx.path, &["abandon", &id], 0);
    let doc = json(&fx.path, &["publish", &id, "--branch", "x"], 2);
    assert_eq!(doc["error"]["code"], "change-abandoned", "{doc}");
    assert_eq!(
        doc["error"]["next"],
        format!("stw change reopen {id}"),
        "{doc}"
    );
    assert_eq!(git(&bare, &["for-each-ref"]), "");
}

#[test]
fn publish_refuses_the_default_and_integration_branches_before_anything_is_sent() {
    let (fx, dir, bare) = published_repo();
    let fork = dir.path().join("fork.git");
    git(&fx.path, &["init", "-q", "--bare", fork.to_str().unwrap()]);
    git(&fx.path, &["remote", "add", "fork", fork.to_str().unwrap()]);
    git(&fx.path, &["push", "-q", "origin", "main"]);
    let old = git(&bare, &["rev-parse", "main"]);
    let (id, ws) = named(&fx, "x");
    let head = commit(&ws, "one", "1\n", "one");
    cleared(&fx, &id, &ws, &head, true);
    let refused = |branch: &str, more: &[&str]| {
        for dry_run in [false, true] {
            let mut args = vec!["publish", &id, "--branch", branch];
            args.extend(more);
            if dry_run {
                args.push("--dry-run");
            }
            let doc = assert_publish_refused(&fx, &bare, &args, "default-branch", 2);
            let message = doc["error"]["message"].as_str().unwrap();
            assert!(message.contains("never writes"), "{doc}");
        }
    };
    // the lease that names the remote main would let the push replace it
    refused("main", &["--expect", &old]);
    for branch in ["main", "master", "Main", "MASTER"] {
        refused(branch, &[]);
    }
    // what origin/HEAD names, and what the HEAD of the chosen remote names
    git(
        &fx.path,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ],
    );
    git(
        &fx.path,
        &[
            "symbolic-ref",
            "refs/remotes/fork/HEAD",
            "refs/remotes/fork/release/next",
        ],
    );
    refused("trunk", &[]);
    refused("Trunk", &[]);
    refused("trunk", &["--remote", "fork"]);
    refused("release/next", &["--remote", "fork"]);
    assert_eq!(git(&fork, &["for-each-ref"]), "");
    assert_eq!(git(&bare, &["rev-parse", "main"]), old);
    // the default of another remote and a name that only contains one are ordinary branches
    for branch in ["release/next", "main-fix", "topic/main"] {
        json(&fx.path, &["publish", &id, "--branch", branch], 0);
        assert_eq!(git(&bare, &["rev-parse", branch]), head);
    }
}
