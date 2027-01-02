//! `stw serve` over real sockets: what it answers, whom it refuses, and that it changes nothing.
#[path = "common/isolate.rs"]
mod isolate;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn run(dir: &PathBuf, program: &str, args: &[&str]) -> String {
    let out = Command::new(program)
        .current_dir(dir)
        .env("STW_ACTOR", "starter")
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?} {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().into()
}
fn git(dir: &PathBuf, args: &[&str]) -> String {
    run(dir, "git", args)
}
fn stw(dir: &PathBuf, args: &[&str]) -> String {
    run(dir, env!("CARGO_BIN_EXE_stw"), args)
}

fn repository(temp: &tempfile::TempDir, name: &str) -> PathBuf {
    let dir = temp.path().join(name);
    std::fs::create_dir(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "user.name", "Example"]);
    git(&dir, &["config", "user.email", "example@example.test"]);
    git(&dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
    dir
}

/// Stops its own server, and no other.
struct Server(Child, u16);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Server {
    fn start(dirs: &[&PathBuf]) -> Self {
        Self::start_with(dirs, Stdio::inherit())
    }
    /// Started in a folder of its own choice, as a user may.
    fn start_in(cwd: &PathBuf, dirs: &[&PathBuf]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
        command.current_dir(cwd);
        Self::spawn(command, dirs, Stdio::inherit())
    }
    fn start_with(dirs: &[&PathBuf], stderr: Stdio) -> Self {
        Self::spawn(Command::new(env!("CARGO_BIN_EXE_stw")), dirs, stderr)
    }
    fn spawn(mut command: Command, dirs: &[&PathBuf], stderr: Stdio) -> Self {
        let mut child = command
            .args(["serve", "--port", "0"])
            .args(dirs)
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let port = line
            .trim()
            .strip_prefix("http://127.0.0.1:")
            .and_then(|rest| rest.strip_suffix('/'))
            .unwrap_or_else(|| panic!("no address: {line:?}"))
            .parse()
            .unwrap();
        Self(child, port)
    }
    fn open(&self, request: &str) -> TcpStream {
        let mut stream = TcpStream::connect(("127.0.0.1", self.1)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        stream
    }
    /// Status, headers (lower case) and body of one answer.
    fn ask(&self, method: &str, path: &str, headers: &[String]) -> (u16, String, String) {
        let mut request = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
        for header in headers {
            request.push_str(header);
            request.push_str("\r\n");
        }
        request.push_str("Content-Length: 0\r\n\r\n");
        let mut answer = String::new();
        self.open(&request).read_to_string(&mut answer).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, head.to_lowercase(), body.into())
    }
    fn host(&self) -> String {
        format!("Host: 127.0.0.1:{}", self.1)
    }
    fn overview(&self) -> serde_json::Value {
        let (status, _, body) = self.ask("GET", "/api/v1/overview", &[self.host()]);
        assert_eq!(status, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    }
}

#[test]
fn the_overview_has_version_repositories_and_tasks_and_changes_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    let plain = repository(&temp, "plain");
    stw(&one, &["init"]);
    let planned = stw(&one, &["task", "create", "planned"]);
    let started = stw(&one, &["task", "create", "started"]);
    stw(&one, &["task", "start", &started]);
    std::fs::write(plain.join("new"), "x").unwrap();
    let refs = git(&one, &["for-each-ref"]);
    let index = std::fs::read(one.join(".git/index")).ok();

    let server = Server::start(&[&one, &plain]);
    let found = server.overview();
    let folder = temp.path().canonicalize().unwrap();
    for local in [temp.path(), folder.as_path()] {
        assert!(
            !found.to_string().contains(local.to_str().unwrap()),
            "{found}"
        );
    }
    assert_eq!(
        server.overview()["repositories"][1]["id"],
        found["repositories"][1]["id"]
    );
    assert_eq!(found["api"], "v1");
    let version = stw(&one, &["--version"]);
    assert!(version.starts_with(&format!("stw {} (", found["version"].as_str().unwrap())));
    assert!(found["unavailable"]
        .as_array()
        .unwrap()
        .contains(&"needs-owner".into()));
    for id in found["unavailable"].as_array().unwrap() {
        let id = id.as_str().unwrap();
        assert!(
            id.bytes().all(|c| c.is_ascii_lowercase() || c == b'-'),
            "an identifier, not prose: {id}"
        );
    }
    let repo = &found["repositories"][0];
    assert_eq!(
        (&repo["name"], &repo["branch"]),
        (&"one".into(), &"main".into())
    );
    assert_eq!(repo["id"].as_str().unwrap().len(), 21);
    assert_eq!(repo["registered"], true);
    assert_eq!(repo["files"], 0);
    assert!(repo["upstream"].is_null() && repo["ahead"].is_null() && repo["problem"].is_null());
    let task = |id: &str| {
        repo["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|task| task["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(task(&planned)["state"], "planned");
    assert!(task(&planned)["holder"].is_null());
    let folder_name = task(&started)["worktree"].as_str().unwrap().to_owned();
    assert!(
        folder_name.starts_with(&started) && !folder_name.contains('/'),
        "{folder_name}"
    );
    // The first answer may come before the checkout is read; it then claims nothing about it.
    let active = task(&started);
    assert!(
        ["unread", "not-started"].contains(&active["state"].as_str().unwrap()),
        "{active}"
    );
    assert_eq!(
        (&active["holder"], &active["stream"]),
        (&"starter".into(), &"main".into())
    );
    for task in repo["tasks"].as_array().unwrap() {
        let short = task["short"].as_str().unwrap();
        assert!(short.len() >= 4 && task["id"].as_str().unwrap().starts_with(short));
    }
    assert_ne!(task(&planned)["short"], task(&started)["short"]);
    let other = &found["repositories"][1];
    assert!(other["registered"] == false && other["problem"].is_null());
    assert!(other["id"].as_str().unwrap().starts_with("local-"));
    assert_eq!(other["files"], 1);
    assert_eq!(other["tasks"].as_array().unwrap().len(), 0);

    assert_eq!(git(&one, &["for-each-ref"]), refs);
    assert_eq!(std::fs::read(one.join(".git/index")).ok(), index);
}

#[test]
fn finished_tasks_are_shown_and_stream_takes_precedence() {
    let temp = tempfile::tempdir().unwrap();
    let repo = repository(&temp, "one");
    stw(&repo, &["init"]);
    let finished = stw(&repo, &["task", "create", "finished"]);
    let started: serde_json::Value =
        serde_json::from_str(&stw(&repo, &["task", "start", &finished, "--json"])).unwrap();
    let worktree = PathBuf::from(started["worktree"].as_str().unwrap());
    std::fs::write(worktree.join("one"), "one\n").unwrap();
    std::fs::write(worktree.join("two"), "two\n").unwrap();
    git(&worktree, &["add", "one", "two"]);
    git(&worktree, &["commit", "-m", "work"]);
    stw(&worktree, &["task", "finish", "--save"]);
    let server = Server::start(&[&repo]);
    let task = |value: &serde_json::Value| {
        value["repositories"][0]["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|task| task["id"] == finished)
            .unwrap()
            .clone()
    };
    // The first answer may come before the Records are read; it then claims nothing about the Task.
    let first = task(&server.overview());
    assert!(
        ["unread", "finished"].contains(&first["state"].as_str().unwrap()),
        "{first}"
    );
    // The Tasks page shows the day it was finished.
    let ends = server.get("/api/v1/ends").1;
    assert_eq!(ends["ends"][0]["task"], finished, "{ends}");
    assert!(ends["ends"][0]["at"].as_i64().is_some(), "{ends}");
    let counted = counted(&server);
    let finished_task = task(&counted);
    assert!(finished_task["holder"].is_null(), "{finished_task}");
    assert_eq!(finished_task["state"], "finished", "{finished_task}");
    assert_eq!(finished_task["finished_by"], "starter", "{finished_task}");
    assert_eq!(finished_task["work"]["files"], 2, "{finished_task}");
    assert_eq!(finished_task["work"]["added"], 2, "{finished_task}");
    assert_eq!(finished_task["work"]["unsaved"], 0, "{finished_task}");
    assert_eq!(finished_task["work"]["unassigned"], 0, "{finished_task}");
    git(
        &repo,
        &[
            "merge",
            "--ff-only",
            "--no-edit",
            &git(&worktree, &["rev-parse", "HEAD"]),
        ],
    );
    assert_eq!(task(&server.overview())["state"], "finished-on-stream");
    let landed = task(&self::counted(&server));
    assert_eq!(landed["work"]["unsaved"], 0, "{landed}");
    assert_eq!(landed["work"]["unassigned"], 0, "{landed}");
}

#[test]
fn only_get_under_its_own_names_and_from_its_own_page() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::start(&[&repository(&temp, "one")]);
    let port = server.1;
    let ask = |method: &str, headers: &[&str]| {
        let headers: Vec<String> = headers.iter().map(|h| h.to_string()).collect();
        let (status, head, body) = server.ask(method, "/api/v1/overview", &headers);
        assert!(!head.contains("access-control-"), "{head}");
        assert!(
            head.contains("content-security-policy: default-src 'none'"),
            "{head}"
        );
        assert!(head.contains("x-content-type-options: nosniff"), "{head}");
        assert!(status == 200 || body.is_empty(), "{body}");
        status
    };
    let host = server.host();
    let localhost = format!("Host: localhost:{port}");
    let own = format!("Origin: http://localhost:{port}");
    assert_eq!(ask("GET", &[&host]), 200);
    assert_eq!(ask("GET", &[&localhost, &own]), 200);
    // A name that resolves here, another port, two names, no name.
    assert_eq!(
        ask("GET", &[&format!("Host: attacker.example:{port}")]),
        403
    );
    assert_eq!(ask("GET", &["Host: 127.0.0.1"]), 403);
    assert_eq!(ask("GET", &[&host, "Host: attacker.example"]), 403);
    assert_eq!(ask("GET", &[]), 403);
    for origin in [
        "Origin: http://attacker.example",
        "Origin: null",
        &format!("Origin: https://127.0.0.1:{port}"),
    ] {
        assert_eq!(ask("GET", &[&host, origin]), 403, "{origin}");
    }
    for method in ["POST", "PUT", "DELETE", "OPTIONS", "HEAD"] {
        assert_eq!(ask(method, &[&host]), 405, "{method}");
    }
    let (status, _, _) = server.ask("GET", "/api/v1/repositories", &[server.host()]);
    assert_eq!(status, 404);
}

#[test]
fn a_registered_repository_with_unreadable_state_stays_registered() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    // Stored state that is no metadata tree.
    git(&one, &["update-ref", "refs/stw/v2/state", "HEAD"]);
    let mut server = Server::start_with(&[&one], Stdio::piped());
    let repo = &server.overview()["repositories"][0];
    assert_eq!(repo["registered"], true, "{repo}");
    assert_eq!(repo["problem"], "cannot read the Tasks");
    server.overview();
    // The cause is said on the terminal, once.
    let mut said = String::new();
    let mut terminal = server.0.stderr.take().unwrap();
    server.0.kill().unwrap();
    terminal.read_to_string(&mut said).unwrap();
    assert_eq!(said.matches("cannot read the Tasks").count(), 1, "{said}");
}

#[test]
fn the_page_comes_from_the_binary_under_the_same_guard() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::start(&[&repository(&temp, "one")]);
    for (path, kind) in [
        ("/", "text/html"),
        ("/app.js", "text/javascript"),
        ("/app.css", "text/css"),
    ] {
        let (status, head, body) = server.ask("GET", path, &[server.host()]);
        assert_eq!(status, 200, "{path}");
        assert!(head.contains(&format!("content-type: {kind}")), "{head}");
        assert!(head.contains("content-security-policy:"), "{head}");
        assert!(!body.is_empty(), "{path}");
        let (status, _, _) = server.ask("GET", path, &["Host: attacker.example".into()]);
        assert_eq!(status, 403, "{path}");
    }
}

#[test]
fn events_say_only_that_something_changed() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let server = Server::start(&[&one]);
    let request = format!("GET /api/v1/events HTTP/1.1\r\n{}\r\n\r\n", server.host());
    let stream = server.open(&request);
    let socket = stream.try_clone().unwrap();
    let mut lines = BufReader::new(stream).lines();
    // The next event within `wait`, keep-alive comments aside.
    let mut event = |wait: u64| {
        let end = Instant::now() + Duration::from_secs(wait);
        let mut name = None;
        loop {
            let left = end.checked_duration_since(Instant::now())?;
            socket.set_read_timeout(Some(left)).unwrap();
            let line = lines.next()?.ok()?;
            if let Some(word) = line.strip_prefix("event: ") {
                name = Some(word.to_owned());
            } else if let Some(data) = line.strip_prefix("data: ") {
                return Some((name?, data.to_owned()));
            }
        }
    };
    let changed = Some(("changed".to_owned(), "{}".to_owned()));
    // On connect, and once when the first reading is in.
    assert_eq!(event(10), changed);
    assert_eq!(event(20), changed);
    assert_eq!(event(12), None, "nothing changed");
    // The overview does not tell of a commit on a branch without an upstream; the Records do.
    git(&one, &["commit", "-q", "--allow-empty", "-m", "plain"]);
    assert_eq!(event(20), changed);
    stw(&one, &["task", "create", "new"]);
    assert_eq!(event(20), changed);
}

