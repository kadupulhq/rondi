//! Differential checks of what the client commands do when their daemon
//! cannot be reached, and when a reachable daemon answers with an error
//! (docs/compatibility/cli.md CLI-81 to CLI-86), and of `create --source`
//! and `--template` through upstream and Rondi rrdcached from both clients
//! (docs/compatibility/rrdcached.md RC-80, RC-83), and of the FETCH reads of
//! `graph`, `graphv` and `xport` (graph.md GR-37, GR-115).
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
        Self::start_with(
            Path::new("rrdcached"),
            base,
            extra,
            &base.join("rrdcached.pid"),
        )
    }

    fn start_with(program: &Path, base: &Path, extra: &[&str], pid: &Path) -> Self {
        let socket = base.join("s.sock");
        let _ = std::fs::remove_file(&socket);
        let child = Command::new(program)
            .current_dir(base)
            .args(extra)
            .arg("-g")
            .arg("-l")
            .arg(format!("unix:{}", socket.display()))
            .arg("-b")
            .arg(base)
            .arg("-p")
            .arg(pid)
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
            // The daemon opens a relative template below its base directory
            // (rrdcached.md RC-80).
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

/// The tree for `CREATE -r`/`-t`: the base directory `b` holds the inputs
/// and receives the new files; `outside.rrd` sits beside it, `escape.rrd`
/// links to it, `link.rrd` links to `a.rrd` and `fifo.rrd` is a FIFO.
fn input_tree(directory: &Path, template: &Path) -> PathBuf {
    let base = directory.join("b");
    std::fs::create_dir_all(base.join("sub")).unwrap();
    for target in [
        base.join("a.rrd"),
        base.join("sub/d.rrd"),
        directory.join("outside.rrd"),
    ] {
        std::fs::copy(template.join("a.rrd"), target).unwrap();
    }
    std::os::unix::fs::symlink("../outside.rrd", base.join("escape.rrd")).unwrap();
    std::os::unix::fs::symlink("a.rrd", base.join("link.rrd")).unwrap();
    let fifo =
        std::ffi::CString::new(base.join("fifo.rrd").as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: mkfifo(2) reads a NUL-terminated path that outlives the call.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o644) }, 0);
    base
}

/// One client's `create` runs against one daemon, each in a fresh tree.
/// Paths of the tree are written `<root>`; `{ROOT}` in an argument is
/// expanded to it.
fn run_creates(
    client: &Path,
    daemon: &Path,
    directory: &Path,
    template: &Path,
    options: &[&str],
    cases: &[Vec<&str>],
) -> Vec<Observed> {
    let base = input_tree(directory, template);
    let running = Daemon::start_with(daemon, &base, options, &directory.join("pid"));
    run_through(client, &running, directory, cases)
}

/// Runs each case with `client` in `<directory>/b` through `running`.
fn run_through(
    client: &Path,
    running: &Daemon,
    directory: &Path,
    cases: &[Vec<&str>],
) -> Vec<Observed> {
    let root = directory.to_string_lossy().into_owned();
    let side = Side {
        program: client.to_owned(),
        directory: directory.join("b"),
    };
    cases
        .iter()
        .map(|args| {
            let mut args: Vec<String> = args
                .iter()
                .map(|arg| arg.replace("{ROOT}", &root))
                .collect();
            args.extend(["--daemon".to_owned(), running.address.clone()]);
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let observed = side.run(&args, &[], None);
            let mask = |text: String| {
                text.replace("<dir>", &format!("{root}/b"))
                    .replace(&root, "<root>")
            };
            // Rondi's daemon keeps its own lock file in the base directory.
            let mut files = observed.files;
            files.remove(".rondi.lock");
            Observed {
                stdout: mask(observed.stdout),
                stderr: mask(observed.stderr),
                files,
                ..observed
            }
        })
        .collect()
}

