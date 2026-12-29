//! W2 and W3 before the command is trusted: a transient read keeps the accepted list, and a
//! restart reprints an event that was journalled and not yet printed.
use stw::watch::cycle::{self, Poll};
use stw::watch::event::{Details, Kind};
use stw::watch::reader::{self, HttpGet, HttpResponse, OpenPr, ReadFailure};
use stw::watch::state::State;
use stw::watch::{Core, Output, Step, WatchError};

/// The CLI wraps each event separately. The journal keeps the replay format.
fn public_event(line: &str) -> serde_json::Value {
    let mut report: serde_json::Value = serde_json::from_str(line).unwrap();
    static SCHEMA: std::sync::OnceLock<jsonschema::Validator> = std::sync::OnceLock::new();
    SCHEMA
        .get_or_init(|| {
            jsonschema::validator_for(&stw_model::schema::watch_output("watch", true)).unwrap()
        })
        .validate(&report)
        .unwrap();
    assert_eq!(report["schema_version"], 5, "{line}");
    assert_eq!(report["command"], "watch", "{line}");
    assert_eq!(report["outcome"], "listed", "{line}");
    assert_eq!(report["writes"], serde_json::json!([]), "{line}");
    assert!(report["error"].is_null(), "{line}");
    assert!(!report["data"]
        .as_object()
        .unwrap()
        .contains_key("schema_version"));
    report["data"].take()
}

struct Listed {
    head: String,
    next_head: Option<String>,
    add_pr_after_baseline: bool,
    draft: bool,
    hits: std::cell::Cell<usize>,
    error_first: Option<stw::watch_reader::obs::ObserveError>,
    clock: Option<std::rc::Rc<std::cell::Cell<i64>>>,
    delay: i64,
    starts: std::cell::RefCell<Vec<i64>>,
    cond: Option<stw::watch_reader::cond_store::CondStore>,
    saw_cond: std::cell::Cell<bool>,
    slow: bool,
}

impl Listed {
    fn head(head: &str) -> Self {
        Self {
            head: head.to_string(),
            next_head: None,
            add_pr_after_baseline: false,
            draft: false,
            hits: std::cell::Cell::new(0),
            error_first: None,
            clock: None,
            delay: 0,
            starts: std::cell::RefCell::new(Vec::new()),
            cond: None,
            saw_cond: std::cell::Cell::new(false),
            slow: false,
        }
    }

    fn observation(&self) -> stw::watch_reader::obs::RepoObservation {
        let n = self.hits.get();
        let head = if n > 1 {
            self.next_head.clone().unwrap_or_else(|| self.head.clone())
        } else {
            self.head.clone()
        };
        let first = stw::watch_reader::obs::PrObs {
            number: 7,
            title: "t7".into(),
            author: "ada".into(),
            base: "main".into(),
            head_ref: "topic".into(),
            head,
            draft: self.draft,
            ..stw::watch_reader::obs::PrObs::default()
        };
        let mut prs = vec![first.clone()];
        if self.add_pr_after_baseline && n > 1 {
            prs.push(stw::watch_reader::obs::PrObs { number: 8, ..first });
        }
        stw::watch_reader::obs::RepoObservation {
            prs,
            cond: self.cond.clone(),
            ..stw::watch_reader::obs::RepoObservation::default()
        }
    }
}

impl stw::watch::command::WatchSource for Listed {
    fn observe_repo(
        &mut self,
        _repo: &str,
        _hints: &stw::watch_reader::obs::Hints,
        cond: Option<&stw::watch_reader::cond_store::CondStore>,
    ) -> Result<stw::watch_reader::obs::RepoObservation, stw::watch_reader::obs::ObserveFailure>
    {
        if let Some(clock) = &self.clock {
            self.starts.borrow_mut().push(clock.get());
            clock.set(clock.get().saturating_add(self.delay));
        }
        self.hits.set(self.hits.get() + 1);
        if cond.is_some() {
            self.saw_cond.set(true);
        }
        if self.hits.get() == 1 {
            if let Some(err) = self.error_first.clone() {
                return Err(stw::watch_reader::obs::ObserveFailure::Error(err));
            }
        }
        Ok(self.observation())
    }

    fn after_cycle(&mut self) -> bool {
        self.slow
    }
}

fn pr(number: u64, head: &str) -> OpenPr {
    OpenPr {
        number,
        title: format!("t{number}"),
        author: "ada".into(),
        draft: false,
        base: "main".into(),
        head_ref: "topic".into(),
        head: head.into(),
        fork: false,
    }
}

struct OneGet {
    status: u16,
    body: Vec<u8>,
}

impl HttpGet for OneGet {
    fn get(&self, _url: &str) -> Result<HttpResponse, ReadFailure> {
        Ok(HttpResponse {
            status: self.status,
            body: self.body.clone(),
            retry_after_seconds: None,
            remaining_zero: false,
            rate_reset: None,
        })
    }
}

#[test]
fn a_truncated_or_failed_status_does_not_replace_the_open_list() {
    assert!(matches!(
        reader::classify_status(503, None, false, None, b""),
        ReadFailure::Transient { code, .. } if code == "http-5xx"
    ));
    let body = br#"[{"number":7,"title":"T","draft":false,"user":{"login":"ada"},"base":{"ref":"main","repo":{"full_name":"o/r"}},"head":{"ref":"topic","sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","repo":{"full_name":"o/r"}}}]"#;
    let http = OneGet {
        status: 200,
        body: body.to_vec(),
    };
    let prs = reader::read_open_pulls(&http, "https://api.github.com", "o/r").unwrap();
    assert_eq!(prs.len(), 1);

    let mut state = State::new();
    let poll = Poll {
        repo: "o/r".into(),
        result: Ok(vec![pr(7, &"a".repeat(40))]),
    };
    let events = cycle::advance(&mut state, &[poll], 1_700_000_000);
    assert!(events.is_empty(), "the first read is a silent baseline");
    assert!(state.repo["o/r"].baselined);

    let failed = Poll {
        repo: "o/r".into(),
        result: Err(ReadFailure::Transient {
            code: "http-5xx".into(),
            retry_in_seconds: 30,
            retry_until: None,
        }),
    };
    let events = cycle::advance(&mut state, &[failed], 1_700_000_060);
    assert_eq!(events[0].kind(), Kind::WatchError);
    assert_eq!(state.repo["o/r"].prs[&7].head, "a".repeat(40));

    let changed = Poll {
        repo: "o/r".into(),
        result: Ok(vec![pr(7, &"b".repeat(40))]),
    };
    let events = cycle::advance(&mut state, &[changed], 1_700_000_120);
    assert_eq!(events[0].kind(), Kind::WatchRecovered);
    assert_eq!(events[1].kind(), Kind::HeadChanged);
    assert_eq!(state.repo["o/r"].prs[&7].head, "b".repeat(40));
}

struct StopAfterAppend {
    lines: Vec<String>,
}

impl Output for StopAfterAppend {
    fn print(&mut self, ev: &stw::watch::event::Event) -> Result<(), WatchError> {
        self.lines.push(ev.to_line());
        Ok(())
    }

    fn after(&mut self, step: Step) -> Result<(), WatchError> {
        if step == Step::Append(1) {
            return Err(WatchError::Io("killed after the journal append".into()));
        }
        Ok(())
    }
}

