//! The domain core of records stands on its own: it compiles here without the crate around it.
#![allow(dead_code)]
#[path = "../src/record/domain.rs"]
mod domain;

use domain::{Action, Disk, File, FileStore, Step, Tracked};

/// A store that is no Git repository.
struct Listed {
    files: Vec<File>,
    applied: Vec<(Step, Vec<String>)>,
}

impl FileStore for Listed {
    type Error = ();
    fn changes(&mut self, _: &[String]) -> Result<Vec<File>, ()> {
        Ok(self.files.clone())
    }
    fn inspect(&mut self, _: &[String]) -> Result<Vec<File>, ()> {
        Ok(self.files.clone())
    }
    fn apply(&mut self, step: Step, paths: &[String]) -> Result<(), ()> {
        self.applied.push((step, paths.to_vec()));
        Ok(())
    }
}

fn file(path: &str, tracked: Tracked, disk: Disk) -> File {
    File {
        path: path.into(),
        recorded: tracked == Tracked::Clean,
        tracked,
        disk,
        ignored: false,
        edited: false,
    }
}

#[test]
fn one_blocked_path_stops_every_write() {
    let mut store = Listed {
        files: vec![
            file("a", Tracked::Clean, Disk::File),
            file("b", Tracked::Intent, Disk::File),
        ],
        applied: vec![],
    };
    let paths = ["a".to_string(), "b".to_string()];
    let action = Action::Remove { after: false };
    assert!(domain::run(&mut store, action, &paths, false).is_err());
    assert!(store.applied.is_empty());
}

#[test]
fn the_core_names_no_outer_layer() {
    let core = include_str!("../src/record/domain.rs");
    for outer in [
        "crate::",
        "super::",
        "std::",
        "clap",
        "gix",
        "serde",
        "stw_model",
        "print!",
        "println!",
        "refs/",
        "git_runner",
    ] {
        assert!(!core.contains(outer), "{outer}");
    }
}