// Compatibility: `create --source`/`--template` through rrdcached resolve
// relative names below the daemon's base directory, report missing or
// invalid inputs as the local command does (rrdcached.md RC-80).
// Provenance: black-box compatibility test.
// Rondi policy: under -B the inputs are confined like the new file, and a
// FIFO is refused instead of blocking the request.
#[test]
fn create_inputs_through_rrdcached_match_rrdtool() {
    if !available(true) {
        return;
    }
    let temporary = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(temporary.path()).unwrap();
    let template = root.join("template");
    fixture(&template);
    let rondi_daemon = rondi_alias(&root, "rrdcached");
    let clients = [PathBuf::from("rrdtool"), rondi_alias(&root, "rrdtool")];
    let definitions = ["DS:x:GAUGE:120:U:U", "RRA:AVERAGE:0.5:1:5"];
    let with_definitions = |words: &[&'static str]| -> Vec<&'static str> {
        let mut args = vec!["create"];
        args.extend_from_slice(words);
        args.extend_from_slice(&definitions);
        args
    };
    let shared = vec![
        with_definitions(&["n1.rrd", "--source", "a.rrd"]),
        vec!["create", "n2.rrd", "--template", "a.rrd"],
        vec![
            "create",
            "n3.rrd",
            "--template",
            "a.rrd",
            "--source",
            "sub/d.rrd",
            "--source",
            "a.rrd",
            "--step",
            "30",
            "DS:y:GAUGE:120:U:U",
        ],
        with_definitions(&["n4.rrd", "--source", "missing.rrd"]),
        vec!["create", "n5.rrd", "--template", "missing.rrd"],
        with_definitions(&[
            "n6.rrd",
            "--source",
            "missing.rrd",
            "--template",
            "other.rrd",
        ]),
        with_definitions(&["a.rrd", "-O", "--source", "sub/d.rrd"]),
        with_definitions(&[
            "sub/d.rrd",
            "--source",
            "sub/d.rrd",
            "--start",
            "1000000060",
        ]),
        with_definitions(&["n7.rrd", "--source", "{ROOT}/b/a.rrd"]),
    ];
    let escapes = [
        with_definitions(&["e1.rrd", "--source", "../outside.rrd"]),
        with_definitions(&["e2.rrd", "--source", "{ROOT}/outside.rrd"]),
        with_definitions(&["e3.rrd", "--source", "escape.rrd"]),
        vec!["create", "e4.rrd", "--template", "link.rrd"],
        vec!["create", "e5.rrd", "--template", "sub/../a.rrd"],
    ];
    // The client checks a source itself (create.md CR-72), so only the
    // template reaches the daemon.
    let fifo = vec![vec!["create", "f.rrd", "--template", "fifo.rrd"]];

    for (label, options) in [("u", &[][..]), ("B", &["-B"][..])] {
        let confined = !options.is_empty();
        // Rondi's daemon refuses to run as root unconfined (a Rondi
        // policy), so a root test run compares only the confined daemons.
        // SAFETY: geteuid has no preconditions.
        if !confined && unsafe { libc::geteuid() } == 0 {
            continue;
        }
        let mut cases = shared.clone();
        if !confined {
            cases.extend(escapes.iter().cloned());
        }
        for (index, client) in clients.iter().enumerate() {
            let expected = run_creates(
                client,
                Path::new("rrdcached"),
                &root.join(format!("{label}{index}r")),
                &template,
                options,
                &cases,
            );
            let actual = run_creates(
                client,
                &rondi_daemon,
                &root.join(format!("{label}{index}o")),
                &template,
                options,
                &cases,
            );
            for ((args, actual), expected) in cases.iter().zip(actual).zip(expected) {
                assert_eq!(actual, expected, "{label} client={client:?} args={args:?}");
            }

            // Upstream hangs on a FIFO; only Rondi's answer is checked.
            let mut rondi_only = fifo.clone();
            if confined {
                rondi_only.extend(escapes.iter().cloned());
            }
            let observed = run_creates(
                client,
                &rondi_daemon,
                &root.join(format!("{label}{index}x")),
                &template,
                options,
                &rondi_only,
            );
            for (args, observed) in rondi_only.iter().zip(observed) {
                let name = args[1];
                let expected = if name == "f.rrd" {
                    "Cannot open template RRD fifo.rrd".to_owned()
                } else {
                    let input = args[3].replace("{ROOT}", "<root>");
                    let joined = if input.starts_with('/') || input.starts_with('<') {
                        input
                    } else {
                        format!("<root>/b/{input}")
                    };
                    format!("{joined}: Permission denied")
                };
                assert_eq!(observed.status, Some(1), "{label} {args:?}");
                assert!(
                    observed.stderr.contains(&expected),
                    "{label} {args:?}: {}",
                    observed.stderr
                );
                assert!(
                    !observed.files.contains_key(name),
                    "{label} {args:?} created {name}"
                );
            }
        }
    }
}

/// The daemon's reply to one request line, read until it closes the
/// connection after `QUIT`.
fn daemon_answer(daemon: &Daemon, request: &str) -> String {
    use std::io::Read;
    let path = daemon.address.strip_prefix("unix:").unwrap();
    let mut stream = std::os::unix::net::UnixStream::connect(path).unwrap();
    stream.set_read_timeout(Some(common::io_timeout())).unwrap();
    stream
        .write_all(format!("{request}\nQUIT\n").as_bytes())
        .unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    reply
}

/// What a client and a daemon leave after `create` runs whose sources and
/// templates have values pending in the daemon.
#[derive(Debug, PartialEq)]
struct PendingInputs {
    runs: Vec<Observed>,
    /// The `PENDING` reply for each input file.
    pending: Vec<String>,
    flushes_received: u64,
}

/// The input files of [`pending_inputs`], each with three values pending.
const PENDING_INPUTS: [&str; 6] = ["s.rrd", "t.rrd", "r.rrd", "q.rrd", "o.rrd", "e.rrd"];

fn pending_inputs(
    client: &Path,
    daemon: &Path,
    directory: &Path,
    options: &[&str],
) -> PendingInputs {
    let base = directory.join("b");
    std::fs::create_dir_all(&base).unwrap();
    let running = Daemon::start_with(daemon, &base, options, &directory.join("pid"));
    const DEFINITIONS: [&str; 2] = ["DS:a:GAUGE:120:0:U", "RRA:AVERAGE:0.5:1:10"];
    const AT: [&str; 4] = ["--start", "1300000200", "--step", "60"];
    let mut cases = Vec::new();
    for name in PENDING_INPUTS.into_iter().chain(["x.rrd"]) {
        let mut create = vec!["create", name, "--start", "1299999999", "--step", "60"];
        create.extend(DEFINITIONS);
        cases.push(create);
    }
    for name in PENDING_INPUTS {
        cases.push(vec![
            "update",
            name,
            "1300000000:10",
            "1300000060:30",
            "1300000120:50",
        ]);
    }
    let filled = |name: &'static str, words: &[&'static str]| {
        let mut args = vec!["create", name];
        args.extend(AT);
        args.extend_from_slice(words);
        args
    };
    cases.extend([
        // Named by their cache entry: written, then read.
        filled(
            "b1.rrd",
            &["--source", "{ROOT}/b/s.rrd", DEFINITIONS[0], DEFINITIONS[1]],
        ),
        vec!["create", "b2.rrd", "--template", "{ROOT}/b/t.rrd"],
        // Relative names are no entry's name: read as they are on disk.
        filled(
            "b3.rrd",
            &["--source", "r.rrd", DEFINITIONS[0], DEFINITIONS[1]],
        ),
        vec!["create", "b4.rrd", "--template", "q.rrd"],
        // Requests that fail after the option was read.
        filled(
            "x.rrd",
            &[
                "--no-overwrite",
                "--source",
                "{ROOT}/b/o.rrd",
                DEFINITIONS[0],
                DEFINITIONS[1],
            ],
        ),
        filled("b5.rrd", &["--source", "{ROOT}/b/e.rrd", "DS:bad"]),
    ]);
    let runs = run_through(client, &running, directory, &cases);
    let pending = PENDING_INPUTS
        .iter()
        .map(|name| daemon_answer(&running, &format!("PENDING {name}")))
        .collect();
    let flushes_received = daemon_stat(&running, "FlushesReceived");
    PendingInputs {
        runs,
        pending,
        flushes_received,
    }
}

