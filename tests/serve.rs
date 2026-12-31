//! `stw serve` over real sockets: what it answers, whom it refuses, and that it changes nothing.
#[path = "common/isolate.rs"]
mod isolate;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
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
    fn start_with(dirs: &[&PathBuf], stderr: Stdio) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_stw"))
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
    assert!(found["unavailable"]
        .as_array()
        .unwrap()
        .contains(&"focus".into()));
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
    assert_eq!(task(&planned)["state"], "created");
    assert!(task(&planned)["holder"].is_null());
    let folder_name = task(&started)["worktree"].as_str().unwrap().to_owned();
    assert!(
        folder_name.starts_with(&started) && !folder_name.contains('/'),
        "{folder_name}"
    );
    let active = task(&started);
    assert_eq!(
        (&active["state"], &active["holder"], &active["stream"]),
        (&"active".into(), &"starter".into(), &"main".into())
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
