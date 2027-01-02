#[path = "common/isolate.rs"]
mod isolate;

use serde_json::{json, Value};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const STATE: &str = "refs/stw/v2/state";

struct Repo(tempfile::TempDir, PathBuf);
impl Repo {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let repo = Self(temp, root);
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.name", "Example"]);
        repo.git(&["config", "user.email", "example@example.test"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo.git(&["config", "maintenance.auto", "false"]);
        repo.git(&["commit", "-q", "--allow-empty", "-m", "initial"]);
        repo.run(&["init"]);
        repo
    }
    fn git_bytes(&self, args: &[&str], env: &[(&str, &str)], input: &[u8]) -> Vec<u8> {
        let mut child = Command::new("git")
            .current_dir(&self.1)
            .envs(env.iter().copied())
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        output.stdout
    }
    fn git(&self, args: &[&str]) -> String {
        String::from_utf8(self.git_bytes(args, &[], b""))
            .unwrap()
            .trim()
            .into()
    }
    fn command_in(&self, dir: &Path, actor: &str, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
        command
            .current_dir(dir)
            .env("STW_ACTOR", actor)
            .env("STW_TASK_WORKTREES", self.0.path().join("worktrees"))
            .env_remove("STW_AGENT")
            .env_remove("STW_ROOT")
            .args(args);
        command
    }
    fn call_as(&self, actor: &str, args: &[&str]) -> Output {
        self.command_in(&self.1, actor, args).output().unwrap()
    }
    fn run_in(&self, dir: &Path, args: &[&str]) -> String {
        let output = self.command_in(dir, "author", args).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim_end().into()
    }
    fn run(&self, args: &[&str]) -> String {
        self.run_in(&self.1, args)
    }
    /// Refused, with the reason on stderr, and nothing written.
    fn refused(&self, actor: &str, args: &[&str], why: &str) {
        let before = self.state();
        let output = self.call_as(actor, args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains(why), "{args:?}: {said}");
        assert_eq!(self.state(), before, "{args:?}");
    }
    /// The result of a command with `--json`, checked against its published contract.
    fn json(&self, args: &[&str]) -> Value {
        self.json_in(&self.1, args)
    }
    fn json_in(&self, dir: &Path, args: &[&str]) -> Value {
        let output = self
            .command_in(dir, "author", &[args, &["--json"]].concat())
            .output()
            .unwrap();
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        let schema = match value["command"].as_str().unwrap() {
            "task show" => Some(include_str!("../schema/cli/1/task-show.json")),
            "task links" | "task set" | "task link add" | "task link remove" => {
                Some(include_str!("../schema/cli/1/task-link.json"))
            }
            "wi show" => Some(include_str!("../schema/cli/1/wi.json")),
            _ => None,
        };
        if let Some(schema) = schema {
            let schema: Value = serde_json::from_str(schema).unwrap();
            let schema = jsonschema::validator_for(&schema).unwrap();
            let errors: Vec<_> = schema.iter_errors(&value).map(|e| e.to_string()).collect();
            assert!(errors.is_empty(), "{value}: {errors:?}");
        }
        value
    }
    fn state(&self) -> String {
        self.git(&["rev-parse", STATE])
    }
    fn item(&self, title: &str, description: &str) {
        self.run(&["wi", "create", title, "--description", description]);
    }
    /// A started Task of `author` with the given items, and its checkout.
    fn start(&self, items: &[&str]) -> (String, PathBuf) {
        let mut args = vec!["task", "create", "Work", "--start"];
        for item in items {
            args.extend(["--wi", item]);
        }
        let started = self.json(&args);
        (
            started["id"].as_str().unwrap().into(),
            started["worktree"].as_str().unwrap().into(),
        )
    }
    fn links(&self, id: &str) -> Vec<Value> {
        self.json(&["task", "links", id])["work_items"]
            .as_array()
            .unwrap()
            .clone()
    }
    fn names(&self, id: &str) -> Vec<String> {
        let mut names: Vec<_> = self
            .links(id)
            .iter()
            .map(|item| item["work_item"].as_str().unwrap().into())
            .collect();
        names.sort();
        names
    }
    /// Change the metadata through an index of its own.
    fn rewrite(&self, change: impl FnOnce(&Self, &[(&str, &str)])) {
        let index = self.0.path().join("index");
        let index = [("GIT_INDEX_FILE", index.to_str().unwrap())];
        self.git_bytes(&["read-tree", STATE], &index, b"");
        change(self, &index);
        let tree = String::from_utf8(self.git_bytes(&["write-tree"], &index, b"")).unwrap();
        let commit = self.git(&["commit-tree", tree.trim(), "-p", STATE, "-m", "edit"]);
        self.git(&["update-ref", STATE, &commit]);
    }
    fn replace(&self, path: &str, bytes: &[u8]) {
        self.rewrite(|repo, index| {
            let blob = repo.git_bytes(&["hash-object", "-w", "--stdin"], &[], bytes);
            let info = format!("100644,{},{path}", String::from_utf8(blob).unwrap().trim());
            repo.git_bytes(&["update-index", "--add", "--cacheinfo", &info], index, b"");
        });
    }
    /// Store the Task as landed, which no command does yet.
    fn land(&self, id: &str, title: &str) {
        let path = format!("tasks/{}/{id}.cbor", &id[..2]);
        let mut task = self.git_bytes(&["cat-file", "blob", &format!("{STATE}:{path}")], &[], b"");
        let open = [title.as_bytes(), &[5, 1]].concat();
        let at = task.windows(open.len()).position(|w| w == open).unwrap();
        task[at + open.len() - 1] = 4;
        self.replace(&path, &task);
    }
}

const FULL: &str = "## Why\nw\n## Scope\ns\n## Done when\n- [ ] d\n";

#[test]
fn a_started_task_names_missing_sections_and_the_link_shows_from_both_sides() {
    let repo = Repo::new();
    repo.item("Feature", "## Why\nw\n## Done when\n- [ ] d\n");
    repo.run(&[
        "wi",
        "create",
        "Bug",
        "--kind",
        "bug",
        "--description",
        "## Why\nw\n",
    ]);
    let output = repo.call_as(
        "author",
        &[
            "task", "create", "Work", "--start", "--wi", "WI-0001", "--wi", "WI-0002",
        ],
    );
    assert!(output.status.success(), "{output:?}");
    let said = String::from_utf8(output.stderr).unwrap();
    for warning in [
        "warning: WI-0001 has no section Scope",
        "warning: WI-0002 has no section Reproduce",
        "warning: WI-0002 has no section Done when",
    ] {
        assert!(said.contains(warning), "{said}");
    }
    let id = String::from_utf8(output.stdout).unwrap();
    let id = id.split_whitespace().next().unwrap();
    let shown = repo.json(&["task", "show", id]);
    let items = shown["task"]["work_items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert!(items
        .iter()
        .all(|item| item["read_version"] == 1 && item["changed"] == false));
    assert!(repo
        .run(&["task", "show", id])
        .contains("  WI-0001  Feature"));
    let item = repo.json(&["wi", "show", "WI-0001"]);
    assert_eq!(
        item["work_item"]["tasks"],
        json!([{"id":id, "state":"active", "title":"Work"}])
    );
    let text = repo.run(&["wi", "show", "WI-0002"]);
    assert!(
        text.contains(&format!("\nTasks:\n  {id}  active  Work")),
        "{text}"
    );
}

#[test]
fn a_later_change_of_the_text_is_shown_until_the_item_is_linked_again() {
    let repo = Repo::new();
    repo.item("Item", FULL);
    let (id, worktree) = repo.start(&["WI-0001"]);
    repo.run(&["wi", "set", "WI-0001", "--priority", "P0"]);
    assert_eq!(
        repo.links(&id)[0]["changed"],
        false,
        "priority is no requirement"
    );
    repo.run(&["wi", "set", "WI-0001", "--title", "Renamed"]);
    let link = repo.links(&id).remove(0);
    assert_eq!(
        (
            &link["changed"],
            &link["read_version"],
            &link["current_version"]
        ),
        (&json!(true), &json!(1), &json!(3))
    );
    let text = repo.run(&["task", "show", &id]);
    assert!(
        text.contains("WI-0001  Renamed  (changed since version 1, now 3)"),
        "{text}"
    );
    let status = repo.run_in(&worktree, &["status"]);
    assert!(
        status.contains("Info: work item WI-0001 changed since the Task read it"),
        "{status}"
    );
    let linked = repo.json(&["task", "link", "add", &id, "--wi", "WI-0001"]);
    assert_eq!(linked["outcome"], "linked");
    assert_eq!(repo.links(&id)[0]["changed"], false);
    let before = repo.state();
    let again = repo.json(&["task", "link", "add", &id, "--wi", "WI-0001"]);
    assert_eq!(again["outcome"], "unchanged");
    assert_eq!(repo.state(), before);
}

#[test]
fn a_change_of_description_or_kind_counts_and_the_old_text_does_not() {
    let repo = Repo::new();
    repo.item("Item", FULL);
    let (id, _) = repo.start(&["WI-0001"]);
    for (set, old) in [
        (
            ["--description", "## Why\nanother\n"],
            ["--description", FULL],
        ),
        (["--kind", "bug"], ["--kind", "feature"]),
    ] {
        repo.run(&["wi", "set", "WI-0001", set[0], set[1]]);
        assert_eq!(repo.links(&id)[0]["changed"], true, "{set:?}");
        repo.run(&["wi", "set", "WI-0001", old[0], old[1]]);
        assert_eq!(repo.links(&id)[0]["changed"], false, "{old:?}");
    }
}

#[test]
fn a_start_warns_of_an_item_that_cannot_be_read_and_starts() {
    let repo = Repo::new();
    repo.item("Item", FULL);
    let id = repo.run(&["task", "create", "Work", "--wi", "WI-0001"]);
    let folder = repo.git(&["ls-tree", "--name-only", STATE, "work-items/"]);
    repo.rewrite(|repo, index| {
        repo.git_bytes(&["rm", "--cached", "-rq", &folder], index, b"");
    });
    let output = repo.call_as("author", &["task", "start", &id]);
    assert!(output.status.success(), "{output:?}");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("cannot be read"), "{said}");
}

