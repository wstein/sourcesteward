use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

use crate::common::Fx;

fn git(repo: &Path, args: &[&str]) -> String {
    let result = Command::new("git")
        .current_dir(repo)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["-c", "maintenance.auto=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{:?}: {:?}", args, result);
    String::from_utf8(result.stdout).unwrap()
}

fn fixture() -> Fx {
    let fx = Fx::new();
    for (path, bytes) in [
        ("mixed", "head\n"),
        ("staged-delete", "staged\n"),
        ("unstaged-delete", "unstaged\n"),
        (".gitignore", "ignored\n"),
    ] {
        fs::write(fx.path.join(path), bytes).unwrap();
    }
    git(&fx.path, &["add", "-A"]);
    git(&fx.path, &["commit", "-m", "fixture"]);
    fs::write(fx.path.join("mixed"), "index\n").unwrap();
    fs::write(fx.path.join("staged-new"), "new\n").unwrap();
    git(&fx.path, &["add", "--", "mixed", "staged-new"]);
    git(&fx.path, &["rm", "--", "staged-delete"]);
    for (path, bytes) in [
        ("mixed", "worktree\n"),
        ("selected file", "selected\n"),
        ("ignored", "ignored\n"),
        ("omitted", "omitted\n"),
    ] {
        fs::write(fx.path.join(path), bytes).unwrap();
    }
    fs::remove_file(fx.path.join("unstaged-delete")).unwrap();
    fx
}

fn command(repo: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_stw"));
    cmd.current_dir(repo).stdin(Stdio::null()).arg("worktree");
    cmd.args(args).arg("--json");
    cmd
}

fn document(result: Output, exit: i32) -> Value {
    assert_eq!(result.status.code(), Some(exit), "{result:?}");
    let doc: Value = serde_json::from_slice(&result.stdout).unwrap();
    if doc["schema_version"] == 5 {
        validate_checkpoint_schema(&doc);
        let mut payload = if doc["command"] == "worktree inspect" {
            doc["data"].clone()
        } else {
            doc["data"]["items"][0].clone()
        };
        if !doc["error"].is_null() {
            if payload.is_null() {
                payload = serde_json::json!({});
            }
            payload["blocker"] = doc["error"]["message"].clone();
        }
        payload
    } else {
        assert_eq!(doc["schema_version"], 2);
        doc
    }
}

fn validate_checkpoint_schema(doc: &Value) {
    let command = doc["command"].as_str().unwrap();
    let schema = stw_model::schema::checkpoint_output(command, true);
    let validator = jsonschema::validator_for(&schema).unwrap();
    let errors: Vec<_> = validator.iter_errors(doc).map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "{errors:?}\n{doc}");
}

fn run(repo: &Path, args: &[&str], exit: i32) -> Value {
    document(command(repo, args).output().unwrap(), exit)
}

fn save(repo: &Path) -> String {
    let doc = run(
        repo,
        &["checkpoint", "--task", "demo", "--include", "selected file"],
        0,
    );
    assert_eq!(doc["published"], true);
    doc["checkpoint"].as_str().unwrap().to_owned()
}

fn apply(repo: &Path, plan: &Path, include: &str, exit: i32) -> Value {
    run(
        repo,
        &[
            "checkpoint",
            "--task",
            "demo",
            "--include",
            include,
            "--apply-plan",
            plan.to_str().unwrap(),
        ],
        exit,
    )
}

