#[path = "common/isolate.rs"]
mod isolate;

use serde_json::Value;
use std::process::Command;

type Run<'a> = dyn Fn(&std::path::Path, &[&str]) -> String + 'a;

fn fixture(check: impl FnOnce(&std::path::Path, &dyn Fn(&[&str]) -> String, &Run<'_>)) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Example"]);
    git(&["config", "user.email", "example@example.test"]);
    git(&["commit", "--allow-empty", "-m", "first"]);
    let run = |cwd: &std::path::Path, args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(cwd)
            .env("STW_ACTOR", "starter")
            .env_remove("STW_ROOT")
            .env("GIT_CEILING_DIRECTORIES", temp.path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    check(&root, &git, &run);
}

#[test]
fn standalone_status_shows_tasks_records_and_files_without_writing() {
    fixture(|root, git, run| {
        let plain: Value =
            serde_json::from_str(&run(root, &["status", "--files", "--json"])).unwrap();
        assert_eq!(plain["data"], serde_json::json!({"files":[]}));
        run(root, &["init"]);
        let empty: Value = serde_json::from_str(&run(root, &["status", "--json"])).unwrap();
        assert_eq!(empty["data"]["tasks"], serde_json::json!([]));
        assert!(empty["data"]["task"].is_null());
        let planned: Value = serde_json::from_str(&run(
            root,
            &["task", "create", "status task", "--start", "--json"],
        ))
        .unwrap();
        let path = std::path::Path::new(planned["worktree"].as_str().unwrap());
        std::fs::write(path.join("one"), "tracked").unwrap();
        run(path, &["add", "one"]);
        let head = run(path, &["commit", "-m", "first Record"]);
        std::fs::write(path.join("two"), "untracked").unwrap();
        std::fs::write(root.join("main-file"), "visible").unwrap();
        let refs = git(&["show-ref"]);
        let text = run(root, &["status"]);
        assert!(text.contains(planned["id"].as_str().unwrap()), "{text}");
        assert!(text.contains("status task"), "{text}");
        assert!(text.contains("main-file"), "{text}");
        let main: Value = serde_json::from_str(&run(root, &["status", "--json"])).unwrap();
        assert!(main["data"]["task"].is_null());
        assert_eq!(main["data"]["tasks"][0]["id"], planned["id"]);
        let status: Value = serde_json::from_str(&run(path, &["st", "--json"])).unwrap();
        assert_eq!(status["data"]["task"]["id"], planned["id"]);
        assert_eq!(status["data"]["task"]["records"][0], head.trim());
        assert_eq!(status["data"]["files"][0]["path"], "two");
        assert_eq!(status["data"]["task"]["holder"], "starter");
        assert_eq!(status["data"]["task"]["base"], planned["base"]);
        assert_eq!(status["data"]["task"]["stream_tip"], planned["base"]);
        assert_eq!(status["data"]["task"]["blockers"], serde_json::json!([]));
        let local = run(path, &["status"]);
        for part in [head.trim(), "untracked two", "status task"] {
            assert!(local.contains(part), "{local}");
        }
        assert_eq!(status["writes"], serde_json::json!([]));
        assert_eq!(refs, git(&["show-ref"]));
        git(&["commit", "--allow-empty", "-m", "advance Stream"]);
        let tip = git(&["rev-parse", "HEAD"]);
        let before = git(&["show-ref"]);
        let stale: Value = serde_json::from_str(&run(path, &["status", "--json"])).unwrap();
        assert_eq!(stale["data"]["task"]["stream_tip"], tip);
        assert_eq!(stale["data"]["task"]["base"], planned["base"]);
        assert_eq!(stale["data"]["task"]["blockers"], serde_json::json!([]));
        assert!(stale["data"]["task"]["info"]
            .to_string()
            .contains("Task base differs from Stream tip"));
        assert_eq!(before, git(&["show-ref"]));
        assert_eq!(stale["data"]["task"]["rewritten_records"], 0);

        git(&[
            "-C",
            path.to_str().unwrap(),
            "commit",
            "--amend",
            "-m",
            "external edit",
        ]);
        let changed = git(&["-C", path.to_str().unwrap(), "rev-parse", "HEAD"]);
        let before = git(&["show-ref"]);
        let edited: Value = serde_json::from_str(&run(path, &["status", "--json"])).unwrap();
        let task = &edited["data"]["task"];
        assert_eq!(task["rewritten_records"], 1, "{task}");
        assert_eq!(task["missing_records"], serde_json::json!([head.trim()]));
        assert_eq!(task["undone_records"], serde_json::json!([]));
        assert_eq!(task["records"][0], head.trim());
        assert_eq!(task["unrecorded"][0], changed);
        assert_eq!(task["review_impact"], Value::Null);
        assert_eq!(before, git(&["show-ref"]));
    });
}

enum HistoryChange<'a> {
    Checkout(&'a [&'a str], &'a str, &'a str),
    Undo,
}