#[test]
fn reading_a_checkout_starts_no_program_its_config_names() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    std::fs::write(one.join("file"), "a").unwrap();
    git(&one, &["add", "file"]);
    git(&one, &["commit", "-q", "-m", "file"]);
    let mark = temp.path().join("ran");
    let program = format!("touch {}; cat", mark.display());
    git(&one, &["config", "filter.x.clean", &program]);
    std::fs::write(one.join(".gitattributes"), "* filter=x\n").unwrap();
    std::fs::write(one.join("file"), "b").unwrap();
    let server = Server::start(&[&one]);
    assert_eq!(server.overview()["repositories"][0]["files"], 2);
    assert!(!mark.exists());
}

#[test]
fn a_folder_without_a_repository_is_refused_before_listening() {
    let temp = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .args(["serve", "--port", "0"])
        .arg(temp.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty());
}

#[test]
fn two_clones_of_one_repository_are_told_apart() {
    let temp = tempfile::tempdir().unwrap();
    let origin = repository(&temp, "origin");
    stw(&origin, &["init"]);
    let planned = stw(&origin, &["task", "create", "planned"]);
    let clones: Vec<PathBuf> = ["a", "b"]
        .map(|parent| {
            let dir = temp.path().join(parent);
            std::fs::create_dir(&dir).unwrap();
            git(&dir, &["clone", "-q", origin.to_str().unwrap(), "same"]);
            let clone = dir.join("same");
            git(
                &clone,
                &[
                    "fetch",
                    "-q",
                    "origin",
                    "refs/stw/v2/state:refs/stw/v2/state",
                ],
            );
            clone
        })
        .into();
    let server = Server::start(&[&clones[0], &clones[1], &origin]);
    let found = server.overview();
    assert_ne!(
        found["repositories"][0]["work_item_source"],
        found["repositories"][1]["work_item_source"]
    );
    let repos = found["repositories"].as_array().unwrap();
    for repo in repos {
        assert_eq!(repo["id"], repos[0]["id"]);
        assert_eq!(repo["tasks"][0]["id"], planned.as_str(), "{repo}");
    }
    let names: Vec<_> = repos.iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["a/same", "b/same", "origin"]);
    let keys: std::collections::BTreeSet<_> =
        repos.iter().map(|r| r["key"].as_str().unwrap()).collect();
    assert_eq!(keys.len(), 3, "{found}");
}

/// The answer once every Task has its numbers.
fn counted(server: &Server) -> serde_json::Value {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let found = server.overview();
        let tasks = found["repositories"][0]["tasks"].as_array().unwrap();
        if tasks.iter().all(|task| !task["work"].is_null()) {
            return found;
        }
        assert!(Instant::now() < end, "{found}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn task_of<'a>(found: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    let tasks = found["repositories"][0]["tasks"].as_array().unwrap();
    tasks.iter().find(|task| task["id"] == id).unwrap()
}

/// Puts bytes that are no Task where the Task is stored.
fn spoil(dir: &PathBuf, id: &str) {
    let script = "export GIT_INDEX_FILE=.git/spoil; git read-tree refs/stw/v2/state \
        && blob=$(echo broken | git hash-object -w --stdin) \
        && git update-index --add --cacheinfo \"100644,$blob,$1\" \
        && git update-ref refs/stw/v2/state \
            $(git commit-tree $(git write-tree) -p refs/stw/v2/state -m spoil)";
    let path = format!("tasks/{}/{id}.cbor", &id[..2]);
    run(dir, "sh", &["-c", script, "sh", &path]);
}

/// A started Task and its checkout.
fn started(dir: &PathBuf, title: &str, actor: &str) -> (String, PathBuf) {
    let id = stw(dir, &["task", "create", title]);
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .env("STW_ACTOR", actor)
        .args(["task", "start", &id])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let out = String::from_utf8(out.stdout).unwrap();
    (id, PathBuf::from(out.trim().split_once("  ").unwrap().1))
}

fn record(worktree: &PathBuf, actor: &str, file: &str, message: &str) {
    git(worktree, &["add", file]);
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(worktree)
        .env("STW_ACTOR", actor)
        .args(["commit", "-m", message, file])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn files_the_commits_change_and_uncommitted_files_are_counted_as_the_present_viewer_does() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    std::fs::write(one.join("kept"), "a\nb\nc\n").unwrap();
    git(&one, &["add", "kept"]);
    git(&one, &["commit", "-q", "-m", "kept"]);
    stw(&one, &["init"]);
    let planned = stw(&one, &["task", "create", "planned"]);
    let (id, worktree) = started(&one, "work", "starter");
    std::fs::write(worktree.join("saved"), "1\n2\n").unwrap();
    record(&worktree, "starter", "saved", "saved");
    std::fs::write(worktree.join("both"), "1\n").unwrap();
    record(&worktree, "starter", "both", "both");
    std::fs::write(worktree.join("both"), "1\n2\n").unwrap();
    std::fs::write(worktree.join("kept"), "a\n").unwrap();
    std::fs::write(worktree.join("new"), "1\n2\n3\n").unwrap();
    std::fs::write(worktree.join("binary"), b"\0\x01").unwrap();
    let index = std::fs::read(one.join(".git/index")).ok();
    let server = Server::start(&[&one]);
    let found = counted(&server);
    // saved, both: changed by commits; both, kept, new, binary: not committed, so `both` counts on both sides.
    // Lines from the base to the checkout, each file once: +2 +2 +3, -2 of `kept`.
    assert_eq!(
        task_of(&found, &id)["work"],
        serde_json::json!({"files": 2, "unsaved": 4, "added": 7, "removed": 2, "unassigned": 0}),
        "{found}"
    );
    assert_eq!(
        task_of(&found, &planned)["work"],
        serde_json::json!({"files": 0, "unsaved": 0, "added": 0, "removed": 0, "unassigned": 0})
    );
    assert_eq!(std::fs::read(one.join(".git/index")).ok(), index);
}

#[test]
fn the_states_of_a_task_from_its_records_checkout_and_stream() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let (fresh, _) = started(&one, "fresh", "starter");
    let (dirty, dirty_tree) = started(&one, "dirty", "starter");
    std::fs::write(dirty_tree.join("file"), "x\n").unwrap();
    let (ahead, ahead_tree) = started(&one, "ahead", "starter");
    git(
        &ahead_tree,
        &["commit", "-q", "--allow-empty", "-m", "by hand"],
    );
    let (working, working_tree) = started(&one, "working", "starter");
    std::fs::write(working_tree.join("file"), "w\n").unwrap();
    record(&working_tree, "starter", "file", "work");
    let (landed, landed_tree) = started(&one, "landed", "starter");
    std::fs::write(landed_tree.join("landed"), "l\n").unwrap();
    record(&landed_tree, "starter", "landed", "landed");
    let tip = git(&landed_tree, &["rev-parse", "HEAD"]);
    git(&one, &["merge", "-q", "--ff-only", &tip]);
    let broken = stw(&one, &["task", "create", "broken"]);
    spoil(&one, &broken);
    let server = Server::start(&[&one]);
    let found = counted(&server);
    for (id, state) in [
        (&fresh, "not-started"),
        (&dirty, "in-work"),
        (&ahead, "unsaved"),
        (&working, "in-work"),
        (&landed, "on-stream"),
    ] {
        assert_eq!(task_of(&found, id)["state"], state, "{found}");
    }
    let unreadable = task_of(&found, &broken);
    assert_eq!(unreadable["state"], "unreadable", "{found}");
    assert!(unreadable["work"]["files"].is_null() && !unreadable["work"].is_null());
    assert!(task_of(&found, &landed)["since"].is_null());
}

#[test]
fn the_tools_of_author_and_holder_and_no_guess() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let (named, _) = started(&one, "named", "codex-md-b");
    let (unnamed, unnamed_tree) = started(&one, "unnamed", "terra-md-b");
    let (silent, silent_tree) = started(&one, "silent", "terra");
    std::fs::write(unnamed_tree.join("file"), "a\n").unwrap();
    let trailer = "work\n\nCo-Authored-By: Claude X <noreply@anthropic.com>";
    record(&unnamed_tree, "terra-md-b", "file", trailer);
    std::fs::write(silent_tree.join("file"), "b\n").unwrap();
    let trailer = "work\n\nCo-Authored-By: Somebody <someone@example.test>";
    record(&silent_tree, "terra", "file", trailer);
    let server = Server::start(&[&one]);
    let found = server.overview();
    let tools = |id: &str| {
        let task = task_of(&found, id);
        (task["author"].clone(), task["tool"].clone())
    };
    let none = serde_json::Value::Null;
    assert_eq!(tools(&named), (none.clone(), "codex".into()));
    assert_eq!(tools(&unnamed), ("claude".into(), "claude".into()));
    assert_eq!(tools(&silent), (none.clone(), none));
}

#[test]
fn unpushed_commits_wait_with_a_command_for_the_own_identity_only() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    let bare = temp.path().join("origin.git");
    git(&one, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    git(&one, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&one, &["push", "-q", "-u", "origin", "main"]);
    let server = Server::start(&[&one]);
    let push = |server: &Server| server.overview()["repositories"][0]["push"].clone();
    assert!(push(&server).is_null());
    git(&one, &["commit", "-q", "--allow-empty", "-m", "mine"]);
    let waiting = push(&server);
    assert_eq!(
        (&waiting["count"], &waiting["identity"], &waiting["action"]),
        (
            &1.into(),
            &"same".into(),
            &"git push origin refs/heads/main:refs/heads/main".into()
        )
    );
    // The pasted line does the push it names.
    run(&one, "sh", &["-c", waiting["command"].as_str().unwrap()]);
    assert!(push(&server).is_null());
    let author = "Other <o@example.test>";
    git(
        &one,
        &[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "theirs",
            "--author",
            author,
        ],
    );
    let waiting = push(&server);
    assert_eq!(waiting["identity"], "author");
    assert!(waiting["command"].is_null(), "{waiting}");
}

#[test]
fn a_task_without_a_checkout_here_tells_only_what_its_records_hold() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let (id, worktree) = started(&one, "gone", "starter");
    std::fs::write(worktree.join("saved"), "1\n").unwrap();
    record(&worktree, "starter", "saved", "saved");
    std::fs::write(worktree.join("lost"), "1\n2\n").unwrap();
    git(
        &one,
        &["worktree", "remove", "--force", worktree.to_str().unwrap()],
    );
    // A folder with work of its own, and the repository itself, must give the same answer.
    let other = repository(&temp, "other");
    std::fs::write(other.join("elsewhere"), "1\n2\n3\n").unwrap();
    std::fs::write(one.join("mine"), "1\n2\n3\n4\n").unwrap();
    for cwd in [&other, &one] {
        let server = Server::start_in(cwd, &[&one]);
        let found = counted(&server);
        assert_eq!(task_of(&found, &id)["state"], "elsewhere", "{found}");
        assert_eq!(
            task_of(&found, &id)["work"],
            serde_json::json!({"files": 1, "unsaved": null, "added": 1, "removed": 0, "unassigned": null}),
            "{found}"
        );
    }
}

#[test]
fn a_file_with_a_secret_name_is_counted_and_not_read() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let (id, worktree) = started(&one, "secrets", "starter");
    std::fs::write(worktree.join(".env"), "a\nb\nc\n").unwrap();
    std::fs::write(worktree.join("id_ed25519"), "k\nk\n").unwrap();
    let server = Server::start(&[&one]);
    let found = counted(&server);
    assert_eq!(
        task_of(&found, &id)["work"],
        serde_json::json!({"files": 0, "unsaved": 2, "added": null, "removed": null, "unassigned": 0}),
        "{found}"
    );
}

#[test]
fn behind_and_ahead_compare_with_origin_as_the_present_viewer_does() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    let bare = temp.path().join("origin.git");
    git(&one, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    git(&one, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&one, &["push", "-q", "origin", "main"]);
    // No tracking is configured: origin/main is the reference of a branch without one on origin.
    git(&one, &["switch", "-q", "-c", "side"]);
    git(&one, &["commit", "-q", "--allow-empty", "-m", "on side"]);
    let server = Server::start(&[&one]);
    let repo = |server: &Server| server.overview()["repositories"][0].clone();
    let found = repo(&server);
    assert_eq!(
        (&found["upstream"], &found["ahead"], &found["behind"]),
        (&"origin/main".into(), &1.into(), &0.into()),
        "{found}"
    );
    git(&one, &["switch", "-q", "--detach"]);
    let found = repo(&server);
    let short = git(&one, &["rev-parse", "HEAD"])[..8].to_owned();
    assert_eq!(found["branch"], short.as_str(), "{found}");
    assert_eq!(found["upstream"], "origin/main", "{found}");
}

