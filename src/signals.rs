//! SIGINT and SIGTERM for `stw watch` (D-20261119-04). This file may name libc for signals.
//! It does not start a process. The process scan allows libc here and nowhere else except
//! `git_runner.rs`. It also raises the limit of open files, the one other call of the system that needs libc.
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

/// SIGKILL to this very process (the tests of an interrupted `stw undo`, see `journal::kill_point`).
pub fn kill_self() {
    // SAFETY: kill(2) on this process
    unsafe {
        libc::kill(libc::getpid(), libc::SIGKILL);
    }
}

/// Raise the soft limit of open files to `wanted`, as far as the hard limit allows: a run over many records holds
/// one lock file for each, and the soft limit is 256 on macOS. Best effort: a lock that still cannot be opened
/// refuses the run before it writes.
pub fn room_for_open_files(wanted: u32) {
    // SAFETY: getrlimit fills the struct that it is given, setrlimit only reads it
    unsafe {
        let mut limit: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) != 0 {
            return;
        }
        let wanted = libc::rlim_t::from(wanted).min(limit.rlim_max);
        if limit.rlim_cur < wanted {
            limit.rlim_cur = wanted;
            libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
        }
    }
}

static WATCH_STOP: AtomicBool = AtomicBool::new(false);
static WATCH_SIGNAL: AtomicI32 = AtomicI32::new(0);

extern "C" fn handle_watch_stop(signal: libc::c_int) {
    WATCH_SIGNAL.store(signal, Ordering::Relaxed);
    WATCH_STOP.store(true, Ordering::Relaxed);
}

/// Arms SIGINT and SIGTERM so `watch_stopped` becomes true, and clears a stop left by an earlier stream.
pub fn arm_watch_stop() -> Result<(), String> {
    arm(libc::SA_RESTART)
}

/// As `arm_watch_stop`, and a second Ctrl-C ends the process at once: for a stream, which a slow read or a full pipe
/// must not keep alive against its user.
pub fn arm_watch_stop_once() -> Result<(), String> {
    arm(libc::SA_RESTART | libc::SA_RESETHAND)
}

/// `interrupt_flags` are those of SIGINT.
fn arm(interrupt_flags: libc::c_int) -> Result<(), String> {
    WATCH_STOP.store(false, Ordering::SeqCst);
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handle_watch_stop as *const () as libc::sighandler_t;
        if libc::sigemptyset(&mut action.sa_mask) != 0 {
            return Err("cannot clear the signal mask".to_string());
        }
        for (sig, flags) in [
            (libc::SIGINT, interrupt_flags),
            (libc::SIGTERM, libc::SA_RESTART),
        ] {
            action.sa_flags = flags;
            if libc::sigaction(sig, &action, std::ptr::null_mut()) != 0 {
                return Err("cannot install the stop handler".to_string());
            }
        }
    }
    Ok(())
}

pub fn watch_stopped() -> bool {
    WATCH_STOP.load(Ordering::Relaxed)
}

/// The signal that set the stop, as a user names it.
pub fn watch_signal_name() -> &'static str {
    if WATCH_SIGNAL.load(Ordering::Relaxed) == libc::SIGTERM {
        "SIGTERM"
    } else {
        "Ctrl-C"
    }
}

/// The same stop flag for a command that must finish or roll back a step (`stw change`): after this,
/// SIGINT and SIGTERM do not end the process, `stopped` says that one arrived.
pub fn arm_stop() -> Result<(), String> {
    arm_watch_stop()
}

pub fn stopped() -> bool {
    watch_stopped()
}

/// SIGINT, SIGTERM and SIGHUP (terminal closed, ssh lost) ignored until dropped, for a step that must not stop half way. A child started meanwhile (git)
/// ignores them too.
pub struct Held([libc::sighandler_t; 3]);

const HELD: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

pub fn hold() -> Held {
    // SAFETY: signal(2) with SIG_IGN installs no code
    Held(HELD.map(|sig| unsafe { libc::signal(sig, libc::SIG_IGN) }))
}

impl Drop for Held {
    fn drop(&mut self) {
        for (sig, before) in HELD.into_iter().zip(self.0) {
            // SAFETY: puts back what `signal` returned
            unsafe {
                libc::signal(sig, before);
            }
        }
    }
}

/// SIGHUP, SIGINT and SIGTERM to this very process (the tests of `hold`, see `journal::kill_point`).
pub fn interrupt_self() {
    for sig in HELD {
        // SAFETY: kill(2) on this process
        unsafe {
            libc::kill(libc::getpid(), sig);
        }
    }
}

static CAUGHT: AtomicI32 = AtomicI32::new(0);

extern "C" fn handle_catch(signal: libc::c_int) {
    CAUGHT.store(signal, Ordering::SeqCst);
}

/// SIGHUP, SIGINT and SIGTERM noted instead of ending the process until dropped, for a step that has to be taken back
/// when one arrives. An ignored signal stays ignored. A child started meanwhile (git) has the default disposition.
pub struct Catch([libc::sighandler_t; 3]);

pub fn catch() -> Catch {
    CAUGHT.store(0, Ordering::SeqCst);
    let note = handle_catch as *const () as libc::sighandler_t;
    Catch(HELD.map(|sig| {
        // SAFETY: the handler only stores an atomic
        let before = unsafe { libc::signal(sig, note) };
        if before == libc::SIG_IGN {
            // SAFETY: puts back what `signal` returned
            unsafe { libc::signal(sig, before) };
        }
        before
    }))
}

impl Catch {
    /// The signal that arrived, if one did.
    pub fn arrived(&self) -> Option<i32> {
        Some(CAUGHT.load(Ordering::SeqCst)).filter(|sig| *sig != 0)
    }
}

impl Drop for Catch {
    fn drop(&mut self) {
        for (sig, before) in HELD.into_iter().zip(self.0) {
            // SAFETY: puts back what `signal` returned
            unsafe {
                libc::signal(sig, before);
            }
        }
    }
}

/// End this process by `signal`, as it would have ended without `catch`.
pub fn end_by(signal: i32) {
    // SAFETY: signal(2) with SIG_DFL and kill(2) on this process
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::kill(libc::getpid(), signal);
    }
}