fn check_head_change(change: HistoryChange<'_>) {
    fixture(|root, git, run| {
        run(root, &["init"]);
        let planned: Value = serde_json::from_str(&run(
            root,
            &["task", "create", "history", "--start", "--json"],
        ))
        .unwrap();
        let top = planned["worktree"].as_str().unwrap();
        let cwd = std::path::Path::new(top);
        let mut last = Value::Null;
        for name in ["one", "two"] {
            std::fs::write(cwd.join(name), name).unwrap();
            run(cwd, &["add", name]);
            last = serde_json::from_str(&run(cwd, &["commit", "-m", name, "--json"])).unwrap();
        }
        let saved = git(&["-C", top, "rev-parse", "HEAD"]);
        match change {
            HistoryChange::Checkout(args, ..) => {
                let mut cmd = vec!["-C", top];
                cmd.extend_from_slice(args);
                git(&cmd);
            }
            HistoryChange::Undo => {
                run(cwd, &["undo", last["operation"].as_str().unwrap()]);
            }
        }
        let before = git(&["show-ref"]);
        let head = git(&["-C", top, "rev-parse", "HEAD"]);
        let status: Value = serde_json::from_str(&run(cwd, &["status", "--json"])).unwrap();
        let text = run(cwd, &["st"]);
        let invoke = |actor: &str, args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_stw"))
                .current_dir(cwd)
                .env("STW_ACTOR", actor)
                .env_remove("STW_ROOT")
                .args(args)
                .output()
                .unwrap()
        };
        let observed = invoke("observer", &["status", "--json"]);
        assert!(observed.status.success(), "{observed:?}");
        let report: Value = serde_json::from_slice(&observed.stdout).unwrap();
        assert_eq!(report, status);
        let visible = invoke("observer", &["st"]);
        assert!(visible.status.success(), "{visible:?}");
        assert_eq!(visible.stdout, text.as_bytes());
        let task = &status["data"]["task"];
        if head != saved {
            assert_eq!(task["rewritten_records"], 0, "{status}");
            assert_eq!(task["missing_records"], serde_json::json!([saved]));
            assert!(
                text.contains(&format!("Record {saved} (absent from HEAD)")),
                "{text}"
            );
            assert!(text.contains("Rewritten Records: 0"), "{text}");
        }
        match change {
            HistoryChange::Checkout(_, warning, action) => {
                assert!(task["blockers"].to_string().contains(warning), "{status}");
                assert!(
                    task["blockers"][0]
                        .as_str()
                        .unwrap()
                        .starts_with("Cannot run stw task finish:"),
                    "{status}"
                );
                assert!(
                    text.contains("Blocked: Cannot run stw task finish:"),
                    "{text}"
                );
                let refused = invoke("starter", &["task", "finish"]);
                assert!(!refused.status.success(), "{refused:?}");
                let why = String::from_utf8_lossy(&refused.stderr);
                assert!(
                    why.contains("detached")
                        || why.contains("shortened")
                        || why.contains("missing"),
                    "{why}"
                );
                assert!(
                    status["next"][0]["command"]
                        .as_str()
                        .unwrap()
                        .contains(action),
                    "{status}"
                );
                for fact in [warning, action, saved.as_str()] {
                    assert!(text.contains(fact), "{text}");
                }
            }
            HistoryChange::Undo => {
                assert_eq!(task["blockers"], serde_json::json!([]));
                assert_eq!(status["next"], serde_json::json!([]));
                assert!(!text.contains("shortened"), "{text}");
                assert!(text.contains("undone"), "{text}");
                assert_eq!(task["undone_records"], serde_json::json!([saved]));
                assert!(!invoke("observer", &["add", "two"]).status.success());
            }
        }
        assert_eq!(before, git(&["show-ref"]));
        assert_eq!(head, git(&["-C", top, "rev-parse", "HEAD"]));
    })
}