#[test]
fn a_restart_reprints_the_event_journalled_before_the_crash() {
    let (_dir, path) = state_path();
    assert!(path.is_absolute());

    let mut state = State::new();
    cycle::advance(
        &mut state,
        &[Poll {
            repo: "o/r".into(),
            result: Ok(vec![pr(7, &"a".repeat(40))]),
        }],
        1_700_000_000,
    );
    let events = cycle::advance(
        &mut state,
        &[Poll {
            repo: "o/r".into(),
            result: Ok(vec![pr(7, &"b".repeat(40))]),
        }],
        1_700_000_060,
    );
    assert_eq!(events.len(), 1);

    let mut out = StopAfterAppend { lines: Vec::new() };
    let (mut core, _) = Core::open(&path, false, &mut out).unwrap();
    core.state = state;
    core.commit(&[], &mut out).unwrap();
    let err = core.commit(&events, &mut out).unwrap_err();
    assert!(err.to_string().contains("killed"));
    drop(core);

    let mut again = StopAfterAppend { lines: Vec::new() };
    let (_core, report) = Core::open(&path, false, &mut again).unwrap();
    assert!(report.reprinted >= 1, "{report:?}");
    assert!(
        again.lines.iter().any(|l| l.contains("head-changed")),
        "{:?}",
        again.lines
    );
    assert!(
        out.lines.is_empty(),
        "the crash is before print: {out:?}",
        out = out.lines
    );
}

fn state_path() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = crate::observability::watch_core::tmp();
    let path = std::fs::canonicalize(dir.path()).unwrap().join("state");
    (dir, path)
}

struct Clock {
    now: i64,
    sleeps: Vec<u64>,
    stop_at: Option<usize>,
}

impl stw::watch::command::Pace for Clock {
    fn now_secs(&mut self) -> i64 {
        self.now
    }

    fn wait(&mut self, seconds: u64) -> bool {
        self.sleeps.push(seconds);
        self.now += i64::try_from(seconds).unwrap_or(i64::MAX);
        !matches!(self.stop_at, Some(n) if self.sleeps.len() == n)
    }
}

struct Moving {
    now: std::rc::Rc<std::cell::Cell<i64>>,
    sleeps: Vec<u64>,
    stop_at: Option<usize>,
}

impl stw::watch::command::Pace for Moving {
    fn now_secs(&mut self) -> i64 {
        self.now.get()
    }

    fn wait(&mut self, seconds: u64) -> bool {
        self.sleeps.push(seconds);
        self.now.set(
            self.now
                .get()
                .saturating_add(i64::try_from(seconds).unwrap_or(0)),
        );
        !matches!(self.stop_at, Some(n) if self.sleeps.len() == n)
    }
}

#[test]
fn watch_reports_draft_and_ready_transitions_even_without_a_push() {
    let (_dir, path) = state_path();
    let repo = ["o/r".to_string()];
    let first_head = "a".repeat(40);
    let second_head = "b".repeat(40);
    let mut src = Listed::head(&first_head);
    let poll = |step: i64, src: &mut Listed| {
        let mut out = Vec::new();
        stw::watch::command::run_once(
            &path,
            &repo,
            false,
            1_700_000_000 + step * 60,
            10,
            src,
            &mut out,
        )
        .unwrap();
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(public_event)
            .collect::<Vec<_>>()
    };

    assert!(poll(0, &mut src).is_empty());
    src.draft = true;
    let events = poll(1, &mut src);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["kind"], "ready-state-changed");
    assert_eq!(events[0]["id"], "o/r#7:ready-state-changed:r1");
    assert_eq!(
        events[0]["details"],
        serde_json::json!({"from": "ready", "to": "draft"})
    );
    assert!(poll(2, &mut src).is_empty());

    src.draft = false;
    src.next_head = Some(second_head);
    let events = poll(3, &mut src);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["kind"], "head-changed");
    assert_eq!(events[1]["kind"], "ready-state-changed");
    assert_eq!(events[1]["id"], "o/r#7:ready-state-changed:r2");
    assert_eq!(
        events[1]["details"],
        serde_json::json!({"from": "draft", "to": "ready"})
    );
    assert!(poll(4, &mut src).is_empty());
}

#[test]
fn issue_changes_require_complete_snapshots_and_replay() {
    use stw::issue_list::{Issue, Listed};
    use stw::watch::cycle::{advance_seen, Seen};
    use stw::watch::event::{Event, IssueChange};
    use stw::watch_reader::obs::RepoObservation;

    let issue = |number, title: &str| Issue {
        number,
        title: title.into(),
        url: format!("https://github.com/o/r/issues/{number}"),
        updated_at: "2026-11-26T17:00:00Z".into(),
        comment_count: Some(0),
        latest_comment: None,
        labels: Vec::new(),
        assignees: Vec::new(),
    };
    let poll = |state: &mut State, coverage, issues| {
        advance_seen(
            state,
            &[Seen {
                repo: "o/r".into(),
                result: Ok(RepoObservation {
                    issues: Some(Listed {
                        name: "o/r".into(),
                        id: None,
                        coverage,
                        error: None,
                        issues,
                    }),
                    ..RepoObservation::default()
                }),
            }],
            1_700_000_000,
            10,
        )
    };
    let mut state = State::new();
    assert!(poll(
        &mut state,
        "complete",
        vec![issue(7, "original"), issue(8, "closing")]
    )
    .is_empty());
    let mut replay = state.clone();
    assert_eq!(
        poll(&mut state, "incomplete", vec![])[0].kind(),
        Kind::WatchError
    );
    let events = poll(
        &mut state,
        "complete",
        vec![issue(7, "edited"), issue(9, "new")],
    );
    let changes: Vec<_> = events
        .iter()
        .map(|event| {
            assert_eq!(event.pr, None);
            let parsed = Event::from_line(&event.to_line()).unwrap();
            replay.apply(&parsed);
            let Details::IssueChanged(details) = parsed.details else {
                panic!("expected issue change")
            };
            (details.issue.number, details.change)
        })
        .collect();
    assert_eq!(
        changes,
        [
            (7, IssueChange::Updated),
            (9, IssueChange::Opened),
            (8, IssueChange::Closed)
        ]
    );
    assert!(poll(
        &mut replay,
        "complete",
        vec![issue(7, "edited"), issue(9, "new")]
    )
    .is_empty());
    let mut edited = issue(7, "edited");
    edited.comment_count = Some(1);
    let events = poll(&mut replay, "complete", vec![edited, issue(9, "new")]);
    assert!(
        matches!(&events[0].details, Details::IssueChanged(change) if change.change == IssueChange::CommentAdded)
    );
}

#[test]
fn repository_workflow_completions_skip_pr_checks_and_remember_attempts() {
    use stw::watch::cycle::{advance_seen, Seen};
    use stw::watch::event::WorkflowCompleted;
    use stw::watch_reader::obs::{PrObs, RepoObservation};

    let run = |id, attempt, trigger: &str, head: &str| WorkflowCompleted {
        run_id: id,
        attempt,
        name: "CI".into(),
        conclusion: "failure".into(),
        branch: "main".into(),
        head: head.into(),
        trigger: trigger.into(),
        url: "https://github.com/o/r/actions".into(),
    };
    let poll = |state: &mut State, runs| {
        advance_seen(
            state,
            &[Seen {
                repo: "o/r".into(),
                result: Ok(RepoObservation {
                    workflows: Some(Ok(runs)),
                    prs: vec![PrObs {
                        number: 7,
                        head: "pr-head".into(),
                        ..PrObs::default()
                    }],
                    ..RepoObservation::default()
                }),
            }],
            1_700_000_000,
            10,
        )
    };
    let mut state = State::new();
    assert!(poll(&mut state, vec![run(1, 1, "push", "main-head")]).is_empty());
    let runs = vec![
        run(3, 1, "pull_request", "pr-head"),
        run(2, 1, "workflow_dispatch", "pr-head"),
        run(1, 2, "push", "main-head"),
    ];
    let events = poll(&mut state, runs.clone());
    assert_eq!(events.len(), 2);
    assert!(events
        .iter()
        .all(|event| event.kind() == Kind::WorkflowCompleted));
    assert_eq!(events[0].id, "o/r#-:workflow-completed:1:2");
    assert!(poll(&mut state, runs).is_empty());
}

