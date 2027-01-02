#[path = "common/isolate.rs"]
mod isolate;

use serde_json::Value;
use std::io::Write as _;
use std::path::PathBuf;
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
    fn git_with(&self, args: &[&str], env: &[(&str, &str)], input: &str) -> String {
        let mut child = Command::new("git")
            .current_dir(&self.1)
            .envs(env.iter().copied())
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
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        // Tree objects are not text.
        String::from_utf8_lossy(&output.stdout).trim().into()
    }
    fn git(&self, args: &[&str]) -> String {
        self.git_with(args, &[], "")
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
        command
            .current_dir(&self.1)
            .env("STW_ACTOR", "planner")
            .env_remove("STW_AGENT")
            .env_remove("STW_ROOT")
            .args(args);
        command
    }
    fn call(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }
    fn run(&self, args: &[&str]) -> String {
        let output = self.call(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim_end().into()
    }
    /// Refused, with the reason on stderr, and nothing written.
    fn refused(&self, args: &[&str], why: &str) {
        let before = self.state();
        let output = self.call(args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains(why), "{args:?}: {said}");
        assert_eq!(self.state(), before, "{args:?}");
    }
    /// The result of a command with `--json`, checked against the published contract.
    fn json(&self, args: &[&str]) -> Value {
        let output = self.call(&[args, &["--json"]].concat());
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        let schema: Value = serde_json::from_str(include_str!("../schema/cli/1/wi.json")).unwrap();
        let schema = jsonschema::validator_for(&schema).unwrap();
        let errors: Vec<_> = schema.iter_errors(&value).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{value}: {errors:?}");
        value
    }
    fn state(&self) -> String {
        self.git(&["rev-parse", STATE])
    }
    fn file(&self, path: &str) -> String {
        self.git(&["cat-file", "blob", &format!("{STATE}:{path}")])
    }
    fn remove(&self, path: &str) {
        self.edit(&["--force-remove", path]);
    }
    /// Change one metadata file, as another version of stw or damage would.
    fn edit(&self, change: &[&str]) {
        let index = self.0.path().join("index");
        let index = [("GIT_INDEX_FILE", index.to_str().unwrap())];
        self.git_with(&["read-tree", STATE], &index, "");
        self.git_with(&[&["update-index", "--add"], change].concat(), &index, "");
        let tree = self.git_with(&["write-tree"], &index, "");
        let commit = self.git(&["commit-tree", &tree, "-p", STATE, "-m", "edit"]);
        self.git(&["update-ref", STATE, &commit]);
    }
    fn put(&self, path: &str, text: &str) {
        let blob = self.git_with(&["hash-object", "-w", "--stdin"], &[], text);
        self.edit(&["--cacheinfo", &format!("100644,{blob},{path}")]);
    }
}

#[test]
fn numbers_count_up_and_a_given_number_is_kept_once() {
    let repo = Repo::new();
    assert_eq!(repo.run(&["wi", "create", "First"]), "WI-0001");
    assert_eq!(repo.run(&["wi", "create", "Second"]), "WI-0002");
    assert_eq!(
        repo.run(&["wi", "create", "Old", "--number", "wi-376"]),
        "WI-0376"
    );
    assert_eq!(repo.run(&["wi", "create", "Next"]), "WI-0377");
    repo.refused(
        &["wi", "create", "Twice", "--number", "WI-0376"],
        "WI-0376 exists already",
    );
    repo.refused(&["wi", "create", "Zero", "--number", "WI-0"], "WI-0007");
    repo.refused(&["wi", "show", "WI-0009"], "no work item WI-0009");
    // The number is held by the mapping alone, so that a clash between clones stays solvable.
    let id = repo.file("work-item-numbers/0376");
    let fields: Value =
        serde_json::from_str(&repo.file(&format!("work-items/{id}/1.json"))).unwrap();
    assert_eq!(fields["id"], id.as_str());
    assert_eq!(fields.get("number"), None, "{fields}");
}

