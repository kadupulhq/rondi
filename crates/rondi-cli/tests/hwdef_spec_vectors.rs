#![cfg(unix)]
//! DEFs on Holt-Winters archives in `xport`, `graph` and `graphv`: frozen
//! vectors and a live rrdcached differential. The behavior is specified in
//! docs/compatibility/graph.md GR-116 to GR-123; the vectors under
//! tests/data/hwdef were recorded from RRDtool 1.11.0 by
//! `scripts/gen-create-resize-vectors.py write --suite hwdef`, with the
//! Linux differences in `expected/hwdef.linux-<arch>.vectors`.
//! With an RRDtool 1.11.0 oracle on PATH, or always under
//! RONDI_REQUIRE_ORACLE=1, the cases also run live against it.

mod common;
#[path = "spec_vectors/mod.rs"]
mod spec_vectors;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use spec_vectors::{Expect, Suite};

fn suite() -> Suite {
    Suite::new("hwdef", false)
}

/// Every rule of GR-116 to GR-123 and every command has a case.
#[test]
fn hwdef_vectors_cover_the_specification() {
    let suite = suite();
    let cases = suite.cases();
    let vectors = suite.vectors();
    let mut ids = std::collections::BTreeSet::new();
    for case in &cases {
        assert!(ids.insert(&case.id), "duplicate id {}", case.id);
        assert!(vectors.contains_key(&case.id), "no vector for {}", case.id);
        // Only the archives of 0 rows (OP-9, ID-006) may differ.
        if case.expect != Expect::Same {
            assert!(
                case.args.iter().any(|arg| arg.contains("z0.rrd")),
                "{}: only 0-row archives may diverge",
                case.id
            );
        }
    }
    for command in ["xport", "graph", "graphv", "fetch"] {
        assert!(
            cases.iter().any(|case| case.args[0] == command),
            "no case runs {command}"
        );
    }
    let joined: Vec<String> = cases.iter().map(|case| case.args.join(" ")).collect();
    for needle in [
        ":HWPREDICT",
        ":MHWPREDICT",
        ":SEASONAL",
        ":DEVSEASONAL",
        ":DEVPREDICT",
        ":FAILURES",
        "reduce=FAILURES",
        "debug=1",
        "cf=DEVPREDICT",
        "-Z",
        "hw2.rrd",
        "early.rrd",
        "bad.rrd",
        "bad2.rrd",
        "pB.rrd",
        "l9.rrd",
        "z0.rrd",
        "--json",
        "CSV",
    ] {
        assert!(
            joined.iter().any(|args| args.contains(needle)),
            "no case uses {needle}"
        );
    }
}

#[test]
fn rondi_matches_frozen_hwdef_vectors() {
    spec_vectors::replay_rondi(&suite());
}

#[test]
fn rrdtool_reproduces_hwdef_vectors_and_rondi_matches_it() {
    if Command::new("rrdtool").arg("--version").output().is_err() {
        common::skipped("skipping live Holt-Winters DEF vectors: rrdtool is not installed".into());
        return;
    }
    common::require_oracle();
    spec_vectors::replay_oracle(&suite());
}

/// A foreground rrdcached serving `base`, stopped when dropped.
struct Daemon {
    child: Child,
    address: String,
}