#[test]
fn a_remote_with_a_slash_is_pushed_under_its_whole_name() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    let bare = temp.path().join("team.git");
    git(&one, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    git(
        &one,
        &["remote", "add", "team/origin", bare.to_str().unwrap()],
    );
    git(&one, &["push", "-q", "-u", "team/origin", "main"]);
    git(&one, &["commit", "-q", "--allow-empty", "-m", "mine"]);
    let server = Server::start(&[&one]);
    let waiting = server.overview()["repositories"][0]["push"].clone();
    assert_eq!(
        waiting["action"], "git push team/origin refs/heads/main:refs/heads/main",
        "{waiting}"
    );
    run(&one, "sh", &["-c", waiting["command"].as_str().unwrap()]);
    assert!(server.overview()["repositories"][0]["push"].is_null());
}

impl Server {
    fn get(&self, path: &str) -> (u16, serde_json::Value) {
        let (status, _, body) = self.ask("GET", path, &[self.host()]);
        (status, serde_json::from_str(&body).unwrap_or_default())
    }
    /// The address of one Task of the first repository.
    fn task(&self, id: &str) -> String {
        let key = self.overview()["repositories"][0]["key"].clone();
        format!("/api/v1/tasks/{}/{id}", key.as_str().unwrap())
    }
}

fn file_of<'a>(files: &'a serde_json::Value, path: &str) -> (usize, &'a serde_json::Value) {
    let found = files["files"].as_array().unwrap();
    let at = found.iter().position(|file| file["path"] == path);
    let at = at.unwrap_or_else(|| panic!("no {path} in {files}"));
    (at, &found[at])
}

fn texts(diff: &serde_json::Value, kind: &str) -> Vec<String> {
    (diff["lines"].as_array().unwrap().iter())
        .filter(|line| line["kind"] == kind)
        .map(|line| line["text"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_task_opens_with_its_records_files_and_diffs() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    std::fs::write(one.join("kept"), "a\nb\nc\n").unwrap();
    std::fs::write(one.join("old"), "1\n2\n3\n4\n5\n").unwrap();
    git(&one, &["add", "."]);
    git(&one, &["commit", "-q", "-m", "files"]);
    stw(&one, &["init"]);
    let (id, worktree) = started(&one, "Read a Task", "starter");
    std::fs::write(worktree.join("kept"), "a\nB\nc\n").unwrap();
    std::fs::rename(worktree.join("old"), worktree.join("new")).unwrap();
    std::fs::write(worktree.join(".env"), "SECRET=record\n").unwrap();
    git(&worktree, &["add", "-A"]);
    let message =
        "feat: first <b>\n\nWhy it is <script>.\n\nCo-Authored-By: C <noreply@anthropic.com>";
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&worktree)
        .env("STW_ACTOR", "starter")
        .args(["commit", "-m", message, "kept", "old", "new", ".env"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    std::fs::write(worktree.join("plain"), "by hand\n").unwrap();
    git(&worktree, &["add", "plain"]);
    git(&worktree, &["commit", "-q", "-m", "by hand"]);
    std::fs::write(worktree.join("kept"), "a\nB\nc\nd\n").unwrap();
    std::fs::write(worktree.join("untracked"), "u\n").unwrap();
    std::fs::write(worktree.join(".env"), "SECRET=unsaved\n").unwrap();
    std::fs::write(worktree.join("id_rsa"), "key\n").unwrap();
    let refs = git(&one, &["for-each-ref"]);
    let index = std::fs::read(worktree.join(".git")).ok();

    let server = Server::start(&[&one]);
    let address = server.task(&id);
    let (status, page) = server.get(&address);
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["task"]["title"], "Read a Task");
    assert_eq!(page["task"]["state"], "unsaved", "{page}");
    assert_eq!(
        page["checkout"],
        worktree.canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(page["base"]["subject"], "files");
    assert_eq!(page["description"], "Why it is <script>.");
    let records = page["records"].as_array().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(
        (
            &records[0]["subject"],
            &records[0]["tool"],
            &records[0]["files"]
        ),
        (&"feat: first <b>".into(), &"claude".into(), &3.into()),
        "{page}"
    );
    assert_eq!(page["unassigned"][0]["subject"], "by hand");
    let files = &page["files"];
    assert_eq!(files["total"], 6, "{files}");
    // A file that is committed and changed again counts on both sides, as in the present viewer: .env and kept.
    assert_eq!(
        (
            &page["task"]["work"]["files"],
            &page["task"]["work"]["unsaved"]
        ),
        (&4.into(), &4.into()),
        "{page}"
    );
    let kept = file_of(files, "kept").1;
    assert_eq!(
        (
            &kept["status"],
            &kept["unsaved"],
            &kept["added"],
            &kept["removed"]
        ),
        (&"modified".into(), &true.into(), &2.into(), &1.into())
    );
    let new = file_of(files, "new").1;
    assert_eq!(
        (&new["status"], &new["old_path"]),
        (&"renamed".into(), &"old".into())
    );
    assert_eq!(file_of(files, "untracked").1["untracked"], true);
    for secret in [".env", "id_rsa"] {
        let (at, file) = file_of(files, secret);
        assert_eq!(
            (&file["kind"], &file["added"]),
            (&"secret".into(), &serde_json::Value::Null)
        );
        let (status, diff) = server.get(&format!("{address}/diff/{at}"));
        assert_eq!((status, &diff["kind"]), (200, &"secret".into()));
        assert_eq!(diff["lines"], serde_json::json!([]));
    }
    assert!(!page.to_string().contains("SECRET="), "{page}");
    let (at, _) = file_of(files, "kept");
    let (_, diff) = server.get(&format!("{address}/diff/{at}"));
    assert_eq!(diff["path"], "kept");
    assert_eq!(texts(&diff, "added"), ["B", "d"]);
    assert_eq!(texts(&diff, "removed"), ["b"]);
    assert_eq!(texts(&diff, "hunk"), ["@@ -1,3 +1,4 @@"]);

    // The commit of a Record, as the commit page of the present viewer shows it, a secret name among its files.
    let commit = format!("{address}/records/{}", records[0]["id"].as_str().unwrap());
    let (status, found) = server.get(&commit);
    assert_eq!(status, 200, "{found}");
    assert!(found["message"].as_str().unwrap().contains("<script>"));
    let (at, _) = file_of(&found["files"], ".env");
    let (_, diff) = server.get(&format!("{commit}/diff/{at}"));
    assert_eq!(texts(&diff, "added"), ["SECRET=record"]);

    assert_eq!(git(&one, &["for-each-ref"]), refs);
    assert_eq!(std::fs::read(worktree.join(".git")).ok(), index);
}

#[test]
fn only_what_belongs_to_a_served_task_is_answered() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let (id, _) = started(&one, "mine", "starter");
    git(
        &one,
        &["commit", "-q", "--allow-empty", "-m", "not of the Task"],
    );
    let foreign = git(&one, &["rev-parse", "HEAD"]);
    let base = git(&one, &["rev-parse", "HEAD~1"]);
    let server = Server::start(&[&one]);
    let address = server.task(&id);
    let key = address.split('/').nth(4).unwrap().to_owned();
    assert_eq!(server.get(&format!("{address}/records/{base}")).0, 200);
    for path in [
        format!("/api/v1/tasks/{key}/nothing"),
        format!("/api/v1/tasks/nothing/{id}"),
        format!("/api/v1/tasks/{key}/..%2F..%2Fetc"),
        format!("{address}/records/{foreign}"),
        format!("{address}/records/HEAD"),
        format!("{address}/records/..%2Fmain"),
        format!("{address}/diff/0"),
        format!("{address}/diff/kept"),
        format!("{address}/records/{base}/diff/99"),
    ] {
        let status = server.get(&path).0;
        assert!(status == 404 || status == 400, "{path}: {status}");
    }
    let (status, _, _) = server.ask("POST", &address, &[server.host()]);
    assert_eq!(status, 405);
}

#[test]
fn a_task_says_what_it_does_not_know_and_bounds_what_it_shows() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let planned = stw(&one, &["task", "create", "planned"]);
    let (gone, gone_tree) = started(&one, "gone", "starter");
    std::fs::write(gone_tree.join("saved"), "1\n").unwrap();
    record(&gone_tree, "starter", "saved", "saved");
    git(
        &one,
        &["worktree", "remove", "--force", gone_tree.to_str().unwrap()],
    );
    let (big, tree) = started(&one, "big", "starter");
    std::fs::write(tree.join("binary"), b"\0\x01").unwrap();
    std::fs::write(tree.join("large"), vec![b'x'; (1 << 20) + 1]).unwrap();
    std::fs::write(tree.join("long"), "y".repeat(5000)).unwrap();
    std::fs::write(tree.join("many"), "line\n".repeat(4000)).unwrap();
    let server = Server::start(&[&one]);

    let (_, page) = server.get(&server.task(&planned));
    assert_eq!(page["task"]["state"], "planned", "{page}");
    for absent in [
        "checkout",
        "base",
        "files",
        "records",
        "unassigned",
        "description",
    ] {
        assert!(page[absent].is_null(), "{absent}: {page}");
    }
    let (_, page) = server.get(&server.task(&gone));
    assert_eq!(page["task"]["state"], "elsewhere");
    assert!(
        page["checkout"].is_null() && page["unassigned"].is_null(),
        "{page}"
    );
    assert_eq!(file_of(&page["files"], "saved").1["unsaved"], false);

    let address = server.task(&big);
    let (_, page) = server.get(&address);
    let diff = |name: &str| {
        let at = file_of(&page["files"], name).0;
        server.get(&format!("{address}/diff/{at}")).1
    };
    assert_eq!(diff("binary")["kind"], "binary");
    assert_eq!(diff("large")["kind"], "large");
    let long = diff("long");
    assert_eq!(
        (texts(&long, "added")[0].chars().count(), &long["cut"]),
        (2001, &true.into())
    );
    let many = diff("many");
    assert_eq!(
        (many["lines"].as_array().unwrap().len(), &many["cut"]),
        (3000, &true.into())
    );
}

#[test]
fn a_task_reads_nothing_beyond_a_link_and_bounds_its_list() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    std::fs::create_dir(one.join("dir")).unwrap();
    std::fs::write(one.join("dir/inner"), "mine\n").unwrap();
    git(&one, &["add", "."]);
    git(&one, &["commit", "-q", "-m", "dir"]);
    let outside = temp.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("inner"), "OUTSIDE\n").unwrap();
    stw(&one, &["init"]);
    let (id, tree) = started(&one, "links", "starter");
    std::fs::remove_dir_all(tree.join("dir")).unwrap();
    std::os::unix::fs::symlink(&outside, tree.join("dir")).unwrap();
    let (many, many_tree) = started(&one, "many", "other");
    for i in 0..1001 {
        std::fs::write(many_tree.join(format!("f{i:04}")), "x\n").unwrap();
    }
    let commit = git(&one, &["rev-parse", "HEAD"]);
    let entry = format!("160000,{commit},sub");
    git(
        &many_tree,
        &["update-index", "--add", "--cacheinfo", &entry],
    );
    git(&many_tree, &["commit", "-q", "-m", "gitlink"]);
    std::fs::create_dir(many_tree.join("sub")).unwrap();

    let server = Server::start(&[&one]);
    let address = server.task(&id);
    let (_, page) = server.get(&address);
    let (at, file) = file_of(&page["files"], "dir/inner");
    assert_eq!(file["status"], "deleted", "{page}");
    let (_, diff) = server.get(&format!("{address}/diff/{at}"));
    assert_eq!(texts(&diff, "removed"), ["mine"]);
    assert!(texts(&diff, "added").is_empty(), "{diff}");

    let address = server.task(&many);
    let (_, page) = server.get(&address);
    assert_eq!(page["files"]["total"], 1002);
    assert_eq!(page["files"]["files"].as_array().unwrap().len(), 1000);
    let commit = page["unassigned"][0]["id"].as_str().unwrap().to_owned();
    let found = server.get(&format!("{address}/records/{commit}")).1;
    let (at, file) = file_of(&found["files"], "sub");
    assert_eq!(file["kind"], "submodule", "{found}");
    let (_, diff) = server.get(&format!("{address}/records/{commit}/diff/{at}"));
    assert!(diff["new_record"].is_string(), "{diff}");
}

/// `git diff`'s added and removed lines of one file of the checkout against `base`.
fn numstat(checkout: &PathBuf, base: &str, path: &str) -> (u64, u64) {
    let out = git(checkout, &["diff", "--numstat", base, "--", path]);
    let mut parts = out.split_whitespace().map(|n| n.parse().unwrap());
    (parts.next().unwrap(), parts.next().unwrap())
}

