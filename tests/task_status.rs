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
    // Background maintenance after a fixture commit can touch .git/objects
    // while status checks the administration area for writes.
    git(&["config", "maintenance.auto", "false"]);
    git(&["config", "gc.auto", "0"]);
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
        let refusals = &status["data"]["task"]["blockers"];
        assert!(
            refusals.to_string().contains("local changes remain"),
            "{status}"
        );
        assert!(refusals.to_string().contains("Untracked files"), "{status}");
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
        assert_eq!(stale["data"]["task"]["blockers"], *refusals, "{stale}");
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
        let mut status: Value = serde_json::from_str(&run(cwd, &["status", "--json"])).unwrap();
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
        // The journal and ownership facts are shared. Permission to act is personal.
        let mut observed = report.clone();
        assert_eq!(observed["data"]["task"]["no_op"], serde_json::json!([]));
        for report in [&mut observed, &mut status] {
            report["data"]["task"]["info"]
                .as_array_mut()
                .unwrap()
                .retain(|v| !v.as_str().unwrap().starts_with("stw commit:"));
        }
        for field in ["blockers", "no_op"] {
            observed["data"]["task"][field] = status["data"]["task"][field].clone();
        }
        assert_eq!(observed, status);
        assert!(report["data"]["task"]["blockers"]
            .to_string()
            .contains("stw commit"));
        let visible = invoke("observer", &["st"]);
        assert!(visible.status.success(), "{visible:?}");
        let visible = String::from_utf8(visible.stdout).unwrap();
        let facts = |s: &str| {
            s.lines()
                .filter(|l| !l.starts_with("Blocked: ") && !l.starts_with("Info: stw commit:"))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(facts(&visible), facts(&text));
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
                    task["blockers"].as_array().unwrap().iter().any(|line| line
                        .as_str()
                        .unwrap()
                        .starts_with("Cannot run stw task finish:")),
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
                assert!(!task["blockers"].to_string().contains("shortened"));
                assert!(task["blockers"]
                    .to_string()
                    .contains("local changes remain"));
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
    let published: Value =
        serde_json::from_str(include_str!("../schema/cli/5/status.json")).unwrap();
    let properties = &published["$defs"]["CurrentTask"]["properties"];
    for field in [
        "info",
        "no_op",
        "warnings",
        "blockers",
        "missing_records",
        "undone_records",
    ] {
        assert!(
            properties[field]["description"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
            "{field}"
        );
    }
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
            if status["blockers"].to_string().contains("stw task finish")
                || !status["info"].to_string().contains(fact)
                || !text.contains(&format!("Info: {fact}"))
                || text.contains("Blocked: Cannot run stw task finish:")
            {
                failures.push(format!("{fact}: {text} {report}"));
            }
        });
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn finished_records_stay_listed_until_the_stream_contains_them() {
    fixture(|root, git, run| {
        run(root, &["init"]);
        let planned: Value = serde_json::from_str(&run(
            root,
            &["task", "create", "not on Stream", "--start", "--json"],
        ))
        .unwrap();
        let top = planned["worktree"].as_str().unwrap();
        let cwd = std::path::Path::new(top);
        let id = planned["id"].as_str().unwrap();
        std::fs::write(cwd.join("work"), "work").unwrap();
        run(cwd, &["add", "work"]);
        run(cwd, &["commit", "-m", "work"]);
        let record = git(&["-C", top, "rev-parse", "HEAD"]);
        run(cwd, &["task", "finish"]);
        for save in [false, true] {
            if save {
                run(root, &["task", "save", id]);
            }
            let status = run(root, &["status"]);
            assert!(
                status.contains(id) && !status.contains("1 finished"),
                "{status}"
            );
        }
        git(&["merge", "--ff-only", &record]);
        let after = run(root, &["status"]);
        assert!(
            !after.contains(id) && after.contains("1 finished"),
            "{after}"
        );
        assert!(run(root, &["status", "--files", "--long"]).contains(id));
        assert!(run(cwd, &["status"]).contains(id));
        git(&["update-ref", "-d", "refs/heads/main"]);
        let missing = run(root, &["status"]);
        assert!(missing.contains(id), "{missing}");
    });
}

#[test]
fn finished_task_in_a_workspace_keeps_its_local_status() {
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
        run(root, &["init"]);
        let workspace: Value =
            serde_json::from_str(&run(root, &["status", "--offline", "--json"])).unwrap();
        assert_eq!(workspace["data"]["repos"].as_array().unwrap().len(), 2);
        let task: Value = serde_json::from_str(&run(
            root,
            &["task", "create", "workspace Task", "--start", "--json"],
        ))
        .unwrap();
        let cwd = std::path::Path::new(task["worktree"].as_str().unwrap());
        run(cwd, &["task", "finish", "--no-change"]);
        assert!(cwd.join(".gitmodules").is_file());
        let status = run(cwd, &["status"]);
        assert!(
            status.contains(task["id"].as_str().unwrap()) && status.contains("workspace Task"),
            "{status}"
        );
    });
}

