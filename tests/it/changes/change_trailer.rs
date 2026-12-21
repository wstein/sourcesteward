use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use super::change::{commit, fixture, gcommit, git, json, start, stw};

fn stage(ws: &Path, file: &str) {
    fs::write(ws.join(file), "content\n").unwrap();
    git(ws, &["add", "--", file]);
}

#[test]
fn authored_commits_amend_and_check_a_multi_commit_range() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    stage(&ws, "one");
    fs::write(ws.join("one"), "unstaged\n").unwrap();
    let first = json(&ws, &["commit", "-m", "one"], 0);
    assert_eq!(git(&ws, &["show", "HEAD:one"]), "content");
    assert_eq!(fs::read_to_string(ws.join("one")).unwrap(), "unstaged\n");
    assert_eq!(
        git(&ws, &["log", "-1", "--format=%B"]),
        format!("one\n\nStw-Id: {id}")
    );
    stage(&ws, "two");
    json(&ws, &["commit", &id, "-m", "two"], 0);
    let amended = json(&ws, &["commit", "--amend", "-m", "two revised"], 0);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    assert_eq!(amended["head"], head);
    assert_eq!(
        git(&ws, &["rev-parse", "HEAD^"]),
        first["head"].as_str().unwrap()
    );
    assert_eq!(
        git(&ws, &["log", "-1", "--format=%B"]),
        format!("two revised\n\nStw-Id: {id}")
    );
    let checked = json(&ws, &["check", "--base", &base], 0);
    assert_eq!(checked["head"], head);
    assert_eq!(checked["commits"], 2);
    assert_eq!(checked["writes"], serde_json::json!([]));
    let text = stw(&ws, &["check", "--base", &base]);
    assert!(text.status.success());
    assert_eq!(String::from_utf8(text.stdout).unwrap(), format!("{head}\n"));

    git(&ws, &["restore", "--", "one"]);
    let upstream = commit(&fx.path, "upstream", "upstream\n", "upstream");
    assert_eq!(
        json(&ws, &["check", "--base", &upstream], 1)["error"]["code"],
        "invalid-review-range"
    );
    git(&ws, &["rebase", "--onto", &upstream, &base]);
    let rebased = git(&ws, &["rev-parse", "HEAD"]);
    assert_ne!(rebased, head);
    assert_eq!(
        json(&ws, &["check", "--base", &upstream], 0)["head"],
        rebased
    );

    let clone = fx.path.join("clone");
    git(
        &fx.path,
        &[
            "clone",
            "--quiet",
            &ws.to_string_lossy(),
            &clone.to_string_lossy(),
        ],
    );
    assert_eq!(
        git(
            &clone,
            &["log", "-2", "--format=%(trailers:key=Stw-Id,valueonly)"]
        ),
        format!("{id}\n\n{id}")
    );
}

#[test]
fn refuses_foreign_worktree_imports_and_noncanonical_trailers() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    assert_eq!(
        json(&fx.path, &["commit", &id, "-m", "wrong place"], 1)["error"]["code"],
        "change-worktree-required"
    );
    stage(&ws, "one");
    for message in [
        format!("subject\n\nstw-id: {id}"),
        format!("subject\n\nStw-Id: {id}\nStw-Id: {id}"),
        format!("subject\n\nStw-Id: {id}\n\nbody"),
        "subject\n\nStw-Id: NOTTHISID000".into(),
    ] {
        assert_eq!(
            json(&ws, &["commit", "-m", &message], 1)["error"]["code"],
            "invalid-change-trailer"
        );
    }
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), base);
    let imported = gcommit(&ws, "import", "imported", "imported without trailer");
    assert_eq!(
        json(&ws, &["check", "--base", &base], 1)["error"]["code"],
        "invalid-change-trailer"
    );
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), imported);

    let marker = git(
        &ws,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "REVERT_HEAD",
        ],
    );
    fs::write(marker, format!("{base}\n")).unwrap();
    assert_eq!(
        json(&ws, &["commit", "-m", "operation active"], 1)["error"]["code"],
        "operation-in-progress"
    );
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), imported);
}

#[test]
fn runs_commit_msg_hook_and_reports_invalid_new_head_without_resetting() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let hook = fx.path.join(".git/hooks/commit-msg");
    fs::write(
        &hook,
        format!("#!/bin/sh\ngrep -qx 'Stw-Id: {id}' \"$1\"\n"),
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    stage(&ws, "one");
    let first = json(&ws, &["commit", "-m", "one"], 0);

    fs::write(&hook, "#!/bin/sh\nprintf 'rewritten by hook\\n' > \"$1\"\n").unwrap();
    stage(&ws, "two");
    let invalid = json(&ws, &["commit", "-m", "two"], 1);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    assert_ne!(head, first["head"].as_str().unwrap());
    assert_eq!(invalid["error"]["code"], "invalid-change-trailer");
    assert!(invalid["error"]["message"]
        .as_str()
        .unwrap()
        .contains(&head));
    assert_ne!(invalid["writes"], serde_json::json!([]));
}