#[test]
fn optional_activity_has_a_silent_baseline_and_source_errors_do_not_close_prs() {
    use stw::watch::cycle::{advance_seen, Seen};
    use stw::watch::event::{Activity, ActivityKind, Event};
    use stw::watch_reader::obs::{ActivityScope, PrObs, RepoObservation};

    let record = |kind, id: &str, version: &str| Activity {
        kind,
        id: id.into(),
        version: version.into(),
        number: 7,
        summary: String::new(),
        url: String::new(),
    };
    let poll = |state: &mut State, activity| {
        advance_seen(
            state,
            &[Seen {
                repo: "o/r".into(),
                result: Ok(RepoObservation {
                    prs: vec![PrObs {
                        number: 7,
                        head: "pr-head".into(),
                        ..PrObs::default()
                    }],
                    activity,
                    ..RepoObservation::default()
                }),
            }],
            1_700_000_000,
            10,
        )
    };

    let snapshot = |review, wiki, add_comment| {
        let mut reviews = vec![record(ActivityKind::Review, "review", review)];
        if add_comment {
            reviews.push(record(ActivityKind::ReviewComment, "comment", "now"));
        }
        vec![
            (ActivityScope::Reviews(7), Ok(reviews)),
            (
                ActivityScope::Wiki,
                Ok(vec![record(ActivityKind::Wiki, "HEAD", wiki)]),
            ),
        ]
    };
    let mut state = State::new();
    assert!(poll(&mut state, snapshot("APPROVED", "a", false)).is_empty());
    let mut replay = state.clone();
    let events = poll(
        &mut state,
        vec![(ActivityScope::Wiki, Err("wiki-forbidden".into()))],
    );
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind(), Kind::WatchError);
    assert!(state.repo["o/r"].prs.contains_key(&7));
    assert!(!state.health.contains_key("o/r") || !state.health["o/r"].error_open);

    let events = poll(&mut state, snapshot("DISMISSED", "b", true));
    assert_eq!(
        events.iter().map(Event::kind).collect::<Vec<_>>(),
        [
            Kind::ReviewStateChanged,
            Kind::ReviewCommentAdded,
            Kind::WikiChanged
        ]
    );
    for event in events {
        replay.apply(&Event::from_line(&event.to_line()).unwrap());
    }
    assert!(poll(&mut replay, snapshot("DISMISSED", "b", true)).is_empty());
}

#[test]
fn branch_events_replay_and_incomplete_reads_keep_the_previous_heads() {
    use stw::watch::cycle::{advance_seen, Seen};
    use stw::watch::event::Event;
    use stw::watch_reader::obs::RepoObservation;
    let poll = |state: &mut State, branches| {
        advance_seen(
            state,
            &[Seen {
                repo: "o/r".into(),
                result: Ok(RepoObservation {
                    branches: Some(branches),
                    skip_pr_events: true,
                    ..RepoObservation::default()
                }),
            }],
            1_700_000_000,
            10,
        )
    };
    let heads = |head: &str| Ok([("trunk".into(), head.into())].into());
    let mut state = State::new();
    assert!(poll(&mut state, heads("old")).is_empty());
    let mut replay = state.clone();
    let failure = poll(&mut state, Err("branches-malformed-response".into()));
    assert_eq!(failure[0].kind(), Kind::WatchError);
    let events = poll(&mut state, heads("new"));
    assert_eq!(events.len(), 1);
    let event = Event::from_line(&events[0].to_line()).unwrap();
    assert!(
        matches!(&event.details, Details::BranchHeadChanged(d) if d.branch == "trunk" && d.old == "old" && d.new == "new")
    );
    replay.apply(&event);
    assert!(poll(&mut replay, heads("new")).is_empty());
    let back = poll(&mut replay, heads("old"));
    assert_ne!(back[0].id, event.id);
}

#[test]
fn retargeting_without_a_push_emits_base_changed() {
    let mut state = State::new();
    let mut pull = pr(7, "same-head");
    let poll = |state: &mut State, pull| {
        cycle::advance(
            state,
            &[Poll {
                repo: "o/r".into(),
                result: Ok(vec![pull]),
            }],
            1_700_000_000,
        )
    };
    assert!(poll(&mut state, pull.clone()).is_empty());
    pull.base = "release".into();
    let events = poll(&mut state, pull.clone());
    assert_eq!(events.len(), 1);
    assert!(
        matches!(&events[0].details, Details::BaseChanged(d) if d.old == "main" && d.new == "release")
    );
    assert!(poll(&mut state, pull).is_empty());
}

#[test]
fn baseline_replaces_the_open_list_without_events() {
    let (_dir, path) = state_path();
    let repo = ["o/r".to_string()];
    let mut out = Vec::new();
    stw::watch::command::run_once(
        &path,
        &repo,
        false,
        1_700_000_000,
        10,
        &mut Listed::head(&"a".repeat(40)),
        &mut out,
    )
    .unwrap();
    assert!(out.is_empty(), "{}", String::from_utf8_lossy(&out));

    stw::watch::command::run_once(
        &path,
        &repo,
        false,
        1_700_000_060,
        10,
        &mut Listed::head(&"b".repeat(40)),
        &mut out,
    )
    .unwrap();
    let changed = String::from_utf8(out.clone()).unwrap();
    assert!(changed.contains("head-changed"), "{changed}");

    out.clear();
    stw::watch::command::run_once(
        &path,
        &repo,
        true,
        1_700_000_120,
        10,
        &mut Listed::head(&"c".repeat(40)),
        &mut out,
    )
    .unwrap();
    assert!(out.is_empty(), "{}", String::from_utf8_lossy(&out));

    stw::watch::command::run_once(
        &path,
        &repo,
        false,
        1_700_000_180,
        10,
        &mut Listed::head(&"d".repeat(40)),
        &mut out,
    )
    .unwrap();
    let next = String::from_utf8(out).unwrap();
    assert!(
        next.contains(&"c".repeat(40)) && next.contains("head-changed"),
        "{next}"
    );

    let mut status = Vec::new();
    stw::watch::command::run_status(&path, 1_700_000_180, &mut status).unwrap();
    let report: serde_json::Value = serde_json::from_slice(&status).unwrap();
    assert_eq!(report["schema_version"], 5);
    assert_eq!(report["command"], "watch status");
    jsonschema::validator_for(&stw_model::schema::watch_output("watch status", true))
        .unwrap()
        .validate(&report)
        .unwrap();
    assert_eq!(report["outcome"], "shown");
    let mut stored =
        serde_json::to_value(stw::watch::statedir::read_status(&path, 1_700_000_180).unwrap())
            .unwrap();
    assert_eq!(
        stored.as_object_mut().unwrap().remove("schema_version"),
        Some(1.into())
    );
    assert_eq!(report["data"], stored);
    assert!(report["data"]["repos"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["repo"] == "o/r"));
}

