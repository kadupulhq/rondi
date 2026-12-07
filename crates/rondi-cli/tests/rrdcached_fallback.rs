//! Differential checks of what the client commands do when their daemon
//! cannot be reached, and when a reachable daemon answers with an error
//! (docs/compatibility/cli.md CLI-81 to CLI-86).
//!
//! Each case runs RRDtool 1.11.0 and Rondi in their own copy of the same
//! fixture directory and compares the exit status, both output streams and
//! every file left in the directory. The live cases share one upstream
//! rrdcached. The tests skip when `rrdtool` or `rrdcached` is missing,
//! unless `RONDI_REQUIRE_ORACLE=1`.
#![cfg(unix)]

#[macro_use]
mod common;

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Instant;

const MISSING_SOCKET: &str = "unix:/nonexistent/rondi-fallback.sock";

fn available(daemon: bool) -> bool {
    if Command::new("rrdtool").arg("--version").output().is_err() {
        oracle_skip!("skipping daemon fallback differential: rrdtool is not installed");
        return false;
    }
    common::require_oracle();
    if daemon
        && !Command::new("rrdcached")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
    {
        oracle_skip!("skipping live daemon differential: rrdcached is not installed");
        return false;
    }
    true
}

/// What one run left behind: status, output streams and the directory's
/// regular files, with the run's own directory replaced by `<dir>`.
#[derive(Debug, PartialEq)]
struct Observed {
    status: Option<i32>,
    stdout: String,
    stderr: String,
    files: BTreeMap<String, Vec<u8>>,
}

/// One program's side of a comparison: its executable and work directory.
struct Side {
    program: PathBuf,
    directory: PathBuf,
}

impl Side {
    fn run(&self, args: &[&str], env: &[(&str, &str)], stdin: Option<&str>) -> Observed {
        self.run_as(&self.program, args, env, stdin)
    }

    fn run_as(
        &self,
        program: &Path,
        args: &[&str],
        env: &[(&str, &str)],
        stdin: Option<&str>,
    ) -> Observed {
        let mut command = Command::new(program);
        command
            .current_dir(&self.directory)
            .args(args)
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .env_remove("RRDCACHED_ADDRESS")
            .env_remove("RRDCACHED_STRIPPATH")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in env {
            command.env(key, value);
        }
        let mut child = command.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        if let Some(text) = stdin {
            input.write_all(text.as_bytes()).unwrap();
        }
        drop(input);
        let output = child.wait_with_output().unwrap();
        let directory = self.directory.to_string_lossy().into_owned();
        let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).replace(&directory, "<dir>");
        Observed {
            status: output.status.code(),
            stdout: mask_pipe_timing(&text(output.stdout)),
            stderr: text(output.stderr),
            files: snapshot(&self.directory),
        }
    }
}