#[test]
fn no_control_or_direction_character_reaches_the_page() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let (id, tree) = started(&one, "ti\u{202e}tle", "starter");
    let name = "od\u{202e}d";
    std::fs::write(tree.join(name), "a\t\u{202e}b\u{1b}[31m\r\nc\u{2028}d\n").unwrap();
    git(&tree, &["add", name]);
    let message = "su\u{202e}bject\n\nbo\u{200f}dy\tkept\nsecond line";
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&tree)
        .env("STW_ACTOR", "starter")
        .args(["commit", "-m", message, name])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let server = Server::start(&[&one]);
    let address = server.task(&id);
    let (_, page) = server.get(&address);
    let commit = format!(
        "{address}/records/{}",
        page["records"][0]["id"].as_str().unwrap()
    );
    let (at, _) = file_of(&page["files"], "od\u{fffd}d");
    let diff = server.get(&format!("{address}/diff/{at}")).1;
    assert_eq!(
        texts(&diff, "added"),
        ["a\t\u{fffd}b\u{fffd}[31m", "c\u{fffd}d"]
    );
    let found = server.get(&commit).1;
    assert_eq!(
        found["message"],
        "su\u{fffd}bject\n\nbo\u{fffd}dy\tkept\nsecond line\n"
    );
    assert_eq!(page["records"][0]["subject"], "su\u{fffd}bject");
    assert_eq!(page["task"]["title"], "ti\u{fffd}tle");
    for answer in [&server.overview(), &page, &found, &diff] {
        let text = answer.to_string();
        let bad = |c: char| {
            matches!(c, '\u{80}'..='\u{9f}' | '\u{61c}' | '\u{200e}' | '\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{7f}')
        };
        assert!(
            !text.chars().any(bad) && !text.contains("\\u001b"),
            "{text}"
        );
    }
}

#[test]
fn an_uncommitted_change_of_mode_or_type_is_named() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    std::fs::write(one.join("run"), "x\n").unwrap();
    std::fs::write(one.join("linked"), "x\n").unwrap();
    git(&one, &["add", "."]);
    git(&one, &["commit", "-q", "-m", "files"]);
    stw(&one, &["init"]);
    let (id, tree) = started(&one, "modes", "starter");
    std::fs::set_permissions(tree.join("run"), PermissionsExt::from_mode(0o755)).unwrap();
    std::fs::remove_file(tree.join("linked")).unwrap();
    std::os::unix::fs::symlink("run", tree.join("linked")).unwrap();
    let server = Server::start(&[&one]);
    let (_, page) = server.get(&server.task(&id));
    let run = file_of(&page["files"], "run").1;
    assert_eq!(run["mode"], "100644 → 100755", "{page}");
    assert_eq!(
        file_of(&page["files"], "linked").1["mode"],
        "100644 → 120000"
    );
}

#[test]
fn numbers_are_those_of_git_diff_and_no_filter_program_starts() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    std::fs::write(
        one.join(".gitattributes"),
        "*.bat text eol=crlf\n*.dat filter=demo\n",
    )
    .unwrap();
    std::fs::write(one.join("run.bat"), "a\r\nb\r\nc\r\n").unwrap();
    std::fs::write(one.join("plain.txt"), "a\nb\nc\n").unwrap();
    std::fs::write(one.join("big.dat"), "a\n").unwrap();
    git(&one, &["add", "."]);
    git(&one, &["commit", "-q", "-m", "files"]);
    git(&one, &["config", "core.autocrlf", "true"]);
    stw(&one, &["init"]);
    let (id, tree) = started(&one, "eol", "starter");
    let marker = temp.path().join("started");
    let program = format!("touch {} && cat", marker.display());
    git(&one, &["config", "filter.demo.clean", &program]);
    git(&one, &["config", "filter.demo.smudge", &program]);
    std::fs::write(tree.join("run.bat"), "a\r\nB\r\nc\r\n").unwrap();
    std::fs::write(tree.join("plain.txt"), "a\r\nB\r\nc\r\n").unwrap();
    let base = git(&tree, &["rev-parse", "HEAD"]);
    let server = Server::start(&[&one]);
    let found = counted(&server);
    let (added, removed) = (
        numstat(&tree, &base, "run.bat"),
        numstat(&tree, &base, "plain.txt"),
    );
    assert_eq!((added, removed), ((1, 1), (1, 1)));
    assert_eq!(
        task_of(&found, &id)["work"],
        serde_json::json!({"files": 0, "unsaved": 2, "added": 2, "removed": 2, "unassigned": 0})
    );
    let address = server.task(&id);
    let (_, page) = server.get(&address);
    for name in ["run.bat", "plain.txt"] {
        let (at, file) = file_of(&page["files"], name);
        assert_eq!(
            (&file["added"], &file["removed"]),
            (&1.into(), &1.into()),
            "{page}"
        );
        let diff = server.get(&format!("{address}/diff/{at}")).1;
        assert_eq!(texts(&diff, "added"), ["B"], "{diff}");
    }

    // A file that needs a program is not compared, and the numbers say that they do not know.
    std::fs::write(tree.join("big.dat"), "another\n").unwrap();
    let (_, page) = server.get(&address);
    let (_, file) = file_of(&page["files"], "big.dat");
    assert_eq!(
        (&file["kind"], &file["added"]),
        (&"filtered".into(), &serde_json::Value::Null)
    );
    assert!(page["task"]["work"]["added"].is_null() && page["task"]["work"]["unsaved"].is_null());
    // Only that file: the checkout is read, and the Task is not "not read".
    assert_ne!(page["task"]["state"], "unread", "{page}");
    assert_eq!(page["task"]["work"]["files"], 0);
    assert!(!marker.exists(), "a filter program ran");
}

#[test]
fn a_missing_final_newline_is_said() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    std::fs::write(one.join("n"), "n1\nn2\n").unwrap();
    git(&one, &["add", "n"]);
    git(&one, &["commit", "-q", "-m", "n"]);
    stw(&one, &["init"]);
    let (id, tree) = started(&one, "end", "starter");
    std::fs::write(tree.join("n"), "n1\nn2").unwrap();
    let server = Server::start(&[&one]);
    let address = server.task(&id);
    let diff = server.get(&format!("{address}/diff/0")).1;
    assert_eq!(
        texts(&diff, "note"),
        ["No newline at end of file"],
        "{diff}"
    );
}

#[test]
fn a_merge_as_base_and_an_uncommitted_submodule_move() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    let sub = repository(&temp, "one/sub");
    let old = git(&sub, &["rev-parse", "HEAD"]);
    let link = format!("160000,{old},sub");
    git(&one, &["update-index", "--add", "--cacheinfo", &link]);
    git(&one, &["commit", "-q", "-m", "add sub"]);
    git(&one, &["checkout", "-q", "-b", "side"]);
    std::fs::write(one.join("side"), "s\n").unwrap();
    git(&one, &["add", "side"]);
    git(&one, &["commit", "-q", "-m", "side"]);
    git(&one, &["checkout", "-q", "main"]);
    git(&one, &["merge", "-q", "--no-ff", "-m", "a merge", "side"]);
    stw(&one, &["init"]);
    let (id, tree) = started(&one, "merged base", "starter");
    let clone = tree.join("sub");
    let _ = std::fs::remove_dir(&clone);
    git(
        &one,
        &[
            "clone",
            "-q",
            sub.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    git(
        &clone,
        &[
            "-c",
            "user.name=E",
            "-c",
            "user.email=e@example.test",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "moved",
        ],
    );
    let new = git(&clone, &["rev-parse", "HEAD"]);

    let server = Server::start(&[&one]);
    let address = server.task(&id);
    let (_, page) = server.get(&address);
    assert_eq!(page["base"]["subject"], "a merge", "{page}");
    assert_eq!(page["base"]["files"], 1, "against its first parent");
    let (at, file) = file_of(&page["files"], "sub");
    assert_eq!(
        (&file["kind"], &file["unsaved"]),
        (&"submodule".into(), &true.into())
    );
    let diff = server.get(&format!("{address}/diff/{at}")).1;
    assert_eq!(
        (&diff["old_record"], &diff["new_record"]),
        (&old.into(), &new.into()),
        "{diff}"
    );
}

/// Publish one file of the metadata tree, as no command of this version can.
fn put(repo: &Path, temp: &Path, path: &str, data: &[u8]) {
    let index = temp.join("index");
    let run = |args: &[&str], input: &[u8]| {
        let mut child = Command::new("git")
            .current_dir(repo)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{args:?} {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    run(&["read-tree", "refs/stw/v2/state"], b"");
    let blob = run(&["hash-object", "-w", "--stdin"], data);
    run(
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{blob},{path}"),
        ],
        b"",
    );
    let written = run(&["write-tree"], b"");
    let commit = run(
        &[
            "commit-tree",
            &written,
            "-p",
            "refs/stw/v2/state",
            "-m",
            "x",
        ],
        b"",
    );
    run(&["update-ref", "refs/stw/v2/state", &commit], b"");
}

#[test]
fn a_landed_and_an_unreadable_task_open() {
    use stw::task_storage::{Document, Entry, Lifecycle};
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let (landed, tree) = started(&one, "done", "starter");
    std::fs::write(tree.join("a"), "a\n").unwrap();
    record(&tree, "starter", "a", "feat: a");
    let broken = stw(&one, &["task", "create", "broken"]);
    let path = |id: &str| format!("tasks/{}/{id}.cbor", &id[..2]);
    let spec = format!("refs/stw/v2/state:{}", path(&landed));
    let raw = Command::new("git")
        .current_dir(&one)
        .args(["cat-file", "blob", &spec])
        .output()
        .unwrap()
        .stdout;
    let Entry::Task(mut task) = Document::read(&raw).unwrap().entry().unwrap().clone() else {
        panic!("not a Task");
    };
    task.lifecycle = Lifecycle::Landed;
    put(
        &one,
        temp.path(),
        &path(&landed),
        &Entry::Task(task).bytes().unwrap(),
    );
    put(&one, temp.path(), &path(&broken), b"not an object");

    let server = Server::start(&[&one]);
    let (status, page) = server.get(&server.task(&landed));
    assert_eq!(
        (status, &page["task"]["state"]),
        (200, &"landed".into()),
        "{page}"
    );
    assert_eq!(page["records"][0]["subject"], "feat: a");
    assert_eq!(file_of(&page["files"], "a").1["status"], "added");
    let (status, page) = server.get(&server.task(&broken));
    assert_eq!(
        (status, &page["task"]["state"]),
        (200, &"unreadable".into()),
        "{page}"
    );
    for absent in ["base", "files", "records", "checkout", "unassigned"] {
        assert!(page[absent].is_null(), "{absent}: {page}");
    }
}

#[test]
fn a_task_says_where_its_youngest_record_stands() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let (id, tree) = started(&one, "stands", "starter");
    std::fs::write(tree.join("a"), "a\n").unwrap();
    record(&tree, "starter", "a", "feat: a");
    git(&one, &["update-ref", "refs/remotes/origin/main", "main"]);
    git(&one, &["commit", "-q", "--allow-empty", "-m", "moved on"]);
    let head = git(&tree, &["rev-parse", "HEAD"]);
    git(&one, &["branch", "kept", &head]);
    let server = Server::start(&[&one]);
    let address = server.task(&id);

    let (_, page) = server.get(&address);
    assert_eq!(
        page["sync"],
        serde_json::json!({"pushed": false, "ahead": 1, "behind": 1, "records_apart": false}),
        "{page}"
    );
    assert_eq!(page["branches"], serde_json::json!(["kept"]));
    assert!(page["release"].is_null(), "an open Task has no release");

    git(&one, &["update-ref", "refs/remotes/origin/main", &head]);
    assert_eq!(server.get(&address).1["sync"]["pushed"], true);

    // With only the Stream holding it, there is no row of Git branches.
    git(&one, &["branch", "-q", "-D", "kept"]);
    git(&one, &["merge", "-q", "--no-edit", &head]);
    assert_eq!(server.get(&address).1["branches"], serde_json::json!([]));
}

#[test]
fn a_raised_gitlink_lists_the_commits_between() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    let sub = repository(&temp, "one/sub");
    git(&sub, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let old = git(&sub, &["rev-parse", "HEAD"]);
    git(&sub, &["commit", "-q", "--allow-empty", "-m", "second"]);
    let new = git(&sub, &["rev-parse", "HEAD"]);
    let link = |id: &str| format!("160000,{id},sub");
    git(&one, &["update-index", "--add", "--cacheinfo", &link(&old)]);
    git(&one, &["commit", "-q", "-m", "add sub"]);
    stw(&one, &["init"]);
    let (id, tree) = started(&one, "raise", "starter");
    git(&tree, &["update-index", "--cacheinfo", &link(&new)]);
    git(&tree, &["commit", "-q", "-m", "raise sub"]);
    let raised = git(&tree, &["rev-parse", "HEAD"]);

    let server = Server::start(&[&one]);
    let commit = format!("{}/records/{raised}", server.task(&id));
    let (at, _) = file_of(&server.get(&commit).1["files"], "sub");
    let (_, diff) = server.get(&format!("{commit}/diff/{at}"));
    assert_eq!(diff["old_record"], old.as_str(), "{diff}");
    let between = diff["records"].as_array().unwrap();
    assert_eq!(between.len(), 1);
    assert_eq!(between[0]["subject"], "second");
    assert_eq!(diff["more"], false);

    // Through a link the clone is not read: it may lead anywhere.
    std::fs::rename(&sub, temp.path().join("elsewhere")).unwrap();
    std::os::unix::fs::symlink(temp.path().join("elsewhere"), &sub).unwrap();
    let (_, diff) = server.get(&format!("{commit}/diff/{at}"));
    assert_eq!(diff["old_record"], old.as_str(), "{diff}");
    assert!(diff["records"].is_null(), "{diff}");
}

fn write_record(tree: &PathBuf, actor: &str, file: &str) {
    std::fs::write(tree.join(file), format!("{file}\n")).unwrap();
    record(tree, actor, file, &format!("feat: {file}"));
}

#[test]
fn records_of_the_stream_and_of_other_tasks_are_no_work_of_this_one() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let (mine, tree) = started(&one, "mine", "starter");
    let (other, theirs) = started(&one, "other", "second");
    for file in ["a", "b", "c"] {
        write_record(&tree, "starter", file);
    }
    for file in ["k1", "k2"] {
        write_record(&theirs, "second", file);
    }
    // The other Task lands with plain Git; this one is rebased on it and goes on with plain Git.
    git(
        &one,
        &[
            "merge",
            "-q",
            "--ff-only",
            &git(&theirs, &["rev-parse", "HEAD"]),
        ],
    );
    git(&tree, &["rebase", "-q", "main"]);
    std::fs::write(tree.join("d"), "d\n").unwrap();
    git(&tree, &["add", "d"]);
    git(&tree, &["commit", "-q", "-m", "feat: d"]);

    let server = Server::start(&[&one]);
    let address = server.task(&mine);
    let (_, page) = server.get(&address);
    let work = &page["task"]["work"];
    assert_eq!(work["unassigned"], 4, "{page}");
    assert_eq!(
        (&work["files"], &work["added"]),
        (&4.into(), &4.into()),
        "{work}"
    );
    assert_eq!(page["unassigned"].as_array().unwrap().len(), 4);
    let sync = &page["sync"];
    assert_eq!(
        (&sync["ahead"], &sync["behind"]),
        (&4.into(), &0.into()),
        "{page}"
    );
    assert!(page["files"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .all(|file| !file["path"].as_str().unwrap().starts_with('k')));

    // Main moves onto it; the replay proof still separates its Records from the Stream.
    git(
        &one,
        &[
            "merge",
            "-q",
            "--ff-only",
            &git(&tree, &["rev-parse", "HEAD"]),
        ],
    );
    let (_, page) = server.get(&address);
    let work = &page["task"]["work"];
    assert_eq!(page["task"]["state"], "on-stream", "{page}");
    assert_eq!(work["unassigned"], 4, "{work}");
    assert_eq!(work["files"], 4, "{work}");
    assert_eq!(work["added"], 4, "{work}");
    assert_eq!(work["removed"], 0, "{work}");
    assert_eq!(page["unassigned"].as_array().unwrap().len(), 4, "{page}");
    assert_eq!(page["records"].as_array().unwrap().len(), 3);
    let sync = &page["sync"];
    assert_eq!(
        (&sync["ahead"], &sync["behind"]),
        (&0.into(), &0.into()),
        "{page}"
    );

    // A checkout that was only moved to the Stream is not the Task's work on it.
    git(&tree, &["checkout", "-q", "--detach", "main~6"]);
    assert_ne!(server.get(&address).1["task"]["state"], "on-stream");

    // Another Task's Records below the own work are left out of it.
    let (third, top) = started(&one, "third", "third");
    let (_, fourth) = started(&one, "fourth", "fourth");
    write_record(&fourth, "fourth", "k3");
    let head = git(&fourth, &["rev-parse", "HEAD"]);
    git(&top, &["checkout", "-q", "--detach", &head]);
    std::fs::write(top.join("t"), "t\n").unwrap();
    git(&top, &["add", "t"]);
    git(&top, &["commit", "-q", "-m", "feat: t"]);
    let (_, page) = server.get(&server.task(&third));
    let work = &page["task"]["work"];
    assert_eq!(
        (&work["unassigned"], &work["files"], &work["added"]),
        (&1.into(), &1.into(), &1.into()),
        "{page}"
    );
    assert_ne!(third, other);
}

#[test]
fn a_change_of_line_endings_alone_is_said() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    std::fs::write(one.join("a"), "a\nb\n").unwrap();
    git(&one, &["add", "."]);
    git(&one, &["commit", "-q", "-m", "a"]);
    stw(&one, &["init"]);
    let (id, tree) = started(&one, "eol", "starter");
    std::fs::write(tree.join("a"), "a\r\nb\r\n").unwrap();
    let server = Server::start(&[&one]);
    let address = server.task(&id);
    let (at, _) = file_of(&server.get(&address).1["files"], "a");
    let diff = server.get(&format!("{address}/diff/{at}")).1;
    assert_eq!(texts(&diff, "note"), ["Only the line endings differ"]);
    assert!(texts(&diff, "added").is_empty(), "{diff}");
}