#[test]
fn a_stream_stops_on_interrupt_and_on_max_idle() {
    let repo = ["o/r".to_string()];
    let limits = |idle| stw::watch::command::StreamLimits {
        baseline: false,
        api_base: "https://api.github.com".into(),
        interval_secs: 60,
        max_idle_secs: idle,
        detail_every: 10,
        until: Vec::new(),
        timeout_secs: 0,
    };
    let (_dir, path) = state_path();
    let mut pace = Clock {
        now: 1_700_000_000,
        sleeps: Vec::new(),
        stop_at: Some(1),
    };
    let code = stw::watch::command::run_stream(
        &path,
        &repo,
        &mut Listed::head(&"a".repeat(40)),
        &mut Vec::new(),
        limits(0),
        &mut pace,
    )
    .unwrap();
    assert_eq!((code, pace.sleeps.as_slice()), (0, &[60][..]));

    let (_dir, path) = state_path();
    let mut pace = Clock {
        now: 1_700_000_000,
        sleeps: Vec::new(),
        stop_at: None,
    };
    let code = stw::watch::command::run_stream(
        &path,
        &repo,
        &mut Listed::head(&"a".repeat(40)),
        &mut Vec::new(),
        limits(150),
        &mut pace,
    )
    .unwrap();
    assert_eq!(code, 0);
    assert_eq!(pace.sleeps.iter().sum::<u64>(), 150);

    let (_dir, path) = state_path();
    let mut changed = Listed::head(&"a".repeat(40));
    changed.next_head = Some("b".repeat(40));
    let mut pace = Clock {
        now: 1_700_000_000,
        sleeps: Vec::new(),
        stop_at: None,
    };
    let mut out = Vec::new();
    stw::watch::command::run_stream(&path, &repo, &mut changed, &mut out, limits(100), &mut pace)
        .unwrap();
    let journal = std::fs::read_to_string(path.join("journal.jsonl")).unwrap();
    let replay: Vec<_> = journal
        .lines()
        .map(|line| {
            let mut stored: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(
                stored.as_object_mut().unwrap().remove("schema_version"),
                Some(1.into())
            );
            stored
        })
        .collect();
    let events: Vec<_> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(public_event)
        .collect();
    assert_eq!(
        events, replay,
        "stream output must carry every journal event in order"
    );
    let changes: Vec<_> = events
        .iter()
        .filter(|ev| ev["kind"] == "head-changed")
        .collect();
    assert_eq!(changes.len(), 1, "{events:?}");
    assert_eq!(changes[0]["details"]["old"], "a".repeat(40));
    assert_eq!(changes[0]["details"]["new"], "b".repeat(40));
    assert_eq!(pace.sleeps.iter().sum::<u64>(), 160);

    let (_dir, path) = state_path();
    let mut once = Listed::head(&"a".repeat(40));
    let mut pace = Clock {
        now: 1_700_000_000,
        sleeps: Vec::new(),
        stop_at: None,
    };
    stw::watch::command::run_stream(
        &path,
        &repo,
        &mut once,
        &mut Vec::new(),
        limits(10),
        &mut pace,
    )
    .unwrap();
    assert_eq!(once.hits.get(), 1);
    assert_eq!(pace.sleeps, vec![10]);
}

#[test]
fn human_stream_keeps_the_full_sha_in_the_json_journal() {
    use stw::watch::command::{run_stream_output, Lines, StreamLimits};
    let (_dir, path) = state_path();
    let mut source = Listed::head(&"a".repeat(40));
    source.next_head = Some("b".repeat(40));
    let mut stdout = Vec::new();
    let mut pace = Clock {
        now: 1_700_000_000,
        sleeps: Vec::new(),
        stop_at: None,
    };
    let code = run_stream_output(
        &path,
        &["o/r".into()],
        &mut source,
        &mut Lines::new(&mut stdout, true),
        StreamLimits {
            baseline: false,
            api_base: "https://api.github.com".into(),
            interval_secs: 60,
            max_idle_secs: 0,
            detail_every: 10,
            until: vec!["head-changed".into()],
            timeout_secs: 120,
        },
        &mut pace,
    )
    .unwrap();
    assert_eq!(code, 0);
    let text = String::from_utf8(stdout).unwrap();
    assert!(
        text.contains("o/r#7 head-changed aaaaaaa -> bbbbbbb\n"),
        "{text}"
    );
    let journal = std::fs::read_to_string(path.join("journal.jsonl")).unwrap();
    let change = journal
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .find(|event| event["kind"] == "head-changed")
        .unwrap();
    assert_eq!(change["schema_version"], 1);
    assert_eq!(change["details"]["new"], "b".repeat(40));
}

#[test]
fn verbose_stream_reports_polls_without_changing_event_output() {
    use stw::watch::command::{run_stream_output, Lines, StreamLimits};

    let mut expected = None;
    for level in 0..=2 {
        let (_dir, path) = state_path();
        let log = tempfile::NamedTempFile::new().unwrap();
        let mut src = Listed::head(&"a".repeat(40));
        src.next_head = Some("b".repeat(40));
        src.slow = true;
        let mut pace = Clock {
            now: 1_700_000_000,
            sleeps: Vec::new(),
            stop_at: Some(2),
        };
        let mut events = Vec::new();
        let mut output =
            Lines::new(&mut events, false).with_diagnostics(level, log.reopen().unwrap());
        run_stream_output(
            &path,
            &["o/r".into()],
            &mut src,
            &mut output,
            StreamLimits {
                baseline: false,
                api_base: String::new(),
                interval_secs: 10,
                max_idle_secs: 0,
                detail_every: 10,
                until: Vec::new(),
                timeout_secs: 0,
            },
            &mut pace,
        )
        .unwrap();
        drop(output);

        let diagnostics = std::fs::read_to_string(log.path()).unwrap();
        if level == 0 {
            assert!(diagnostics.is_empty());
            assert!(String::from_utf8_lossy(&events).contains("head-changed"));
            expected = Some(events);
        } else {
            assert_eq!(Some(&events), expected.as_ref());
            assert_eq!(diagnostics.matches("poll completed").count(), 2);
            assert!(diagnostics.contains("silent baseline"));
            assert!(diagnostics.contains("next poll in 20s (low rate limit)"));
            assert_eq!(diagnostics.contains("o/r#7 head changed"), level == 2);
        }
    }
}

#[test]
fn a_low_rate_limit_doubles_the_stream_interval() {
    let mut src = Listed::head(&"a".repeat(40));
    src.slow = true;
    let (_dir, path) = state_path();
    let mut pace = Clock {
        now: 1_700_000_000,
        sleeps: Vec::new(),
        stop_at: Some(1),
    };
    stw::watch::command::run_stream(
        &path,
        &["o/r".to_string()],
        &mut src,
        &mut Vec::new(),
        stw::watch::command::StreamLimits {
            baseline: false,
            api_base: String::new(),
            interval_secs: 60,
            max_idle_secs: 0,
            detail_every: 10,
            until: Vec::new(),
            timeout_secs: 0,
        },
        &mut pace,
    )
    .unwrap();
    assert_eq!(pace.sleeps, vec![120]);
}

#[test]
fn until_event_exits_when_the_kind_is_printed() {
    let mut src = Listed::head(&"a".repeat(40));
    src.next_head = Some("b".repeat(40));
    let (_dir, path) = state_path();
    let mut pace = Clock {
        now: 1_700_000_000,
        sleeps: Vec::new(),
        stop_at: None,
    };
    let code = stw::watch::command::run_stream(
        &path,
        &["o/r".to_string()],
        &mut src,
        &mut Vec::new(),
        stw::watch::command::StreamLimits {
            baseline: false,
            api_base: String::new(),
            interval_secs: 60,
            max_idle_secs: 0,
            detail_every: 10,
            until: vec!["head-changed".into()],
            timeout_secs: 590,
        },
        &mut pace,
    )
    .unwrap();
    assert_eq!(code, 0);
    assert_eq!(src.hits.get(), 2);
    assert_eq!(pace.sleeps, vec![60]);
}