/// Pipe mode's `OK u:<user> s:<system> r:<real>` figures vary per run.
fn mask_pipe_timing(text: &str) -> String {
    text.lines()
        .map(|line| {
            if line.starts_with("OK u:") {
                "OK"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn snapshot(directory: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![directory.to_path_buf()];
    while let Some(current) = pending.pop() {
        for entry in std::fs::read_dir(&current).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() && entry.file_name() != "rrdtool" {
                let name = entry.path().strip_prefix(directory).unwrap().to_owned();
                let bytes = std::fs::read(entry.path()).unwrap();
                // RRDtool starts each new archive at a random row.
                let bytes = if name.extension().is_some_and(|extension| extension == "rrd") {
                    common::masked_rrd(&bytes)
                } else {
                    bytes
                };
                files.insert(name.to_string_lossy().into_owned(), bytes);
            }
        }
    }
    files
}

/// Builds the fixture with RRDtool: `a.rrd` with two updates, a copy in
/// `sub/b.rrd` and an XML dump.
fn fixture(directory: &Path) {
    std::fs::create_dir_all(directory.join("sub")).unwrap();
    for args in [
        &[
            "create",
            "a.rrd",
            "--start",
            "1000000000",
            "--step",
            "60",
            "DS:x:GAUGE:120:U:U",
            "RRA:AVERAGE:0.5:1:5",
            "RRA:MAX:0.5:1:5",
        ][..],
        &["update", "a.rrd", "1000000060:1", "1000000120:2"],
    ] {
        let status = Command::new("rrdtool")
            .current_dir(directory)
            .args(args)
            .env("TZ", "UTC")
            .status()
            .unwrap();
        assert!(status.success(), "fixture: {args:?}");
    }
    std::fs::copy(directory.join("a.rrd"), directory.join("sub/b.rrd")).unwrap();
}

/// A fresh fixture copy for each program under `parent`.
fn sides(parent: &Path, template: &Path) -> [Side; 2] {
    let make = |name: &str, program: PathBuf| {
        let directory = parent.join(name);
        std::fs::create_dir_all(directory.join("sub")).unwrap();
        for file in ["a.rrd", "sub/b.rrd"] {
            std::fs::copy(template.join(file), directory.join(file)).unwrap();
        }
        Side { program, directory }
    };
    [
        make("upstream", PathBuf::from("rrdtool")),
        make("rondi", PathBuf::from(env!("CARGO_BIN_EXE_rondi"))),
    ]
}

fn rondi_alias(directory: &Path, name: &str) -> PathBuf {
    let alias = directory.join(name);
    if !alias.exists() {
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rondi"), &alias).unwrap();
    }
    alias
}

/// Runs every case in fresh copies of the fixture and asserts that Rondi
/// matches RRDtool.
/// One case: arguments, extra environment and pipe-mode input.
type Case<'a> = (Vec<&'a str>, Vec<(&'a str, &'a str)>, Option<&'a str>);

fn compare_fresh(root: &Path, template: &Path, cases: &[Case<'_>]) {
    for (index, (args, env, stdin)) in cases.iter().enumerate() {
        let case = root.join(format!("case-{index}"));
        let [upstream, rondi] = sides(&case, template);
        let expected = upstream.run(args, env, *stdin);
        // Rondi runs under the rrdtool name, as the reference does.
        let alias = rondi_alias(&case, "rrdtool");
        let actual = rondi.run_as(&alias, args, env, *stdin);
        assert_eq!(
            actual, expected,
            "args={args:?} env={env:?} stdin={stdin:?}"
        );
    }
}

#[test]
fn unreachable_daemon_falls_back_like_rrdtool() {
    if !available(false) {
        return;
    }
    let temporary = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(temporary.path()).unwrap();
    let template = root.join("template");
    fixture(&template);
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_address = closed.local_addr().unwrap().to_string();
    drop(closed);

    let mut cases: Vec<Case<'_>> = Vec::new();
    // Every unreachable address form, with --daemon and from the
    // environment (CLI-81).
    for address in [
        MISSING_SOCKET,
        "/nonexistent/rondi-fallback.sock",
        "unix:",
        "[::1",
        closed_address.as_str(),
    ] {
        cases.push((vec!["last", "a.rrd", "--daemon", address], vec![], None));
        cases.push((
            vec!["first", "a.rrd"],
            vec![("RRDCACHED_ADDRESS", address)],
            None,
        ));
    }
    let d = MISSING_SOCKET;
    for args in [
        vec!["lastupdate", "a.rrd", "--daemon", d],
        vec!["info", "a.rrd", "--daemon", d],
        vec!["info", "-F", "a.rrd", "--daemon", d],
        vec![
            "fetch",
            "a.rrd",
            "AVERAGE",
            "-s",
            "1000000000",
            "-e",
            "1000000180",
            "--daemon",
            d,
        ],
        vec!["dump", "a.rrd", "--daemon", d],
        vec!["dump", "a.rrd", "out.xml", "--daemon", d],
        vec!["list", "sub", "--daemon", d],
        vec!["list", "-r", "sub", "--daemon", d],
        vec![
            "xport",
            "-s",
            "1000000000",
            "-e",
            "1000000180",
            "--daemon",
            d,
            "DEF:x=a.rrd:x:AVERAGE",
            "XPORT:x",
        ],
        vec![
            "graph",
            "/dev/null",
            "-s",
            "1000000000",
            "-e",
            "1000000180",
            "--daemon",
            d,
            "DEF:x=a.rrd:x:AVERAGE",
            "VDEF:v=x,AVERAGE",
            "PRINT:v:%lf",
        ],
        vec![
            "graphv",
            "/dev/null",
            "-s",
            "1000000000",
            "-e",
            "1000000180",
            "--daemon",
            d,
            "DEF:x=a.rrd:x:AVERAGE",
            "VDEF:v=x,AVERAGE",
            "PRINT:v:%lf",
        ],
        vec!["flushcached", "a.rrd", "--daemon", d],
        vec!["update", "a.rrd", "1000000180:3", "--daemon", d],
        vec!["tune", "a.rrd", "--heartbeat", "x:900", "--daemon", d],
        vec![
            "create",
            "n.rrd",
            "--start",
            "1000000000",
            "DS:x:GAUGE:120:U:U",
            "RRA:AVERAGE:0.5:1:5",
            "--daemon",
            d,
        ],
        vec![
            "create",
            "a.rrd",
            "-O",
            "--start",
            "1000000000",
            "DS:x:GAUGE:120:U:U",
            "RRA:AVERAGE:0.5:1:5",
            "--daemon",
            d,
        ],
        vec!["create", "t.rrd", "--template", "a.rrd", "--daemon", d],
        vec![
            "create",
            "n.rrd",
            "--start",
            "1000000000",
            "DS:x:GAUGE:120:U:U",
            "--daemon",
            d,
        ],
        // The file's own errors replace the connection error (CLI-82).
        vec!["last", "missing.rrd", "--daemon", d],
        vec!["first", "a.rrd", "--rraindex", "5", "--daemon", d],
        vec!["info", "missing.rrd", "--daemon", d],
        vec!["fetch", "missing.rrd", "AVERAGE", "--daemon", d],
        vec!["dump", "missing.rrd", "--daemon", d],
    ] {
        cases.push((args, vec![], None));
    }
    let environment = vec![("RRDCACHED_ADDRESS", MISSING_SOCKET)];
    for args in [
        vec!["list", "sub"],
        vec![
            "create",
            "n.rrd",
            "--start",
            "1000000000",
            "DS:x:GAUGE:120:U:U",
            "RRA:AVERAGE:0.5:1:5",
        ],
        vec!["updatev", "a.rrd", "1000000180:3"],
        // --daemon takes precedence; an empty one means no daemon (CLI-45,
        // CLI-46).
        vec!["last", "a.rrd", "--daemon", ""],
        vec!["list", "sub", "--daemon", ""],
        vec!["last", "a.rrd", "--daemon", "unix:/nonexistent/other.sock"],
    ] {
        cases.push((args, environment.clone(), None));
    }
    cases.push((
        vec!["-"],
        vec![],
        Some(
            "last a.rrd --daemon unix:/x\nlast a.rrd\nfirst missing.rrd --daemon unix:/x\n\
             info sub/b.rrd -d unix:/x\nupdate a.rrd 1000000400:3 -d unix:/x\n\
             create p.rrd --start 1000000000 DS:x:GAUGE:120:U:U RRA:AVERAGE:0.5:1:1 -d unix:/x\n\
             list sub -d unix:/x\ndump sub/b.rrd -d unix:/x\nlast a.rrd\n",
        ),
    ));
    compare_fresh(&root, &template, &cases);

    // The single-command programs print the listing, then their banner,
    // usage and error (CLI-58); rrdcreate creates the file (CR-73).
    let case = root.join("aliases");
    let [upstream, rondi] = sides(&case, &template);
    for (name, args) in [
        ("rrdinfo", vec!["--daemon", d, "a.rrd"]),
        ("rrdupdate", vec!["--daemon", d, "a.rrd", "1000000180:3"]),
        (
            "rrdcreate",
            vec![
                "--daemon",
                d,
                "c.rrd",
                "--start",
                "1000000000",
                "DS:x:GAUGE:120:U:U",
                "RRA:AVERAGE:0.5:1:5",
            ],
        ),
    ] {
        let Some(reference) = which(name) else {
            oracle_skip!("skipping {name}: it is not installed next to rrdtool");
            continue;
        };
        let expected = upstream.run_as(&reference, &args, &[], None);
        let alias = rondi_alias(&case, name);
        let actual = rondi.run_as(&alias, &args, &[], None);
        assert_eq!(
            (
                actual.status,
                actual.stdout.replace(&alias.display().to_string(), name)
            ),
            (
                expected.status,
                expected
                    .stdout
                    .replace(&reference.display().to_string(), name)
            ),
            "{name} {args:?}"
        );
        assert_eq!(actual.stderr, expected.stderr, "{name} {args:?}");
        assert_eq!(actual.files, expected.files, "{name} {args:?}");
    }
}

/// The installed program next to `rrdtool` on PATH.
fn which(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .map(|directory| directory.join(name))
        .find(|candidate| candidate.is_file())
}

/// An upstream rrdcached in the foreground, stopped when dropped.
struct Daemon {
    child: Child,
    address: String,
}

impl Daemon {
    fn start(base: &Path, extra: &[&str]) -> Self {
        let socket = base.join("s.sock");
        let _ = std::fs::remove_file(&socket);
        let child = Command::new("rrdcached")
            .current_dir(base)
            .args(extra)
            .arg("-g")
            .arg("-l")
            .arg(format!("unix:{}", socket.display()))
            .arg("-b")
            .arg(base)
            .arg("-p")
            .arg(base.join("rrdcached.pid"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let daemon = Self {
            child,
            address: format!("unix:{}", socket.display()),
        };
        let deadline = Instant::now() + common::io_timeout();
        while std::os::unix::net::UnixStream::connect(&socket).is_err() {
            assert!(Instant::now() < deadline, "rrdcached did not start");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        daemon
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // SAFETY: kill(2) on the child's own process id has no memory effects.
        unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM) };
        let _ = self.child.wait();
    }
}

/// Runs each case through the live daemon from both sides in turn.
fn compare_live(sides: &[Side; 2], daemon: &Daemon, cases: &[Vec<&str>]) {
    let [upstream, rondi] = sides;
    for args in cases {
        let mut args = args.clone();
        args.extend(["--daemon", daemon.address.as_str()]);
        let expected = upstream.run(&args, &[], None);
        let actual = rondi.run(&args, &[], None);
        let address = daemon.address.as_str();
        let mask = |observed: Observed| Observed {
            stdout: observed.stdout.replace(address, "<daemon>"),
            stderr: observed.stderr.replace(address, "<daemon>"),
            ..observed
        };
        assert_eq!(mask(actual), mask(expected), "args={args:?}");
    }
}

#[test]
fn reachable_daemon_errors_match_rrdtool() {
    if !available(true) {
        return;
    }
    let temporary = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(temporary.path()).unwrap();
    let template = root.join("template");
    fixture(&template);
    let base = root.join("live");
    std::fs::create_dir_all(&base).unwrap();
    let [upstream, rondi] = sides(&base, &template);
    let rondi = Side {
        program: rondi_alias(&base, "rrdtool"),
        ..rondi
    };
    let sides = [upstream, rondi];
    let daemon = Daemon::start(&base, &[]);
    compare_live(
        &sides,
        &daemon,
        &[
            // Errors the daemon answers carry its address (CLI-84).
            vec!["last", "missing.rrd"],
            vec!["first", "missing.rrd"],
            vec!["lastupdate", "missing.rrd"],
            vec!["info", "missing.rrd"],
            vec!["fetch", "missing.rrd", "AVERAGE"],
            vec!["dump", "missing.rrd"],
            vec!["update", "missing.rrd", "1000000180:1"],
            vec!["tune", "missing.rrd", "--heartbeat", "x:900"],
            vec!["flushcached", "missing.rrd"],
            vec![
                "create",
                "c.rrd",
                "--start",
                "1000000000",
                "DS:x:GAUGE:120:U:U",
            ],
            vec![
                "create",
                "c.rrd",
                "--start",
                "1000000000",
                "--template",
                "missing.rrd",
                "DS:x:GAUGE:120:U:U",
                "RRA:AVERAGE:0.5:1:5",
            ],
            vec![
                "create",
                "a.rrd",
                "-O",
                "--start",
                "1000000000",
                "DS:x:GAUGE:120:U:U",
                "RRA:AVERAGE:0.5:1:5",
            ],
            vec![
                "create",
                "nodir/c.rrd",
                "--start",
                "1000000000",
                "DS:x:GAUGE:120:U:U",
                "RRA:AVERAGE:0.5:1:5",
            ],
            // Local checks come before the daemon (CLI-86).
            vec![
                "create",
                "c.rrd",
                "--start",
                "xyz",
                "DS:x:GAUGE:120:U:U",
                "RRA:AVERAGE:0.5:1:5",
            ],
            vec![
                "create",
                "c.rrd",
                "--source",
                "missing.rrd",
                "DS:x:GAUGE:120:U:U",
                "RRA:AVERAGE:0.5:1:5",
            ],
            // INFO comes from the daemon, which names the file by its full
            // path (CLI-83); LIST takes the directory as given (CLI-85).
            vec!["info", "a.rrd"],
            vec!["info", "-F", "sub/b.rrd"],
            vec!["list", "sub"],
            vec!["list", "-r", "sub"],
            vec![
                "fetch",
                "a.rrd",
                "AVERAGE",
                "-s",
                "1000000000",
                "-e",
                "1000000180",
            ],
            vec!["lastupdate", "a.rrd"],
            vec![
                "create",
                "c.rrd",
                "--start",
                "1000000000",
                "--step",
                "60",
                "DS:x:GAUGE:120:U:U",
                "RRA:AVERAGE:0.5:1:5",
            ],
            vec!["create", "t.rrd", "--template", "a.rrd"],
            // The daemon opens the template from its own directory.
            vec!["create", "t2.rrd", "--template", "upstream/a.rrd"],
            vec!["update", "a.rrd", "1000000180:3"],
            vec!["last", "a.rrd"],
            vec!["dump", "a.rrd", "out.xml"],
        ],
    );
    drop(daemon);

    // A daemon that allows only PING refuses every request (rrdcached.md
    // RC-130); nothing falls back to the file.
    let daemon = Daemon::start(&base, &["-P", "PING"]);
    compare_live(
        &sides,
        &daemon,
        &[
            vec!["last", "a.rrd"],
            vec!["first", "a.rrd"],
            vec!["info", "a.rrd"],
            vec!["info", "-F", "a.rrd"],
            vec!["lastupdate", "a.rrd"],
            vec![
                "fetch",
                "a.rrd",
                "AVERAGE",
                "-s",
                "1000000000",
                "-e",
                "1000000180",
            ],
            vec!["dump", "a.rrd", "out2.xml"],
            vec![
                "graph",
                "/dev/null",
                "-s",
                "1000000000",
                "-e",
                "1000000180",
                "DEF:x=a.rrd:x:AVERAGE",
                "VDEF:v=x,AVERAGE",
                "PRINT:v:%lf",
            ],
            vec![
                "xport",
                "-s",
                "1000000000",
                "-e",
                "1000000180",
                "DEF:x=a.rrd:x:AVERAGE",
                "XPORT:x",
            ],
            vec!["update", "a.rrd", "1000000240:3"],
            vec![
                "create",
                "p.rrd",
                "--start",
                "1000000000",
                "DS:x:GAUGE:120:U:U",
                "RRA:AVERAGE:0.5:1:5",
            ],
            vec![
                "create",
                "p.rrd",
                "--source",
                "a.rrd",
                "--start",
                "1000000000",
                "DS:x:GAUGE:120:U:U",
                "RRA:AVERAGE:0.5:1:5",
            ],
            vec!["tune", "a.rrd", "--heartbeat", "x:900"],
            vec!["list", "/"],
            vec!["flushcached", "a.rrd"],
        ],
    );
}