#[test]
fn an_item_of_another_repository_is_unknown_although_the_id_is_here() {
    let repo = Repo::new();
    repo.item("Item", FULL);
    let id = repo.run(&["task", "create", "Work", "--wi", "WI-0001"]);
    let link = repo.links(&id).remove(0);
    // The stored scope of the link, changed to a repository that is not this one.
    let own = decode(link["scope_id"].as_str().unwrap());
    let path = format!("tasks/{}/{id}.cbor", &id[..2]);
    let mut task = repo.git_bytes(&["cat-file", "blob", &format!("{STATE}:{path}")], &[], b"");
    let at = task.windows(own.len()).rposition(|w| w == own).unwrap();
    task[at] ^= 1;
    repo.replace(&path, &task);
    let link = repo.links(&id).remove(0);
    assert_eq!(link["work_item"], Value::Null, "{link}");
    assert_eq!(link["title"], Value::Null);
    let item = repo.json(&["wi", "show", "WI-0001"]);
    assert_eq!(item["work_item"]["tasks"], json!([]));
}

/// The bytes that an ID of 21 characters writes.
fn decode(text: &str) -> [u8; 13] {
    const ALPHABET: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut bits: u128 = 0;
    for c in text.chars() {
        bits = bits << 5 | ALPHABET.find(c).unwrap() as u128;
    }
    bits.to_be_bytes()[3..].try_into().unwrap()
}