#[test]
fn repository_status_counts_finished_tasks_and_keeps_the_current_one() {
    fixture(|root, _, run| {
        run(root, &["init"]);
        run(root, &["task", "create", "still planned"]);
        assert!(!run(root, &["status"]).contains("0 finished"));
        let mut ids: Vec<String> = Vec::new();
        for title in ["first done", "second done"] {
            let item: Value =
                serde_json::from_str(&run(root, &["task", "create", title, "--start", "--json"]))
                    .unwrap();
            let cwd = std::path::Path::new(item["worktree"].as_str().unwrap());
            run(cwd, &["task", "finish", "--no-change"]);
            let id = item["id"].as_str().unwrap();
            let current = run(cwd, &["status"]);
            assert!(current.contains(id) && current.contains(title), "{current}");
            for other in &ids {
                assert!(!current.contains(other), "{current}");
                assert!(current.contains("1 finished"), "{current}");
            }
            ids.push(id.to_owned());
        }
        let current: Value = serde_json::from_str(&run(
            root,
            &["task", "create", "work in progress", "--start", "--json"],
        ))
        .unwrap();
        let path = std::path::Path::new(current["worktree"].as_str().unwrap());
        let details = run(path, &["status", "--files", "--long"]);
        assert!(details.contains("claimed by starter"), "{details}");
        assert!(details.contains("still planned"), "{details}");
        assert_eq!(
            details
                .lines()
                .filter(|line| line.starts_with("Task "))
                .count(),
            4,
            "{details}"
        );
        let text = run(root, &["st"]);
        assert!(text.contains("still planned"), "{text}");
        assert_eq!(
            text.lines().filter(|l| *l == "2 finished").count(),
            1,
            "{text}"
        );
        let all = run(root, &["status", "--files", "--long"]);
        let json: Value = serde_json::from_str(&run(root, &["status", "--json"])).unwrap();
        let expanded: Value =
            serde_json::from_str(&run(root, &["status", "--files", "--long", "--json"])).unwrap();
        assert_eq!(expanded["data"], json["data"]);
        let tasks = json["data"]["tasks"].as_array().unwrap();
        assert_eq!(tasks.len(), 4);
        for id in ids {
            assert!(!text.contains(&id), "{text}");
            assert!(all.contains(&id), "{all}");
            assert!(details.contains(&id), "{details}");
            assert!(tasks
                .iter()
                .any(|t| t["id"] == id && t["state"] == "finished"));
        }
    });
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

fn git_bytes(
    root: &std::path::Path,
) -> std::collections::BTreeMap<std::path::PathBuf, (std::time::SystemTime, Vec<u8>)> {
    let mut result = std::collections::BTreeMap::new();
    let mut dirs = vec![root.join(".git")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            let bytes = if meta.is_dir() {
                dirs.push(path.clone());
                Vec::new()
            } else if meta.is_symlink() {
                std::fs::read_link(&path)
                    .unwrap()
                    .as_os_str()
                    .as_encoded_bytes()
                    .to_vec()
            } else {
                std::fs::read(&path).unwrap()
            };
            result.insert(
                path.strip_prefix(root).unwrap().to_owned(),
                (meta.modified().unwrap(), bytes),
            );
        }
    }
    result
}

