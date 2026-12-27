//! Going to the background when `-g` is absent (RCD-12).
//!
//! The process that was started forks at once and waits; the new process
//! does all of the startup. When it is ready to serve it leaves the session
//! and the standard streams it was started with and tells the waiting
//! process, which then exits 0. A startup that fails before that point has
//! printed its reason on the inherited standard error, and the waiting
//! process exits with the same status.

use std::io::{PipeWriter, Read, Write};

/// Which side of the fork this process is.
pub(crate) enum Side {
    /// The process that was started. It has nothing left to do but exit
    /// with this status.
    Launcher(i32),
    /// The process that becomes the daemon.
    Daemon(Attached),
}

/// The daemon's hold on the process that started it, which waits until
/// [`Attached::detach`] is called or this value is dropped.
pub(crate) struct Attached {
    ready: PipeWriter,
}

/// Forks. Call while the process has a single thread.
///
/// An error is a failure to flush standard output, create the pipe, fork,
/// read the pipe or wait for the new process.
pub(crate) fn fork() -> std::io::Result<Side> {
    ensure_standard_streams()?;
    // Text still buffered here would be written by both processes.
    std::io::stdout().flush()?;
    let (signal, ready) = std::io::pipe()?;
    // SAFETY: the caller has started no other thread, so the child is a
    // full copy of a process in which no lock is held.
    let child = unsafe { libc::fork() };
    if child < 0 {
        return Err(std::io::Error::last_os_error());
    }
    if child == 0 {
        return Ok(Side::Daemon(Attached { ready }));
    }
    drop(ready);
    wait_for_daemon(signal, child).map(Side::Launcher)
}

