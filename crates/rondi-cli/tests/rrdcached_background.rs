#![cfg(unix)]
//! rrdcached started without `-g`: what the starting process reports and
//! what the daemon it leaves behind looks like, compared with the pinned
//! upstream daemon (docs/compatibility/rrdcached-daemon.md RCD-12).

#[macro_use]
mod common;

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn upstream_rrdcached_available() -> bool {
    Command::new("rrdcached")
        .arg("-h")
        .output()
        .is_ok_and(|output| output.status.code() == Some(1))
}

/// A fresh directory with a base directory `b`, and the daemon's program:
/// upstream `rrdcached` or a `rrdcached` symlink to Rondi.
struct Fixture {
    _dir: tempfile::TempDir,
    work: PathBuf,
    program: std::ffi::OsString,
}

impl Fixture {
    fn new(rondi: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let work = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(work.join("b")).unwrap();
        let program = if rondi {
            let alias = work.join("rrdcached");
            std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rondi"), &alias).unwrap();
            alias.into_os_string()
        } else {
            "rrdcached".into()
        };
        Self {
            _dir: dir,
            work,
            program,
        }
    }

    fn pid_file(&self) -> PathBuf {
        self.work.join("rrdcached.pid")
    }

    fn socket(&self) -> PathBuf {
        self.work.join("s.sock")
    }

