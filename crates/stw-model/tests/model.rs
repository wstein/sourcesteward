use serde_json::{json, to_value};
use stw_model::*;

#[test]
fn wire_contract() {
    let absent: Option<Known<u32>> = None;
    assert_eq!(to_value(absent).unwrap(), json!(null));
    assert_eq!(
        to_value(Known::<u32>::Unknown {
            reason: Reason::NotRead
        })
        .unwrap(),
        json!({"state":"unknown","reason":"not-read"})
    );
    assert_eq!(
        to_value(Time::from_seconds(1).unwrap()).unwrap(),
        "1970-01-01T00:00:01Z"
    );
    let actor: Actor =
        serde_json::from_value(json!({"actor":"abc","model":"m","future":1})).unwrap();
    assert_eq!(actor.actor, "abc");
}

#[cfg(unix)]
#[test]
fn paths() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, path::Path};
    let root = Path::new("/repo");
    let file = FilePath::new(root, Path::new(OsStr::from_bytes(b"/repo/x\xff")));
    assert_eq!(file.path_bytes.as_deref(), Some("eP8="));
    assert_eq!(FilePath::new(root, Path::new("/repo/a")).path, "a");
    assert_eq!(FilePath::new(root, Path::new("/outside")).path, "/outside");
}

#[test]
fn writes_name_the_affected_resources() {
    let report: Envelope<Ci> = serde_json::from_value(json!({
        "schema_version":5, "command":"ci", "outcome":"listed", "data":null,
        "writes":["local-ref","file"], "operation":null, "next":[], "notices":[], "error":null
    }))
    .unwrap();
    let names: &[String] = &report.writes;
    assert_eq!(names, ["local-ref", "file"]);
}

#[test]
fn hook_write_keeps_the_status_fields_on_the_item() {
    use stw_model::hooks::{HookWrite, HooksData};

    let status = json!({
        "repo": ".", "hooks_path": {"value": "hooks", "origin": "local"},
        "hooks_dir": "hooks", "hooks_dir_is_symlink": false,
        "hooks": [{"name": "post-rewrite", "file": "hooks/post-rewrite", "header": "stw",
                   "state": "missing", "executable": null, "action": "install"}],
        "worktrees": 2, "submodules": [{"name": "lib", "hooks": ["post-rewrite"]}],
        "logs": [{"file": "refs.log", "bytes": 7}], "executed": false,
        "refused": null, "result": "not executed: --yes is missing", "notes": ["preview"]
    });
    let mut expected = status.clone();
    expected["dry_run"] = json!(true);
    expected["changes"] = json!([]);
    let data: HooksData = serde_json::from_value(status).unwrap();
    let item = HookWrite::from_data(data, true);
    let encoded = serde_json::to_string(&item).unwrap();
    assert!(
        encoded.starts_with("{\"dry_run\":true,\"changes\":[],\"repo\":"),
        "{encoded}"
    );
    assert_eq!(to_value(item).unwrap(), expected);
    let read: HookWrite = serde_json::from_value(expected).unwrap();
    assert_eq!(read.repo.0, ".");
    assert_eq!(read.hooks[0].name, "post-rewrite");
}