fn assert_admin_unchanged(
    root: &std::path::Path,
    before: &std::collections::BTreeMap<std::path::PathBuf, (std::time::SystemTime, Vec<u8>)>,
) {
    let after = git_bytes(root);
    let different: std::collections::BTreeSet<_> = before
        .keys()
        .chain(after.keys())
        .filter(|p| before.get(*p) != after.get(*p))
        .collect();
    assert!(different.is_empty(), "status touched {different:?}");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Situation {
    Ready,
    Drift,
    OnStream,
    PlainGit,
    Marker(&'static str),
    Conflict,
    Dropped,
    DroppedAndReplaced,
    ReplayedWithoutFirst,
    MergedStream,
    StreamOnly,
    Unrelated,
    Foreign,
    OtherActor,
    NoActor,
    Attached,
    MissingStream,
    Unborn,
    Local,
    Untracked,
    Clean,
    EmptyTask,
}

fn parity(situation: Situation, finish: bool) {
    fixture(|root, git, run| {
        use Situation::*;
        run(root, &["init"]);
        let start = |title: &str| {
            let planned: Value =
                serde_json::from_str(&run(root, &["task", "create", title, "--start", "--json"]))
                    .unwrap();
            planned["worktree"].as_str().unwrap().to_owned()
        };
        let path = start("table");
        let cwd = std::path::Path::new(&path);
        if situation != EmptyTask {
            for name in ["one", "two"] {
                std::fs::write(cwd.join(name), name).unwrap();
                run(cwd, &["add", name]);
                run(cwd, &["commit", "-m", name]);
            }
        }
        let here = |args: &[&str]| {
            let mut cmd = vec!["-C", path.as_str()];
            cmd.extend_from_slice(args);
            git(&cmd)
        };
        let admin = std::path::PathBuf::from(here(&["rev-parse", "--absolute-git-dir"]));
        match situation {
            Marker(name) => {
                let marker = admin.join(name);
                if matches!(name, "rebase-merge" | "rebase-apply" | "sequencer") {
                    std::fs::create_dir(marker).unwrap();
                } else {
                    std::fs::write(marker, format!("{}\n", git(&["rev-parse", "main"]))).unwrap();
                }
            }
            Conflict => {
                std::fs::write(root.join("one"), "clash").unwrap();
                git(&["add", "one"]);
                git(&["commit", "-m", "conflict"]);
                let merge = Command::new("git")
                    .current_dir(cwd)
                    .args(["merge", "main"])
                    .output()
                    .unwrap();
                assert!(!merge.status.success(), "{merge:?}");
                assert!(here(&["ls-files", "-u"]).contains("one"));
            }
            Drift => {
                git(&["commit", "--allow-empty", "-m", "advance"]);
            }
            OnStream => {
                git(&["merge", "--ff-only", &here(&["rev-parse", "HEAD"])]);
            }
            PlainGit => {
                here(&["commit", "--allow-empty", "-m", "native"]);
            }
            Dropped => {
                here(&["checkout", "--detach", "HEAD~1"]);
            }
            DroppedAndReplaced => {
                here(&["reset", "--hard", "HEAD~1"]);
                here(&["commit", "--allow-empty", "-m", "different"]);
            }
            ReplayedWithoutFirst => {
                here(&["rebase", "--onto", "HEAD~2", "HEAD~1"]);
            }
            MergedStream => {
                git(&["commit", "--allow-empty", "-m", "advance"]);
                here(&["merge", "-m", "merge", "main"]);
            }
            StreamOnly => {
                git(&["commit", "--allow-empty", "-m", "advance"]);
                here(&["checkout", "--detach", "main"]);
            }
            Unrelated => {
                let other = git(&["commit-tree", "HEAD^{tree}", "-m", "unrelated"]);
                here(&["checkout", "--detach", &other]);
            }
            Foreign => {
                let owner = start("owner");
                let dir = std::path::Path::new(&owner);
                std::fs::write(dir.join("foreign"), "different").unwrap();
                run(dir, &["add", "foreign"]);
                run(dir, &["commit", "-m", "foreign"]);
                here(&[
                    "checkout",
                    "--detach",
                    &git(&["-C", &owner, "rev-parse", "HEAD"]),
                ]);
            }
            Attached => {
                here(&["checkout", "-b", "side"]);
            }
            MissingStream => {
                git(&["update-ref", "-d", "refs/heads/main"]);
            }
            Unborn => {
                here(&["symbolic-ref", "HEAD", "refs/heads/nonexistent"]);
            }
            Local => {
                std::fs::write(cwd.join("one"), "modified").unwrap();
            }
            Untracked => {
                std::fs::write(cwd.join("new"), "untracked").unwrap();
            }
            _ => {}
        }
        if !finish
            && !matches!(
                situation,
                Untracked | Conflict | Unborn | Local | Clean | EmptyTask
            )
        {
            std::fs::write(cwd.join("to-commit"), "tracked").unwrap();
            here(&["add", "to-commit"]);
        }
        let invoke = |args: &[&str]| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
            command
                .current_dir(cwd)
                .env_remove("STW_ROOT")
                .env_remove("STW_AGENT")
                .args(args);
            match situation {
                OtherActor => {
                    command.env("STW_ACTOR", "observer");
                }
                NoActor => {
                    command.env_remove("STW_ACTOR");
                }
                _ => {
                    command.env("STW_ACTOR", "starter");
                }
            }
            command.output().unwrap()
        };
        let before = git_bytes(root);
        let text = invoke(&["status"]);
        let report = invoke(&["st", "--json"]);
        assert_admin_unchanged(root, &before);
        assert!(
            text.status.success() && report.status.success(),
            "{text:?} {report:?}"
        );
        let rendered = String::from_utf8(text.stdout).unwrap();
        let data: Value = serde_json::from_slice(&report.stdout).unwrap();
        let blockers = data["data"]["task"]["blockers"].as_array().unwrap();
        let (op, action): (&str, &[&str]) = if finish {
            ("stw task finish", &["task", "finish", "--save"])
        } else {
            ("stw commit", &["commit", "-m", "next"])
        };
        let actual = invoke(action);
        let expected = match situation {
            Ready | Drift | OnStream | PlainGit => true,
            Local => !finish,
            Clean => finish,
            _ => false,
        };
        assert_eq!(
            actual.status.success(),
            expected,
            "{situation:?} {op} {actual:?}"
        );
        let task = &data["data"]["task"];
        let idle = situation == EmptyTask || (situation == Clean && !finish);
        let tag = if finish { "finish" } else { "commit" };
        assert_eq!(
            task["no_op"].as_array().unwrap().iter().any(|id| id == tag),
            idle,
            "{data}"
        );
        if idle {
            let note = format!("{op}: ");
            assert!(rendered.contains(&format!("Info: {note}")), "{rendered}");
            assert!(task["info"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str().unwrap().starts_with(&note)));
            assert!(blockers.is_empty(), "{data}");
            if finish {
                assert!(rendered.contains("--no-change"));
            }
        }
        if situation == Untracked {
            assert!(!rendered.contains("use stw commit"));
            assert!(blockers[0]
                .as_str()
                .unwrap()
                .starts_with("Cannot run stw commit:"));
        }
        let prefix = format!("Cannot run {op}:");
        let refused = blockers
            .iter()
            .any(|message| message.as_str().unwrap().starts_with(&prefix));
        assert_eq!(
            refused,
            !actual.status.success() && !idle,
            "{situation:?} {op} {rendered} {actual:?}"
        );
        assert_eq!(
            rendered.contains(&format!("Blocked: {prefix}")),
            refused,
            "{situation:?} {op} {rendered}"
        );
        if situation == Local {
            assert!(rendered.contains("use stw commit"), "{rendered}");
        }
        if situation == Unborn {
            assert!(data["data"]["task"]["head"].is_null(), "{data}");
            let validator = jsonschema::validator_for(&stw_model::schema::status(true)).unwrap();
            assert!(validator.is_valid(&data), "{:?}", validator.validate(&data));
        }
    });
}

#[test]
fn status_and_both_writers_agree_about_history_operations_and_ownership() {
    use Situation::*;
    for situation in [
        Ready,
        Drift,
        OnStream,
        PlainGit,
        Local,
        Untracked,
        Clean,
        EmptyTask,
        Attached,
        Dropped,
        MissingStream,
        Unborn,
        Marker("MERGE_HEAD"),
        Marker("CHERRY_PICK_HEAD"),
        Marker("REVERT_HEAD"),
        Marker("BISECT_LOG"),
        Marker("rebase-merge"),
        Marker("rebase-apply"),
        Marker("sequencer"),
        Conflict,
        DroppedAndReplaced,
        ReplayedWithoutFirst,
        MergedStream,
        StreamOnly,
        Unrelated,
        Foreign,
        OtherActor,
        NoActor,
    ] {
        for finish in [true, false] {
            parity(situation, finish);
        }
    }
}

#[test]
fn finish_checks_again_after_a_different_process_attaches_head() {
    fixture(|root, git, run| {
        run(root, &["init"]);
        let planned: Value =
            serde_json::from_str(&run(root, &["task", "create", "race", "--start", "--json"]))
                .unwrap();
        let top = planned["worktree"].as_str().unwrap();
        let path = std::path::Path::new(top);
        std::fs::write(path.join("one"), "tracked").unwrap();
        run(path, &["add", "one"]);
        run(path, &["commit", "-m", "one"]);
        let before: Value = serde_json::from_str(&run(path, &["status", "--json"])).unwrap();
        assert!(!before["data"]["task"]["blockers"]
            .to_string()
            .contains("stw task finish"));
        git(&["-C", top, "checkout", "-b", "side"]);
        let refs = git(&["show-ref"]);
        let finish = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(path)
            .env("STW_ACTOR", "starter")
            .env_remove("STW_ROOT")
            .args(["task", "finish", "--save"])
            .output()
            .unwrap();
        assert!(!finish.status.success(), "{finish:?}");
        assert!(
            String::from_utf8_lossy(&finish.stderr).contains("detached"),
            "{finish:?}"
        );
        assert_eq!(refs, git(&["show-ref"]));
    });
}