#[test]
fn checkpoint_inspect_resume_schema5_preserves_the_plan_and_facts() {
    fn raw(repo: &Path, args: &[&str], exit: i32) -> Value {
        let out = command(repo, args).output().unwrap();
        assert_eq!(out.status.code(), Some(exit), "{out:?}");
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        if doc["schema_version"] == 5 {
            validate_checkpoint_schema(&doc);
        }
        doc
    }
    let fx = fixture();
    let plan = raw(
        &fx.path,
        &[
            "checkpoint",
            "--task",
            "demo",
            "--include",
            "selected file",
            "--plan",
        ],
        0,
    );
    assert_eq!(plan["schema_version"], 5);
    assert_eq!(plan["command"], "worktree checkpoint");
    assert_eq!(plan["outcome"], "planned");
    assert_eq!(plan["writes"], serde_json::json!([]));
    let item = &plan["data"]["items"][0];
    assert_eq!(item["repo"], ".");
    assert_eq!(item["dry_run"], true);
    assert!(item.get("next").is_none());
    assert!(plan["next"][0]["command"]
        .as_str()
        .unwrap()
        .starts_with("stw worktree checkpoint --task demo"));
    assert!(plan["next"][0]["command"]
        .as_str()
        .unwrap()
        .contains("--include 'selected file'"));
    assert!(plan["next"][0]["command"]
        .as_str()
        .unwrap()
        .contains("--apply-plan"));
    assert!(!plan["next"][0]["why"].as_str().unwrap().is_empty());
    assert_eq!(item["changes"], serde_json::json!([]));
    assert_eq!(item["published"], false);
    assert_eq!(item["omitted"], serde_json::json!(["ignored", "omitted"]));
    let file = fx.path.with_file_name("v5-plan.json");
    fs::write(&file, serde_json::to_vec(&item["plan"]).unwrap()).unwrap();
    let applied = raw(
        &fx.path,
        &[
            "checkpoint",
            "--task",
            "demo",
            "--include",
            "selected file",
            "--apply-plan",
            file.to_str().unwrap(),
        ],
        0,
    );
    assert_eq!(applied["outcome"], "done");
    assert_eq!(
        applied["writes"],
        serde_json::json!(["objects", "local-ref"])
    );
    assert_eq!(applied["data"]["items"][0]["dry_run"], false);
    assert_eq!(applied["data"]["items"][0]["published"], true);
    let id = applied["data"]["items"][0]["checkpoint"].as_str().unwrap();
    let inspected = raw(&fx.path, &["inspect", "--task", "demo"], 0);
    assert_eq!(inspected["schema_version"], 5);
    assert_eq!(inspected["outcome"], "shown");
    assert_eq!(inspected["data"]["repo"], ".");
    assert_eq!(inspected["data"]["checkpoint"], id);
    for doc in [&inspected, &applied] {
        assert_eq!(
            doc["next"][0]["command"],
            format!("stw worktree resume {id} DESTINATION")
        );
        assert!(!doc["next"][0]["why"].as_str().unwrap().is_empty());
    }
    assert!(inspected["data"].get("next").is_none());
    let dest = fx.path.with_file_name("v5-resumed");
    let resumed = raw(&fx.path, &["resume", id, dest.to_str().unwrap()], 0);
    assert_eq!(resumed["schema_version"], 5);
    assert_eq!(resumed["outcome"], "done");
    assert_eq!(resumed["writes"], serde_json::json!(["file", "worktree"]));
    assert_eq!(resumed["data"]["items"][0]["restored"], true);
    let refused = raw(&fx.path, &["resume", id, dest.to_str().unwrap()], 2);
    assert_eq!(refused["schema_version"], 5);
    assert_eq!(refused["outcome"], "refused");
    assert!(refused["data"].is_null());
    assert_eq!(refused["writes"], serde_json::json!([]));
    assert!(refused["error"]["message"]
        .as_str()
        .unwrap()
        .contains("occupied"));
}

#[test]
fn a_saved_plan_refuses_changed_selection_base_or_ref_before_writing_objects() {
    for changed in ["selection", "base", "ref"] {
        let fx = fixture();
        let previous = save(&fx.path);
        let report = run(
            &fx.path,
            &[
                "checkpoint",
                "--task",
                "demo",
                "--include",
                "selected file",
                "--plan",
            ],
            0,
        );
        let path = fx.path.with_file_name("plan.json");
        fs::write(&path, serde_json::to_vec(&report["plan"]).unwrap()).unwrap();

        let mut include = "selected file";
        let mut expected = previous;
        match changed {
            "selection" => include = "omitted",
            "base" => {
                git(&fx.path, &["commit", "-m", "change base"]);
            }
            "ref" => {
                fs::write(fx.path.join("mixed"), "winner\n").unwrap();
                let winner = save(&fx.path);
                assert_ne!(winner, expected);
                expected = winner;
            }
            _ => unreachable!(),
        }
        let objects_before = git(&fx.path, &["count-objects", "-v"]);
        let refused = apply(&fx.path, &path, include, 2);
        assert!(refused["published"].is_null(), "{changed}");
        assert!(refused["checkpoint"].is_null(), "{changed}");
        assert!(refused["blocker"].as_str().is_some(), "{changed}");
        assert_eq!(git(&fx.path, &["count-objects", "-v"]), objects_before);
        let inspect = run(&fx.path, &["inspect", "--task", "demo"], 0);
        assert_eq!(inspect["checkpoint"], expected, "{changed}");
    }
}