#[test]
fn a_checkout_on_the_stream_does_not_speak_for_records_that_are_not_there() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let (id, tree) = started(&one, "apart", "starter");
    write_record(&tree, "starter", "a");
    git(&one, &["commit", "-q", "--allow-empty", "-m", "older"]);
    let older = git(&one, &["rev-parse", "HEAD"]);
    git(&one, &["commit", "-q", "--allow-empty", "-m", "newer"]);
    git(&one, &["update-ref", "refs/remotes/origin/main", "main"]);
    git(&tree, &["checkout", "-q", "--detach", &older]);
    let server = Server::start(&[&one]);
    let (_, page) = server.get(&server.task(&id));
    assert_eq!(
        page["sync"],
        serde_json::json!({"pushed": false, "ahead": 0, "behind": 1, "records_apart": true}),
        "{page}"
    );
}

#[test]
fn a_task_of_the_overview_names_its_youngest_record_and_when_it_ended() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let planned = stw(&one, &["task", "create", "planned"]);
    let (id, tree) = started(&one, "work", "starter");
    for name in ["a", "b"] {
        std::fs::write(tree.join(name), "1\n").unwrap();
        record(&tree, "starter", name, name);
    }
    let server = Server::start(&[&one]);
    let found = server.overview();
    let task = task_of(&found, &id);
    assert_eq!(task["record"], git(&tree, &["rev-parse", "HEAD"]), "{task}");
    let time: i64 = git(&tree, &["log", "-1", "--format=%ct"]).parse().unwrap();
    assert_eq!(task["record_at"], time);
    assert!(task.get("ended_at").is_none(), "{task}");
    let ends = server.get("/api/v1/ends").1;
    assert_eq!(ends, serde_json::json!({"api": "v1", "ends": []}));
    let none = task_of(&found, &planned);
    assert!(
        none["record"].is_null() && none["record_at"].is_null(),
        "{none}"
    );
}

#[test]
fn records_that_were_replayed_onto_the_stream_are_not_called_apart() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let (id, tree) = started(&one, "replayed", "starter");
    write_record(&tree, "starter", "a");
    git(&one, &["commit", "-q", "--allow-empty", "-m", "moved on"]);
    git(&tree, &["rebase", "-q", "main"]);
    let head = git(&tree, &["rev-parse", "HEAD"]);
    git(&one, &["merge", "-q", "--ff-only", &head]);
    let server = Server::start(&[&one]);
    let (_, page) = server.get(&server.task(&id));
    assert_eq!(page["sync"]["records_apart"], false, "{page}");
}

#[test]
fn the_end_of_a_task_is_told_where_the_tasks_page_asks() {
    use stw::task_storage::{Document, Entry, Lifecycle};
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let done = stw(&one, &["task", "create", "done"]);
    let server = Server::start(&[&one]);
    assert_eq!(server.get("/api/v1/ends").1["ends"], serde_json::json!([]));
    let path = format!("tasks/{}/{done}.cbor", &done[..2]);
    let spec = format!("refs/stw/v2/state:{path}");
    let raw = Command::new("git")
        .current_dir(&one)
        .args(["cat-file", "blob", &spec])
        .output()
        .unwrap()
        .stdout;
    let Entry::Task(mut task) = Document::read(&raw).unwrap().entry().unwrap().clone() else {
        panic!("not a Task");
    };
    task.lifecycle = Lifecycle::Landed;
    put(
        &one,
        temp.path(),
        &path,
        &Entry::Task(task).bytes().unwrap(),
    );
    let ends = server.get("/api/v1/ends").1;
    let closed: i64 = git(&one, &["log", "-1", "--format=%ct", "refs/stw/v2/state"])
        .parse()
        .unwrap();
    assert_eq!(ends["ends"][0]["task"], done, "{ends}");
    assert_eq!(ends["ends"][0]["at"], closed);
    assert_eq!(
        ends["ends"][0]["repository"],
        server.overview()["repositories"][0]["key"]
    );
}

#[test]
fn the_numbers_of_an_ended_task_are_counted_from_its_records_on_demand() {
    use stw::task_storage::{Document, Entry, Lifecycle};
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let (ended, tree) = started(&one, "done", "starter");
    write_record(&tree, "starter", "a");
    let (open, _) = started(&one, "open", "starter");
    let path = format!("tasks/{}/{ended}.cbor", &ended[..2]);
    let spec = format!("refs/stw/v2/state:{path}");
    let raw = Command::new("git")
        .current_dir(&one)
        .args(["cat-file", "blob", &spec])
        .output()
        .unwrap()
        .stdout;
    let Entry::Task(mut task) = Document::read(&raw).unwrap().entry().unwrap().clone() else {
        panic!("not a Task");
    };
    task.lifecycle = Lifecycle::Abandoned;
    put(
        &one,
        temp.path(),
        &path,
        &Entry::Task(task).bytes().unwrap(),
    );

    let server = Server::start(&[&one]);
    let numbers = |id: &str| server.get(&format!("{}/numbers", server.task(id)));
    for _ in 0..2 {
        let (status, found) = numbers(&ended);
        assert_eq!(status, 200);
        assert_eq!(
            found,
            serde_json::json!({"files": 1, "unsaved": null, "added": 1, "removed": 0, "unassigned": null}),
        );
    }
    // An open Task is counted by the overview.
    assert_eq!(numbers(&open).0, 404);
    assert_eq!(numbers("nosuchtask").0, 404);
}

#[test]
fn with_only_the_first_record_on_the_stream_not_all_records_are_there() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let (id, tree) = started(&one, "half", "starter");
    write_record(&tree, "starter", "a");
    let first = git(&tree, &["rev-parse", "HEAD"]);
    write_record(&tree, "starter", "b");
    git(&one, &["merge", "-q", "--ff-only", &first]);
    git(&tree, &["reset", "-q", "--hard", &first]);
    let server = Server::start(&[&one]);
    let (_, page) = server.get(&server.task(&id));
    assert_eq!(page["sync"]["records_apart"], true, "{page}");
}

/// Give a Task of the repository another lifecycle.
fn abandon(temp: &Path, dir: &PathBuf, id: &str) {
    use stw::task_storage::{Document, Entry, Lifecycle};
    let path = format!("tasks/{}/{id}.cbor", &id[..2]);
    let raw = Command::new("git")
        .current_dir(dir)
        .args(["cat-file", "blob", &format!("refs/stw/v2/state:{path}")])
        .output()
        .unwrap()
        .stdout;
    let Entry::Task(mut task) = Document::read(&raw).unwrap().entry().unwrap().clone() else {
        panic!("not a Task");
    };
    task.lifecycle = Lifecycle::Abandoned;
    put(dir, temp, &path, &Entry::Task(task).bytes().unwrap());
}

#[test]
fn an_ended_task_without_a_base_has_zeros_and_only_a_read_count_is_kept() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let planned = stw(&one, &["task", "create", "never started"]);
    abandon(temp.path(), &one, &planned);
    let (ended, tree) = started(&one, "done", "starter");
    write_record(&tree, "starter", "a");
    abandon(temp.path(), &one, &ended);
    let blob = git(&tree, &["rev-parse", "HEAD:a"]);
    let object = one.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
    let aside = temp.path().join("aside");
    let server = Server::start(&[&one]);
    let numbers = |id: &str| server.get(&format!("{}/numbers", server.task(id)));
    let (status, none) = numbers(&planned);
    assert_eq!((status, &none["files"]), (200, &0.into()), "{none}");
    std::fs::rename(&object, &aside).unwrap();
    assert!(numbers(&ended).1["added"].is_null());
    std::fs::rename(&aside, &object).unwrap();
    assert_eq!(numbers(&ended).1["added"], 1);
}