#[test]
fn rejects_a_head_that_moves_during_review() {
    use super::change::{fake_git, json_with_path, real_git};

    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (_, ws) = start(&fx.path);
    stage(&ws, "one");
    json(&ws, &["commit", "-m", "one"], 0);
    let shim = fx.path.join("shim");
    fs::create_dir(&shim).unwrap();
    let git_exe = real_git();
    let path = fake_git(
        &shim,
        &format!(
            "case \"$*\" in *interpret-trailers*) '{}' update-ref --no-deref HEAD '{}' || exit 99;; esac",
            git_exe.display(),
            base
        ),
    );
    let report = json_with_path(&ws, &["check", "--base", &base], &path, 1);
    assert_eq!(report["error"]["code"], "worktree-head-moved");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), base);
}

#[test]
fn uses_git_signing_configuration() {
    use super::change::git_config;
    use std::process::Command;

    let fx = fixture();
    let (_, ws) = start(&fx.path);
    let signing_key = fx.path.join("disposable-signing-key");
    let keygen = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&signing_key)
        .output()
        .unwrap();
    assert!(keygen.status.success(), "{keygen:?}");
    git_config(
        &fx,
        &format!(
            "\n[commit]\n\tgpgSign = true\n[gpg]\n\tformat = ssh\n[user]\n\tsigningKey = {}\n",
            signing_key.display()
        ),
    );
    stage(&ws, "one");
    json(&ws, &["commit", "-m", "one"], 0);
    let signed = git(&ws, &["cat-file", "commit", "HEAD"]);
    assert!(signed.contains("gpgsig -----BEGIN SSH SIGNATURE-----"));
}

#[test]
fn amend_adds_a_missing_trailer_to_the_head_and_keeps_other_trailers() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    gcommit(&ws, "import", "imported", "imported without trailer");
    assert_eq!(
        json(&ws, &["check", "--base", &base], 1)["error"]["code"],
        "invalid-change-trailer"
    );
    let message = "fixed\n\nGoal.\n\nCo-Authored-By: A <a@example.org>\nUser-visible: one sentence";
    let amended = json(&ws, &["commit", "--amend", "-m", message], 0);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    assert_eq!(amended["head"], head);
    assert_eq!(git(&ws, &["rev-parse", "HEAD^"]), base);
    assert_eq!(
        git(&ws, &["log", "-1", "--format=%B"]),
        format!(
            "fixed\n\nGoal.\n\nCo-Authored-By: A <a@example.org>\nUser-visible: one sentence\nStw-Id: {id}"
        )
    );
    assert_eq!(json(&ws, &["check", "--base", &base], 0)["head"], head);

    let again = json(&ws, &["commit", "--amend", "-m", "fixed again"], 0);
    assert_eq!(again["head"], git(&ws, &["rev-parse", "HEAD"]));
    assert_eq!(
        git(&ws, &["log", "-1", "--format=%B"]),
        format!("fixed again\n\nStw-Id: {id}")
    );
    assert_eq!(
        git(
            &ws,
            &["log", "-1", "--format=%(trailers:key=Stw-Id,valueonly)"]
        ),
        id
    );
}

#[test]
fn amend_refuses_a_head_with_a_foreign_trailer_and_leaves_it() {
    let fx = fixture();
    let (_id, ws) = start(&fx.path);
    let foreign = gcommit(
        &ws,
        "import",
        "imported",
        "imported\n\nStw-Id: NOTTHISID000",
    );
    let refused = json(&ws, &["commit", "--amend", "-m", "replaced"], 1);
    assert_eq!(refused["error"]["code"], "invalid-change-trailer");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), foreign);
}

#[test]
fn amend_refuses_a_head_that_is_the_base_or_not_above_it() {
    let fx = fixture();
    let (_id, ws) = start(&fx.path);
    let base = git(&ws, &["rev-parse", "HEAD"]);
    let refused = json(&ws, &["commit", "--amend", "-m", "rewrites the base"], 1);
    assert_eq!(refused["error"]["code"], "amend-outside-change");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), base);

    let tree = git(&ws, &["rev-parse", "HEAD^{tree}"]);
    let other = git(&ws, &["commit-tree", &tree, "-m", "unrelated root"]);
    git(&ws, &["checkout", "--quiet", "--detach", &other]);
    let refused = json(&ws, &["commit", "--amend", "-m", "not mine"], 1);
    assert_eq!(refused["error"]["code"], "amend-outside-change");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), other);
}