    /// Starts the daemon without `-g`, waits for the started process to
    /// exit and reads its output to the end, which comes only when the
    /// daemon has let go of both pipes.
    fn start(&self, options: &[&str], listen: Option<&str>) -> Started {
        let mut command = Command::new(&self.program);
        command
            .arg("-p")
            .arg(self.pid_file())
            .arg("-B")
            .arg("-b")
            .arg(self.work.join("b"))
            .args(options)
            .arg("-l")
            .arg(listen.map_or_else(
                || format!("unix:{}", self.socket().display()),
                str::to_owned,
            ))
            .current_dir(&self.work)
            .env("TZ", "UTC")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // CI runs as root, where both daemons refuse to serve unconfined
        // sockets and `-U root` could not fail; run them as nobody.
        if unsafe { libc::geteuid() } == 0 {
            use std::os::unix::process::CommandExt;
            own_by_nobody(&self.work);
            command.uid(65534).gid(65534);
        }
        let mut child = command.spawn().unwrap();
        let started_pid = child.id();
        let stdout = read_to_end(child.stdout.take().unwrap());
        let stderr = read_to_end(child.stderr.take().unwrap());
        let deadline = Instant::now() + common::io_timeout();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status.code();
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{:?} stayed in the foreground", self.program);
            }
            thread::sleep(Duration::from_millis(5));
        };
        let daemon = self.daemon_pid();
        let work = self.work.to_str().unwrap();
        let read = |output: std::sync::mpsc::Receiver<String>| {
            output
                .recv_timeout(common::io_timeout())
                .expect("the daemon kept a pipe it was started with")
                .replace(work, "{WORK}")
        };
        Started {
            status,
            stdout: read(stdout),
            stderr: read(stderr),
            started_pid,
            daemon,
        }
    }

    /// The pid in the pid file, which exists once the started process has
    /// exited. The reference may fill it in a moment later, so an empty
    /// file is read again; anything else that is not a number is no daemon.
    fn daemon_pid(&self) -> Option<u32> {
        let deadline = Instant::now() + common::io_timeout();
        loop {
            let text = std::fs::read_to_string(self.pid_file()).ok()?;
            if !text.is_empty() {
                return text.trim_end_matches('\n').parse().ok();
            }
            assert!(Instant::now() < deadline, "the pid file stayed empty");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits for the pid file to go, which both daemons remove on the way
    /// out.
    fn wait_until_stopped(&self) {
        let deadline = Instant::now() + common::io_timeout();
        while self.pid_file().exists() {
            assert!(Instant::now() < deadline, "the daemon did not stop");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// A test that fails must not leave its daemon running.
impl Drop for Fixture {
    fn drop(&mut self) {
        let pid = std::fs::read_to_string(self.pid_file())
            .ok()
            .and_then(|text| text.trim_end().parse::<libc::pid_t>().ok());
        if let Some(pid) = pid.filter(|pid| *pid > 1) {
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
}

/// Reads a pipe to its end on another thread, so a daemon that keeps the
/// pipe open fails the test instead of holding it.
fn read_to_end(mut pipe: impl Read + Send + 'static) -> std::sync::mpsc::Receiver<String> {
    let (send, receive) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut text = String::new();
        pipe.read_to_string(&mut text).unwrap();
        let _ = send.send(text);
    });
    receive
}

fn own_by_nobody(path: &Path) {
    let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::lchown(name.as_ptr(), 65534, 65534) }, 0);
    if std::fs::symlink_metadata(path).unwrap().is_dir() {
        for entry in std::fs::read_dir(path).unwrap() {
            own_by_nobody(&entry.unwrap().path());
        }
    }
}

struct Started {
    status: Option<i32>,
    stdout: String,
    stderr: String,
    started_pid: u32,
    daemon: Option<u32>,
}

impl Started {
    fn report(&self) -> (Option<i32>, &str, &str) {
        (self.status, &self.stdout, &self.stderr)
    }
}

/// What can be seen of a daemon that went to the background.
#[derive(Debug, PartialEq)]
struct Background {
    report: (Option<i32>, String, String),
    is_the_started_process: bool,
    leads_its_session: bool,
    ping: String,
    socket_after_stop: bool,
}

fn exchange(socket: &Path, request: &str) -> String {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream.set_read_timeout(Some(common::io_timeout())).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    reply
}

fn background(rondi: bool, options: &[&str]) -> Background {
    let fixture = Fixture::new(rondi);
    let started = fixture.start(options, None);
    let daemon = started
        .daemon
        .unwrap_or_else(|| panic!("no pid file: {:?}", started.report()));
    let pid = daemon as libc::pid_t;
    // No waiting here: the socket takes connections once the started
    // process has exited.
    let ping = exchange(&fixture.socket(), "PING\nQUIT\n");
    let observed = Background {
        report: (started.status, started.stdout, started.stderr),
        is_the_started_process: daemon == started.started_pid,
        leads_its_session: unsafe { libc::getsid(pid) } == pid,
        ping,
        socket_after_stop: false,
    };
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    fixture.wait_until_stopped();
    Background {
        socket_after_stop: fixture.socket().exists(),
        ..observed
    }
}

#[test]
fn a_daemon_without_dash_g_leaves_the_foreground() {
    let observed = background(true, &[]);
    assert_eq!(
        observed,
        Background {
            report: (Some(0), String::new(), String::new()),
            is_the_started_process: false,
            leads_its_session: true,
            ping: "0 PONG\n".to_owned(),
            socket_after_stop: false,
        }
    );
    if !upstream_rrdcached_available() {
        oracle_skip!("skipping the rrdcached background differential: no upstream rrdcached");
        return;
    }
    common::require_oracle();
    assert_eq!(observed, background(false, &[]));
    // Messages within `-V` no longer reach standard error either.
    let verbose = ["-V", "LOG_DEBUG"];
    assert_eq!(background(true, &verbose), background(false, &verbose));
}

/// The report of a start that fails while the daemon still has the standard
/// error it was started with, and what it left behind.
fn failed_start(
    rondi: bool,
    listen: Option<&str>,
    pid_file: Option<&str>,
) -> (Option<i32>, String, String, Option<String>, bool) {
    let fixture = Fixture::new(rondi);
    if let Some(content) = pid_file {
        std::fs::write(fixture.pid_file(), content).unwrap();
    }
    let started = fixture.start(&[], listen);
    (
        started.status,
        started.stdout,
        started.stderr,
        std::fs::read_to_string(fixture.pid_file()).ok(),
        fixture.socket().exists(),
    )
}

#[test]
fn startup_failures_before_the_background_reach_the_caller() {
    let corrupt = failed_start(true, None, Some("garbage\n"));
    assert_eq!(
        corrupt,
        (
            Some(1),
            String::new(),
            "rrdcached: can't create pid file '{WORK}/rrdcached.pid' (File exists)\n\
             FATAL: PID file is corrupted\n\
             rrdcached: daemonize failed, exiting.\n"
                .to_owned(),
            Some("garbage\n".to_owned()),
            false,
        )
    );
    let malformed = failed_start(true, Some("[::1"), None);
    assert_eq!(
        malformed,
        (
            Some(1),
            String::new(),
            "rrdcached: Malformed address: [::1\n\
             rrdcached: FATAL: cannot open any listen sockets\n\
             rrdcached: daemonize failed, exiting.\n"
                .to_owned(),
            None,
            false,
        )
    );
    if !upstream_rrdcached_available() {
        oracle_skip!("skipping the rrdcached startup-failure differential: no upstream rrdcached");
        return;
    }
    common::require_oracle();
    assert_eq!(corrupt, failed_start(false, None, Some("garbage\n")));
    assert_eq!(malformed, failed_start(false, Some("[::1"), None));
}

/// A start whose daemon cannot take the `-U` account: the report, and
/// whether a daemon or a pid file is left once things have settled.
fn refused_account(rondi: bool) -> ((Option<i32>, String, String), bool) {
    let fixture = Fixture::new(rondi);
    let started = fixture.start(&["-U", "root"], None);
    fixture.wait_until_stopped();
    // The failing daemon holds its listener until it has exited, which is
    // a moment after it removed the pid file.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut serving = true;
    while serving && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
        serving = UnixStream::connect(fixture.socket()).is_ok();
    }
    ((started.status, started.stdout, started.stderr), serving)
}

#[test]
fn a_failure_in_the_background_is_not_reported_to_the_caller() {
    // The daemon starts as an account that may not become root.
    let observed = refused_account(true);
    assert_eq!(observed, ((Some(0), String::new(), String::new()), false));
    if !upstream_rrdcached_available() {
        oracle_skip!("skipping the rrdcached account differential: no upstream rrdcached");
        return;
    }
    common::require_oracle();
    assert_eq!(observed, refused_account(false));
}

/// The syslog lines one daemon sends between start and stop, without their
/// time stamps, as `<priority>rrdcached: text`.
#[cfg(target_os = "linux")]
fn syslog_lines(rondi: bool, log: &std::os::unix::net::UnixDatagram) -> Vec<String> {
    let fixture = Fixture::new(rondi);
    let started = fixture.start(&["-V", "LOG_INFO"], None);
    assert_eq!(started.report(), (Some(0), "", ""));
    let daemon = started.daemon.unwrap();
    assert_eq!(
        unsafe { libc::kill(daemon as libc::pid_t, libc::SIGTERM) },
        0
    );
    fixture.wait_until_stopped();
    let tag = format!("rrdcached[{daemon}]: ");
    let mut lines = Vec::new();
    let mut buffer = [0; 4096];
    // Other daemons of this test run log to the same socket; keep this
    // daemon's lines, up to its last one.
    while lines
        .last()
        .is_none_or(|line: &String| !line.ends_with("goodbye"))
    {
        let length = log
            .recv(&mut buffer)
            .expect("the daemon's last syslog line");
        let line = String::from_utf8_lossy(&buffer[..length]).into_owned();
        if let (Some(priority), Some((_, text))) = (line.find('>'), line.split_once(&tag)) {
            lines.push(format!("{}rrdcached: {text}", &line[..=priority]));
        }
    }
    lines
}

/// Needs a host without a syslog daemon and the right to stand in for one,
/// which is what the CI image offers.
#[cfg(target_os = "linux")]
#[test]
fn background_messages_go_to_syslog() {
    use std::os::unix::fs::PermissionsExt;
    let device = Path::new("/dev/log");
    if device.exists() || unsafe { libc::geteuid() } != 0 {
        eprintln!("skipping the syslog check: /dev/log is in use or cannot be created");
        return;
    }
    let log = std::os::unix::net::UnixDatagram::bind(device).unwrap();
    std::fs::set_permissions(device, std::fs::Permissions::from_mode(0o666)).unwrap();
    log.set_read_timeout(Some(common::io_timeout())).unwrap();
    let observed = syslog_lines(true, &log);
    let upstream = upstream_rrdcached_available().then(|| syslog_lines(false, &log));
    std::fs::remove_file(device).unwrap();
    // Priority 30 is daemon.info, 29 daemon.notice.
    assert_eq!(
        observed,
        [
            "<30>rrdcached: starting up",
            "<30>rrdcached: listening for connections",
            "<29>rrdcached: caught SIGTERM",
            "<30>rrdcached: starting shutdown",
            "<30>rrdcached: clean shutdown; all RRDs flushed",
            "<30>rrdcached: goodbye",
        ]
    );
    match upstream {
        Some(upstream) => {
            common::require_oracle();
            assert_eq!(observed, upstream);
        }
        None => oracle_skip!("skipping the rrdcached syslog differential: no upstream rrdcached"),
    }
}