#[test]
fn the_records_of_a_repository_show_streams_tags_tasks_and_one_record() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let (id, tree) = started(&one, "Check headings", "starter");
    write_record(&tree, "starter", "a");
    let record = git(&tree, &["rev-parse", "HEAD"]);
    std::fs::write(tree.join("b"), "b\n").unwrap();
    git(&tree, &["add", "b"]);
    git(&tree, &["commit", "-q", "-m", "plain"]);
    let plain = git(&tree, &["rev-parse", "HEAD"]);
    git(&one, &["tag", "v1"]);
    git(&one, &["branch", "side", &record]);
    let server = Server::start(&[&one]);
    let overview = server.overview();
    assert_eq!(overview["workspace"], "one", "{overview}");
    let key = overview["repositories"][0]["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let get = |rest: &str| server.get(&format!("/api/v1/records/{key}{rest}"));

    let (status, found) = get("");
    assert_eq!(status, 200, "{found}");
    let rows = found["records"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{found}");
    assert_eq!(rows[0]["id"], plain);
    assert_eq!(
        (&rows[0]["unassigned"], &rows[0]["task"]["id"]),
        (&true.into(), &id.clone().into())
    );
    assert_eq!(
        (&rows[1]["unassigned"], &rows[1]["task"]["id"]),
        (&false.into(), &id.clone().into())
    );
    assert!(rows[2]["task"].is_null(), "{found}");
    assert_eq!(
        (&rows[0]["tip"], &rows[0]["on_stream"]),
        (&true.into(), &false.into())
    );
    assert_eq!(
        (&rows[2]["tip"], &rows[2]["on_stream"]),
        (&false.into(), &true.into())
    );
    let (status, numbers) = get(&format!("/{record}/numbers"));
    assert_eq!(
        (status, &numbers["files"], &numbers["added"]),
        (200, &1.into(), &1.into()),
        "{numbers}"
    );
    assert_eq!(get(&format!("/{}/numbers", "0".repeat(40))).0, 404);
    assert_eq!(rows[1]["parents"][0], rows[2]["id"]);
    // What the checkout holds and no Record yet.
    std::fs::write(tree.join("unsaved"), "u\n").unwrap();
    // The files of a checkout are counted behind the overview.
    let mut waiting = serde_json::Value::Null;
    for _ in 0..200 {
        server.overview();
        waiting = get("").1["uncommitted"][0].clone();
        if waiting["files"] == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(
        (
            &waiting["task"]["id"],
            &waiting["unassigned"],
            &waiting["files"]
        ),
        (&id.clone().into(), &1.into(), &1.into()),
        "{waiting}"
    );
    let labels: Vec<&str> = (rows[2]["labels"].as_array().unwrap().iter())
        .map(|label| label["name"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["HEAD", "main", "v1"], "{found}");
    assert_eq!(rows[1]["labels"][0]["name"], "side");

    // Streams alone leave the open Task out.
    assert_eq!(get("?show=streams").1["total"], 1);
    // A filter and a piece of the list.
    assert_eq!(get("?q=feat%3A+a").1["total"], 1);
    assert_eq!(get("?q=check+head").1["total"], 2);
    let part = get("?from=1&limit=1").1;
    assert_eq!((&part["total"], &part["from"]), (&3.into(), &1.into()));
    assert_eq!(part["records"][0]["id"], record);

    let (status, page) = get(&format!("/{record}"));
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["record"]["subject"], "feat: a");
    assert_eq!(page["children"][0], plain);
    assert_eq!(page["patch_id"].as_str().unwrap().len(), 40, "{page}");
    assert!(page["committer"].is_null(), "{page}");
    assert_eq!(page["files"]["files"][0]["path"], "a");
    assert_eq!(get(&format!("/{record}/diff/0")).0, 200);
    assert_eq!(get(&format!("/{record}/diff/7")).0, 404);
    assert_eq!(get(&format!("/{}", "0".repeat(40))).0, 404);
    assert_eq!(get("/nonsense").0, 404);

    // A merge is compared with its first parent, and an abandoned Task is named as one.
    git(&one, &["switch", "-q", "-c", "other"]);
    git(&one, &["commit", "-q", "--allow-empty", "-m", "on other"]);
    std::fs::write(one.join("c"), "c\n").unwrap();
    git(&one, &["add", "c"]);
    git(&one, &["commit", "-q", "-m", "c"]);
    git(&one, &["switch", "-q", "main"]);
    git(&one, &["merge", "-q", "--no-ff", "--no-edit", "other"]);
    let merge = git(&one, &["rev-parse", "HEAD"]);
    let page = get(&format!("/{merge}")).1;
    assert_eq!(page["patch_id"].as_str().map(str::len), Some(40), "{page}");
    assert_eq!(rows[1]["task"]["abandoned"], false);
    abandon(temp.path(), &one, &id);
    let all = get("?show=all&q=feat%3A+a").1;
    assert_eq!(all["records"][0]["task"]["abandoned"], true, "{all}");

    // The Streams are named, and the days of the filter bound the list on their own side.
    let all = get("?show=all").1;
    assert_eq!(all["streams"][0]["name"], "main", "{all}");
    assert_eq!(all["streams"][0]["record"], merge);
    let total = &all["total"];
    assert_eq!(&get("?show=all&since=1").1["total"], total);
    assert_eq!(get("?show=all&until=1").1["total"], 0);
    assert_eq!(get("?show=all&since=9999999999").1["total"], 0);
    assert_eq!(&get("?show=all&until=9999999999").1["total"], total);
    assert_eq!(
        (&all["cut"], &all["shallow"], &all["problem"].is_null()),
        (&false.into(), &false.into(), &true)
    );

    // A commit that only a branch or a tag holds is in "Everything" and nowhere else.
    let tree = git(&one, &["rev-parse", "HEAD^{tree}"]);
    let lonely = |message: &str| git(&one, &["commit-tree", &tree, "-p", "HEAD", "-m", message]);
    git(&one, &["branch", "away", &lonely("on a branch")]);
    git(&one, &["tag", "kept", &lonely("on a tag")]);
    assert_eq!(get("?q=on+a+").1["total"], 0);
    assert_eq!(get("?show=all&q=on+a+").1["total"], 2);
    // Files and lines are told of a listed Record only, not of any commit that is there.
    let dangling = lonely("nowhere");
    assert_eq!(get(&format!("/{dangling}/numbers")).0, 404);

    // Tasks that cannot be read are named; their Records are not taken for Records without a Task.
    git(&one, &["update-ref", "refs/stw/v2/state", &dangling]);
    let (status, unread) = get("");
    assert_eq!(
        (status, &unread["problem"]),
        (200, &"cannot read the Tasks".into()),
        "{unread}"
    );
    assert_eq!(server.get("/api/v1/records/local-0000").0, 404);
}

#[test]
fn a_finished_task_is_done_once_all_its_records_are_on_the_stream() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let task = |title: &str, records: &[&str]| {
        let (id, tree) = started(&one, title, "starter");
        for file in records {
            write_record(&tree, "starter", file);
        }
        (id, tree)
    };
    let onto_stream = |tree: &PathBuf, at: &str| {
        let id = git(tree, &["rev-parse", at]);
        git(&one, &["merge", "-q", "--no-edit", &id]);
    };
    let finish = |tree: &PathBuf| {
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(tree)
            .env("STW_ACTOR", "starter")
            .args(["task", "finish", "--save"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    // Finished and on the Stream; on the Stream and not finished; finished and half there.
    let (done, done_tree) = task("done", &["a"]);
    finish(&done_tree);
    onto_stream(&done_tree, "HEAD");
    let (open, open_tree) = task("open", &["b"]);
    onto_stream(&open_tree, "HEAD");
    let (half, half_tree) = task("half", &["c", "d"]);
    finish(&half_tree);
    onto_stream(&half_tree, "HEAD~1");
    let (waiting, waiting_tree) = task("waiting", &["e"]);
    finish(&waiting_tree);

    let server = Server::start(&[&one]);
    let found = counted(&server);
    let state = |id: &str| task_of(&found, id)["state"].clone();
    assert_eq!(state(&done), "finished-on-stream", "{found}");
    assert_eq!(state(&open), "on-stream", "{found}");
    assert_eq!(state(&half), "finished", "{found}");
    assert_eq!(state(&waiting), "finished", "{found}");
    assert!(server.get("/api/v1/ends").1["ends"]
        .as_array()
        .unwrap()
        .iter()
        .any(|end| end["task"] == done));
}

#[test]
fn a_finished_task_whose_records_are_copied_or_none_is_done() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let finish = |tree: &PathBuf, how: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(tree)
            .env("STW_ACTOR", "starter")
            .args(["task", "finish", how])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    let (copied, copied_tree) = started(&one, "copied", "starter");
    for file in ["a", "b"] {
        write_record(&copied_tree, "starter", file);
    }
    finish(&copied_tree, "--save");
    let (half, half_tree) = started(&one, "half", "starter");
    for file in ["c", "d"] {
        write_record(&half_tree, "starter", file);
    }
    finish(&half_tree, "--save");
    let (none, none_tree) = started(&one, "none", "starter");
    finish(&none_tree, "--no-change");
    // The Stream has moved, so the copies have other IDs.
    std::fs::write(one.join("z"), "z\n").unwrap();
    git(&one, &["add", "z"]);
    git(&one, &["commit", "-q", "-m", "moved"]);
    let records = |tree: &PathBuf| {
        [
            git(tree, &["rev-parse", "HEAD~1"]),
            git(tree, &["rev-parse", "HEAD"]),
        ]
    };
    // The Stream grows by many Records before the copies and after them.
    let branch = git(&one, &["symbolic-ref", "HEAD"]);
    let grow = |many: u32, from: &str| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let mut stream = String::new();
        for n in 0..many {
            stream += &format!(
                "commit {branch}\ncommitter t <t@example.invalid> {now} +0000\ndata 1\nm\n"
            );
            if n == 0 {
                stream += &format!("from {branch}^0\n");
            }
            stream += &format!("M 100644 inline z\ndata <<END\n{from} {n}\nEND\n\n");
        }
        let mut import = Command::new("git")
            .current_dir(&one)
            .args(["fast-import", "--quiet"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut import.stdin.take().unwrap(), stream.as_bytes()).unwrap();
        assert!(import.wait().unwrap().success());
        git(&one, &["reset", "-q", "--hard"]);
    };
    grow(1100, "before");
    let [a, b] = records(&copied_tree);
    git(&one, &["cherry-pick", &a, &b]);
    let [c, d] = records(&half_tree);
    git(&one, &["cherry-pick", &c]);
    // The author and the date of the missing Record alone do not make a copy.
    let author = git(&one, &["show", "-s", "--format=%an <%ae>", &d]);
    let date = git(&one, &["show", "-s", "--format=%ad", "--date=raw", &d]);
    std::fs::write(one.join("d"), "other\n").unwrap();
    git(&one, &["add", "d"]);
    git(
        &one,
        &[
            "commit", "-q", "-m", "other", "--author", &author, "--date", &date,
        ],
    );
    grow(1100, "after");

    let server = Server::start(&[&one]);
    let found = counted(&server);
    let task = |id: &str| task_of(&found, id).clone();
    assert_eq!(task(&copied)["state"], "finished-on-stream", "{found}");
    assert_eq!(task(&copied)["copied"], true, "{found}");
    assert_eq!(task(&half)["state"], "finished", "{found}");
    assert_eq!(task(&half)["copied"], false, "{found}");
    assert_eq!(task(&none)["state"], "finished", "{found}");
    assert_eq!(task(&none)["records"], 0, "{found}");

    // Every surface must classify copies in the same way, without calling them a landing.
    let list: serde_json::Value =
        serde_json::from_str(&stw(&one, &["task", "list", "--json"])).unwrap();
    let status: serde_json::Value =
        serde_json::from_str(&stw(&one, &["status", "--json"])).unwrap();
    for id in [&copied, &half, &none] {
        let expected = task(id)["state"].clone();
        let listed = list["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == *id)
            .unwrap();
        let shown = status["data"]["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == *id)
            .unwrap();
        assert_eq!(listed["state"], expected, "{list}");
        assert_eq!(shown["state"], expected, "{status}");
    }

    // Counting again with the Stream unchanged says the same; the page counts anew after a few seconds.
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        let found = counted(&server);
        let state = |id: &str| task_of(&found, id)["state"].clone();
        assert_eq!(state(&copied), "finished-on-stream", "{found}");
        assert_eq!(state(&half), "finished", "{found}");
        std::thread::sleep(Duration::from_millis(500));
    }

    // What came after is read on the next look: the missing Record arrives as a copy.
    git(&one, &["rm", "-q", "d"]);
    git(&one, &["commit", "-q", "-m", "without d"]);
    git(&one, &["cherry-pick", &d]);
    // The page shows the last figures until it has counted again.
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let found = counted(&server);
        if task_of(&found, &half)["state"] == "finished-on-stream" {
            break;
        }
        assert!(Instant::now() < end, "{found}");
        std::thread::sleep(Duration::from_millis(500));
    }

    // The Stream is set back behind that copy: it is read anew.
    git(&one, &["reset", "-q", "--hard", "HEAD~1"]);
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let found = counted(&server);
        if task_of(&found, &half)["state"] == "finished" {
            break;
        }
        assert!(Instant::now() < end, "{found}");
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[test]
fn the_files_of_a_record_are_listed_and_read() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    let write = |path: &str, data: &[u8]| {
        let file = one.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, data).unwrap();
    };
    write("src/b.txt", b"one\ntwo\n");
    write("logo.png", b"not listed");
    write(".env", b"TOKEN=hidden\n");
    write("raw", b"a\0b");
    write("long", "x\n".repeat(10_001).as_bytes());
    write("big", &vec![b'x'; 1024 * 1024 + 1]);
    std::os::unix::fs::symlink("src/b.txt", one.join("link")).unwrap();
    git(&one, &["add", "-A", "-f"]);
    let head = git(&one, &["rev-parse", "HEAD"]);
    git(
        &one,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{head},part"),
        ],
    );
    git(&one, &["commit", "-q", "-m", "files"]);
    let first = git(&one, &["rev-parse", "HEAD"]);
    std::fs::write(one.join("src/b.txt"), "changed\n").unwrap();
    git(&one, &["commit", "-q", "-m", "later", "src/b.txt"]);

    let server = Server::start(&[&one]);
    let key = server.overview()["repositories"][0]["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let list = |query: &str| server.get(&format!("/api/v1/files/{key}{query}"));
    let content = |query: &str| {
        server
            .get(&format!("/api/v1/files/{key}/content?{query}"))
            .1
    };
    let (status, found) = list("");
    assert_eq!(status, 200);
    assert_eq!(found["at"], git(&one, &["rev-parse", "HEAD"]), "{found}");
    let entries = found["entries"].as_array().unwrap();
    let paths: Vec<_> = entries
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    for path in [".env", "big", "long", "part", "raw", "src/b.txt"] {
        assert!(paths.contains(&path), "{found}");
    }
    assert!(
        !paths.contains(&"logo.png") && !paths.contains(&"link"),
        "{found}"
    );
    let entry = |path: &str| entries.iter().find(|e| e["path"] == path).unwrap();
    assert_eq!(entry(".env")["secret"], true);
    assert_eq!(entry("part")["submodule"], head.as_str());
    assert_eq!(entry("raw")["secret"], false);

    assert_eq!(content("path=src/b.txt")["body"], "changed\n");
    assert_eq!(
        content(&format!("at={first}&path=src%2Fb.txt"))["body"],
        "one\ntwo\n"
    );
    for (path, kind) in [
        (".env", "secret"),
        ("raw", "binary"),
        ("long", "large"),
        ("big", "large"),
        ("part", "submodule"),
        ("link", "link"),
        ("src", "missing"),
        ("no", "missing"),
    ] {
        let found = content(&format!("path={path}"));
        assert_eq!(found["kind"], kind, "{found}");
        assert!(found["body"].is_null(), "{found}");
    }
    // Only a Record of the list is read.
    let loose = git(&one, &["commit-tree", "-m", "loose", "HEAD^{tree}"]);
    assert_eq!(list(&format!("?at={loose}")).0, 404);
    assert_eq!(list("?at=zz").0, 404);
    assert_eq!(server.get("/api/v1/files/local-0000").0, 404);
}

#[test]
fn a_file_is_annotated_and_its_history_follows_a_rename() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    let commit = |message: &str| {
        git(&one, &["add", "-A", "-f"]);
        git(&one, &["commit", "-q", "-m", message]);
        git(&one, &["rev-parse", "HEAD"])
    };
    std::fs::write(one.join("old.txt"), "a\nb\nc\nd\ne\n").unwrap();
    std::fs::write(one.join(".env"), "TOKEN=hidden\n").unwrap();
    let born = commit("born");
    git(&one, &["mv", "old.txt", "new.txt"]);
    let moved = commit("moved");
    std::fs::write(one.join("new.txt"), "a\nb\nc\nd\nE\n").unwrap();
    let changed = commit("changed\n\nCo-Authored-By: Claude <noreply@anthropic.com>");
    std::fs::write(one.join("other"), "x\n").unwrap();
    commit("unrelated");

    let server = Server::start(&[&one]);
    let key = server.overview()["repositories"][0]["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let get =
        |what: &str, query: &str| server.get(&format!("/api/v1/files/{key}/{what}?{query}")).1;
    let blame = get("annotate", "path=new.txt");
    assert_eq!(blame["body"], "a\nb\nc\nd\nE\n", "{blame}");
    assert_eq!(blame["unavailable"], false);
    let blocks: Vec<_> = blame["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|block| {
            (
                block["start"].as_u64().unwrap(),
                block["len"].as_u64().unwrap(),
                block["record"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(blocks, [(0, 4, born.clone()), (4, 1, changed.clone())]);
    let secret = get("annotate", "path=.env");
    assert_eq!(secret["kind"], "secret", "{secret}");
    assert!(secret["body"].is_null() && secret["blocks"].as_array().unwrap().is_empty());
    assert!(!secret.to_string().contains("hidden"), "{secret}");

    let history = get("history", "path=new.txt");
    let entries: Vec<_> = history["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{} {} {} {}",
                e["subject"].as_str().unwrap(),
                e["change"].as_str().unwrap(),
                e["path"].as_str().unwrap(),
                e["from"].as_str().unwrap_or("-")
            )
        })
        .collect();
    assert_eq!(
        entries,
        [
            "changed modified new.txt -",
            "moved renamed new.txt old.txt",
            "born added old.txt -",
        ],
        "{history}"
    );
    // The agent a message names, and none where it names none.
    assert_eq!(history["entries"][0]["tool"], "claude", "{history}");
    assert!(history["entries"][1]["tool"].is_null(), "{history}");
    // The state is a parameter: at the rename there is nothing newer.
    let earlier = get("history", &format!("at={moved}&path=new.txt"));
    assert_eq!(earlier["entries"].as_array().unwrap().len(), 2, "{earlier}");
    let secret = get("history", "path=.env");
    assert_eq!(secret["entries"].as_array().unwrap().len(), 1, "{secret}");
    assert!(!secret.to_string().contains("hidden"), "{secret}");
}

#[test]
fn a_history_tells_copies_deletions_merged_renames_tasks_and_missing_records() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    let commit = |message: &str| {
        git(&one, &["add", "-A"]);
        git(&one, &["commit", "-q", "-m", message]);
    };
    let lines = |last: &str| format!("1\n2\n3\n4\n5\n6\n7\n8\n{last}\n");
    std::fs::write(one.join("merged.txt"), lines("born")).unwrap();
    std::fs::write(one.join("gone.txt"), "going\n").unwrap();
    std::fs::write(one.join("source.txt"), "s\nt\nu\nv\n").unwrap();
    commit("born");
    git(&one, &["switch", "-q", "-c", "side"]);
    std::fs::write(one.join("merged.txt"), lines("side")).unwrap();
    commit("side change");
    git(&one, &["switch", "-q", "main"]);
    git(&one, &["mv", "merged.txt", "renamed.txt"]);
    commit("renamed on main");
    git(
        &one,
        &["merge", "-q", "--no-ff", "-m", "merge side", "side"],
    );
    std::fs::remove_file(one.join("gone.txt")).unwrap();
    commit("deleted");
    std::fs::copy(one.join("source.txt"), one.join("copy.txt")).unwrap();
    commit("copied");
    stw(&one, &["init"]);
    let (task, worktree) = started(&one, "name the Task of an entry", "author");
    std::fs::write(worktree.join("source.txt"), "s\nt\nu\nw\n").unwrap();
    record(&worktree, "author", "source.txt", "in a Task");
    let head = git(&worktree, &["rev-parse", "HEAD"]);

    let history = |server: &Server, path: &str| {
        let key = server.overview()["repositories"][0]["key"]
            .as_str()
            .unwrap()
            .to_owned();
        let found = server.get(&format!(
            "/api/v1/files/{key}/history?at={head}&path={path}"
        ));
        assert_eq!(found.0, 200, "{found:?}");
        found.1
    };
    let told = |found: &serde_json::Value| -> Vec<String> {
        let entries = found["entries"].as_array().unwrap();
        let word = |e: &serde_json::Value, key: &str| e[key].as_str().unwrap_or("-").to_owned();
        entries
            .iter()
            .map(|e| ["subject", "change", "path", "from"].map(|key| word(e, key)))
            .map(|words| words.join(", "))
            .collect()
    };
    let server = Server::start(&[&one]);
    let copy = history(&server, "copy.txt");
    assert_eq!(told(&copy)[0], "copied, copied, copy.txt, source.txt");
    assert_eq!(
        told(&history(&server, "gone.txt")),
        ["deleted, deleted, gone.txt, -", "born, added, gone.txt, -"]
    );
    // The side still has the old name; what it did is found under it.
    let mut merged = told(&history(&server, "renamed.txt"));
    merged.sort();
    assert_eq!(
        merged,
        [
            "born, added, merged.txt, -",
            "renamed on main, renamed, renamed.txt, merged.txt",
            "side change, modified, merged.txt, -",
        ]
    );
    let in_task = history(&server, "source.txt");
    assert_eq!(in_task["entries"][0]["task"]["id"], task, "{in_task}");
    assert!(in_task["entries"][1]["task"].is_null(), "{in_task}");
    assert_eq!(in_task["unread"], false);

    // A shallow copy lacks the older Records, and the history says that it may end early.
    let origin = format!("file://{}", one.display());
    let temp_path = temp.path().to_path_buf();
    git(
        &temp_path,
        &["clone", "-q", "--depth", "1", &origin, "shallow"],
    );
    let shallow = temp.path().join("shallow");
    let server = Server::start(&[&shallow]);
    let key = server.overview()["repositories"][0]["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let found = server
        .get(&format!("/api/v1/files/{key}/history?path=source.txt"))
        .1;
    assert_eq!(found["unread"], true, "{found}");
    assert!(found["entries"].as_array().unwrap().is_empty(), "{found}");
}

#[test]
fn an_open_task_says_what_it_stands_on() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let planned = stw(&one, &["task", "create", "planned"]);
    let (early, _) = started(&one, "early", "starter");
    let (lower, tree) = started(&one, "lower", "starter");
    write_record(&tree, "starter", "a");
    let record = git(&tree, &["rev-parse", "HEAD"]);
    git(&one, &["merge", "-q", "--ff-only", &record]);
    let (upper, _) = started(&one, "upper", "starter");
    git(&one, &["commit", "-q", "--allow-empty", "-m", "no Task"]);
    let plain = git(&one, &["rev-parse", "HEAD"]);
    let (above, _) = started(&one, "above", "starter");

    let server = Server::start(&[&one]);
    let base = |id: &str| {
        let found = server.overview();
        let tasks = found["repositories"][0]["tasks"].as_array().unwrap();
        tasks.iter().find(|task| task["id"] == id).unwrap()["base"].clone()
    };
    let stands = |commit: &str, on_stream: Option<bool>, task: Option<&str>| serde_json::json!({ "commit": commit, "on_stream": on_stream, "task": task });
    let first = git(&one, &["rev-list", "--max-parents=0", "HEAD"]);
    assert_eq!(base(&planned), serde_json::Value::Null);
    // Nothing of a Task is below the first commit.
    assert_eq!(base(&early), stands(&first, Some(true), None));
    assert_eq!(base(&upper), stands(&record, Some(true), Some(&lower)));
    assert_eq!(base(&above), stands(&plain, Some(true), Some(&lower)));

    // The Stream is set back behind a base: that base is outside it, and nothing below it counts.
    git(&one, &["reset", "-q", "--hard", &record]);
    assert_eq!(base(&above), stands(&plain, Some(false), None));
    // A Record is a Task's wherever it is.
    git(&one, &["reset", "-q", "--hard", &first]);
    assert_eq!(base(&upper), stands(&record, Some(false), Some(&lower)));
    // A history that cannot be read to its end does not tell.
    git(&one, &["reset", "-q", "--hard", &plain]);
    std::fs::write(one.join(".git/shallow"), format!("{plain}\n")).unwrap();
    assert_eq!(base(&early), stands(&first, None, None));
}

#[test]
fn a_task_stands_on_a_copy_and_through_a_merge_only_where_one_is_certain() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    let head = || git(&one, &["rev-parse", "HEAD"]);
    let (_, low_tree) = started(&one, "low", "starter");
    let (copied, copied_tree) = started(&one, "copied", "starter");
    let (merged, merged_tree) = started(&one, "merged", "starter");
    write_record(&low_tree, "starter", "d");
    git(
        &one,
        &[
            "merge",
            "-q",
            "--ff-only",
            &git(&low_tree, &["rev-parse", "HEAD"]),
        ],
    );
    write_record(&copied_tree, "starter", "a");
    git(
        &one,
        &["cherry-pick", &git(&copied_tree, &["rev-parse", "HEAD"])],
    );
    let copy = head();
    let (on_copy, _) = started(&one, "on the copy", "starter");
    git(&one, &["commit", "-q", "--allow-empty", "-m", "no Task"]);
    let plain = head();
    let (above_copy, _) = started(&one, "above the copy", "starter");
    // Merged beside the others: the merged Task and the copy are both as near.
    write_record(&merged_tree, "starter", "m");
    let record = git(&merged_tree, &["rev-parse", "HEAD"]);
    git(&one, &["merge", "-q", "--no-ff", "-m", "merge", &record]);
    let merge = head();
    let (on_both, _) = started(&one, "on both", "starter");
    // Merged from above the others: nothing else is as near.
    let (side, side_tree) = started(&one, "side", "starter");
    write_record(&side_tree, "starter", "s");
    git(&one, &["commit", "-q", "--allow-empty", "-m", "moved"]);
    git(
        &one,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            "merge side",
            &git(&side_tree, &["rev-parse", "HEAD"]),
        ],
    );
    let through = head();
    let (on_side, _) = started(&one, "on the side", "starter");
    // The author and the date of a Record with other changes may be a changed copy of it: no guess.
    let (changed, changed_tree) = started(&one, "changed", "starter");
    write_record(&changed_tree, "starter", "c");
    let record = git(&changed_tree, &["rev-parse", "HEAD"]);
    git(&one, &["cherry-pick", "-n", &record]);
    std::fs::write(one.join("c"), "other\n").unwrap();
    git(&one, &["add", "c"]);
    git(&one, &["commit", "-q", "-C", &record]);
    let altered = head();
    let (on_altered, _) = started(&one, "on a changed copy", "starter");

    let server = Server::start(&[&one]);
    let found = server.overview();
    let tasks = found["repositories"][0]["tasks"].as_array().unwrap();
    let stands = |id: &str| {
        let task = tasks.iter().find(|task| task["id"] == id).unwrap();
        (task["base"]["commit"].clone(), task["base"]["task"].clone())
    };
    assert_eq!(stands(&on_copy), (copy.into(), copied.clone().into()));
    assert_eq!(stands(&above_copy), (plain.into(), copied.into()));
    assert_eq!(stands(&on_both), (merge.into(), serde_json::Value::Null));
    assert_eq!(stands(&on_side), (through.into(), side.into()));
    assert_eq!(
        stands(&on_altered),
        (altered.into(), serde_json::Value::Null)
    );
    let _ = (merged, changed);
}