#[test]
fn plan_and_resume_preserve_the_selected_worktree_state() {
    let fx = fixture();
    let index_path = fx.path.join(".git/index");
    let before = fs::read(&index_path).unwrap();
    let objects_before = git(&fx.path, &["count-objects", "-v"]);
    let plan = run(
        &fx.path,
        &[
            "checkpoint",
            "--task",
            "demo",
            "--include",
            "selected file",
            "--plan",
        ],
        0,
    );
    assert_eq!(plan["published"], false);
    assert_eq!(plan["omitted"], serde_json::json!(["ignored", "omitted"]));
    assert_eq!(git(&fx.path, &["count-objects", "-v"]), objects_before);
    assert!(!fx.path.join(".git/refs/stw/tasks/demo").exists());

    let path = fx.path.with_file_name("plan.json");
    fs::write(&path, serde_json::to_vec(&plan["plan"]).unwrap()).unwrap();
    let applied = apply(&fx.path, &path, "selected file", 0);
    assert_eq!(applied["published"], true);
    let id = applied["checkpoint"].as_str().unwrap().to_owned();
    assert_eq!(fs::read(index_path).unwrap(), before);
    assert_eq!(
        fs::read_to_string(fx.path.join("mixed")).unwrap(),
        "worktree\n"
    );
    let inspect = run(&fx.path, &["inspect", "--task", "demo"], 0);
    assert_eq!(inspect["checkpoint"], id);

    let dest = fx.path.with_file_name("resumed");
    let dest_str = dest.to_str().unwrap();
    assert_eq!(
        run(&fx.path, &["resume", &id, dest_str], 0)["restored"],
        true
    );
    for args in [
        &["rev-parse", "HEAD"][..],
        &["ls-files", "--stage", "-z"],
        &["diff", "--cached", "--binary"],
        &["diff", "--binary"],
    ] {
        assert_eq!(git(&fx.path, args), git(&dest, args), "{args:?}");
    }
    assert_eq!(
        git(&dest, &["ls-files", "--others", "--exclude-standard", "-z"]),
        "selected file\0"
    );
    assert_eq!(
        fs::read_to_string(dest.join("selected file")).unwrap(),
        "selected\n"
    );
    for path in ["ignored", "omitted", "staged-delete", "unstaged-delete"] {
        assert!(!dest.join(path).exists());
    }
    let refusal = run(&fx.path, &["resume", &id, dest_str], 2);
    assert_eq!(refusal["blocker"], "destination is occupied");
}