#[test]
fn concurrent_calls_get_different_numbers() {
    let repo = Repo::new();
    let calls: Vec<_> = (0..8)
        .map(|n| {
            repo.command(&["wi", "create", &format!("Item {n}")])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let mut numbers: Vec<_> = calls
        .into_iter()
        .map(|call| {
            let output = call.wait_with_output().unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap()
        })
        .collect();
    numbers.sort();
    numbers.dedup();
    assert_eq!(numbers.len(), 8);
}

#[test]
fn a_change_adds_a_version_and_earlier_ones_stay() {
    let repo = Repo::new();
    repo.run(&["wi", "create", "Title", "--description", "## Why\nfirst\n"]);
    let id = repo.file("work-item-numbers/0001");
    let first = repo.file(&format!("work-items/{id}/1.json"));
    let changed = repo.json(&["wi", "set", "WI-0001", "--priority", "P1"]);
    assert_eq!(changed["work_item"]["version"], 2);
    // The unchanged description is the same Git object.
    assert_eq!(
        repo.git(&["rev-parse", &format!("{STATE}:work-items/{id}/1.md")]),
        repo.git(&["rev-parse", &format!("{STATE}:work-items/{id}/2.md")]),
    );
    for n in 3..=11 {
        repo.run(&["wi", "set", "WI-0001", "--title", &format!("Title {n}")]);
    }
    let shown = repo.json(&["wi", "show", "WI-0001"]);
    assert_eq!(shown["work_item"]["version"], 11);
    assert_eq!(shown["work_item"]["title"], "Title 11");
    assert_eq!(shown["work_item"]["priority"], "P1");
    assert_eq!(shown["work_item"]["description"], "## Why\nfirst\n");
    let old = repo.json(&["wi", "show", "WI-0001", "--version", "1"]);
    assert_eq!(old["work_item"]["title"], "Title");
    assert_eq!(old["work_item"]["priority"], "P2");
    assert_eq!(old["work_item"]["current_version"], 11);
    assert_eq!(repo.file(&format!("work-items/{id}/1.json")), first);
    let history = repo.json(&["wi", "history", "WI-0001"]);
    let versions = history["versions"].as_array().unwrap();
    assert_eq!(versions.len(), 11);
    assert_eq!(versions[0]["changed"], serde_json::json!([]));
    assert_eq!(versions[1]["changed"], serde_json::json!(["priority"]));
    assert_eq!(versions[2]["changed"], serde_json::json!(["title"]));
    assert_eq!(versions[1]["actor"], "planner");
    let text = repo.run(&["wi", "history", "WI-0001"]);
    assert!(text.lines().next().unwrap().ends_with("planner  created"));
    repo.refused(
        &["wi", "show", "WI-0001", "--version", "12"],
        "no version 12",
    );
    repo.refused(
        &[
            "wi",
            "set",
            "WI-0001",
            "--title",
            "Late",
            "--expect-version",
            "10",
        ],
        "is at version 11, not 10",
    );
    repo.run(&[
        "wi",
        "set",
        "WI-0001",
        "--title",
        "Now",
        "--expect-version",
        "11",
    ]);
    repo.refused(&["wi", "set", "WI-0001"], "name a field");
    let before = repo.state();
    let same = repo.json(&["wi", "set", "WI-0001", "--title", "Now"]);
    assert_eq!(same["outcome"], "unchanged");
    assert_eq!(same["writes"], serde_json::json!([]));
    assert_eq!(repo.state(), before);
}

#[test]
fn the_list_shows_open_items_the_most_urgent_first() {
    let repo = Repo::new();
    repo.run(&["wi", "create", "Later", "--priority", "P3"]);
    repo.run(&["wi", "create", "Usual", "--kind", "bug"]);
    repo.run(&["wi", "create", "Urgent", "--priority", "p0"]);
    repo.run(&["wi", "create", "Done", "--priority", "P0"]);
    assert_eq!(
        repo.run(&["wi", "close", "WI-0004"]),
        "closed WI-0004  version 2"
    );
    let before = repo.state();
    assert_eq!(
        repo.run(&["wi", "list"]),
        "WI-0003  P0  open  feature  Urgent\n\
         WI-0002  P2  open  bug  Usual\n\
         WI-0001  P3  open  feature  Later"
    );
    let all = repo.json(&["wi", "list", "--all"]);
    assert_eq!(all["work_items"].as_array().unwrap().len(), 4);
    assert_eq!(repo.state(), before, "reading writes nothing");
    assert_eq!(
        repo.json(&["wi", "close", "WI-0004"])["outcome"],
        "unchanged"
    );
    assert_eq!(repo.state(), before);
    assert_eq!(
        repo.json(&["wi", "reopen", "WI-0004"])["outcome"],
        "reopened"
    );
    assert!(repo.run(&["wi", "list"]).contains("Done"));
}

#[test]
fn a_draft_names_the_sections_it_lacks_and_a_template_has_them() {
    let repo = Repo::new();
    let output = repo.call(&["wi", "create", "Draft", "--kind", "bug"]);
    assert!(output.status.success(), "{output:?}");
    let said = String::from_utf8(output.stderr).unwrap();
    for name in ["Why", "Reproduce", "Done when"] {
        assert!(said.contains(&format!("missing section {name};")), "{said}");
    }
    let json = repo.json(&["wi", "create", "Draft"]);
    assert!(json["warnings"][1].as_str().unwrap().contains("Scope"));
    let template = repo.run(&["wi", "template", "bug"]);
    assert_eq!(template, "## Why\n\n## Reproduce\n\n## Done when\n\n- [ ]");
    let written = repo.json(&["wi", "create", "Filled", "--description", "## Why\nx\n"]);
    assert_eq!(written["warnings"], serde_json::json!([]));
}

#[test]
fn a_description_comes_from_a_file_or_standard_input() {
    let repo = Repo::new();
    let path = repo.0.path().join("text.md");
    std::fs::write(&path, "## Why\nfrom a file\n").unwrap();
    repo.run(&["wi", "create", "File", "-F", path.to_str().unwrap()]);
    assert!(repo
        .run(&["wi", "show", "WI-0001"])
        .contains("\nfrom a file"));
    let mut child = repo
        .command(&["wi", "set", "WI-0001", "-F", "-"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"## Why\nfrom a pipe\n")
        .unwrap();
    assert!(child.wait().unwrap().success());
    assert!(repo
        .run(&["wi", "show", "WI-0001"])
        .contains("\nfrom a pipe"));
    std::fs::write(&path, vec![b'a'; (1 << 20) + 1]).unwrap();
    let path = path.to_str().unwrap();
    repo.refused(&["wi", "set", "WI-0001", "-F", path], "longer than 1 MiB");
    std::fs::write(path, [0xff]).unwrap();
    repo.refused(&["wi", "set", "WI-0001", "-F", path], "not UTF-8");
    std::fs::write(path, "a\0b").unwrap();
    repo.refused(&["wi", "set", "WI-0001", "-F", path], "NUL");
    let both = ["wi", "set", "WI-0001", "-F", path, "--description", "x"];
    repo.refused(&both, "cannot be used with");
}

#[test]
fn text_from_people_reaches_a_terminal_without_control_characters() {
    let repo = Repo::new();
    repo.refused(&["wi", "create", "bad\u{1b}[2J"], "control character");
    repo.refused(&["wi", "create", "  "], "missing work item title");
    let description = "safe\n\u{1b}]0;x\u{7}\u{202e}end\n";
    repo.run(&["wi", "create", "a\u{202e}b", "--description", description]);
    for args in [
        &["wi", "show", "WI-0001"][..],
        &["wi", "list"],
        &["wi", "history", "WI-0001"],
    ] {
        let text = repo.run(args);
        assert!(!text.contains(['\u{1b}', '\u{7}', '\u{202e}']), "{text:?}");
    }
    let json = repo.json(&["wi", "show", "WI-0001"]);
    assert_eq!(json["work_item"]["description"], description);
}

#[test]
fn writing_needs_a_name() {
    let repo = Repo::new();
    let before = repo.state();
    let mut command = repo.command(&["wi", "create", "Nameless"]);
    let output = command.env_remove("STW_ACTOR").output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("set STW_ACTOR"));
    assert_eq!(repo.state(), before);
}

#[test]
fn a_change_keeps_unknown_fields_and_damage_is_named() {
    let repo = Repo::new();
    repo.run(&["wi", "create", "Kept"]);
    repo.run(&["wi", "create", "Damaged"]);
    let id = repo.file("work-item-numbers/0001");
    let path = format!("work-items/{id}/1.json");
    let mut fields: Value = serde_json::from_str(&repo.file(&path)).unwrap();
    fields["project"] = "P1".into();
    repo.put(&path, &fields.to_string());
    repo.run(&["wi", "set", "WI-0001", "--priority", "P1"]);
    let next: Value = serde_json::from_str(&repo.file(&format!("work-items/{id}/2.json"))).unwrap();
    assert_eq!(next["project"], "P1");

    let other = repo.file("work-item-numbers/0002");
    repo.put(&format!("work-items/{other}/1.json"), "{}");
    let list = repo.json(&["wi", "list"]);
    assert_eq!(list["work_items"][0]["work_item"], "WI-0002");
    assert_eq!(list["work_items"][0]["state"], "unreadable");
    assert_eq!(list["work_items"][1]["work_item"], "WI-0001");
    repo.refused(
        &["wi", "show", "WI-0002"],
        "unreadable work item WI-0002 version 1",
    );
    let refused = repo.json(&["wi", "set", "WI-0002", "--priority", "P0"]);
    assert_eq!(refused["outcome"], "refused");
}

#[test]
fn the_last_version_is_never_read_as_the_one_before_it() {
    let repo = Repo::new();
    repo.run(&["wi", "create", "Item"]);
    repo.run(&["wi", "set", "WI-0001", "--priority", "P1"]);
    let id = repo.file("work-item-numbers/0001");
    let path = format!("work-items/{id}/2.json");
    let second = repo.file(&path);
    repo.remove(&path);
    for args in [
        &["wi", "show", "WI-0001"][..],
        &["wi", "set", "WI-0001", "--priority", "P0"],
    ] {
        repo.refused(args, "unreadable work item WI-0001 version 2");
    }
    let mut later: Value = serde_json::from_str(&second).unwrap();
    later["schema_version"] = 2.into();
    later.as_object_mut().unwrap().remove("title");
    repo.put(&path, &later.to_string());
    repo.refused(&["wi", "show", "WI-0001"], "version 2: newer format 2");
}

#[test]
fn an_unregistered_repository_has_no_work_items() {
    let repo = Repo::new();
    repo.git(&["update-ref", "-d", STATE]);
    let output = repo.call(&["wi", "create", "Nowhere"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("run stw init"));
    assert_eq!(repo.json(&["wi", "list"])["outcome"], "refused");
}

#[test]
fn a_push_carries_no_work_item() {
    let repo = Repo::new();
    let remote = repo.0.path().join("remote.git");
    let remote = remote.to_str().unwrap();
    repo.git(&["init", "-q", "--bare", "-b", "main", remote]);
    repo.git(&["remote", "add", "origin", remote]);
    repo.run(&[
        "wi",
        "create",
        "confidential-title",
        "--description",
        "confidential-text",
    ]);
    repo.run(&["push"]);
    // A public record gives a push of the data something to send.
    let mut append = repo
        .command(&["data", "append", "backlog", "B-1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    append.stdin.take().unwrap().write_all(b"{}").unwrap();
    assert!(append.wait().unwrap().success());
    repo.run(&["push", "--data"]);
    repo.run(&["push", "--all", "--data", "--root", "."]);
    let objects = repo.git(&[
        "--git-dir",
        remote,
        "cat-file",
        "--batch-all-objects",
        "--batch",
    ]);
    assert!(objects.contains("initial"), "{objects}");
    assert!(!objects.contains("confidential"), "{objects}");
    let refs = repo.git(&["--git-dir", remote, "for-each-ref", "--format=%(refname)"]);
    assert_eq!(refs, "refs/heads/main\nrefs/stw/data/backlog/B-1");
}