#[test]
fn shortened_task_history_names_the_saved_tip_and_recovery() {
    check_head_change(HistoryChange::Checkout(
        &["checkout", "--detach", "HEAD~1"],
        "shortened",
        "git reflog show HEAD",
    ));
}

#[test]
fn attached_task_head_names_the_branch_and_detach_action() {
    check_head_change(HistoryChange::Checkout(
        &["checkout", "-b", "side"],
        "side",
        "git checkout --detach",
    ));
}

#[test]
fn journaled_undo_is_visible_to_a_reader_without_write_access() {
    check_head_change(HistoryChange::Undo);
}

#[test]
fn local_and_workspace_status_follow_the_same_envelope_contract() {
    let contract = stw_model::schema::status(true);
    let validator = jsonschema::validator_for(&contract).unwrap();
    let fixture_json =
        include_str!("snapshots/snapshots_cli__status_json_of_a_fixture_workspace.snap");
    let workspace: Value =
        serde_json::from_str(fixture_json.splitn(3, "---\n").nth(2).unwrap()).unwrap();
    assert!(validator.is_valid(&workspace));
    fixture(|root, _, run| {
        let local = |dir: &std::path::Path, args: &[&str]| {
            let doc: Value = serde_json::from_str(&run(dir, args)).unwrap();
            assert!(validator.is_valid(&doc), "{:?}", validator.validate(&doc));
        };
        local(root, &["status", "--files", "--json"]);
        run(root, &["init"]);
        local(root, &["status", "--json"]);
        let started: Value = serde_json::from_str(&run(
            root,
            &["task", "create", "schema", "--start", "--json"],
        ))
        .unwrap();
        local(root, &["status", "--json"]);
        let cwd = std::path::Path::new(started["worktree"].as_str().unwrap());
        std::fs::write(cwd.join("example"), "local").unwrap();
        local(cwd, &["st", "--json"]);
    });
}