#[test]
fn publication_is_the_boundary_after_process_death() {
    let fx = fixture();
    let original = save(&fx.path);
    fs::write(fx.path.join("mixed"), "later\n").unwrap();
    let shim = fx.path.with_file_name("bin");
    fs::create_dir(&shim).unwrap();
    let script = shim.join("git");
    // Stop the STW parent just before or after real Git publishes the task ref.
    fs::write(
        &script,
        r#"#!/bin/sh
for arg do
    if [ "$arg" = update-ref ]; then
        if [ "$STW_TEST_POINT" = after ]; then "$STW_REAL_GIT" "$@" || exit; fi
        kill -KILL "$PPID"
        exit 0
    fi
done
exec "$STW_REAL_GIT" "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let old_path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&old_path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .unwrap();
    let path = std::env::join_paths(std::iter::once(shim).chain(std::env::split_paths(&old_path)))
        .unwrap();

    for (point, expected) in [("before", "worktree\n"), ("after", "later\n")] {
        // Pass test controls in the wrapper itself. The runner intentionally scrubs arbitrary variables.
        let template = fs::read_to_string(&script).unwrap();
        let configured = template
            .replace("$STW_TEST_POINT", point)
            .replace("$STW_REAL_GIT", real.to_str().unwrap());
        let wrapped = fx.path.with_file_name(point);
        fs::create_dir(&wrapped).unwrap();
        let executable = wrapped.join("git");
        fs::write(&executable, configured).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let path =
            std::env::join_paths(std::iter::once(wrapped).chain(std::env::split_paths(&path)))
                .unwrap();
        let killed = command(&fx.path, &["checkpoint", "--task", "demo"])
            .env("PATH", path)
            .output()
            .unwrap();
        assert_eq!(killed.status.signal(), Some(9), "{killed:?}");
        let inspect = run(&fx.path, &["inspect", "--task", "demo"], 0);
        let current = inspect["checkpoint"].as_str().unwrap();
        assert_eq!(current == original, point == "before");
        let dest = fx.path.with_file_name(format!("restored-{point}"));
        run(&fx.path, &["resume", current, dest.to_str().unwrap()], 0);
        assert_eq!(fs::read_to_string(dest.join("mixed")).unwrap(), expected);
    }
    let winner = run(&fx.path, &["inspect", "--task", "demo"], 0)["checkpoint"]
        .as_str()
        .unwrap()
        .to_owned();
    let task_ref = "refs/stw/tasks/demo";
    git(&fx.path, &["update-ref", task_ref, &original, &winner]);
    let plan = run(&fx.path, &["checkpoint", "--task", "demo", "--plan"], 0);
    let plan_file = fx.path.with_file_name("race-plan.json");
    fs::write(&plan_file, serde_json::to_vec(&plan["plan"]).unwrap()).unwrap();
    // Simulate another writer at the boundary after plan validation and capture.
    fs::write(
        &script,
        format!(
            r#"#!/bin/sh
for arg do
    if [ "$arg" = update-ref ]; then
        "{real}" update-ref "{task_ref}" "{winner}" "{original}" || exit
        break
    fi
done
exec "{real}" "$@"
"#,
            real = real.display()
        ),
    )
    .unwrap();
    let result = command(
        &fx.path,
        &[
            "checkpoint",
            "--task",
            "demo",
            "--apply-plan",
            plan_file.to_str().unwrap(),
        ],
    )
    .env("PATH", path)
    .output()
    .unwrap();
    let wire: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(wire["outcome"], "failed");
    assert_eq!(wire["writes"], serde_json::json!(["objects"]));
    assert_eq!(wire["data"]["items"][0]["published"], false);
    assert_eq!(wire["data"]["items"][0]["checkpoint"], winner);
    let refused = document(result, 1);
    assert_eq!(refused["published"], false);
    assert_eq!(refused["checkpoint"], winner);
    assert_eq!(git(&fx.path, &["rev-parse", task_ref]).trim(), winner);
}

#[test]
fn refused_and_incomplete_operations_are_non_destructive() {
    let fx = fixture();
    let id = save(&fx.path);
    git(&fx.path, &["update-index", "--assume-unchanged", "mixed"]);
    let refused = run(&fx.path, &["checkpoint", "--task", "demo"], 2);
    assert!(refused["published"].is_null());
    assert!(refused["checkpoint"].is_null());
    assert_eq!(
        git(&fx.path, &["rev-parse", "refs/stw/tasks/demo"]).trim(),
        id
    );
    let dest = fx.path.with_file_name("incomplete");
    let marker = dest.with_extension("stw-handoff-incomplete");
    fs::write(&marker, "marker left by an interrupted process").unwrap();
    let retry = run(&fx.path, &["resume", &id, dest.to_str().unwrap()], 2);
    assert!(retry["incomplete"].is_null());
    assert!(retry["restored"].is_null());
    assert!(retry["blocker"].as_str().unwrap().contains("incomplete"));
    assert!(!dest.exists());
    assert_eq!(
        fs::read_to_string(marker).unwrap(),
        "marker left by an interrupted process"
    );
    assert_eq!(
        run(&fx.path, &["inspect", "--task", "demo"], 0)["checkpoint"],
        id
    );
}

#[test]
fn a_linked_worktree_can_checkpoint_and_handoff_again() {
    let fx = fixture();
    let first = save(&fx.path);
    let source = fx.path.with_file_name("linked-source");
    run(&fx.path, &["resume", &first, source.to_str().unwrap()], 0);
    fs::write(source.join("mixed"), "linked edit\n").unwrap();
    let next = save(&source);
    assert_ne!(first, next);
    assert_eq!(
        run(&fx.path, &["inspect", "--task", "demo"], 0)["checkpoint"],
        next
    );
    let destination = fx.path.with_file_name("linked-destination");
    run(
        &source,
        &["resume", &next, destination.to_str().unwrap()],
        0,
    );
    assert_eq!(git(&destination, &["show", ":mixed"]), "index\n");
    assert_eq!(
        fs::read_to_string(destination.join("mixed")).unwrap(),
        "linked edit\n"
    );
    assert_eq!(
        fs::read_to_string(fx.path.join("mixed")).unwrap(),
        "worktree\n"
    );
}

#[test]
fn capture_rereads_content_when_the_index_stat_cache_matches() {
    let fx = fixture();
    // With ctime ignored, preserve the size and staged mtime exactly. A copied
    // index can then make Git believe the new content is already staged.
    git(&fx.path, &["config", "--local", "core.trustctime", "false"]);
    let mixed = fx.path.join("mixed");
    fs::write(&mixed, "index\n").unwrap();
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let file = fs::File::options().write(true).open(&mixed).unwrap();
    let times = fs::FileTimes::new().set_modified(old);
    file.set_times(times).unwrap();
    git(&fx.path, &["add", "--", "mixed"]);
    fs::write(&mixed, "later\n").unwrap();
    file.set_times(times).unwrap();
    let id = save(&fx.path);
    let dest = fx.path.with_file_name("same-stat-resume");
    run(&fx.path, &["resume", &id, dest.to_str().unwrap()], 0);
    assert_eq!(git(&dest, &["show", ":mixed"]), "index\n");
    assert_eq!(fs::read_to_string(dest.join("mixed")).unwrap(), "later\n");
}

#[test]
fn retirement_plan_compares_both_layers_and_reports_uncaptured_paths() {
    let fx = fixture();
    let root = &fx.path;
    fs::remove_file(root.join("ignored")).unwrap();
    let checkpoint = save(root);
    let base = git(root, &["rev-parse", "HEAD"]);
    let preview = || run(root, &["retirement-plan", "--task", "demo"], 0);

    let without_remote = preview();
    assert_eq!(
        without_remote["local_commits"],
        serde_json::json!([base.trim()])
    );
    assert_eq!(
        without_remote["worktree_changes"],
        serde_json::json!(["omitted"])
    );
    assert_eq!(without_remote["ready"], false);

    git(
        root,
        &["update-ref", "refs/remotes/upstream/main", base.trim()],
    );
    fs::remove_file(root.join("omitted")).unwrap();
    let ready = preview();
    assert_eq!(ready["checkpoint"], checkpoint);
    assert_eq!(ready["head"], base.trim());
    assert_eq!(ready["base"], base.trim());
    assert_eq!(ready["ready"], true, "{ready}");
    for field in [
        "index_changes",
        "worktree_changes",
        "local_commits",
        "ignored",
        "operations",
    ] {
        assert_eq!(ready[field], serde_json::json!([]), "{field}");
    }

    git(root, &["config", "core.fileMode", "false"]);
    fs::set_permissions(root.join("staged-new"), fs::Permissions::from_mode(0o755)).unwrap();
    let mode_change = preview();
    assert_eq!(
        mode_change["worktree_changes"],
        serde_json::json!(["staged-new"])
    );
    assert_eq!(mode_change["ready"], false);

    fs::write(root.join("mixed"), "new staged\n").unwrap();
    git(root, &["add", "mixed"]);
    git(root, &["commit", "-m", "later local commit"]);
    fs::remove_file(root.join("selected file")).unwrap();
    fs::write(root.join("new\npath"), "new untracked\n").unwrap();
    fs::write(root.join("ignored"), "local ignored\n").unwrap();

    let index_before = fs::read(root.join(".git/index")).unwrap();
    let refs_before = git(root, &["show-ref", "--head"]);
    let objects_before = git(root, &["count-objects", "-v"]);
    let blocked = preview();
    assert_eq!(blocked["checkpoint"], checkpoint);
    assert_eq!(blocked["ready"], false);
    assert_eq!(blocked["index_changes"], serde_json::json!(["mixed"]));
    assert_eq!(
        blocked["worktree_changes"],
        serde_json::json!(["mixed", "new\npath", "selected file", "staged-new"])
    );
    assert_eq!(blocked["ignored"], serde_json::json!(["ignored"]));
    assert_eq!(
        blocked["local_commits"],
        serde_json::json!([blocked["head"]])
    );
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index_before);
    assert_eq!(git(root, &["show-ref", "--head"]), refs_before);
    assert_eq!(git(root, &["count-objects", "-v"]), objects_before);
    assert_eq!(
        fs::read_to_string(root.join("mixed")).unwrap(),
        "new staged\n"
    );
}