// Compatibility: `create --source` and `--template` send one `create`
// request and no flush (cli.md CLI-86); rrdcached writes the values pending
// for an input named by its cache entry, the absolute path, when it reads
// the option, also when the request then fails, and leaves those of a
// relative name pending (rrdcached.md RC-83).
// Provenance: black-box compatibility test.
#[test]
fn create_inputs_pending_in_the_daemon_match_rrdtool() {
    if !available(true) {
        return;
    }
    let temporary = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(temporary.path()).unwrap();
    let rondi_daemon = rondi_alias(&root, "rrdcached");
    let clients = [PathBuf::from("rrdtool"), rondi_alias(&root, "rrdtool")];
    for (label, options) in [("u", &[][..]), ("B", &["-B"][..])] {
        // Rondi's daemon refuses to run as root unconfined (a Rondi
        // policy), so a root test run compares only the confined daemons.
        // SAFETY: geteuid has no preconditions.
        if options.is_empty() && unsafe { libc::geteuid() } == 0 {
            continue;
        }
        let reference = pending_inputs(
            &clients[0],
            Path::new("rrdcached"),
            &root.join(format!("{label}r")),
            options,
        );
        let written = "0 updates pending\n";
        let kept = "3 updates pending\n1300000000:10\n1300000060:30\n1300000120:50\n";
        assert_eq!(
            reference.pending,
            [written, written, kept, kept, written, written],
            "{label}"
        );
        assert_eq!(reference.flushes_received, 0, "{label}");
        let known = |observed: &PendingInputs, name: &str| {
            let bytes = &observed.runs.last().unwrap().files[name];
            // The archive follows the header as ten rows of one value,
            // oldest first once masked.
            let (values, _) = bytes[bytes.len() - 80..].as_chunks::<8>();
            values
                .iter()
                .filter(|value| !f64::from_le_bytes(**value).is_nan())
                .count()
        };
        assert_eq!(known(&reference, "b1.rrd"), 1, "{label}");
        assert_eq!(known(&reference, "b3.rrd"), 0, "{label}");
        for (index, client) in clients.iter().enumerate() {
            for (side, daemon) in [Path::new("rrdcached"), &rondi_daemon].iter().enumerate() {
                let observed = pending_inputs(
                    client,
                    daemon,
                    &root.join(format!("{label}{index}{side}")),
                    options,
                );
                assert_eq!(
                    observed, reference,
                    "{label} client={client:?} daemon={daemon:?}"
                );
            }
        }
    }
}