#[test]
fn stream_movement_integration_and_plain_git_commits_are_facts() {
    let mut failures = Vec::new();
    for fact in [
        "Task base differs from Stream tip",
        "Records already on the Stream",
        "unrecorded commits",
    ] {
        fixture(|root, git, run| {
            run(root, &["init"]);
            let started: Value = serde_json::from_str(&run(
                root,
                &["task", "create", "facts", "--start", "--json"],
            ))
            .unwrap();
            let top = started["worktree"].as_str().unwrap();
            let cwd = std::path::Path::new(top);
            std::fs::write(cwd.join("native"), "work").unwrap();
            run(cwd, &["add", "native"]);
            run(cwd, &["commit", "-m", "native"]);
            match fact {
                "Task base differs from Stream tip" => {
                    git(&["commit", "--allow-empty", "-m", "progress"]);
                }
                "Records already on the Stream" => {
                    let saved = git(&["-C", top, "rev-parse", "HEAD"]);
                    git(&["merge", "--ff-only", &saved]);
                }
                _ => {
                    git(&["-C", top, "commit", "--allow-empty", "-m", "Git work"]);
                }
            }
            let before = git(&["show-ref"]);
            let report: Value = serde_json::from_str(&run(cwd, &["status", "--json"])).unwrap();
            let status = &report["data"]["task"];
            let text = run(cwd, &["status"]);
            assert_eq!(before, git(&["show-ref"]));
            run(cwd, &["task", "finish", "--save"]);
            if status["blockers"] != serde_json::json!([])
                || !status["info"].to_string().contains(fact)
                || !text.contains(&format!("Info: {fact}"))
                || text.contains("Blocked:")
            {
                failures.push(format!("{fact}: {text} {report}"));
            }
        });
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn planned_task_has_zero_records() {
    fixture(|root, _, run| {
        run(root, &["init"]);
        run(root, &["task", "create", "planned"]);
        let report: Value = serde_json::from_str(&run(root, &["status", "--json"])).unwrap();
        let text = run(root, &["status"]);
        assert_eq!(
            report["data"]["tasks"][0]["records"],
            serde_json::json!([]),
            "{report}"
        );
        assert!(text.contains("Records: 0"), "{text}");
    });
}

#[test]
fn files_help_describes_both_local_defaults() {
    fixture(|root, _, run| {
        let help = run(root, &["status", "--help"]);
        let files = help
            .split("--files")
            .nth(1)
            .unwrap()
            .split("--")
            .next()
            .unwrap();
        for part in [
            "Task worktree",
            "standalone",
            "registered",
            "files",
            "Tasks",
        ] {
            assert!(files.contains(part), "{files}");
        }
    });
}

#[test]
fn amending_only_the_second_record_counts_one_rewrite() {
    fixture(|root, git, run| {
        run(root, &["init"]);
        let planned: Value = serde_json::from_str(&run(
            root,
            &["task", "create", "amend second", "--start", "--json"],
        ))
        .unwrap();
        let top = planned["worktree"].as_str().unwrap();
        let cwd = std::path::Path::new(top);
        for name in ["first", "second"] {
            std::fs::write(cwd.join(name), name).unwrap();
            run(cwd, &["add", name]);
            run(cwd, &["commit", "-m", name]);
        }
        let saved = git(&["-C", top, "rev-parse", "HEAD"]);
        git(&["-C", top, "commit", "--amend", "-m", "second edit"]);
        let doc: Value = serde_json::from_str(&run(cwd, &["status", "--json"])).unwrap();
        let task = &doc["data"]["task"];
        assert_eq!(task["rewritten_records"], 1, "{doc}");
        assert_eq!(task["missing_records"], serde_json::json!([saved]));
        assert_eq!(task["undone_records"], serde_json::json!([]));
        assert!(run(cwd, &["status"]).contains("Rewritten Records: 1"));
    });
}

#[test]
fn registered_submodule_keeps_the_workspace_report() {
    fixture(|root, git, run| {
        git(&[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "./",
            "module",
        ]);
        git(&["commit", "-m", "register module"]);
        let module = root.join("module");
        git(&["-C", "module", "config", "user.name", "Example"]);
        git(&[
            "-C",
            "module",
            "config",
            "user.email",
            "example@example.test",
        ]);
        run(&module, &["init"]);
        let doc: Value =
            serde_json::from_str(&run(&module, &["status", "--offline", "--json"])).unwrap();
        assert_eq!(
            std::path::Path::new(doc["data"]["root"].as_str().unwrap()),
            root.canonicalize().unwrap()
        );
        assert_eq!(doc["data"]["repos"].as_array().unwrap().len(), 2, "{doc}");
    });
}

#[test]
fn a_foreign_record_is_the_checkout_base_for_own_work() {
    fixture(|root, git, run| {
        run(root, &["init"]);
        let start = |title: &str| {
            let task: Value =
                serde_json::from_str(&run(root, &["task", "create", title, "--start", "--json"]))
                    .unwrap();
            task["worktree"].as_str().unwrap().to_owned()
        };
        let a = start("source");
        let b = start("destination");
        let path = std::path::Path::new(&a);
        std::fs::write(path.join("source"), "source").unwrap();
        run(path, &["add", "source"]);
        run(path, &["commit", "-m", "other Task"]);
        let source = git(&["-C", &a, "rev-parse", "HEAD"]);
        git(&["-C", &b, "checkout", "--detach", &source]);
        git(&["-C", &b, "commit", "--allow-empty", "-m", "current work"]);
        let head = git(&["-C", &b, "rev-parse", "HEAD"]);
        let doc: Value =
            serde_json::from_str(&run(std::path::Path::new(&b), &["st", "--json"])).unwrap();
        let task = &doc["data"]["task"];
        assert_eq!(task["checkout_base"], source, "{doc}");
        assert_eq!(task["unrecorded"], serde_json::json!([head]));
    });
}

#[test]
#[cfg(unix)]
fn local_text_quotes_control_characters_but_json_keeps_the_path() {
    fixture(|root, _, run| {
        run(root, &["init"]);
        let name = "work\nfake";
        std::fs::write(root.join(name), "contents").unwrap();
        let text = run(root, &["st"]);
        assert!(text.contains("work\\nfake"), "{text:?}");
        assert!(!text.contains(name), "{text:?}");
        let report: Value = serde_json::from_str(&run(root, &["st", "--json"])).unwrap();
        assert_eq!(report["data"]["files"][0]["path"], name);
    });
}
