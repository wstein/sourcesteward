//! The `--body-file` of `stw review post`: open and read it without blocking on a pipe. It may use libc
//! (`poll`) and starts no process; `tests/it/git_operations/no_binaries.rs` checks that.
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

/// Open an explicitly selected review body without blocking on a FIFO.
/// Symlinks are allowed here, including /dev/fd process substitutions.
pub(crate) fn open_review_body_file(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
}

/// Await readable pipe data or writer closure within the review input deadline.
fn wait_review_body(file: &std::fs::File, deadline: Instant) -> std::io::Result<i16> {
    use std::os::fd::AsRawFd as _;
    let mut descriptor = libc::pollfd {
        fd: file.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "review body pipe timed out waiting for readable input",
            ));
        }
        let timeout = remaining.as_millis().max(1).min(i32::MAX as u128) as i32;
        // The descriptor refers to the live file, and poll writes only its revents field.
        let result = unsafe { libc::poll(&mut descriptor, 1, timeout) };
        if result == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "review body pipe timed out waiting for readable input",
            ));
        }
        if result < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if descriptor.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
            return Err(std::io::Error::other("review body pipe is unreadable"));
        }
        return Ok(descriptor.revents);
    }
}

/// Read an explicitly selected body to EOF or the byte limit. An empty pipe
/// is refused: a read-side FIFO can report EOF before any writer has attached.
pub(crate) fn read_review_body_file(
    mut file: std::fs::File,
    limit: usize,
) -> std::io::Result<Vec<u8>> {
    use std::os::unix::fs::FileTypeExt as _;
    let pipe = file.metadata()?.file_type().is_fifo();
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut body = Vec::new();
    let mut buffer = [0; 4096];
    // macOS polls a pipe whose writer is gone as readable, while read still returns 0: the second empty read
    // after a readable poll is the end, not a writer that has yet to attach.
    let mut empty_after_ready = false;
    while body.len() < limit {
        if Instant::now() >= deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "review body input timed out",
            ));
        }
        let length = buffer.len().min(limit - body.len());
        match file.read(&mut buffer[..length]) {
            Ok(0) if pipe && body.is_empty() => {
                if empty_after_ready || wait_review_body(&file, deadline)? & libc::POLLIN == 0 {
                    return Err(std::io::Error::other(
                        "review body pipe has no readable input",
                    ));
                }
                empty_after_ready = true;
            }
            Ok(0) => break,
            Ok(count) => body.extend_from_slice(&buffer[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                wait_review_body(&file, deadline)?;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(body)
}