#[test]
fn retirement_plan_reports_an_unmerged_index_and_ignored_captured_file() {
    let fx = fixture();
    let root = &fx.path;
    save(root);
    let base = git(root, &["rev-parse", "HEAD"]);
    git(
        root,
        &["update-ref", "refs/remotes/origin/main", base.trim()],
    );
    fs::remove_file(root.join("omitted")).unwrap();
    fs::remove_file(root.join("ignored")).unwrap();
    fs::create_dir_all(root.join(".git/info")).unwrap();
    fs::write(root.join(".git/info/exclude"), "/selected file\n").unwrap();
    fs::write(root.join(".git/MERGE_HEAD"), &base).unwrap();
    let blob = git(root, &["rev-parse", "HEAD:mixed"]);
    let mut update = Command::new("git")
        .current_dir(root)
        .args(["update-index", "--index-info"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    let zero = "0".repeat(40);
    write!(
        update.stdin.take().unwrap(),
        "0 {zero}\tmixed\n100644 {} 2\tmixed\n",
        blob.trim()
    )
    .unwrap();
    assert!(update.wait().unwrap().success());
    let before = fs::read(root.join(".git/index")).unwrap();

    let report = run(root, &["retirement-plan", "--task", "demo"], 0);
    assert_eq!(report["ready"], false);
    assert_eq!(report["index_changes"], serde_json::json!(["mixed"]));
    assert_eq!(report["ignored"], serde_json::json!(["selected file"]));
    assert_eq!(report["operations"], serde_json::json!(["merge"]));
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), before);
}

