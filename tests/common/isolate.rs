//! Runs before `main` of every test binary: the Git config, the keys and the agents of whoever runs the tests are out
//! of reach of every `stw` and `git` a test starts (and of the config `stw`'s own code reads in a unit test).
//! `HOME` is an empty directory of this run; a test that needs a config writes its own.
use std::ffi::OsString;
use std::path::PathBuf;

/// Names the marker file in the `HOME` of an isolated test process. The variable alone proves nothing: a process
/// counts as isolated only while everything in `OWN` lies in that directory.
pub const MARK: &str = "STW_TEST_ISOLATED";
const MARK_FILE: &str = ".stw-test-isolated";

/// Where a config, a key or an agent is looked up.
const OWN: [&str; 5] = [
    "HOME",
    "XDG_CONFIG_HOME",
    "GIT_CONFIG_GLOBAL",
    "GNUPGHOME",
    "SSH_AUTH_SOCK",
];

/// What a command with a cleared environment gets back.
#[allow(dead_code)] // only a test that clears the environment of a command needs it
pub const VARS: [&str; 8] = [
    "HOME",
    "XDG_CONFIG_HOME",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_NOSYSTEM",
    "GNUPGHOME",
    "SSH_AUTH_SOCK",
    "RUSTUP_HOME",
    MARK,
];

/// Variables that name a config, a key, an agent or a prompt of the caller.
const DROPPED: [&str; 13] = [
    "GIT_CONFIG",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "SSH_AGENT_PID",
    "SSH_ASKPASS",
    "SSH_ASKPASS_REQUIRE",
    "GIT_ASKPASS",
    "GPG_TTY",
    "GPG_AGENT_INFO",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
];

static HOME: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

extern "C" fn remove_home() {
    if let Some(home) = HOME.get() {
        let _ = std::fs::remove_dir_all(home);
    }
}

/// The `HOME` of the isolated run this process belongs to, if it belongs to one: a child test keeps what its parent
/// test chose inside it.
pub fn own_home() -> Option<PathBuf> {
    let mark = PathBuf::from(std::env::var_os(MARK)?);
    if !mark.is_absolute() || mark.file_name()? != MARK_FILE || !mark.is_file() {
        return None;
    }
    let home = mark.parent()?.to_path_buf();
    let inside = |name: &str| {
        std::env::var_os(name).is_some_and(|value| PathBuf::from(value).starts_with(&home))
    };
    let system_off = std::env::var_os("GIT_CONFIG_NOSYSTEM").is_some_and(|value| value == "1");
    (system_off && OWN.into_iter().all(inside)).then_some(home)
}

fn isolate() {
    if own_home().is_some() {
        return;
    }
    // the toolchain of a test that compiles lies below the caller's HOME
    let caller = std::env::var_os("HOME").map(PathBuf::from);
    for (name, below) in [("RUSTUP_HOME", ".rustup"), ("CARGO_HOME", ".cargo")] {
        if let (None, Some(caller)) = (std::env::var_os(name), &caller) {
            std::env::set_var(name, caller.join(below));
        }
    }
    // a new directory that only this user reads: nobody can plant a config in it
    let base = std::env::temp_dir();
    let home = (0..)
        .map(|n| base.join(format!("stw-test-home-{}-{n}", std::process::id())))
        .find(|dir| {
            use std::os::unix::fs::DirBuilderExt;
            match std::fs::DirBuilder::new().mode(0o700).create(dir) {
                Ok(()) => true,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
                Err(e) => panic!("no HOME for the tests in {}: {e}", base.display()),
            }
        })
        .expect("a free name");
    std::fs::write(home.join(".gitconfig"), "").expect("an empty config");
    std::fs::write(home.join(MARK_FILE), "").expect("the marker");
    for name in DROPPED {
        std::env::remove_var(name);
    }
    let set: [(&str, OsString); 7] = [
        ("HOME", home.clone().into()),
        ("XDG_CONFIG_HOME", home.join(".config").into()),
        ("GIT_CONFIG_GLOBAL", home.join(".gitconfig").into()),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GNUPGHOME", home.join("gnupg").into()),
        ("SSH_AUTH_SOCK", home.join("no-agent").into()),
        (MARK, home.join(MARK_FILE).into()),
    ];
    for (name, value) in set {
        std::env::set_var(name, value);
    }
    let _ = HOME.set(home);
    // SAFETY: registers a plain function that takes nothing; it runs when the process ends.
    unsafe {
        libc::atexit(remove_home);
    }
}

extern "C" fn before_main() {
    isolate();
}

#[used]
#[cfg_attr(target_os = "macos", link_section = "__DATA,__mod_init_func")]
#[cfg_attr(not(target_os = "macos"), link_section = ".init_array")]
static BEFORE_MAIN: extern "C" fn() = before_main;