#[test]
fn watch_toml_names_repos_interval_and_ignores() {
    let file = stw::watch::watch_toml::parse_watch_toml(
        r#"
schema_version = 1
repos = ["o/r", "o/s"]
interval = "90s"
max_open_prs = 50
detail_every = 4
[ignore]
authors = ["bot"]
labels = ["wip"]
"#,
    )
    .unwrap();
    assert_eq!(file.repos, vec!["o/r", "o/s"]);
    assert_eq!(file.interval_secs, Some(90));
    assert_eq!(file.max_open_prs, Some(50));
    assert_eq!(file.detail_every, Some(4));
    assert_eq!(file.ignore_authors, vec!["bot"]);
    assert_eq!(file.ignore_labels, vec!["wip"]);
    assert!(stw::watch::watch_toml::parse_watch_toml("repos = [\"o/r\"]").is_err());
}

#[test]
fn duration_flags_reject_a_missing_unit_and_a_short_interval() {
    assert_eq!(
        stw::watch::command::parse_duration_secs("1m30s").unwrap(),
        90
    );
    assert_eq!(stw::watch::command::parse_duration_secs("0").unwrap(), 0);
    assert!(stw::watch::command::parse_duration_secs("60").is_err());
    assert!(stw::watch::command::parse_duration_secs("1ms").is_err());
}

#[test]
fn a_rate_limited_read_holds_the_repository() {
    let mut http = Listed::head(&"a".repeat(40));
    http.error_first = Some(stw::watch_reader::obs::ObserveError {
        code: stw::watch_reader::http::Code::RateLimited,
        message: "rate limit reached".into(),
        run_wide: false,
        retry_in: 120,
    });
    let (_dir, path) = state_path();
    let mut pace = Clock {
        now: 1_700_000_000,
        sleeps: Vec::new(),
        stop_at: Some(13),
    };
    stw::watch::command::run_stream(
        &path,
        &["o/r".to_string()],
        &mut http,
        &mut Vec::new(),
        stw::watch::command::StreamLimits {
            baseline: false,
            api_base: "https://api.github.com".into(),
            interval_secs: 10,
            max_idle_secs: 0,
            detail_every: 10,
            until: Vec::new(),
            timeout_secs: 0,
        },
        &mut pace,
    )
    .unwrap();
    assert_eq!(http.hits.get(), 2, "{:?}", pace.sleeps);
}

#[test]
fn a_slow_429_holds_from_the_response_not_from_the_request_start() {
    let now = std::rc::Rc::new(std::cell::Cell::new(1_700_000_000));
    let mut http = Listed::head(&"a".repeat(40));
    http.clock = Some(std::rc::Rc::clone(&now));
    http.delay = 20;
    http.error_first = Some(stw::watch_reader::obs::ObserveError {
        code: stw::watch_reader::http::Code::RateLimited,
        message: "rate limit reached".into(),
        run_wide: false,
        retry_in: 30,
    });
    let (_dir, path) = state_path();
    let mut pace = Moving {
        now: std::rc::Rc::clone(&now),
        sleeps: Vec::new(),
        stop_at: Some(4),
    };
    let code = stw::watch::command::run_stream(
        &path,
        &["o/r".to_string()],
        &mut http,
        &mut Vec::new(),
        stw::watch::command::StreamLimits {
            baseline: false,
            api_base: "https://api.github.com".to_string(),
            interval_secs: 10,
            max_idle_secs: 0,
            detail_every: 10,
            until: Vec::new(),
            timeout_secs: 0,
        },
        &mut pace,
    )
    .unwrap();
    let starts = http.starts.borrow().clone();
    assert_eq!(code, 0);
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert!(
        starts[1] >= starts[0] + 50,
        "Retry-After starts when the 429 arrives: {starts:?}"
    );
}

#[test]
fn a_primary_limit_waits_until_the_reset_header() {
    let start = 1_700_000_000_i64;
    let reset = start + 300;
    let limited = reader::classify_status(403, None, true, Some(reset), b"{}");
    assert!(matches!(
        limited,
        ReadFailure::Transient { retry_until: Some(at), .. } if at == reset
    ));
    let mut http = Listed::head(&"a".repeat(40));
    http.error_first = Some(stw::watch_reader::obs::ObserveError {
        code: stw::watch_reader::http::Code::RateLimited,
        message: "rate limit reached".into(),
        run_wide: true,
        retry_in: 300,
    });
    let (_dir, path) = state_path();
    let mut pace = Clock {
        now: start,
        sleeps: Vec::new(),
        stop_at: Some(7),
    };
    stw::watch::command::run_stream(
        &path,
        &["o/r".to_string()],
        &mut http,
        &mut Vec::new(),
        stw::watch::command::StreamLimits {
            baseline: false,
            api_base: "https://api.github.com".to_string(),
            interval_secs: 10,
            max_idle_secs: 0,
            detail_every: 10,
            until: Vec::new(),
            timeout_secs: 0,
        },
        &mut pace,
    )
    .unwrap();
    assert_eq!(
        http.hits.get(),
        1,
        "a reset 300s out must outlast the 60s fallback"
    );
}