#[test]
fn links_are_added_and_removed_one_by_one() {
    let repo = Repo::new();
    repo.item("One", FULL);
    repo.item("Two", "## Why\nw\n");
    let id = repo.run(&["task", "create", "Work", "--wi", "WI-0001"]);
    assert_eq!(
        repo.links(&id)[0]["read_version"],
        Value::Null,
        "not started"
    );
    let added = repo.json(&["task", "link", "add", &id, "--wi", "wi-2"]);
    assert_eq!(
        added["warnings"],
        json!([]),
        "a planned Task is warned at its start"
    );
    assert_eq!(repo.names(&id), ["WI-0001", "WI-0002"]);
    let before = repo.state();
    let again = repo.json(&["task", "link", "add", &id, "--wi", "WI-0002"]);
    assert_eq!(again["outcome"], "unchanged");
    assert_eq!(repo.state(), before);
    let removed = repo.json(&["task", "link", "remove", &id, "--wi", "WI-0001"]);
    assert_eq!(removed["outcome"], "unlinked");
    assert_eq!(repo.names(&id), ["WI-0002"]);
    let absent = repo.json(&["task", "link", "remove", &id, "--wi", "WI-0001"]);
    assert_eq!(absent["outcome"], "unchanged");
    repo.refused(
        "author",
        &["task", "link", "add", &id, "--wi", "WI-0009"],
        "no work item WI-0009; create it first: stw wi create TITLE --number WI-0009",
    );
    repo.refused(
        "author",
        &["task", "create", "Other", "--wi", "WI-0009"],
        "no work item WI-0009",
    );
    // Linked after the start: the version of that moment is read and the item is checked.
    let (started, _) = repo.start(&[]);
    let added = repo.json(&["task", "link", "add", &started, "--wi", "WI-0002"]);
    assert_eq!(
        added["warnings"],
        json!([
            "WI-0002 has no section Scope",
            "WI-0002 has no section Done when"
        ])
    );
    assert_eq!(repo.links(&started)[0]["read_version"], 1);
    repo.run(&["task", "link", "remove", &started, "--wi", "WI-0002"]);
    assert!(repo.links(&started).is_empty());
    // Removing names no item that would have to be created.
    let output = repo.call_as(
        "author",
        &["task", "link", "remove", &started, "--wi", "WI-0123"],
    );
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success() && said.contains("no work item WI-0123"));
    assert!(!said.contains("create it first"), "{said}");
}