const DATED: &str = "--date=@1700000000 +0000";

/// A Record of the Task that adds `file`, written with plain Git at a date of its own and then counted by `stw`.
fn dated_record(tree: &PathBuf, file: &str) {
    std::fs::write(tree.join(file), format!("{file}\n")).unwrap();
    git(tree, &["add", file]);
    git(
        tree,
        &["commit", "-q", "-m", &format!("feat: {file}"), DATED],
    );
    write_record(tree, "starter", "other");
}

#[test]
fn a_task_is_not_what_it_stands_on() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    // The change that the Task will record is already below its base, by the same author at the same time. The Record
    // is a plain commit of that date, which the next `stw commit` counts for the Task with its own.
    std::fs::write(one.join("x"), "x\n").unwrap();
    git(&one, &["add", "x"]);
    git(&one, &["commit", "-q", "-m", "feat: x", DATED]);
    git(&one, &["rm", "-q", "x"]);
    // Dated apart too: in the second of the Record that counts it, it could pass for a changed copy of that.
    git(
        &one,
        &[
            "commit",
            "-q",
            "-m",
            "without x",
            "--date=@1600000000 +0000",
        ],
    );
    let (own, tree) = started(&one, "own", "starter");
    dated_record(&tree, "x");

    let server = Server::start(&[&one]);
    let found = server.overview();
    let tasks = found["repositories"][0]["tasks"].as_array().unwrap();
    let task = tasks.iter().find(|task| task["id"] == own).unwrap();
    assert_eq!(task["records"], 2, "the dated commit counts: {task}");
    assert_eq!(task["base"]["task"], serde_json::Value::Null, "{task}");
}

