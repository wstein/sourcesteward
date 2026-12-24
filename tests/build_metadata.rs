#[allow(dead_code)]
#[path = "../build.rs"]
mod build_script;
#[path = "common/mod.rs"]
mod common;

use common::FixtureCommand as _;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
};

fn isolated_self(test: &str, root: &Path) -> Command {
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let config = home.join("empty.config");
    std::fs::write(&config, "").unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap());
    child.fixture_env_clear();
    child
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("GIT_CONFIG_GLOBAL", &config)
        .env("GIT_CONFIG_SYSTEM", &config)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CEILING_DIRECTORIES", root)
        .env("TMPDIR", root)
        .env("LC_ALL", "C")
        .args(["--exact", test, "--nocapture", "--test-threads=1"]);
    child
}

fn isolated_metadata_case(test: &str, check: impl FnOnce(&Path)) {
    if let Some(path) = std::env::var_os("STW_METADATA_CASE") {
        let dir = PathBuf::from(path);
        let root = dir.parent().expect("fixture parent");
        assert!(dir.is_absolute() && dir.file_name().unwrap() == "repo");
        assert!(root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("stw-build-metadata-"));
        assert_eq!(std::fs::read_to_string(root.join("owner")).unwrap(), test);
        assert!(!dir.join(".git").exists(), "fixture is fresh");
        check(&dir);
        return;
    }
    let root = tempfile::Builder::new()
        .prefix("stw-build-metadata-")
        // inside the isolated HOME: the child keeps the config this test gives it
        .tempdir_in(common::isolate::own_home().expect("an isolated HOME"))
        .unwrap();
    let dir = root.path().join("repo");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(root.path().join("owner"), test).unwrap();
    let out = isolated_self(test, root.path())
        .env("STW_METADATA_CASE", &dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "isolated metadata child failed: {out:?}"
    );
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn visit(root: &Path, dir: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                visit(root, &entry.path(), files);
            } else {
                files.insert(
                    entry.path().strip_prefix(root).unwrap().to_owned(),
                    std::fs::read(entry.path()).unwrap(),
                );
            }
        }
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files);
    files
}

#[test]
fn build_metadata_fixture_confines_ambient_repository_and_configuration() {
    let root = common::tempdir();
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let decoy = root.path().join("decoy");
    let out = Command::new("git")
        .fixture_env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["init", "--quiet"])
        .arg(&decoy)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let template = root.path().join("template");
    std::fs::create_dir(&template).unwrap();
    std::fs::write(template.join("leaked-template"), "not inherited").unwrap();
    let poison = root.path().join("ambient.config");
    std::fs::write(
        &poison,
        format!("[init]\n templateDir = {}\n", template.display()),
    )
    .unwrap();
    let before = snapshot(&decoy);
    let out = isolated_self(
        "build_script::tests::build_metadata_status_preserves_the_index_bytes",
        root.path(),
    )
    .env("GIT_DIR", decoy.join(".git"))
    .env("GIT_WORK_TREE", &decoy)
    .env("GIT_COMMON_DIR", decoy.join(".git"))
    .env("GIT_INDEX_FILE", decoy.join(".git/index"))
    .env("GIT_CONFIG_GLOBAL", &poison)
    .env("GIT_CONFIG_SYSTEM", &poison)
    .output()
    .unwrap();
    assert!(
        out.status.success(),
        "ambient selection reached metadata fixture: {out:?}"
    );
    assert_eq!(
        snapshot(&decoy),
        before,
        "disposable decoy repository changed"
    );
}