#[test]
fn observations_emit_checks_merge_and_restack_and_the_store_survives() {
    use stw::watch::cycle::{self, Seen};
    use stw::watch_reader::obs::{
        CheckRun, ChecksObs, DetailObs, GoneObs, MethodHint, PrObs, RepoObservation,
    };

    fn child_observation(mergeable: Option<bool>, merge_state: &str) -> RepoObservation {
        RepoObservation {
            prs: vec![PrObs {
                number: 8,
                title: "child".into(),
                author: "ada".into(),
                head_ref: "child".into(),
                head: "b".repeat(40),
                base: "topic".into(),
                checks: Some(ChecksObs {
                    runs: vec![CheckRun {
                        name: "ci".into(),
                        status: "completed".into(),
                        conclusion: "success".into(),
                        ..CheckRun::default()
                    }],
                    ..ChecksObs::default()
                }),
                detail: Some(DetailObs {
                    mergeable,
                    state: merge_state.into(),
                }),
                ..PrObs::default()
            }],
            cond: Some(stw::watch_reader::cond_store::CondStore::default()),
            ..RepoObservation::default()
        }
    }

    let head = "a".repeat(40);
    let mut state = State::new();
    let first = RepoObservation {
        prs: vec![PrObs {
            number: 7,
            title: "t".into(),
            author: "ada".into(),
            head_ref: "topic".into(),
            head: head.clone(),
            base: "main".into(),
            ..PrObs::default()
        }],
        cond: Some(stw::watch_reader::cond_store::CondStore::default()),
        ..RepoObservation::default()
    };
    let events = cycle::advance_seen(
        &mut state,
        &[Seen {
            repo: "o/r".into(),
            result: Ok(first),
        }],
        1_700_000_000,
        0,
    );
    assert!(
        events.is_empty(),
        "the first observation is a silent baseline"
    );
    assert!(state.repo["o/r"].conditional.is_some());

    let mut child = PrObs {
        number: 8,
        title: "child".into(),
        author: "ada".into(),
        head_ref: "child".into(),
        head: "b".repeat(40),
        base: "topic".into(),
        checks: Some(ChecksObs {
            runs: vec![CheckRun {
                name: "ci".into(),
                status: "completed".into(),
                conclusion: "success".into(),
                ..CheckRun::default()
            }],
            ..ChecksObs::default()
        }),
        detail: Some(DetailObs {
            mergeable: Some(false),
            state: "dirty".into(),
        }),
        ..PrObs::default()
    };
    let _ = &mut child;
    let second = RepoObservation {
        prs: vec![child],
        gone: [(
            7,
            GoneObs {
                merged: true,
                merge_commit: Some("c".repeat(40)),
                merged_at: "2026-11-25T00:00:00Z".into(),
                base: "main".into(),
                head: head.clone(),
                head_ref: "topic".into(),
                method_hint: MethodHint::Merge,
            },
        )]
        .into_iter()
        .collect(),
        cond: Some(stw::watch_reader::cond_store::CondStore::default()),
        ..RepoObservation::default()
    };
    let events = cycle::advance_seen(
        &mut state,
        &[Seen {
            repo: "o/r".into(),
            result: Ok(second),
        }],
        1_700_000_060,
        0,
    );
    let kinds: Vec<_> = events.iter().map(|e| e.kind()).collect();
    assert!(kinds.contains(&Kind::Merged), "{kinds:?}");
    assert!(kinds.contains(&Kind::RestackNeeded), "{kinds:?}");
    assert!(!kinds.contains(&Kind::ChecksGreen), "{kinds:?}");
    assert!(!kinds.contains(&Kind::MergeableChanged), "{kinds:?}");
    assert_eq!(
        state.repo["o/r"].prs[&8].class_candidate,
        Some(stw::watch::state::Class::Green)
    );
    assert_eq!(state.repo["o/r"].prs[&8].mergeable, Some(false));
    let restack = events
        .iter()
        .find(|e| e.kind() == Kind::RestackNeeded)
        .unwrap();
    match &restack.details {
        Details::RestackNeeded(r) => assert_eq!(
            r.argv,
            Some(vec![
                "git".into(),
                "-c".into(),
                "rebase.updateRefs=false".into(),
                "-c".into(),
                "rerere.enabled=false".into(),
                "rebase".into(),
                "--onto".into(),
                "c".repeat(40),
                head.clone(),
                "child".into(),
            ])
        ),
        other => panic!("{other:?}"),
    }

    let again = cycle::advance_seen(
        &mut state,
        &[Seen {
            repo: "o/r".into(),
            result: Ok(child_observation(Some(false), "dirty")),
        }],
        1_700_000_120,
        0,
    );
    let kinds: Vec<_> = again.iter().map(|e| e.kind()).collect();
    assert_eq!(kinds, vec![Kind::ChecksGreen]);
    assert!(state.repo["o/r"].prs[&8].class_candidate.is_none());

    let first_change = cycle::advance_seen(
        &mut state,
        &[Seen {
            repo: "o/r".into(),
            result: Ok(child_observation(Some(true), "clean")),
        }],
        1_700_000_180,
        0,
    );
    assert!(first_change.is_empty(), "{first_change:?}");
    assert!(state.repo["o/r"].prs[&8].detail_due);
    assert_eq!(state.repo["o/r"].prs[&8].mergeable, Some(false));

    let confirmed = cycle::advance_seen(
        &mut state,
        &[Seen {
            repo: "o/r".into(),
            result: Ok(child_observation(Some(true), "clean")),
        }],
        1_700_000_240,
        0,
    );
    assert_eq!(
        confirmed.iter().map(|e| e.kind()).collect::<Vec<_>>(),
        vec![Kind::MergeableChanged]
    );
    assert_eq!(state.repo["o/r"].prs[&8].mergeable, Some(true));

    let quiet = cycle::advance_seen(
        &mut state,
        &[Seen {
            repo: "o/r".into(),
            result: Ok(child_observation(None, "unknown")),
        }],
        1_700_000_300,
        0,
    );
    assert!(quiet.is_empty(), "{quiet:?}");
    assert_eq!(state.repo["o/r"].prs[&8].mergeable, Some(true));

    let (_dir, path) = state_path();
    let mut src = Listed::head(&head);
    src.cond = Some(stw::watch_reader::cond_store::CondStore::default());
    stw::watch::command::run_once(
        &path,
        &["o/r".to_string()],
        false,
        1_700_000_000,
        10,
        &mut src,
        &mut Vec::new(),
    )
    .unwrap();
    let mut again = Listed::head(&head);
    stw::watch::command::run_once(
        &path,
        &["o/r".to_string()],
        false,
        1_700_000_060,
        10,
        &mut again,
        &mut Vec::new(),
    )
    .unwrap();
    assert!(
        again.saw_cond.get(),
        "the validator store is handed back on the next start"
    );
}

#[test]
fn restack_argv_is_null_without_a_merge_commit_and_on_a_fork() {
    use stw::watch::cycle::{self, Seen};
    use stw::watch_reader::obs::{GoneObs, MethodHint, PrObs, RepoObservation};

    fn argv_of(fork: bool, merge: Option<&str>) -> Option<Vec<String>> {
        let head = "a".repeat(40);
        let mut state = State::new();
        cycle::advance_seen(
            &mut state,
            &[Seen {
                repo: "o/r".into(),
                result: Ok(RepoObservation {
                    prs: vec![PrObs {
                        number: 7,
                        head_ref: "topic".into(),
                        head: head.clone(),
                        base: "main".into(),
                        ..PrObs::default()
                    }],
                    ..RepoObservation::default()
                }),
            }],
            1_700_000_000,
            0,
        );
        let events = cycle::advance_seen(
            &mut state,
            &[Seen {
                repo: "o/r".into(),
                result: Ok(RepoObservation {
                    prs: vec![PrObs {
                        number: 8,
                        head_ref: "child".into(),
                        head: "b".repeat(40),
                        base: "topic".into(),
                        fork,
                        ..PrObs::default()
                    }],
                    gone: [(
                        7,
                        GoneObs {
                            merged: true,
                            merge_commit: merge.map(str::to_string),
                            merged_at: String::new(),
                            base: "main".into(),
                            head,
                            head_ref: "topic".into(),
                            method_hint: MethodHint::Merge,
                        },
                    )]
                    .into_iter()
                    .collect(),
                    ..RepoObservation::default()
                }),
            }],
            1_700_000_060,
            0,
        );
        events
            .into_iter()
            .find_map(|e| match e.details {
                Details::RestackNeeded(r) => Some(r.argv),
                _ => None,
            })
            .expect("a class-1 child")
    }

    assert_eq!(argv_of(false, None), None);
    assert_eq!(argv_of(true, Some(&"c".repeat(40))), None);
}