#[test]
fn what_a_task_stands_on_is_found_anew_once_the_records_change() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    stw(&one, &["init"]);
    // A commit of the Stream that no Task knows yet: the Record it is a copy of is written afterwards.
    let (source, tree) = started(&one, "source", "starter");
    std::fs::write(one.join("x"), "x\n").unwrap();
    git(&one, &["add", "x"]);
    git(&one, &["commit", "-q", "-m", "feat: x", DATED]);
    let (above, _) = started(&one, "above", "starter");

    let server = Server::start(&[&one]);
    let below = || {
        let found = server.overview();
        let tasks = found["repositories"][0]["tasks"].as_array().unwrap();
        let task = tasks.iter().find(|task| task["id"] == above).unwrap();
        task["base"]["task"].clone()
    };
    assert_eq!(below(), serde_json::Value::Null);
    dated_record(&tree, "x");
    assert_eq!(below(), source.as_str());
}

#[test]
fn an_edit_to_one_renamed_file_leaves_the_other_renames_on_the_task_page() {
    let temp = tempfile::tempdir().unwrap();
    let one = repository(&temp, "one");
    std::fs::create_dir(one.join("old")).unwrap();
    for name in ["f1", "f2", "f3"] {
        let lines: String = (0..40).map(|n| format!("{name} line {n}\n")).collect();
        std::fs::write(one.join("old").join(name), lines).unwrap();
    }
    git(&one, &["add", "."]);
    git(&one, &["commit", "-q", "-m", "files"]);
    stw(&one, &["init"]);
    let (id, worktree) = started(&one, "Move", "starter");
    git(&worktree, &["mv", "old", "new"]);
    git(&worktree, &["commit", "-q", "-m", "move"]);
    let mut text = std::fs::read(worktree.join("new/f1")).unwrap();
    text.extend_from_slice(b"one more\n");
    std::fs::write(worktree.join("new/f1"), text).unwrap();

    let server = Server::start(&[&one]);
    let (status, page) = server.get(&server.task(&id));
    assert_eq!(status, 200, "{page}");
    let files = &page["files"];
    assert_eq!(files["total"], 3, "{files}");
    for name in ["new/f1", "new/f2", "new/f3"] {
        assert_eq!(file_of(files, name).1["status"], "renamed", "{files}");
    }
}

#[test]
fn work_items_are_read_only_and_link_to_the_served_tasks() {
    let temp = tempfile::tempdir().unwrap();
    let root = repository(&temp, "backlog");
    let code = repository(&temp, "code");
    let hidden = repository(&temp, "hidden");
    let unreadable = repository(&temp, "unreadable");
    stw(&unreadable, &["init"]);
    git(&unreadable, &["update-ref", "refs/stw/v2/state", "HEAD"]);
    for dir in [&root, &code, &hidden] {
        stw(dir, &["init"]);
    }
    stw(
        &root,
        &[
            "wi",
            "create",
            "Keep text",
            "--priority",
            "P1",
            "--description",
            "## Why\nA description\n",
        ],
    );
    stw(&root, &["wi", "create", "Finished"]);
    stw(&root, &["wi", "close", "WI-2"]);
    for dir in [&code, &hidden] {
        stw(dir, &["wi", "source", "set", root.to_str().unwrap()]);
    }
    let task = stw(&code, &["task", "create", "Implement", "--wi", "WI-1"]);
    stw(&hidden, &["task", "create", "Not served", "--wi", "WI-1"]);
    stw(&code, &["task", "create", "Unlinked task"]);
    let before = git(&root, &["for-each-ref"]);
    let code_refs = git(&code, &["for-each-ref"]);
    let code_index = std::fs::read(code.join(".git/index")).unwrap();
    let index = std::fs::read(root.join(".git/index")).unwrap();
    let server = Server::start(&[&code, &unreadable]);
    let view = server.overview();
    let key = view["repositories"][0]["key"].as_str().unwrap();
    let get = |path: &str| {
        let (status, _, body) = server.ask("GET", path, &[server.host()]);
        assert_eq!(status, 200, "{path}: {body}");
        let value = serde_json::from_str::<serde_json::Value>(&body).unwrap();
        let contract = if path.contains("/tasks/") {
            stw_model::schema::web_task_items(true)
        } else if path.rsplit('/').next().unwrap().parse::<u32>().is_ok() {
            stw_model::schema::web_work_item(true)
        } else {
            stw_model::schema::web_work_items(true)
        };
        let validator = jsonschema::validator_for(&contract).unwrap();
        let errors: Vec<_> = validator
            .iter_errors(&value)
            .map(|error| error.to_string())
            .collect();
        assert!(errors.is_empty(), "{path}: {errors:?}");
        value
    };
    let base = format!("/api/v1/work-items/{key}");
    let list = get(&base);
    assert_eq!(list["api"], "v1");
    assert_eq!(list["problem"], serde_json::Value::Null);
    assert_eq!(list["items"].as_array().unwrap().len(), 2);
    assert_eq!(list["items"][0]["title"], "Keep text");
    assert_eq!(list["items"][0]["priority"], "P1");
    assert_eq!(list["items"][1]["state"], "closed");
    let page = get(&format!("{base}/1"));
    assert!(page["tasks_problem"].is_string(), "{page}");
    assert_eq!(page["item"]["description"], "## Why\nA description\n");
    assert_eq!(page["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(page["tasks"][0]["task"], task);
    assert_eq!(page["tasks"][0]["repository"], key);
    assert!(!page.to_string().contains("Not served"));
    assert!(!page.to_string().contains("Unlinked task"));
    let links = get(&format!("{base}/tasks/{task}"));
    assert_eq!(links["items"][0]["number"], 1);
    assert_eq!(links["items"][0]["title"], "Keep text");
    for path in [
        format!("{base}/999"),
        "/api/v1/work-items/not-served".into(),
    ] {
        assert_eq!(server.ask("GET", &path, &[server.host()]).0, 404);
    }
    assert_eq!(server.ask("POST", &base, &[server.host()]).0, 405);
    assert_eq!(git(&root, &["for-each-ref"]), before);
    assert_eq!(git(&code, &["for-each-ref"]), code_refs);
    assert_eq!(std::fs::read(code.join(".git/index")).unwrap(), code_index);
    assert_eq!(std::fs::read(root.join(".git/index")).unwrap(), index);
    let shared = Server::start(&[&root, &code]).overview();
    assert_eq!(
        shared["repositories"][0]["work_item_source"],
        shared["repositories"][1]["work_item_source"]
    );
    let broken_id = list["items"][1]["id"].as_str().unwrap();
    put(
        &root,
        temp.path(),
        &format!("work-items/{broken_id}/2.json"),
        br#"{"schema_version":9}"#,
    );
    let broken = get(&base);
    assert_eq!(broken["items"].as_array().unwrap().len(), 2);
    assert_eq!(broken["items"][1]["number"], 2);
    assert!(broken["items"][1]["problem"].is_string());
    assert_eq!(broken["items"][1]["title"], serde_json::Value::Null);
    let broken_page = get(&format!("{base}/2"));
    assert!(broken_page["tasks_problem"].is_string());

    git(&root, &["update-ref", "-d", "refs/stw/v2/state"]);
    let lost = get(&base);
    assert!(lost["problem"].is_string());
    assert_eq!(lost["items"], serde_json::Value::Null);
    let links = get(&format!("{base}/tasks/{task}"));
    assert_eq!(links["items"][0]["title"], serde_json::Value::Null);
    assert!(!lost.to_string().contains(root.to_str().unwrap()));
}

#[test]
fn external_work_item_changes_reach_the_event_stream() {
    let temp = tempfile::tempdir().unwrap();
    let root = repository(&temp, "backlog");
    let code = repository(&temp, "code");
    for dir in [&root, &code] {
        stw(dir, &["init"]);
    }
    stw(&root, &["wi", "create", "Before"]);
    stw(&code, &["wi", "source", "set", root.to_str().unwrap()]);
    let server = Server::start(&[&code]);
    let request = format!("GET /api/v1/events HTTP/1.1\r\n{}\r\n\r\n", server.host());
    let stream = server.open(&request);
    let socket = stream.try_clone().unwrap();
    let mut lines = BufReader::new(stream).lines();
    let mut event = || {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            socket
                .set_read_timeout(Some(
                    end.checked_duration_since(Instant::now())
                        .expect("no change event within 20 s"),
                ))
                .unwrap();
            match lines.next() {
                Some(Ok(line)) if line == "data: {}" => return,
                Some(Ok(_)) => {}
                other => panic!("no change event: {other:?}"),
            }
        }
    };
    event();
    event();
    // Only the external place changes; the served checkout and its Task metadata stay the same.
    stw(&root, &["wi", "set", "WI-1", "--title", "After"]);
    event();
    let key = server.overview()["repositories"][0]["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, _, body) = server.ask(
        "GET",
        &format!("/api/v1/work-items/{key}"),
        &[server.host()],
    );
    assert_eq!(status, 200);
    assert!(body.contains("After"), "{body}");
}

#[test]
fn an_uninitialized_served_repository_does_not_make_work_item_links_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let root = repository(&temp, "items");
    let empty = repository(&temp, "uninitialized");
    stw(&root, &["init"]);
    stw(&root, &["wi", "create", "Known"]);
    let task = stw(&root, &["task", "create", "Linked", "--wi", "WI-1"]);
    let server = Server::start(&[&root, &empty]);
    let overview = server.overview();
    let key = overview["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|repo| repo["name"] == "items")
        .unwrap()["key"]
        .as_str()
        .unwrap();
    let (status, _, body) = server.ask(
        "GET",
        &format!("/api/v1/work-items/{key}/1"),
        &[server.host()],
    );
    assert_eq!(status, 200, "{body}");
    let page: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(page["tasks_problem"].is_null(), "{page}");
    assert_eq!(page["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(page["tasks"][0]["task"], task);
}