impl Daemon {
    fn start(program: &Path, base: &Path) -> Self {
        let socket = base.join("s.sock");
        let child = Command::new(program)
            .current_dir(base)
            .args(["-g", "-B", "-w", "3600", "-f", "7200", "-z", "1"])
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
        let mut daemon = Self {
            child,
            address: format!("unix:{}", socket.display()),
        };
        let deadline = Instant::now() + common::io_timeout();
        while std::os::unix::net::UnixStream::connect(&socket).is_err() {
            assert!(
                daemon.child.try_wait().unwrap().is_none(),
                "{} exited before binding",
                program.display()
            );
            assert!(Instant::now() < deadline, "rrdcached did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        daemon
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A directory with the vector inputs, its daemon and the client to use.
struct Side {
    dir: PathBuf,
    daemon: Daemon,
}

impl Side {
    fn new(root: &Path, name: &str, daemon: &Path) -> Self {
        let dir = root.join(name);
        std::fs::create_dir(&dir).unwrap();
        let inputs = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/hwdef/inputs");
        for file in ["hw", "hw2", "bad", "bad3", "z0"] {
            std::fs::copy(
                inputs.join(format!("{file}.rrd")),
                dir.join(format!("{file}.rrd")),
            )
            .unwrap();
        }
        let dir = std::fs::canonicalize(dir).unwrap();
        let daemon = Daemon::start(daemon, &dir);
        Self { dir, daemon }
    }

    /// Runs `client` with `args`, `@` standing for this side's directory,
    /// through this side's daemon: with `--daemon`, or, when an argument
    /// holds `{daemon}`, only in the DEFs whose `daemon=` names it; returns
    /// (status, stdout, stderr) with the directory and the address masked.
    fn run(&self, client: &Path, args: &[&str]) -> (Option<i32>, String, String) {
        let dir = self.dir.display().to_string();
        let escaped = self.daemon.address.replace(':', "\\:");
        let per_def = args.iter().any(|arg| arg.contains("{daemon}"));
        let global = if per_def {
            Vec::new()
        } else {
            vec!["--daemon", self.daemon.address.as_str()]
        };
        let output = Command::new(client)
            .args(
                args.iter()
                    .map(|arg| arg.replace('@', &dir).replace("{daemon}", &escaped)),
            )
            .args(global)
            .current_dir(&self.dir)
            .env("TZ", "UTC")
            .env("LC_ALL", "C")
            .env_remove("RRDCACHED_ADDRESS")
            .output()
            .unwrap();
        let mask = |bytes: &[u8]| {
            String::from_utf8_lossy(bytes)
                .replace(&self.daemon.address, "<daemon>")
                .replace(&dir, "<dir>")
        };
        (
            output.status.code(),
            mask(&output.stdout),
            mask(&output.stderr),
        )
    }
}

fn oracle_daemon() -> bool {
    if Command::new("rrdtool").arg("--version").output().is_err() {
        common::skipped(
            "skipping Holt-Winters DEFs through rrdcached: rrdtool is not installed".into(),
        );
        return false;
    }
    common::require_oracle();
    let found = Command::new("rrdcached")
        .arg("-h")
        .output()
        .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains("1.11.0"));
    if !found {
        common::skipped(
            "skipping Holt-Winters DEFs through rrdcached: rrdcached 1.11.0 is not on PATH".into(),
        );
    }
    found
}

/// GR-123: through rrdcached a DEF sends its Holt-Winters CF, the daemon
/// answers with its finest archive of that CF whatever the DEF's `step=`,
/// and the client reduces the rows. Run with RRDtool's client and daemon,
/// Rondi's client and daemon, and Rondi's client against RRDtool's daemon.
#[test]
fn hw_defs_through_rrdcached_match_rrdtool() {
    if !oracle_daemon() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let rondi = bin.join("rrdtool");
    let rondi_daemon = bin.join("rrdcached");
    for alias in [&rondi, &rondi_daemon] {
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rondi"), alias).unwrap();
    }
    let rrdtool = PathBuf::from("rrdtool");
    let upstream = Side::new(temp.path(), "up", Path::new("rrdcached"));
    let native = Side::new(temp.path(), "ro", &rondi_daemon);
    let w = ["-s", "1000004700", "-e", "1000004800"];
    let cases: Vec<Vec<&str>> = vec![
        vec![
            "xport",
            "-s",
            "1000014000",
            "-e",
            "1000014900",
            "DEF:a=@/hw2.rrd:x:HWPREDICT:step=300",
            "XPORT:a",
        ],
        vec![
            "xport",
            "-s",
            "1000014000",
            "-e",
            "1000014900",
            "DEF:a=@/hw2.rrd:x:HWPREDICT",
            "XPORT:a",
        ],
        vec![
            "xport",
            "-s",
            "1000003900",
            "-e",
            "1000004800",
            "DEF:a=@/hw.rrd:x:FAILURES:step=420",
            "XPORT:a",
        ],
        vec![
            "xport",
            "-s",
            "1000003900",
            "-e",
            "1000004800",
            "DEF:a=@/hw.rrd:x:FAILURES:step=420:reduce=AVERAGE",
            "XPORT:a",
        ],
        vec![
            "xport",
            "-s",
            "1000004000",
            "-e",
            "1000004800",
            "DEF:a=@/hw.rrd:x:SEASONAL:step=300",
            "XPORT:a",
        ],
        vec![
            "xport",
            w[0],
            w[1],
            w[2],
            w[3],
            "DEF:a=@/hw.rrd:x:MHWPREDICT",
            "XPORT:a",
        ],
        vec![
            "xport",
            w[0],
            w[1],
            w[2],
            w[3],
            "DEF:a=@/hw.rrd:x:seasonal",
            "XPORT:a",
        ],
        vec![
            "xport",
            w[0],
            w[1],
            w[2],
            w[3],
            "DEF:a=@/hw.rrd:x:DEVPREDICT:reduce=FAILURES:debug=1",
            "XPORT:a",
        ],
        vec![
            "graphv",
            "/dev/null",
            "-Z",
            w[0],
            w[1],
            w[2],
            w[3],
            "DEF:a=@/hw.rrd:x:MHWPREDICT",
            "VDEF:m=a,AVERAGE",
            "PRINT:m:%lf",
        ],
        vec![
            "graphv",
            "/dev/null",
            w[0],
            w[1],
            w[2],
            w[3],
            "DEF:a=@/hw.rrd:x:DEVSEASONAL",
            "VDEF:m=a,MAXIMUM",
            "PRINT:m:%lf",
            "LINE1:a#ff0000",
        ],
        // A crafted archive name is not reported through the daemon.
        vec![
            "xport",
            w[0],
            w[1],
            w[2],
            w[3],
            "DEF:a=@/bad.rrd:x:SEASONAL",
            "XPORT:a",
        ],
        vec![
            "xport",
            w[0],
            w[1],
            w[2],
            w[3],
            "DEF:a=@/bad3.rrd:x:SEASONAL",
            "XPORT:a",
        ],
        // A DEF its daemon answers, or under -Z one the daemon refuses,
        // clears the error a local read of a crafted file left set.
        vec![
            "xport",
            w[0],
            w[1],
            w[2],
            w[3],
            "DEF:a=@/bad.rrd:x:SEASONAL",
            "DEF:b=@/hw.rrd:x:SEASONAL:daemon={daemon}",
            "XPORT:a",
        ],
        vec![
            "xport",
            w[0],
            w[1],
            w[2],
            w[3],
            "DEF:b=@/hw.rrd:x:SEASONAL:daemon={daemon}",
            "DEF:a=@/bad.rrd:x:SEASONAL",
            "XPORT:a",
        ],
        vec![
            "graphv",
            "/dev/null",
            "-Z",
            w[0],
            w[1],
            w[2],
            w[3],
            "DEF:a=@/bad.rrd:x:SEASONAL",
            "DEF:b=@/hw.rrd:x:MHWPREDICT:daemon={daemon}",
            "PRINT:a:AVERAGE:%lf",
        ],
        // A 0-row archive outside the window.
        vec![
            "xport",
            "-s",
            "1000000100",
            "-e",
            "1000000300",
            "DEF:a=@/z0.rrd:x:SEASONAL",
            "XPORT:a",
        ],
    ];
    let mut failures = Vec::new();
    for args in &cases {
        let expected = upstream.run(&rrdtool, args);
        for (who, side) in [
            ("rondi", &native),
            ("rondi client, rrdtool daemon", &upstream),
        ] {
            let actual = side.run(&rondi, args);
            if actual != expected {
                failures.push(format!(
                    "{who} {args:?}:\n  got  {actual:?}\n  want {expected:?}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// GR-123, ID-006: Rondi's daemon refuses a FETCH whose window holds the
/// last update of a file with a selected archive of 0 rows, which RRDtool
/// cannot answer safely on every platform, and keeps serving.
#[test]
fn rondi_rrdcached_refuses_zero_row_hw_fetch_and_keeps_serving() {
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let rondi = bin.join("rrdtool");
    let rondi_daemon = bin.join("rrdcached");
    for alias in [&rondi, &rondi_daemon] {
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rondi"), alias).unwrap();
    }
    let side = Side::new(temp.path(), "ro", &rondi_daemon);
    let (status, stdout, stderr) = side.run(
        &rondi,
        &[
            "xport",
            "-s",
            "999999000",
            "-e",
            "1000000300",
            "DEF:a=@/z0.rrd:x:FAILURES",
            "XPORT:a",
        ],
    );
    assert_eq!(status, Some(1), "{stdout}{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(
        stderr.starts_with("ERROR: rrdcached@<daemon>: ") && stderr.contains("row_cnt is zero"),
        "{stderr}"
    );
    let (status, stdout, _) = side.run(
        &rondi,
        &[
            "xport",
            "-s",
            "1000004700",
            "-e",
            "1000004800",
            "DEF:a=@/hw.rrd:x:FAILURES",
            "XPORT:a",
        ],
    );
    assert_eq!(status, Some(0));
    assert!(stdout.contains("<v>0.0000000000e+00</v>"), "{stdout}");
}