#[test]
fn a_red_class_is_announced_on_the_second_sighting_with_twenty_names() {
    use stw::watch::cycle::{self, Seen};
    use stw::watch_reader::obs::{CheckRun, ChecksObs, PrObs, RepoObservation};

    let mut runs = Vec::new();
    for n in 0..21 {
        runs.push(CheckRun {
            name: format!("job-{n:02}"),
            status: "completed".into(),
            conclusion: "failure".into(),
            ..CheckRun::default()
        });
    }
    runs.swap(0, 20);
    let obs = RepoObservation {
        prs: vec![PrObs {
            number: 1,
            head: "b".repeat(40),
            head_ref: "topic".into(),
            base: "main".into(),
            checks: Some(ChecksObs {
                runs,
                ..ChecksObs::default()
            }),
            ..PrObs::default()
        }],
        ..RepoObservation::default()
    };
    let mut state = State::new();
    let bare = RepoObservation {
        prs: vec![PrObs {
            number: 1,
            head: "b".repeat(40),
            head_ref: "topic".into(),
            base: "main".into(),
            ..PrObs::default()
        }],
        ..RepoObservation::default()
    };
    let first = cycle::advance_seen(
        &mut state,
        &[Seen {
            repo: "o/r".into(),
            result: Ok(bare),
        }],
        1_700_000_000,
        0,
    );
    assert!(first.is_empty(), "the baseline is silent: {first:?}");
    let second = cycle::advance_seen(
        &mut state,
        &[Seen {
            repo: "o/r".into(),
            result: Ok(obs.clone()),
        }],
        1_700_000_060,
        0,
    );
    assert!(
        second.is_empty(),
        "the first sighting is a candidate: {second:?}"
    );
    assert_eq!(
        state.repo["o/r"].prs[&1].class_candidate,
        Some(stw::watch::state::Class::Red)
    );
    let third = cycle::advance_seen(
        &mut state,
        &[Seen {
            repo: "o/r".into(),
            result: Ok(obs),
        }],
        1_700_000_120,
        0,
    );
    match &third[0].details {
        Details::ChecksRed(r) => {
            assert_eq!(r.failing_total, 21);
            assert_eq!(r.failing.len(), 20);
            assert_eq!(r.failing[0], "job-00");
            assert_eq!(r.failing[19], "job-19");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_pending_class_times_out_once_per_period() {
    use stw::watch::cycle::{self, Seen};
    use stw::watch_reader::obs::{CheckRun, ChecksObs, PrObs, RepoObservation};

    let obs = RepoObservation {
        prs: vec![PrObs {
            number: 1,
            head: "b".repeat(40),
            head_ref: "topic".into(),
            base: "main".into(),
            checks: Some(ChecksObs {
                runs: vec![CheckRun {
                    name: "ci".into(),
                    status: "in_progress".into(),
                    ..CheckRun::default()
                }],
                ..ChecksObs::default()
            }),
            ..PrObs::default()
        }],
        ..RepoObservation::default()
    };
    let start = 1_700_000_000;
    let mut state = State::new();
    let see = |state: &mut State, at: i64, limit: u64| {
        cycle::advance_seen(
            state,
            &[Seen {
                repo: "o/r".into(),
                result: Ok(obs.clone()),
            }],
            at,
            limit,
        )
    };
    assert!(see(&mut state, start, 600).is_empty());
    assert!(see(&mut state, start + 600, 600).is_empty());
    let fired = see(&mut state, start + 601, 600);
    match &fired[..] {
        [ev] => match &ev.details {
            Details::ChecksPendingTimeout(d) => {
                assert_eq!(d.pending, vec!["ci".to_string()]);
                assert_eq!(d.head, "b".repeat(40));
                assert_eq!(d.since, stw::watch::event::format_utc(start));
            }
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
    assert!(see(&mut state, start + 900, 600).is_empty());

    let mut quiet = State::new();
    assert!(see(&mut quiet, start, 0).is_empty());
    assert!(see(&mut quiet, start + 10_000, 0).is_empty());
}

fn refusal(out: &std::process::Output, command: &str) -> String {
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["schema_version"], 5);
    assert_eq!(report["command"], command);
    assert_eq!(report["outcome"], "refused");
    assert_eq!(report["writes"], serde_json::json!([]));
    assert!(report["data"].is_null());
    assert_eq!(report["error"]["code"], "usage");
    report["error"]["message"].as_str().unwrap().to_string()
}

#[test]
fn github_repo_url_and_slug_select_the_same_watch_state() {
    let dir = crate::common::tempdir();
    let status = |repo: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .env("XDG_STATE_HOME", dir.path())
            .args(["watch", "--status", "--repo", repo])
            .output()
            .unwrap()
    };
    let slug = status("wstein/sourcesteward");
    assert_eq!(slug.status.code(), Some(5));
    for url in [
        "https://github.com/wstein/sourcesteward",
        "https://github.com/wstein/sourcesteward.git/",
    ] {
        let output = status(url);
        assert_eq!(output.status.code(), slug.status.code());
        assert_eq!(output.stdout, slug.stdout);
    }
    for invalid in [
        "https://github.com.example/wstein/sourcesteward",
        "https://github.com/wstein/sourcesteward/pulls",
        "https://github.com/wstein/sourcesteward?tab=readme",
        "wstein",
    ] {
        let output = status(invalid);
        assert_eq!(output.status.code(), Some(2), "{invalid}");
        assert!(refusal(&output, "watch status").contains("watch --repo must be"));
    }
}

#[test]
fn watch_selects_the_origin_of_a_standalone_checkout() {
    let fixture = crate::common::Fx::new();
    let subdir = fixture.path.join("nested");
    std::fs::create_dir(&subdir).unwrap();
    let dir = crate::common::tempdir();
    let status = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&subdir)
            .env("XDG_STATE_HOME", dir.path())
            .env_remove("STW_ROOT")
            .args(["watch", "--status"])
            .args(args)
            .output()
            .unwrap()
    };
    let explicit = status(&["--repo", "test/fixture"]);
    assert_eq!(explicit.status.code(), Some(5));
    for args in [&[][..], &["--workspace"][..]] {
        let selected = status(args);
        assert_eq!(
            selected.status.code(),
            explicit.status.code(),
            "{args:?}: {}",
            String::from_utf8_lossy(&selected.stderr)
        );
        assert_eq!(selected.stdout, explicit.stdout);
    }
}

#[test]
fn polling_requires_an_explicit_source_selection_before_github_access() {
    let dir = crate::common::tempdir();
    let state = dir.path().join("state");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .args(["watch", "--stream", "--repo", "o/r", "--state-dir"])
        .arg(&state)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stderr.is_empty());
    let error = refusal(&output, "watch");
    assert!(
        error.contains("select --all or at least one category"),
        "{error}"
    );
    for flag in [
        "--prs",
        "--workflows",
        "--issues",
        "--reviews",
        "--discussions",
        "--wiki",
    ] {
        assert!(error.contains(flag), "{error}");
    }
    assert!(!state.exists());
}