#[test]
fn add_plan_leaves_source_intact_and_apply_checks_out_the_saved_commit() {
    let fx = fixture();
    let root = &fx.path;
    let target = root.with_file_name("new worktree");
    let source_index = root.join(".git/index");
    let base = fx.repo().head_id().unwrap().detach();
    let base_text = base.to_string();
    git(root, &["branch", "named-base"]);
    let snapshot = || {
        [
            git(root, &["show-ref"]),
            git(root, &["worktree", "list", "--porcelain"]),
            git(root, &["count-objects", "-v"]),
        ]
    };
    let before = snapshot();
    let index_before = fs::read(&source_index).unwrap();
    let report = run(
        root,
        &["add-plan", "named-base", target.to_str().unwrap()],
        0,
    );
    let plan = &report["plan"];
    assert_eq!(plan["base"], base_text);
    assert_eq!(plan["revision"], "named-base");
    let canonical_target = root.canonicalize().unwrap().with_file_name("new worktree");
    assert_eq!(plan["destination"], canonical_target.to_str().unwrap());
    assert!(!target.exists());
    assert_eq!(snapshot(), before);
    assert_eq!(fs::read(&source_index).unwrap(), index_before);

    let moved = fx.commit(
        Some(base),
        &[("mixed", Some("later commit\n"))],
        "Move branch",
    );
    git(root, &["branch", "-f", "named-base", &moved.to_string()]);
    let refs_before = git(root, &["show-ref", "--head"]);
    let plan_path = root.with_file_name("plan.json");
    fs::write(&plan_path, serde_json::to_vec(plan).unwrap()).unwrap();
    let report = run(root, &["add-apply", plan_path.to_str().unwrap()], 0);
    assert_eq!(report["base"], base_text);
    assert_eq!(report["created"], true);
    assert_eq!(report["tip_drift"], true);
    assert_eq!(report["revision"], "named-base");
    assert_eq!(report["revision_tip"], moved.to_string());
    assert_eq!(report["pinned_base"], base_text);
    let notices = report["notices"].as_array().expect("notices");
    assert_eq!(notices.len(), 1);
    let notice = notices[0].as_str().unwrap();
    assert!(
        notice.contains(&format!("revision named-base now points to {moved}"))
            && notice.contains(&format!("applying pinned base {base_text}")),
        "{notice}"
    );
    assert_eq!(git(&target, &["rev-parse", "HEAD"]).trim(), base_text);
    assert_eq!(
        git(&target, &["status", "--porcelain", "--branch"]),
        "## HEAD (no branch)\n"
    );
    assert_eq!(fs::read_to_string(target.join("mixed")).unwrap(), "head\n");
    assert!(git(root, &["worktree", "list", "--porcelain"]).contains("detached\n"));
    assert_eq!(git(root, &["show-ref", "--head"]), refs_before);
    assert_eq!(fs::read(&source_index).unwrap(), index_before);
    assert_eq!(
        fs::read_to_string(root.join("mixed")).unwrap(),
        "worktree\n"
    );
}

