//! Machine-readable reports for watch. The on-disk stream has its own version.
use super::*;

record!(Event {
    seq: u64,
    id: String,
    time: String,
    repo: Option<Repo>,
    pr: Option<u64>,
    kind: String,
    details: std::collections::BTreeMap<String,serde_json::Value>
});

record!(Heartbeat {
    time: String,
    age_seconds: u64,
    pid: u32
});
record!(StatusRepo {
    repo: Repo,
    last_ok: Option<String>,
    age_seconds: Option<u64>,
    failures: u64,
    open_error: Option<String>
});
record!(Status {
    state_dir: String,
    heartbeat: Option<Heartbeat>,
    fresh: bool,
    interval_seconds: u64,
    seq: u64,
    lock_held: bool,
    repos: Vec<StatusRepo>
});