/// A counter from the daemon's STATS reply.
fn daemon_stat(daemon: &Daemon, name: &str) -> u64 {
    use std::io::{BufRead, BufReader};
    let path = daemon.address.strip_prefix("unix:").unwrap();
    let mut stream = std::os::unix::net::UnixStream::connect(path).unwrap();
    stream.write_all(b"STATS\n").unwrap();
    let mut reader = BufReader::new(stream);
    let mut status = String::new();
    reader.read_line(&mut status).unwrap();
    let count: usize = status.split(' ').next().unwrap().parse().unwrap();
    let prefix = format!("{name}: ");
    let mut value = None;
    for _ in 0..count {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if let Some(number) = line.trim_end().strip_prefix(&prefix) {
            value = Some(number.parse().unwrap());
        }
    }
    value.unwrap()
}

/// `graph`, `graphv` and `xport` read every DEF with one FETCH through a
/// daemon that still holds updates, and never FLUSH (graph.md GR-37,
/// GR-115).
#[test]
fn graphs_fetch_through_the_daemon_like_rrdtool() {
    if !available(true) {
        return;
    }
    let temporary = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(temporary.path()).unwrap();
    let template = root.join("template");
    fixture(&template);
    let base = root.join("live");
    std::fs::create_dir_all(&base).unwrap();
    // Updates stay queued in the daemon until a FETCH writes them.
    let daemon = Daemon::start(&base, &["-w", "3600"]);
    let window = ["-s", "1000000000", "-e", "1000000300"];
    let cases: Vec<Vec<&str>> = vec![
        vec!["xport", "--step", "60", "DEF:x=a.rrd:x:AVERAGE", "XPORT:x"],
        vec![
            "xport",
            "--step",
            "120",
            "DEF:x=a.rrd:x:AVERAGE",
            "DEF:y=a.rrd:x:MAX:reduce=MAX",
            "XPORT:x",
            "XPORT:y",
        ],
        // The second DEF reuses the first one's fetch (GR-98).
        vec![
            "xport",
            "--step",
            "60",
            "DEF:x=a.rrd:x:AVERAGE",
            "DEF:y=a.rrd:x:AVERAGE",
            "CDEF:z=x,y,+",
            "XPORT:z",
        ],
        vec![
            "graphv",
            "/dev/null",
            "DEF:x=a.rrd:x:AVERAGE",
            "DEF:m=sub/b.rrd:x:MAX:step=60",
            "VDEF:v=x,AVERAGE",
            "VDEF:w=m,MAXIMUM",
            "PRINT:v:%lf",
            "PRINT:w:%lf",
        ],
        vec![
            "graph",
            "out.png",
            "DEF:x=a.rrd:x:AVERAGE",
            "LINE1:x#ff0000",
            "VDEF:v=x,LAST",
            "PRINT:v:%lf",
        ],
        // Errors the daemon answers, a path the client cannot translate and
        // a missing data source.
        vec!["xport", "DEF:x=missing.rrd:x:AVERAGE", "XPORT:x"],
        vec!["xport", "DEF:x=nodir/a.rrd:x:AVERAGE", "XPORT:x"],
        vec!["xport", "DEF:x=a.rrd:nope:AVERAGE", "XPORT:x"],
        // -Z reads unknown values instead.
        vec![
            "graphv",
            "/dev/null",
            "-Z",
            "DEF:x=missing.rrd:x:AVERAGE",
            "DEF:y=a.rrd:x:AVERAGE",
            "VDEF:v=y,AVERAGE",
            "PRINT:v:%lf",
        ],
        // A later DEF that its daemon answers clears the error of an
        // unreachable one.
        vec![
            "graphv",
            "/dev/null",
            "DEF:x=a.rrd:x:AVERAGE:daemon=/nonexistent/rondi.sock",
            "DEF:y=a.rrd:x:MAX",
            "VDEF:v=x,AVERAGE",
            "PRINT:v:%lf",
        ],
    ];
    for (index, args) in cases.iter().enumerate() {
        let case = base.join(format!("case-{index}"));
        let [upstream, rondi] = sides(&case, &template);
        let rondi = Side {
            program: rondi_alias(&case, "rrdtool"),
            ..rondi
        };
        let mut args = args.clone();
        args.splice(2.min(args.len())..2.min(args.len()), window);
        args.extend(["--daemon", daemon.address.as_str()]);
        let mut observed = Vec::new();
        for side in [&upstream, &rondi] {
            let queued = side.run(
                &[
                    "update",
                    "a.rrd",
                    "1000000180:3",
                    "1000000240:4",
                    "--daemon",
                    &daemon.address,
                ],
                &[],
                None,
            );
            assert_eq!(queued.status, Some(0), "{queued:?}");
            let mut result = side.run(&args, &[], None);
            result.stdout = result.stdout.replace(&daemon.address, "<daemon>");
            result.stderr = result.stderr.replace(&daemon.address, "<daemon>");
            // The PNG bytes differ (RD-006).
            result.files.remove("out.png");
            observed.push(result);
        }
        assert_eq!(observed[1], observed[0], "args={args:?}");
    }
    assert_eq!(daemon_stat(&daemon, "FlushesReceived"), 0);
}