#[test]
fn add_apply_surfaces_tip_drift_and_keeps_pinned_base() {
    let fx = fixture();
    let root = &fx.path;
    let target = root.with_file_name("drift worktree");
    let base = fx.repo().head_id().unwrap().detach();
    let base_text = base.to_string();
    git(root, &["branch", "topic"]);
    let report = run(root, &["add-plan", "topic", target.to_str().unwrap()], 0);
    let plan = report["plan"].clone();
    let later = fx.commit(Some(base), &[("mixed", Some("ahead\n"))], "ahead");
    git(root, &["branch", "-f", "topic", &later.to_string()]);
    let plan_path = root.with_file_name("drift-plan.json");
    fs::write(&plan_path, serde_json::to_vec(&plan).unwrap()).unwrap();
    let report = run(root, &["add-apply", plan_path.to_str().unwrap()], 0);
    assert_eq!(report["outcome"], "ok");
    assert_eq!(report["tip_drift"], true);
    assert_eq!(report["base"], base_text);
    assert_eq!(git(&target, &["rev-parse", "HEAD"]).trim(), base_text);
    assert_ne!(
        git(&target, &["rev-parse", "HEAD"]).trim(),
        later.to_string()
    );
}

#[test]
fn add_apply_reports_no_drift_when_the_revision_still_resolves_to_the_pin() {
    let fx = fixture();
    let root = &fx.path;
    let target = root.with_file_name("steady worktree");
    git(root, &["branch", "steady"]);
    let report = run(root, &["add-plan", "steady", target.to_str().unwrap()], 0);
    let plan_path = root.with_file_name("steady-plan.json");
    fs::write(&plan_path, serde_json::to_vec(&report["plan"]).unwrap()).unwrap();
    let report = run(root, &["add-apply", plan_path.to_str().unwrap()], 0);
    assert_eq!(report["created"], true);
    assert_eq!(report["tip_drift"], false);
    assert!(report.get("notices").is_none());
    assert!(report.get("revision_tip").is_none());
}

#[test]
fn add_apply_notices_a_revision_that_no_longer_resolves() {
    let fx = fixture();
    let root = &fx.path;
    let target = root.with_file_name("gone worktree");
    let base_text = fx.repo().head_id().unwrap().to_string();
    git(root, &["branch", "short-lived"]);
    let report = run(
        root,
        &["add-plan", "short-lived", target.to_str().unwrap()],
        0,
    );
    git(root, &["branch", "-D", "short-lived"]);
    let plan_path = root.with_file_name("gone-plan.json");
    fs::write(&plan_path, serde_json::to_vec(&report["plan"]).unwrap()).unwrap();
    let report = run(root, &["add-apply", plan_path.to_str().unwrap()], 0);
    assert_eq!(report["created"], true);
    assert_eq!(report["tip_drift"], true);
    assert_eq!(report["revision"], "short-lived");
    assert!(report.get("revision_tip").is_none());
    assert_eq!(report["pinned_base"], base_text);
    let notice = report["notices"][0].as_str().unwrap();
    assert!(
        notice.contains("short-lived no longer resolves") && notice.contains(&base_text),
        "{notice}"
    );
    assert_eq!(git(&target, &["rev-parse", "HEAD"]).trim(), base_text);
}