#[test]
fn status_with_an_absolute_state_dir_does_not_need_a_repository() {
    let dir = crate::common::tempdir();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .args([
            "watch",
            "--status",
            "--state-dir",
            dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !err.contains("name a repository"),
        "status on an explicit directory asked for a repository: {err}"
    );
    assert_ne!(out.status.code(), Some(2), "{err}");
}

#[test]
fn a_run_wide_failure_on_the_first_repository_is_not_success() {
    use stw::watch_reader::http::Code;
    use stw::watch_reader::obs::ObserveError;

    let mut src = Listed::head(&"a".repeat(40));
    src.error_first = Some(ObserveError {
        code: Code::RateLimited,
        message: "rate limit reached".into(),
        run_wide: true,
        retry_in: 30,
    });
    let (_dir, path) = state_path();
    let code = stw::watch::command::run_once(
        &path,
        &["o/r".to_string(), "o/s".to_string()],
        false,
        1_700_000_000,
        10,
        &mut src,
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(code, stw::watch::command::EXIT_FAILED);
    assert_eq!(src.hits.get(), 1, "the second repository is not polled");
}

#[test]
fn until_event_sleeps_only_until_the_timeout() {
    let mut src = Listed::head(&"a".repeat(40));
    let (_dir, path) = state_path();
    let mut pace = Clock {
        now: 1_700_000_000,
        sleeps: Vec::new(),
        stop_at: None,
    };
    let code = stw::watch::command::run_stream(
        &path,
        &["o/r".to_string()],
        &mut src,
        &mut Vec::new(),
        stw::watch::command::StreamLimits {
            baseline: false,
            api_base: String::new(),
            interval_secs: 60,
            max_idle_secs: 0,
            detail_every: 10,
            until: vec!["head-changed".into()],
            timeout_secs: 5,
        },
        &mut pace,
    )
    .unwrap();
    assert_eq!(code, stw::watch::command::EXIT_TIMEOUT);
    assert_eq!(pace.sleeps, vec![5]);
}

#[test]
fn template_stream_renders_only_configured_events_and_keeps_full_json_journal() {
    use stw::watch::command::{run_stream_output, Lines, StreamLimits};
    use stw::watch::templates::Templates;
    let (_dir, path) = state_path();
    let mut source = Listed::head(&"a".repeat(40));
    source.next_head = Some("b".repeat(40));
    source.add_pr_after_baseline = true;
    let mut stdout = Vec::new();
    let mut pace = Clock {
        now: 1_700_000_000,
        sleeps: Vec::new(),
        stop_at: None,
    };
    let sources = [("head-changed".into(), "Review {repo}#{pr} at {head}".into())].into();
    let templates = Templates::compile(&sources).unwrap();
    let code = run_stream_output(
        &path,
        &["o/r".into()],
        &mut source,
        &mut Lines::new(&mut stdout, false).with_templates(templates),
        StreamLimits {
            baseline: false,
            api_base: "https://api.github.com".into(),
            interval_secs: 60,
            max_idle_secs: 0,
            detail_every: 10,
            until: vec!["head-changed".into()],
            timeout_secs: 120,
        },
        &mut pace,
    )
    .unwrap();
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8(stdout).unwrap(),
        format!("Review o/r#7 at {}\n", "b".repeat(40))
    );
    let journal = std::fs::read_to_string(path.join("journal.jsonl")).unwrap();
    assert!(journal.lines().any(|line| {
        serde_json::from_str::<serde_json::Value>(line).unwrap()["kind"] == "new-pr"
    }));
    let change = journal
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .find(|event| event["kind"] == "head-changed")
        .unwrap();
    assert_eq!(change["schema_version"], 1);
    assert_eq!(change["details"]["old"], "a".repeat(40));
    assert_eq!(change["details"]["new"], "b".repeat(40));
}

#[test]
fn invalid_template_flags_fail_before_polling_or_opening_state() {
    let (_dir, path) = state_path();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .args(["watch", "--repo", "o/r", "--prs", "--once", "--state-dir"])
        .arg(&path)
        .args(["--template-string", "head-changed={details.missing}"])
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("missing"));
    assert!(!path.exists());
}

#[test]
fn a_stream_of_github_tells_its_output_why_it_ended() {
    use stw::watch::command::{run_stream_output, Lines, StreamLimits};
    use stw::watch::stop::Stop;

    let cases: [(Option<usize>, u64, &[&str], u64, Stop); 4] = [
        (Some(1), 0, &[], 0, Stop::Signal),
        (None, 150, &[], 0, Stop::MaxIdle),
        (None, 0, &["head-changed"], 0, Stop::Until),
        (None, 0, &[], 120, Stop::Timeout),
    ];
    for (stop_at, max_idle_secs, until, timeout_secs, why) in cases {
        let (_dir, path) = state_path();
        let mut source = Listed::head(&"a".repeat(40));
        if why == Stop::Until {
            source.next_head = Some("b".repeat(40));
        }
        let mut pace = Clock {
            now: 1_700_000_000,
            sleeps: Vec::new(),
            stop_at,
        };
        let mut stdout = Vec::new();
        let mut output = Lines::new(&mut stdout, false);
        run_stream_output(
            &path,
            &["o/r".into()],
            &mut source,
            &mut output,
            StreamLimits {
                baseline: false,
                api_base: String::new(),
                interval_secs: 60,
                max_idle_secs,
                detail_every: 10,
                until: until.iter().map(|kind| kind.to_string()).collect(),
                timeout_secs,
            },
            &mut pace,
        )
        .unwrap();
        let (printed, stopped) = output.end();
        assert_eq!(stopped, Some(why));
        assert_eq!(
            printed,
            String::from_utf8(stdout).unwrap().lines().count() as u64
        );
    }
}

#[test]
fn corrupt_status_reports_the_same_command_for_selected_and_explicit_state() {
    let home = crate::common::tempdir();
    let status = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .env_clear()
            .env("HOME", home.path())
            .env("XDG_STATE_HOME", home.path())
            .env("PATH", "/usr/bin:/bin")
            .args(["watch", "--status"])
            .args(args)
            .output()
            .unwrap()
    };
    let first = status(&["--repo", "o/n"]);
    let report: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    let dir = std::path::PathBuf::from(report["data"]["state_dir"].as_str().unwrap());
    assert!(dir.starts_with(home.path()), "{dir:?}");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("state.json"), b"{").unwrap();
    let dir = dir.to_str().unwrap();
    for args in [&["--repo", "o/n"][..], &["--state-dir", dir][..]] {
        let output = status(args);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let doc: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(doc["command"], "watch status", "{doc}");
        assert_eq!(doc["error"]["code"], "corrupt-state", "{doc}");
        jsonschema::validator_for(&stw_model::schema::watch_output("watch status", true))
            .unwrap()
            .validate(&doc)
            .unwrap();
    }
}
#[test]
fn github_watch_reports_failed_after_replay_has_started() {
    use std::io::Read;
    use std::process::Stdio;
    let (_temp, path) = state_path();
    let repos = ["o/r".to_string()];
    let mut out = Vec::new();
    for (time, head) in [(1_700_000_000, 'a'), (1_700_000_060, 'b')] {
        stw::watch::command::run_once(
            &path,
            &repos,
            false,
            time,
            10,
            &mut Listed::head(&head.to_string().repeat(40)),
            &mut out,
        )
        .unwrap();
    }
    let journal = path.join("journal.jsonl");
    let data = std::fs::read_to_string(&journal).unwrap();
    let mut event: serde_json::Value = serde_json::from_str(data.lines().next().unwrap()).unwrap();
    event["details"]["new"] = "x".repeat(2_000_000).into();
    std::fs::write(&journal, format!("{}\n", event)).unwrap();
    let state_path = path.join("state.json");
    let mut state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
    state["printed_seq"] = 0.into();
    std::fs::write(&state_path, serde_json::to_vec(&state).unwrap()).unwrap();
    let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    proxy.set_nonblocking(true).unwrap();
    let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .env_clear()
        .env("HOME", _temp.path())
        .env("PATH", "/usr/bin:/bin")
        .env("GH_TOKEN", "fixture")
        .env("HTTPS_PROXY", &proxy_url)
        .env("HTTP_PROXY", &proxy_url)
        .env("ALL_PROXY", &proxy_url)
        .env("STW_GITHUB_API_URL", &proxy_url)
        .args(["watch", "--repo", "o/r", "--prs", "--once", "--state-dir"])
        .arg(&path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut first = [0; 1];
    child
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut first)
        .unwrap();
    std::fs::remove_file(&state_path).unwrap();
    std::fs::create_dir(&state_path).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        matches!(proxy.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "watch attempted a network request"
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    let last: serde_json::Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(last["outcome"], "failed", "{last}");
    assert_eq!(last["error"]["code"], "io", "{last}");
}