/// A daemon that answers every request line with `reply`, for replies a
/// real rrdcached never sends.
fn scripted_daemon(socket: &Path, reply: &'static [u8]) {
    use std::io::{BufRead, BufReader};
    let listener = std::os::unix::net::UnixListener::bind(socket).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = Vec::new();
            while reader
                .read_until(b'\n', &mut line)
                .is_ok_and(|read| read > 0)
            {
                if stream.write_all(reply).is_err() {
                    break;
                }
                line.clear();
            }
        }
    });
}

/// `graph` and `xport` read scripted FETCH replies as RRDtool does: a
/// refusal's bytes are printed as sent, a reply without rows is refused,
/// and a Start that is not a multiple of the step keeps PRINT's values
/// (graph.md GR-115).
#[test]
fn graphs_read_scripted_replies_like_rrdtool() {
    if !available(false) {
        return;
    }
    let temporary = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(temporary.path()).unwrap();
    let alias = rondi_alias(&root, "rrdtool");
    let replies: [&'static [u8]; 4] = [
        b"-1 bad \xff name\n",
        b"7 Success\nFlush\xffVersion: 1\nStart: 1000000000\nEnd: 1000000300\nStep: 300\nDSCount: 1\nDSName: y\n1: 4\n",
        b"6 Success\nFlushVersion: 1\nStart: 1000000000\nEnd: 1000000300\nStep: 1000\nDSCount: 1\nDSName: y\n",
        b"11 Success\nFlushVersion: 1\nStart: 1000000000\nEnd: 1000000300\nStep: 60\nDSCount: 1\nDSName: y\n1: 1\n2: 3\n3: 5\n4: 7\n5: 9\n",
    ];
    for (index, reply) in replies.into_iter().enumerate() {
        let socket = root.join(format!("{index}.sock"));
        scripted_daemon(&socket, reply);
        let address = format!("unix:{}", socket.display());
        let window = ["--start", "1000000000", "--end", "1000000300"];
        let cases: [Vec<&str>; 2] = [
            [
                &["xport", "--step", "60"][..],
                &window,
                &["DEF:v=a.rrd:y:AVERAGE", "XPORT:v"],
            ]
            .concat(),
            [
                &["graph", "/dev/null"][..],
                &window,
                &[
                    "DEF:v=a.rrd:y:AVERAGE",
                    "PRINT:v:AVERAGE:%lf",
                    "VDEF:f=v,FIRST",
                    "PRINT:f:%s:strftime",
                ],
            ]
            .concat(),
        ];
        for mut args in cases {
            args.extend(["--daemon", address.as_str()]);
            let run = |program: &Path| {
                Command::new(program)
                    .current_dir(&root)
                    .args(&args)
                    .env("LC_ALL", "C")
                    .env("TZ", "UTC")
                    .env_remove("RRDCACHED_ADDRESS")
                    .output()
                    .unwrap()
            };
            let expected = run(Path::new("rrdtool"));
            let actual = run(&alias);
            assert_eq!(
                (actual.status.code(), &actual.stdout, &actual.stderr),
                (expected.status.code(), &expected.stdout, &expected.stderr),
                "reply={:?} args={args:?}",
                String::from_utf8_lossy(reply)
            );
        }
    }
}