#[test]
fn add_apply_text_output_names_both_tips_and_the_options() {
    let fx = fixture();
    let root = &fx.path;
    let target = root.with_file_name("text worktree");
    let base = fx.repo().head_id().unwrap().detach();
    git(root, &["branch", "texty"]);
    let report = run(root, &["add-plan", "texty", target.to_str().unwrap()], 0);
    let later = fx.commit(Some(base), &[("mixed", Some("ahead\n"))], "ahead");
    git(root, &["branch", "-f", "texty", &later.to_string()]);
    let plan_path = root.with_file_name("text-plan.json");
    fs::write(&plan_path, serde_json::to_vec(&report["plan"]).unwrap()).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(root)
        .stdin(Stdio::null())
        .args(["worktree", "add-apply", plan_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(0), "{result:?}");
    let text = String::from_utf8(result.stdout).unwrap();
    let notice = text
        .lines()
        .find(|line| line.starts_with("notice: "))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(notice.contains(&later.to_string()) && notice.contains(&base.to_string()));
    assert!(
        text.contains("add-plan texty") && text.contains("continue at the pinned base"),
        "{text}"
    );
}

#[test]
fn add_apply_accepts_legacy_plans_without_revision() {
    let fx = fixture();
    let root = &fx.path;
    let target = root.with_file_name("legacy worktree");
    let report = run(root, &["add-plan", "HEAD", target.to_str().unwrap()], 0);
    let mut plan = report["plan"].clone();
    plan.as_object_mut().unwrap().remove("revision");
    let plan_path = root.with_file_name("legacy-plan.json");
    fs::write(&plan_path, serde_json::to_vec(&plan).unwrap()).unwrap();
    let report = run(root, &["add-apply", plan_path.to_str().unwrap()], 0);
    assert_eq!(report["created"], true);
    assert!(report.get("tip_drift").is_none());
    assert!(report.get("notices").is_none());
}

#[test]
fn add_apply_refuses_invalid_plans_and_occupied_destinations() {
    let fx = fixture();
    let root = &fx.path;
    let target = root.with_file_name("new worktree");
    let report = run(root, &["add-plan", "HEAD", target.to_str().unwrap()], 0);
    let plan_path = root.with_file_name("plan.json");
    let apply = |plan: &Value, exit: i32| {
        fs::write(&plan_path, serde_json::to_vec(plan).unwrap()).unwrap();
        run(root, &["add-apply", plan_path.to_str().unwrap()], exit)
    };
    let plan = report["plan"].clone();
    let before = git(root, &["worktree", "list", "--porcelain"]);
    let refs = git(root, &["show-ref"]);
    for (key, value, exit, blocker) in [
        ("base", "HEAD".to_owned(), 2, "full lowercase SHA-1"),
        (
            "base",
            "f".repeat(40),
            1,
            "pinned base is not a local commit",
        ),
        (
            "common_dir",
            root.to_str().unwrap().to_owned(),
            2,
            "different Git repository",
        ),
        (
            "destination",
            format!("{}/../new worktree", root.display()),
            2,
            "not canonical",
        ),
    ] {
        let mut invalid = plan.clone();
        invalid[key] = Value::String(value);
        let report = apply(&invalid, exit);
        assert_eq!(report["created"], false);
        assert!(
            report["blocker"].as_str().unwrap().contains(blocker),
            "{report}"
        );
        assert!(!target.exists());
    }
    let base = fx.repo().head_id().unwrap().detach();
    let with_attributes = fx.commit(
        Some(base),
        &[(".gitattributes", Some("* text\n"))],
        "Attributes",
    );
    let mut unsupported = plan.clone();
    unsupported["base"] = Value::String(with_attributes.to_string());
    let report = apply(&unsupported, 2);
    assert!(
        report["blocker"].as_str().unwrap().contains("attributes"),
        "{report}"
    );
    assert!(!target.exists());
    fs::create_dir(&target).unwrap();
    let occupied = apply(&plan, 2);
    assert!(
        occupied["blocker"].as_str().unwrap().contains("occupied"),
        "{occupied}"
    );
    assert_eq!(target.read_dir().unwrap().count(), 0);
    assert_eq!(git(root, &["worktree", "list", "--porcelain"]), before);
    assert_eq!(git(root, &["show-ref"]), refs);
}

#[test]
fn a_missing_task_checkpoint_is_refused_before_writing() {
    let fx = fixture();
    for command in ["inspect", "retirement-plan"] {
        let out = command_for_absent(&fx.path, command);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["outcome"], "refused", "{doc}");
        if doc["schema_version"] == 5 {
            assert_eq!(doc["writes"], serde_json::json!([]));
        }
        let message = doc["error"]["message"]
            .as_str()
            .or_else(|| doc["blocker"].as_str())
            .unwrap();
        assert!(message.contains("no published checkpoint"), "{doc}");
    }
}

fn command_for_absent(repo: &Path, name: &str) -> Output {
    command(repo, &[name, "--task", "absent"]).output().unwrap()
}