#[test]
fn the_holder_and_the_author_of_the_finish_may_change_a_task() {
    let repo = Repo::new();
    repo.item("Item", FULL);
    let planned = repo.run(&["task", "create", "Planned"]);
    let output = repo.call_as("other", &["task", "set", &planned, "--title", "Anyone"]);
    assert!(output.status.success(), "{output:?}");
    repo.refused(
        "unknown",
        &["task", "set", &planned, "--title", "x"],
        "set STW_ACTOR",
    );

    let (id, worktree) = repo.start(&[]);
    let title = ["task", "set", &id, "--title", "New"];
    let link = ["task", "link", "add", &id, "--wi", "WI-0001"];
    repo.refused("other", &title, "is claimed by author");
    repo.refused("other", &link, "is claimed by author");
    std::fs::write(worktree.join("file"), "x\n").unwrap();
    repo.run_in(&worktree, &["add", "file"]);
    repo.run_in(&worktree, &["commit", "-m", "feat: file"]);
    repo.run_in(&worktree, &["task", "finish"]);
    repo.refused(
        "other",
        &title,
        "was finished by author; only the author can change it",
    );
    assert_eq!(repo.json(&title)["outcome"], "retitled");
    assert_eq!(repo.json(&link)["outcome"], "linked");
    // The finish is still proved: its Revision can be saved.
    repo.run(&["task", "save", &id]);
    let shown = repo.json(&["task", "show", &id]);
    assert_eq!(shown["task"]["title"], "New");
    assert_eq!(shown["task"]["revisions"], json!([format!("{id}/1")]));
    repo.refused(
        "author",
        &["task", "set", &id, "--title", "a\u{7}"],
        "control character",
    );
}

#[test]
fn after_a_take_of_a_finished_task_the_new_holder_changes_it_and_the_author_does_not() {
    let repo = Repo::new();
    repo.item("Item", FULL);
    let (id, worktree) = repo.start(&[]);
    std::fs::write(worktree.join("file"), "x\n").unwrap();
    repo.run_in(&worktree, &["add", "file"]);
    repo.run_in(&worktree, &["commit", "-m", "feat: file"]);
    repo.run_in(&worktree, &["task", "finish"]);
    assert!(repo
        .call_as("other", &["task", "take", &id])
        .status
        .success());
    let title = ["task", "set", &id, "--title", "Theirs"];
    let link = ["task", "link", "add", &id, "--wi", "WI-0001"];
    repo.refused("author", &title, "was taken over by other");
    repo.refused("author", &link, "was taken over by other");
    for args in [&title[..], &link[..]] {
        let output = repo.call_as("other", args);
        assert!(output.status.success(), "{output:?}");
    }
}

#[test]
fn a_landed_task_stays_and_shows_no_change_of_its_items() {
    let repo = Repo::new();
    repo.item("Item", FULL);
    let (id, _) = repo.start(&["WI-0001"]);
    repo.run(&["wi", "set", "WI-0001", "--title", "Later"]);
    repo.land(&id, "Work");
    let link = repo.links(&id).remove(0);
    assert_eq!(link["changed"], Value::Null);
    assert_eq!(link["current_version"], 2);
    for args in [
        &["task", "set", &id, "--title", "x"][..],
        &["task", "link", "add", &id, "--wi", "WI-0001"],
        &["task", "link", "remove", &id, "--wi", "WI-0001"],
    ] {
        repo.refused("author", args, "has landed and stays as it is");
    }
}

#[test]
fn concurrent_changes_of_one_task_all_arrive() {
    let repo = Repo::new();
    for n in 1..=4 {
        repo.item(&format!("Item {n}"), FULL);
    }
    let (id, _) = repo.start(&[]);
    let mut calls: Vec<_> = (1..=4)
        .map(|n| {
            vec![
                "task".to_owned(),
                "link".into(),
                "add".into(),
                id.clone(),
                "--wi".into(),
                format!("WI-{n}"),
            ]
        })
        .collect();
    calls.push(
        ["task", "set", &id, "--title", "Renamed"]
            .map(String::from)
            .to_vec(),
    );
    let running: Vec<_> = calls
        .iter()
        .map(|args| {
            let args: Vec<_> = args.iter().map(String::as_str).collect();
            repo.command_in(&repo.1, "author", &args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for call in running {
        let output = call.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    assert_eq!(
        repo.names(&id),
        ["WI-0001", "WI-0002", "WI-0003", "WI-0004"]
    );
    assert!(repo.links(&id).iter().all(|item| item["read_version"] == 1));
    assert_eq!(
        repo.json(&["task", "show", &id])["task"]["title"],
        "Renamed"
    );
}