/// Ensures file descriptors 0, 1 and 2 are occupied before internal pipes,
/// log files, sockets, lock files or reactor descriptors are opened, so
/// background detachment never overwrites an active internal descriptor with
/// `/dev/null`.
pub fn ensure_standard_streams() -> std::io::Result<()> {
    use std::os::fd::{AsRawFd, IntoRawFd};
    let mut null = None;
    for stream in [libc::STDIN_FILENO, libc::STDOUT_FILENO, libc::STDERR_FILENO] {
        // SAFETY: `F_GETFD` reads the descriptor table slot without extra arguments.
        let status = unsafe { libc::fcntl(stream, libc::F_GETFD) };
        if status >= 0 {
            continue;
        }
        if std::io::Error::last_os_error().raw_os_error() != Some(libc::EBADF) {
            return Err(std::io::Error::last_os_error());
        }
        let file = match &null {
            Some(file) => file,
            None => null.insert(
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open("/dev/null")?,
            ),
        };
        if file.as_raw_fd() == stream {
            // `OpenOptions::open` sets `FD_CLOEXEC`; clear it so standard
            // descriptors 0..=2 behave uniformly across exec boundaries.
            // SAFETY: `stream` is the open `/dev/null` descriptor just returned.
            if unsafe { libc::fcntl(stream, libc::F_SETFD, 0) } < 0 {
                return Err(std::io::Error::last_os_error());
            }
        } else {
            // SAFETY: `file` is an open `/dev/null` descriptor and `stream`
            // was confirmed closed (`EBADF`) above; `dup2` clears `FD_CLOEXEC`.
            if unsafe { libc::dup2(file.as_raw_fd(), stream) } < 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    // If `open("/dev/null")` itself took one of 0..=2, release ownership of
    // the raw fd so dropping `File` does not close that standard stream slot.
    if let Some(file) = null
        && (0..=2).contains(&file.as_raw_fd())
    {
        let _ = file.into_raw_fd();
    }
    Ok(())
}

/// Waits for the daemon `child` to detach or end, reading the pipe it holds
/// the other end of, and returns the status to exit with.
fn wait_for_daemon(mut signal: impl Read, child: libc::pid_t) -> std::io::Result<i32> {
    let mut byte = [0];
    let detached = loop {
        match signal.read(&mut byte) {
            Ok(count) => break count == 1,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    };
    if detached {
        return Ok(0);
    }
    // The pipe closed without the byte: the child ended during startup.
    let mut status = 0;
    loop {
        // SAFETY: `status` is a valid place for the result.
        let waited = unsafe { libc::waitpid(child, &mut status, 0) };
        if waited == child {
            break;
        }
        let error = std::io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EINTR) => {}
            // Started with SIGCHLD ignored, the system keeps no status for
            // the child. It ended without detaching and has printed why.
            Some(libc::ECHILD) => return Ok(1),
            _ => return Err(error),
        }
    }
    let code = if libc::WIFEXITED(status) {
        libc::WEXITSTATUS(status)
    } else {
        1
    };
    Ok(code)
}

impl Attached {
    /// Starts a session of its own, points standard input, output and error
    /// at `/dev/null` and releases the waiting process, which exits 0.
    ///
    /// An error leaves standard error as it was, so the caller can still
    /// report it there; the waiting process then exits with the status this
    /// process ends with.
    // Compatibility: the daemon leads a new session and process group; its
    // three standard streams are `/dev/null`; other inherited descriptors
    // and the umask are left alone (RCD-12).
    // Provenance: black-box compatibility test.
    // Rondi difference: Rondi never changes its working directory; the
    // reference changes it, with and without `-g`.
    pub(crate) fn detach(mut self) -> std::io::Result<()> {
        // SAFETY: no arguments; fails only for a process group leader,
        // which a freshly forked process is not.
        if unsafe { libc::setsid() } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let null = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/null")?;
        // Standard error is replaced last: a failure before it is reported
        // on the stream the process was started with.
        for stream in [libc::STDIN_FILENO, libc::STDOUT_FILENO, libc::STDERR_FILENO] {
            use std::os::fd::AsRawFd;
            // SAFETY: both descriptors are open; `dup2` closes the old
            // standard stream and leaves `null` untouched.
            if unsafe { libc::dup2(null.as_raw_fd(), stream) } < 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        // A process that started the daemon and has since gone cannot be
        // told, and the daemon serves all the same.
        let _ = self.ready.write_all(&[1]);
        Ok(())
    }
}

/// Held for writing while a test has a child process, and for reading by
/// tests that close a socket and expect it to be gone: a child started in
/// between can hold a copy of it.
#[cfg(test)]
pub(crate) fn spawning() -> &'static std::sync::RwLock<()> {
    static SPAWNING: std::sync::RwLock<()> = std::sync::RwLock::new(());
    &SPAWNING
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// Starts `sh -c script` and returns its pid; the caller collects it
    /// before it drops the guard.
    #[expect(
        clippy::zombie_processes,
        reason = "the function under test waits for it"
    )]
    fn child(script: &str) -> (libc::pid_t, impl Drop) {
        let alone = spawning()
            .write()
            .unwrap_or_else(|error| error.into_inner());
        let child = Command::new("sh").args(["-c", script]).spawn().unwrap();
        (libc::pid_t::try_from(child.id()).unwrap(), alone)
    }

    /// A pipe whose writing end is closed with `sent` in it.
    fn pipe_holding(sent: &[u8]) -> std::io::PipeReader {
        let (signal, mut ready) = std::io::pipe().unwrap();
        ready.write_all(sent).unwrap();
        signal
    }

    #[test]
    fn a_daemon_that_detached_gives_status_zero() {
        let (daemon, _alone) = child("exit 0");
        assert_eq!(wait_for_daemon(pipe_holding(&[1]), daemon).unwrap(), 0);
        // The daemon was not waited for; collect it here.
        assert_eq!(wait_for_daemon(pipe_holding(&[]), daemon).unwrap(), 0);
    }

    #[test]
    fn a_daemon_that_ended_first_gives_its_status() {
        let (failed, _alone) = child("exit 7");
        assert_eq!(wait_for_daemon(pipe_holding(&[]), failed).unwrap(), 7);
    }

    #[test]
    fn a_daemon_killed_by_a_signal_gives_status_one() {
        let (killed, _alone) = child("kill -KILL $$");
        assert_eq!(wait_for_daemon(pipe_holding(&[]), killed).unwrap(), 1);
    }

    #[test]
    fn a_daemon_whose_status_is_not_kept_gives_status_one() {
        // Waiting for a process that is not a child, here this one, gets
        // the answer a process with SIGCHLD ignored gets for its child.
        let own = libc::pid_t::try_from(std::process::id()).unwrap();
        assert_eq!(wait_for_daemon(pipe_holding(&[]), own).unwrap(), 1);
    }
}
