#![cfg(unix)]
//! Request-level differential tests of the rrdcached line protocol: each
//! session runs on its own connection against upstream rrdcached and against
//! the Rondi alias, started with the same options on identical fixtures.

#[macro_use]
mod common;

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Work {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Work {
    /// None when the oracle is missing and skipping is allowed.
    fn new() -> Option<Self> {
        let available = ["rrdcached", "rrdtool"].iter().all(|tool| {
            Command::new(tool)
                .arg("--version")
                .output()
                .is_ok_and(|output| output.status.success())
        });
        if !available {
            oracle_skip!(
                "skipping rrdcached protocol differential: upstream tools are not installed"
            );
            return None;
        }
        common::require_oracle();
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let created = Command::new("rrdtool")
            .arg("create")
            .arg(root.join("baseline.rrd"))
            .args(["--start", "1000000000", "--step", "300"])
            .args(["DS:x:GAUGE:600:U:U", "DS:y:COUNTER:600:0:U"])
            .args(["RRA:AVERAGE:0.5:1:10", "RRA:MAX:0.5:2:10"])
            .output()
            .unwrap();
        assert!(created.status.success(), "{created:?}");
        // A Holt-Winters file with learned state, for TUNE (HW-30 to HW-35).
        let hw = root.join("hwbase.rrd");
        let created = Command::new("rrdtool")
            .arg("create")
            .arg(&hw)
            .args(["--start", "1000000000", "--step", "10"])
            .args(["DS:x:GAUGE:20:U:U", "DS:y:GAUGE:20:U:U"])
            .args(["RRA:AVERAGE:0.5:1:5", "RRA:HWPREDICT:20:0.1:0.01:5"])
            .output()
            .unwrap();
        assert!(created.status.success(), "{created:?}");
        let updates: Vec<String> = (1..=30)
            .map(|i| format!("{}:{}:{}", 1_000_000_000 + 10 * i, i % 5 * 10 + i, 3 * i))
            .collect();
        let updated = Command::new("rrdtool")
            .arg("update")
            .arg(&hw)
            .args(&updates)
            .output()
            .unwrap();
        assert!(updated.status.success(), "{updated:?}");
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rondi"), root.join("rrdcached")).unwrap();
        Some(Self { _temp: temp, root })
    }

    fn base(&self) -> PathBuf {
        self.root.join("b")
    }

    /// `b/a.rrd`, `b/sub/d.rrd`, `b/sub/deep/f.rrd`, a directory named
    /// `b/dir.rrd`, and a fresh socket path.
    fn reset(&self) {
        let base = self.base();
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("sub/deep")).unwrap();
        std::fs::create_dir_all(base.join("dir.rrd")).unwrap();
        for name in ["a.rrd", "sub/d.rrd", "sub/deep/f.rrd"] {
            std::fs::copy(self.root.join("baseline.rrd"), base.join(name)).unwrap();
        }
        std::fs::copy(self.root.join("hwbase.rrd"), base.join("hw.rrd")).unwrap();
        let _ = std::fs::remove_file(self.root.join("s.sock"));
    }

    /// Upstream (`rondi == false`) or Rondi rrdcached on `-b b`. Under root
    /// both run as nobody, as the daemon-spawning tests in CI must.
    fn start(&self, rondi: bool, options: &[&str]) -> Daemon {
        let program: PathBuf = if rondi {
            self.root.join("rrdcached")
        } else {
            "rrdcached".into()
        };
        let mut command = Command::new(program);
        if unsafe { libc::geteuid() } == 0 {
            use std::os::unix::process::CommandExt;
            fn own(path: &Path) {
                let metadata = std::fs::symlink_metadata(path).unwrap();
                std::os::unix::fs::lchown(path, Some(65534), Some(65534)).unwrap();
                if metadata.is_dir() {
                    for entry in std::fs::read_dir(path).unwrap() {
                        own(&entry.unwrap().path());
                    }
                }
            }
            own(&self.root);
            command.uid(65534).gid(65534);
        }
        let socket = self.root.join("s.sock");
        let mut child = command
            .arg("-g")
            .arg("-p")
            .arg(self.root.join("rrdcached.pid"))
            .arg("-b")
            .arg(self.base())
            .args(["-w", "3600", "-f", "7200"])
            .args(options)
            .arg("-l")
            .arg(format!("unix:{}", socket.display()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(Daemon)
            .unwrap();
        let deadline = Instant::now() + common::io_timeout();
        while UnixStream::connect(&socket).is_err() {
            if let Some(status) = child.0.try_wait().unwrap() {
                panic!("rrdcached exited during startup: {status}");
            }
            assert!(Instant::now() < deadline, "rrdcached did not listen");
            std::thread::sleep(Duration::from_millis(20));
        }
        child
    }

    /// Sends `session` then QUIT on one connection and reads until the
    /// daemon closes it, so a daemon that closes first is visible.
    fn talk(&self, session: &[u8]) -> Vec<u8> {
        let mut stream = UnixStream::connect(self.root.join("s.sock")).unwrap();
        stream.set_read_timeout(Some(common::io_timeout())).unwrap();
        stream.write_all(session).unwrap();
        let _ = stream.write_all(b"QUIT\n");
        let mut reply = Vec::new();
        let _ = stream.read_to_end(&mut reply);
        reply
    }

    /// Each session on a fresh fixture and connection, upstream first.
    fn differential(&self, options: &[&str], sessions: &[&[u8]]) -> [Vec<String>; 2] {
        self.differential_with(options, sessions, |_| {})
    }

    /// [`Work::differential`] with `prepare` run on the base directory after
    /// each reset.
    fn differential_with(
        &self,
        options: &[&str],
        sessions: &[&[u8]],
        prepare: impl Fn(&Path),
    ) -> [Vec<String>; 2] {
        [false, true].map(|rondi| {
            self.reset();
            prepare(&self.base());
            let mut daemon = self.start(rondi, options);
            let replies = sessions
                .iter()
                .map(|session| {
                    format!(
                        "[{}]\n{}",
                        String::from_utf8_lossy(session),
                        String::from_utf8_lossy(&self.talk(session))
                    )
                })
                .collect();
            daemon.stop();
            replies
        })
    }
}

/// A running daemon. [`Daemon::stop`] ends it with SIGTERM; one that is
/// still running when dropped, after a failed assertion or a daemon that
/// ignored SIGTERM, is killed so no test leaves a daemon behind.
struct Daemon(Child);

impl Daemon {
    /// SIGTERM, then a bounded wait. Upstream rrdcached has been seen to spin
    /// and ignore SIGTERM after a TUNE on a version 0001 file, which would
    /// otherwise hang the test.
    fn stop(&mut self) {
        // SAFETY: the child is owned by this guard and not yet reaped.
        assert_eq!(
            unsafe { libc::kill(self.0.id() as libc::pid_t, libc::SIGTERM) },
            0
        );
        let deadline = Instant::now() + common::io_timeout();
        while self.0.try_wait().unwrap().is_none() {
            assert!(
                Instant::now() < deadline,
                "rrdcached did not exit after SIGTERM"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn assert_same(observed: &[Vec<String>; 2]) {
    for (upstream, rondi) in observed[0].iter().zip(&observed[1]) {
        assert_eq!(rondi, upstream);
    }
}

/// The two write counters of a `STATS` reply, and its other lines.
fn split_write_counters(reply: &str) -> (Vec<&str>, Vec<&str>) {
    reply.lines().partition(|line| {
        line.starts_with("UpdatesWritten: ") || line.starts_with("DataSetsWritten: ")
    })
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[test]
fn create_without_start_uses_ten_seconds_ago() {
    let Some(work) = Work::new() else { return };
    let before = now();
    let observed = work.differential(
        &[],
        &[b"CREATE n.rrd -s 1 DS:a:GAUGE:120:U:U RRA:AVERAGE:0.5:1:5\nLAST n.rrd\n"],
    );
    let after = now();
    for replies in &observed {
        let reply = &replies[0];
        let last = reply
            .strip_suffix('\n')
            .and_then(|reply| reply.rsplit_once("\n0 "))
            .and_then(|(head, last)| {
                head.ends_with("0 RRD created OK")
                    .then(|| last.parse::<i64>().ok())
                    .flatten()
            })
            .unwrap_or_else(|| panic!("unexpected reply {reply:?}"));
        assert!(
            (before - 10..=after - 10).contains(&last),
            "last update {last} outside {}..={}",
            before - 10,
            after - 10
        );
    }
}

#[test]
fn create_arguments_parse_like_rrdcached() {
    let Some(work) = Work::new() else { return };
    const D: &str = " DS:a:GAUGE:120:U:U RRA:AVERAGE:0.5:1:5";
    let sessions = [
        // atol values, prefix-matched options, and the -1 "now" sentinel.
        format!("CREATE n.rrd -b 1000000007 -s x{D}\nLAST n.rrd\n"),
        format!("CREATE n.rrd -b 1000000007 -s 5m{D}\nLAST n.rrd\n"),
        format!("CREATE n.rrd -b 1000000007 -s 60x{D}\nLAST n.rrd\n"),
        format!("CREATE n.rrd -b 1000000007 -s 0{D}\nLAST n.rrd\n"),
        format!("CREATE n.rrd -b 1000000007 -s -5{D}\n"),
        format!("CREATE n.rrd -b 1000000007x{D}\nLAST n.rrd\n"),
        format!("CREATE n.rrd -bogus 1000000007{D}\nLAST n.rrd\n"),
        format!("CREATE n.rrd -b 1000000007 -s 60 -step 120{D}\nLAST n.rrd\n"),
        format!("CREATE n.rrd -b 1000000007 -Ox{D}\nCREATE n.rrd -b 1000000007 -O{D}\n"),
        format!("CREATE n.rrd -b x{D}\n"),
        format!("CREATE n.rrd -b 100{D}\n"),
        format!("CREATE n.rrd -b 0{D}\n"),
        format!("CREATE n.rrd -b -5{D}\n"),
        format!("CREATE n.rrd -b 315359999{D}\n"),
        format!("CREATE n.rrd -b1000000000{D}\n"),
        format!("CREATE n.rrd -b -1{D}\n"),
        // Usage replies.
        format!("CREATE n.rrd --step 60{D}\n"),
        format!("CREATE n.rrd -z{D}\n"),
        format!("CREATE n.rrd -b 1000000000{D} junk\n"),
        format!("CREATE n.rrd -b  1000000000{D}\n"),
        "CREATE n.rrd -b 1000000000 -s\n".to_owned(),
        "CREATE n.rrd -b\n".to_owned(),
        "CREATE n.rrd -b 1000000000 -t\n".to_owned(),
        // RRDtool's create errors carry the RRD Error prefix.
        "CREATE n.rrd\n".to_owned(),
        "CREATE n.rrd DS:a:GAUGE:120:U:U\n".to_owned(),
        "CREATE n.rrd RRA:AVERAGE:0.5:1:5\n".to_owned(),
        "CREATE a.rrd -O\n".to_owned(),
        "CREATE n.rrd -b 1000000000 DS:a:BOGUS:1:2:3 RRA:AVERAGE:0.5:1:5\n".to_owned(),
        "CREATE n.rrd -b 1000000000 DS:a:GAUGE:120:U:U RRA:BOGUS:0.5:1:5\n".to_owned(),
        "CREATE n.rrd -b 1000000000 DS:a:GAUGE RRA:AVERAGE:0.5:1:5\n".to_owned(),
        "CREATE n.rrd -b 1000000000 DS:a:GAUGE:120:U:U RRA:AVERAGE:2:1:5\n".to_owned(),
        format!("CREATE n.rrd -b 1000000000 DS:a:GAUGE:120:U:U{D}\n"),
        format!("CREATE n.rrd -b 1000000000{D} RRA:\n"),
    ];
    let sessions = sessions.iter().map(String::as_bytes).collect::<Vec<_>>();
    let observed = work.differential(&["-B"], &sessions);
    assert!(observed[0][9].ends_with("\n-1 The first entry must be after 1980.\n"));
    assert!(
        observed[0][23]
            .ends_with("\n-1 RRD Error: you must define at least one Round Robin Archive\n")
    );
    assert_same(&observed);
}

#[test]
fn fetch_times_parse_like_rrdcached() {
    let Some(work) = Work::new() else { return };
    let sessions: [&[u8]; 12] = [
        b"FETCH a.rrd AVERAGE x 1000000600\n",
        b"FETCH a.rrd AVERAGE 1000000000 y\n",
        b"FETCH a.rrd BOGUS x\n",
        b"FETCH a.rrd AVERAGE 0x3B9ACA00 1000000600\n",
        b"FETCH a.rrd AVERAGE 1000000000abc 07346545000\n",
        b"FETCH a.rrd AVERAGE 99999999999999999999 1\n",
        b"FETCH a.rrd AVERAGE 1000000000 -99999999999999999999\n",
        b"FETCH a.rrd AVERAGE 1000000600 1000000000\n",
        b"FETCH a.rrd AVERAGE 1000000100 1000000000\n",
        b"FETCH a.rrd MAX 1000003000 1000000000\n",
        b"FETCHBIN a.rrd AVERAGE x\n",
        b"FETCHBIN a.rrd AVERAGE 1000000600 1000000000\n",
    ];
    let observed = work.differential(&["-B"], &sessions);
    assert!(
        observed[0][0]
            .ends_with("\n-1 Cannot parse start time `x': Only simple integers are allowed.\n")
    );
    assert!(observed[0][7].ends_with("\n-1 rrd_fetch_r failed: malloc fetch data area\n"));
    assert_same(&observed);

    // Without times the range is the last day before now, and values up to
    // zero count back from now.
    let before = now();
    let observed = work.differential(
        &["-B"],
        &[b"FETCH a.rrd AVERAGE\n", b"FETCH a.rrd AVERAGE -3600 0\n"],
    );
    let after = now();
    for replies in &observed {
        for (reply, span) in replies.iter().zip([86_400, 3_600]) {
            let header = |name: &str| {
                reply
                    .lines()
                    .find_map(|line| line.strip_prefix(name))
                    .and_then(|value| value.parse::<i64>().ok())
                    .unwrap_or_else(|| panic!("no {name} in {reply:?}"))
            };
            let (start, end) = (header("Start: "), header("End: "));
            let aligned = |time: i64| time - time % 300;
            assert!(
                (aligned(before - span)..=aligned(after - span)).contains(&start),
                "{reply:?}"
            );
            assert!(
                (aligned(before) + 300..=aligned(after) + 300).contains(&end),
                "{reply:?}"
            );
        }
    }
}

#[test]
fn fetch_columns_select_like_rrdcached() {
    let Some(work) = Work::new() else { return };
    let sessions: [&[u8]; 8] = [
        b"FETCH a.rrd AVERAGE 1000000000 1000000600 x x\n",
        b"FETCH a.rrd AVERAGE 1000000000 1000000600 x y x\n",
        b"FETCH a.rrd AVERAGE 1000000000 1000000600 x y \n",
        b"FETCH a.rrd AVERAGE 1000000000 1000000600  y\n",
        b"FETCH a.rrd AVERAGE 1000000000 1000000600 y x\n",
        b"FETCH a.rrd AVERAGE 1000000000 1000000600 \n",
        b"FETCHBIN a.rrd AVERAGE 1000000000 1000000600 x x\n",
        b"FETCHBIN a.rrd AVERAGE 1000000000 1000000600 x y y\n",
    ];
    let observed = work.differential(&["-B"], &sessions);
    assert!(observed[0][0].ends_with("\n-1 field x already used\n"));
    assert!(observed[0][1].ends_with("\n-1 too many fields given - duplicates!\n"));
    assert_same(&observed);

    // Upstream prints the file name after freeing it, so only the prefix is
    // stable; Rondi prints the name it meant to.
    let observed = work.differential(&["-B"], &[b"FETCH a.rrd AVERAGE 1000000000 1000000600 z\n"]);
    let prefix = "\n-1 field z not found in ";
    assert!(observed[0][0].contains(prefix), "{:?}", observed[0][0]);
    assert!(
        observed[1][0].ends_with(&format!("{prefix}{}/a.rrd\n", work.base().display())),
        "{:?}",
        observed[1][0]
    );
}

/// RC-72, RC-74 and CLI-66: data source names that are not UTF-8, or that
/// the 19-byte cut of FE-12 splits inside a character, are sent and matched
/// as bytes, and `rrdtool fetch --daemon` prints them as received.
#[test]
fn fetch_names_keep_their_bytes() {
    let Some(work) = Work::new() else { return };
    let mut file = std::fs::read(work.root.join("baseline.rrd")).unwrap();
    file[128..131].copy_from_slice(b"\xff\xfe\0");
    file[248..268].copy_from_slice(b"aaaaaaaaaaaaaaaaaa\xc3\xa9");
    let sessions: [&[u8]; 5] = [
        b"FETCH a.rrd AVERAGE 1000000000 1000000600\n",
        b"FETCHBIN a.rrd AVERAGE 1000000000 1000000600\n",
        b"FETCH a.rrd AVERAGE 1000000000 1000000600 \xff\xfe\n",
        b"FETCH a.rrd AVERAGE 1000000000 1000000600 aaaaaaaaaaaaaaaaaa\xc3 \xff\xfe\n",
        b"FETCHBIN a.rrd AVERAGE 1000000000 1000000600 aaaaaaaaaaaaaaaaaa\xc3\n",
    ];
    let client = work.root.join("rrdtool");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rondi"), &client).unwrap();
    let observed = [false, true].map(|rondi| {
        work.reset();
        std::fs::write(work.base().join("a.rrd"), &file).unwrap();
        let mut daemon = work.start(rondi, &["-B"]);
        let mut replies: Vec<Vec<u8>> = sessions.iter().map(|session| work.talk(session)).collect();
        for program in [Path::new("rrdtool"), &client] {
            let output = Command::new(program)
                .arg("fetch")
                .arg(work.base().join("a.rrd"))
                .args(["AVERAGE", "-s", "1000000000"])
                .args(["-e", "1000000600", "--daemon"])
                .arg(format!("unix:{}", work.root.join("s.sock").display()))
                .env("TZ", "UTC")
                .env("LC_ALL", "C")
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            replies.push(output.stdout);
        }
        daemon.stop();
        replies
    });
    let names = b"\nDSName: \xff\xfe aaaaaaaaaaaaaaaaaa\xc3\n";
    assert!(
        observed[0][0]
            .windows(names.len())
            .any(|part| part == names),
        "{}",
        observed[0][0].escape_ascii()
    );
    for (rondi, upstream) in observed[1].iter().zip(&observed[0]) {
        assert_eq!(
            rondi.escape_ascii().to_string(),
            upstream.escape_ascii().to_string()
        );
    }
    // Both clients print the same header from either daemon.
    assert_eq!(observed[0][5], observed[0][6]);
    assert_eq!(observed[1][5], observed[1][6]);
}

#[test]
fn help_reads_only_its_first_field() {
    let Some(work) = Work::new() else { return };
    let sessions: [&[u8]; 4] = [
        b"HELP PING x\n",
        b"HELP update a b\n",
        b"HELP  PING\n",
        b"HELP bogus PING\n",
    ];
    let observed = work.differential(&[], &sessions);
    assert!(
        observed[0][0]
            .ends_with("]\n4 Help for PING\nUsage: PING\n\nPING given, PONG returned\n\n")
    );
    assert_same(&observed);
}

#[test]
fn suspend_and_resume_usage_close_the_connection() {
    let Some(work) = Work::new() else { return };
    let sessions: [&[u8]; 3] = [
        b"SUSPEND\nPING\n",
        b"RESUME\nPING\n",
        b"BATCH\nSUSPEND\nPING\n.\nPING\n",
    ];
    let observed = work.differential(&[], &sessions);
    assert_eq!(
        observed[0][0],
        "[SUSPEND\nPING\n]\n-1 Usage: SUSPEND <filename>\n"
    );
    assert_same(&observed);
}

#[test]
fn list_names_entries_relative_to_the_listed_path() {
    let Some(work) = Work::new() else { return };
    let sessions: [&[u8]; 14] = [
        b"LIST /sub\n",
        b"LIST /sub/\n",
        b"LIST RECURSIVE /sub\n",
        b"LIST RECURSIVE sub\n",
        b"LIST /sub/deep\n",
        b"LIST /a.rrd\n",
        b"LIST /sub/d.rrd\n",
        b"LIST RECURSIVE /sub/d.rrd\n",
        b"LIST /missing.rrd\n",
        b"LIST /dir.rrd\n",
        b"LIST /a.rrd/x\n",
        b"LIST /sub extra\n",
        b"LIST RECURSIVE\n",
        b"LIST sub\n",
    ];
    for options in [&["-B"][..], &[][..]] {
        let observed = work.differential(options, &sessions);
        let sub = &observed[0][0];
        assert!(
            sub.contains("]\n2 RRDs\n") && sub.contains("\nd.rrd\n"),
            "{sub:?}"
        );
        assert!(observed[0][5].ends_with("]\n1 RRDs\na.rrd\n"));
        assert_same(&observed);
    }
}

#[test]
fn empty_file_name_names_the_base_directory() {
    let Some(work) = Work::new() else { return };
    // Two spaces leave an empty file field, which the daemon resolves to
    // "<base>/"; that path passes the -b check, which compares strings.
    let sessions: [&[u8]; 14] = [
        b"UPDATE  1000000300:1:2\n",
        b"INFO  \n",
        b"LAST  \n",
        b"FIRST  0\n",
        b"FLUSH  \n",
        b"FORGET  \n",
        b"PENDING  \n",
        b"FETCH  AVERAGE\n",
        b"FETCHBIN  AVERAGE\n",
        b"TUNE  2 tune -h\n",
        b"DUMP  \n",
        b"SUSPEND  \nPING\n",
        b"RESUME  \nPING\n",
        b"BATCH\nUPDATE  1000000300:1:2\n.\n",
    ];
    for options in [&["-B"][..], &[][..]] {
        let observed = work.differential(options, &sessions);
        assert_eq!(
            observed[0][0],
            format!(
                "[UPDATE  1000000300:1:2\n]\n-1 Not a regular file: {}/\n",
                work.base().display()
            )
        );
        assert_same(&observed);
    }

    // Upstream passes "<base>/" to RRDtool's create; Rondi refuses it.
    work.reset();
    let mut daemon = work.start(true, &["-B"]);
    let reply = work.talk(b"CREATE  -b 1000000000 DS:a:GAUGE:120:U:U RRA:AVERAGE:0.5:1:5\n");
    daemon.stop();
    assert_eq!(
        String::from_utf8_lossy(&reply),
        format!("-1 {}/: Permission denied\n", work.base().display())
    );
    assert!(work.base().join("a.rrd").is_file());
}

#[test]
fn nul_separates_fields_like_a_space() {
    let Some(work) = Work::new() else { return };
    let sessions: [&[u8]; 8] = [
        b"PING\0junk\n",
        b"PING\0\n",
        b"HELP\0PING\n",
        b"HELP\0\0PING\n",
        b"\0PING\n",
        b"PI\\\0NG\n",
        b"LAST\0a.rrd\n",
        b"BATCH\nPING\0x\nNOPE\0x\n.\n",
    ];
    let observed = work.differential(&["-B"], &sessions);
    assert!(observed[0][0].ends_with("]\n0 PONG\n"));
    assert_same(&observed);
}

#[test]
fn tune_parses_options_like_rrdtool() {
    let Some(work) = Work::new() else { return };
    let sessions: [&[u8]; 27] = [
        b"TUNE a.rrd 2 tune -h\n",
        b"TUNE a.rrd 3 tune -h z:1\n",
        b"TUNE a.rrd 2 tune -bogus\n",
        b"TUNE a.rrd 2 tune --bogus\n",
        b"TUNE a.rrd 2 tune --bogus=1\n",
        b"TUNE a.rrd 2 tune -q\n",
        b"TUNE a.rrd 2 tune --heartbeat\n",
        b"TUNE a.rrd 2 tune --heartbeat=z:5\n",
        b"TUNE a.rrd 3 tune --heartbeat z:5\n",
        b"TUNE a.rrd 3 tune -h x\n",
        b"TUNE a.rrd 3 tune -d z:GAUGE\n",
        b"TUNE a.rrd 3 tune -d x:BOGUS\n",
        b"TUNE a.rrd 3 tune -d x:gauge\n",
        b"TUNE a.rrd 3 tune -r z:q\n",
        b"TUNE a.rrd 3 tune -r x\n",
        b"TUNE a.rrd 3 tune -i z:1\n",
        b"TUNE a.rrd 3 tune -i x:abc\n",
        b"TUNE a.rrd 3 tune -a x\n",
        b"TUNE a.rrd 3 tune junk -h\n",
        b"TUNE a.rrd 2 tune junk\nINFO a.rrd\n",
        b"TUNE a.rrd 2 tune -hx:900\nINFO a.rrd\n",
        b"TUNE a.rrd 3 tune -h x:900abc\nINFO a.rrd\n",
        b"TUNE a.rrd 3 tune -i x:1abc\nINFO a.rrd\n",
        b"TUNE a.rrd 2 tune --maximum=y:5e3\nINFO a.rrd\n",
        b"TUNE a.rrd 5 tune -r x:q -h q:77\nINFO a.rrd\n",
        b"TUNE a.rrd 3 tune -- -h\nINFO a.rrd\n",
        b"TUNE a.rrd 4 tune -h x:900 -h z:1\nINFO a.rrd\n",
    ];
    let observed = work.differential(&["-B"], &sessions);
    assert!(observed[0][0].ends_with("]\n-1 Got error option requires an argument -- 'h'\n"));
    assert!(observed[0][1].ends_with("]\n-1 Got error unknown data source name 'z'\n"));
    assert!(observed[0][3].ends_with("]\n-1 Got error invalid option -- 'bogus'\n"));
    assert_same(&observed);
}

/// HW-30 to HW-35 through TUNE: the Holt-Winters options read their values,
/// stop at the first failure and change the file as `rrdtool tune` does.
#[test]
fn tune_holt_winters_options_like_rrdcached() {
    let Some(work) = Work::new() else { return };
    let sessions: [&[u8]; 16] = [
        b"TUNE hw.rrd 3 tune -x 0.5\nINFO hw.rrd\n",
        b"TUNE hw.rrd 5 tune --beta nan --gamma 2\nINFO hw.rrd\n",
        b"TUNE hw.rrd 5 tune -v 0.25x -s 1\nINFO hw.rrd\n",
        b"TUNE hw.rrd 3 tune -S x\nINFO hw.rrd\n",
        b"TUNE hw.rrd 3 tune -p x\nINFO hw.rrd\n",
        b"TUNE hw.rrd 3 tune -n 0.05x\nINFO hw.rrd\n",
        b"TUNE hw.rrd 5 tune -w 5 -f 3.7\nINFO hw.rrd\n",
        b"TUNE hw.rrd 3 tune -w 29\nINFO hw.rrd\n",
        b"TUNE hw.rrd 3 tune -b y\nINFO hw.rrd\n",
        b"TUNE hw.rrd 5 tune -r x:q -b q\nINFO hw.rrd\n",
        b"TUNE hw.rrd 3 tune -b zz\n",
        b"TUNE hw.rrd 5 tune -h x:900 --alpha 1\nINFO hw.rrd\n",
        b"TUNE a.rrd 3 tune -x 0.5\n",
        b"TUNE a.rrd 3 tune -s 0.5\nINFO a.rrd\n",
        b"TUNE hw.rrd 3 tune -s 1.5\nINFO hw.rrd\n",
        b"TUNE a.rrd 3 tune -S x\nINFO a.rrd\n",
    ];
    let observed = work.differential(&["-B"], &sessions);
    assert!(observed[0][0].contains("\nrra[1].alpha 0 5.0000000000e-01\n"));
    for (upstream, rondi) in observed[0].iter().zip(&observed[1]) {
        let first = upstream.lines().zip(rondi.lines()).find(|(a, b)| a != b);
        assert!(
            upstream == rondi,
            "{}: first difference {first:?}",
            upstream.lines().next().unwrap()
        );
    }
}

/// HW-34b, HW-35a and TM-75 through TUNE: a version 0001 file keeps the
/// layout it was opened with after `-s` raises its version, and
/// `--aberrant-reset` writes 8 bytes late, as with `rrdtool tune`.
#[test]
fn tune_version_0001_files_like_rrdcached() {
    let Some(work) = Work::new() else { return };
    // hwbase in the version 0001 layout: no microseconds in the live head.
    let current = std::fs::read(work.root.join("hwbase.rrd")).unwrap();
    let live = 128 + 2 * 120 + 6 * 120;
    let mut old = current[..live + 8].to_vec();
    old.extend_from_slice(&current[live + 16..]);
    old[4..8].copy_from_slice(b"0001");
    let sessions = [
        "TUNE {f} 3 tune -b x\nINFO {f}\n",
        "TUNE {f} 5 tune -b x -b y\nINFO {f}\n",
        "TUNE {f} 5 tune -s 0.5 -x 0.4\n",
        "TUNE {f} 5 tune -s 0.5 {f} RRA#0:+2\nINFO {f}\n",
        "TUNE {f} 9 tune -s 0.5 -b y -h x:9 {f} DEL:x\nINFO {f}\n",
        "TUNE {f} 3 tune {f} RRA#0:+2\nINFO {f}\n",
    ];
    let sessions: Vec<Vec<u8>> = sessions
        .iter()
        .enumerate()
        .map(|(index, session)| {
            session
                .replace("{f}", &format!("t/{index}.rrd"))
                .into_bytes()
        })
        .collect();
    let sessions: Vec<&[u8]> = sessions.iter().map(Vec::as_slice).collect();
    let prepare = |base: &Path| {
        std::fs::create_dir(base.join("t")).unwrap();
        for index in 0..sessions.len() {
            std::fs::write(base.join(format!("t/{index}.rrd")), &old).unwrap();
        }
    };
    let observed = work.differential_with(&["-B"], &sessions, prepare);
    assert!(observed[0][3].contains("\nrra[0].rows 1 7\n"));
    assert!(observed[0][4].contains("\nrrd_version 2 0004\n"));
    assert_same(&observed);
}

/// ID-007 and ID-008 through the daemon: the reset that would end past a
/// version 0001 file, and structure words on an unterminated version field,
/// are refused with an error and leave the file unchanged. RRDtool diverges
/// there by design, so only Rondi is checked.
#[test]
fn tune_safety_refusals_through_rrdcached() {
    let Some(work) = Work::new() else { return };
    let inputs = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/hw/inputs");
    work.reset();
    for name in ["hwlastv1.rrd", "hwnonever0003x.rrd"] {
        std::fs::copy(inputs.join(name), work.base().join(name)).unwrap();
    }
    let mut daemon = work.start(true, &["-B"]);
    let replies = [
        (
            "hwlastv1.rrd",
            "TUNE hwlastv1.rrd 3 tune -b y\n",
            "write failed data source",
        ),
        (
            "hwnonever0003x.rrd",
            "TUNE hwnonever0003x.rrd 3 tune hwnonever0003x.rrd RRA#0:+1\n",
            "RRD version 0003X",
        ),
    ]
    .map(|(name, session, expected)| {
        let before = std::fs::read(inputs.join(name)).unwrap();
        let reply = String::from_utf8_lossy(&work.talk(session.as_bytes())).into_owned();
        let after = std::fs::read(work.base().join(name)).unwrap();
        (reply, expected, before == after)
    });
    daemon.stop();
    for (reply, expected, unchanged) in replies {
        assert!(
            reply.starts_with("-1 ") && reply.contains(expected),
            "{reply:?}"
        );
        assert!(unchanged, "{reply:?}");
    }
}

/// RC-92: the words after the argument vector's file name change the
/// structure as `rrdtool tune` does, after the options and with the last
/// `--step`, and every outcome is answered `0 Success`.
#[test]
fn tune_structure_words_like_rrdcached() {
    let Some(work) = Work::new() else { return };
    // Each session works on its own copy of the fixture, named by `{f}`.
    let sessions = [
        "TUNE {f} 3 tune {f} DS:n:GAUGE:600:U:U\nINFO {f}\n",
        "TUNE {f} 3 tune {f} DS:n=x:GAUGE:600:U:U\nINFO {f}\n",
        "TUNE {f} 3 tune {f} DEL:y\nINFO {f}\n",
        "TUNE {f} 3 tune {f} DEL:zz\nINFO {f}\n",
        "TUNE {f} 3 tune {f} DELRRA:1\nINFO {f}\n",
        "TUNE {f} 3 tune {f} DELRRA:9\nINFO {f}\n",
        "TUNE {f} 3 tune {f} DELRRA:-1\nINFO {f}\n",
        "TUNE {f} 3 tune {f} RRA#0:=20\nINFO {f}\n",
        "TUNE {f} 3 tune {f} RRA#1:+5\nINFO {f}\n",
        "TUNE {f} 3 tune {f} RRA#0:-5\nINFO {f}\n",
        "TUNE {f} 3 tune {f} RRA#0:x5\nINFO {f}\n",
        "TUNE {f} 3 tune {f} RRA:AVERAGE:0.5:1:5\nINFO {f}\n",
        "TUNE {f} 3 tune {f} RRA:BOGUS:0.5:1:5\nINFO {f}\n",
        "TUNE {f} 3 tune {f} junk\nINFO {f}\n",
        "TUNE {f} 4 tune {f} DS:n:GAUGE:600:U:U junk\nINFO {f}\n",
        "TUNE {f} 4 tune {f} DS:x:GAUGE:600:U:U DEL:y\nINFO {f}\n",
        "TUNE {f} 2 tune DEL:y\nINFO {f}\n",
        "TUNE {f} 4 tune {f} DEL:x DEL:y\nINFO {f}\n",
        "TUNE {f} 4 tune -t 150 {f}\nINFO {f}\n",
        "TUNE {f} 5 tune -t 150 {f} RRA#0:+5\nINFO {f}\n",
        "TUNE {f} 5 tune -t 600 {f} RRA#0:+5\nINFO {f}\n",
        "TUNE {f} 6 tune --step=150 {f} -t 0 DEL:zz\nINFO {f}\n",
        "TUNE {f} 4 tune --step=100 {f} DS:n:GAUGE:600:U:U\nINFO {f}\n",
        "TUNE {f} 5 tune {f} DEL:y -h x:900\nINFO {f}\n",
        "TUNE {f} 5 tune -h z:1 {f} DEL:y\nINFO {f}\n",
        "TUNE {f} 4 tune -- {f} DEL:y\nINFO {f}\n",
        "TUNE {f} 6 tune --daemon unix:x {f} DELRRA:0 RRA#0:+2\nINFO {f}\n",
        "TUNE {f} 3 tune other.rrd DEL:x\nINFO {f}\n",
        "UPDATE {f} 1000001200:5:500\nTUNE {f} 3 tune {f} DS:n:GAUGE:600:U:U\n\
         PENDING {f}\nFLUSH {f}\nINFO {f}\n",
        "TUNE {f} 3 tune {f} DEL:y\nUPDATE {f} 1000001200:5\nFLUSH {f}\nINFO {f}\n",
        // Holt-Winters archives are added as `rrdtool tune` adds them
        // (TM-68 to TM-74); INFO does not show the random
        // seasonal_smooth_idx (TM-72).
        "TUNE {f} 3 tune {f} RRA:HWPREDICT:10:0.1:0.2:4\nINFO {f}\n",
        "TUNE {f} 5 tune {f} DS:n:GAUGE:600:U:U RRA:FAILURES:5:2:3:1 DELRRA:0\nINFO {f}\n",
    ];
    let sessions: Vec<Vec<u8>> = sessions
        .iter()
        .enumerate()
        .map(|(index, session)| {
            session
                .replace("{f}", &format!("t/{index}.rrd"))
                .into_bytes()
        })
        .collect();
    let sessions: Vec<&[u8]> = sessions.iter().map(Vec::as_slice).collect();
    let prepare = |base: &Path| {
        std::fs::create_dir(base.join("t")).unwrap();
        for index in 0..sessions.len() {
            std::fs::copy(base.join("a.rrd"), base.join(format!("t/{index}.rrd"))).unwrap();
        }
    };
    for options in [&["-B"][..], &[]] {
        let observed = work.differential_with(options, &sessions, prepare);
        assert!(observed[0][0].contains("\nds[n].index 1 2\n"));
        assert!(observed[0][2].contains("\n0 Success\n"));
        assert!(!observed[0][2].contains("ds[y]"));
        assert!(!observed[0][13].contains("ds[n]"));
        assert!(observed[0][30].contains("rra[2].cf 2 HWPREDICT\n"));
        assert_same(&observed);
    }
}

/// CR-35 in the daemon: `CREATE` and `TUNE` accept Holt-Winters words with
/// unchecked links, a period of 0 and extra fields as upstream does, and
/// files with such links read as upstream reads them. `UPDATE` of a file
/// whose links lie outside the archive list is refused when the value is
/// written (holt-winters.md HW-27): the daemon stays up and the file is
/// unchanged, where upstream reads outside its archive definitions.
#[test]
fn unchecked_holt_winters_words_like_rrdcached() {
    let Some(work) = Work::new() else { return };
    const D: &str = "-b 1000000000 -s 10 DS:x:GAUGE:20:U:U RRA:AVERAGE:0.5:1:5";
    // One crafted file for both daemons, so their random rows agree.
    let crafted = work.root.join("crafted.rrd");
    let created = Command::new("rrdtool")
        .arg("create")
        .arg(&crafted)
        .args(D.split(' '))
        .args(["RRA:HWPREDICT:20:0.1:0.01:5:3", "RRA:SEASONAL:5:0.1:9"])
        .output()
        .unwrap();
    assert!(created.status.success(), "{created:?}");
    let mut sessions = vec![
        "INFO t/c.rrd\n".to_owned(),
        "FETCH t/c.rrd AVERAGE 1000000000 1000000100\n".to_owned(),
        "TUNE t/c.rrd 3 tune t/c.rrd RRA#1:+3\nINFO t/c.rrd\n".to_owned(),
        "TUNE t/c.rrd 3 tune -x 0.5\nINFO t/c.rrd\n".to_owned(),
        "TUNE t/c.rrd 3 tune t/c.rrd RRA:SEASONAL:5:0.1:2:smoothing-window=0.3:9\n\
         INFO t/c.rrd\n"
            .to_owned(),
        "TUNE t/c.rrd 3 tune t/c.rrd RRA:HWPREDICT:20:0.1:0.01:5:2:3\nINFO t/c.rrd\n".to_owned(),
        format!("CREATE t/n.rrd {D} RRA:HWPREDICT:20:0.1:0.01:5:0\nINFO t/n.rrd\n"),
        format!("CREATE t/n.rrd {D} RRA:FAILURES:20:7:9:2:-4\nINFO t/n.rrd\n"),
        format!("CREATE t/n.rrd {D} RRA:HWPREDICT:20:0.1:0.01:5:2:3\n"),
        format!("CREATE t/n.rrd {D} RRA:DEVPREDICT:20:2:3\n"),
    ];
    // Upstream on x86_64 dies from SIGFPE on a period of 0 (HW-28).
    if !cfg!(target_arch = "x86_64") {
        sessions.extend([
            format!("CREATE t/n.rrd {D} RRA:HWPREDICT:20:0.1:0.01:0\nINFO t/n.rrd\n"),
            "TUNE t/c.rrd 3 tune t/c.rrd RRA:MHWPREDICT:20:0.1:0.01:0\nINFO t/c.rrd\n".to_owned(),
        ]);
    }
    let sessions: Vec<&[u8]> = sessions.iter().map(String::as_bytes).collect();
    let prepare = |base: &Path| {
        std::fs::create_dir(base.join("t")).unwrap();
        std::fs::copy(&crafted, base.join("t/c.rrd")).unwrap();
    };
    // `create` picks random current rows (CR-46); RRDtool leaves those of
    // archives of 0 rows unbounded. Rondi writes 0.
    let masked = |observed: [Vec<String>; 2]| {
        observed.map(|replies| {
            replies
                .iter()
                .map(|reply| {
                    reply
                        .lines()
                        .filter(|line| !(line.contains("t/n.rrd") || line.contains(".cur_row ")))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .collect::<Vec<_>>()
        })
    };
    let observed = masked(work.differential_with(&["-B"], &sessions, prepare));
    assert!(
        observed[0][6].contains("rra[1].cf 2 HWPREDICT"),
        "{}",
        observed[0][6]
    );
    assert!(
        observed[0][8].ends_with("-1 RRD Error: Unknown error"),
        "{}",
        observed[0][8]
    );
    assert_same(&observed);

    work.reset();
    prepare(&work.base());
    let before = std::fs::read(work.base().join("t/c.rrd")).unwrap();
    let mut daemon = work.start(true, &["-B"]);
    let reply = work.talk(b"UPDATE t/c.rrd 1000000010:1\nFLUSH t/c.rrd\nPING\n");
    let reply = String::from_utf8_lossy(&reply);
    assert!(
        reply.starts_with("0 errors, enqueued 1 value(s).\n"),
        "{reply}"
    );
    assert!(reply.ends_with("0 PONG\n"), "{reply}");
    assert_eq!(std::fs::read(work.base().join("t/c.rrd")).unwrap(), before);
    daemon.stop();
}

/// RD-015: upstream may drop requests sent just before a half-close,
/// depending on platform and scheduling. Rondi answers them every time.
#[test]
fn requests_before_a_half_close_are_answered() {
    let Some(work) = Work::new() else { return };
    work.reset();
    let mut daemon = work.start(true, &["-B"]);
    for _ in 0..10 {
        let mut stream = UnixStream::connect(work.root.join("s.sock")).unwrap();
        stream.set_read_timeout(Some(common::io_timeout())).unwrap();
        stream.write_all(b"PING\nPENDING a.rrd\n").unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        assert_eq!(reply, "0 PONG\n0 updates pending\n");
    }
    daemon.stop();
}

// Compatibility: `CREATE` writes the pending values of the cache entry a
// `-r` or `-t` argument names byte for byte as it reads the option, also in
// a request that fails afterwards; other spellings of the file, a suspended
// entry and an option after a refused word write nothing, and the write is
// not a received flush (rrdcached.md RC-83).
// Provenance: black-box compatibility test.
#[test]
fn create_writes_the_entries_its_inputs_name() {
    let Some(work) = Work::new() else { return };
    const D: &str = "DS:x:GAUGE:600:U:U RRA:AVERAGE:0.5:1:5";
    const AT: &str = "-b 1000000900 -s 300";
    const READ: &str = "AVERAGE 1000000000 1000000600";
    let base = work.base();
    let base = base.to_str().unwrap();
    let pend = |name: &str| format!("UPDATE {name} 1000000300:1:2 1000000600:3:4\n");
    let sessions = [
        // The entry's own name: written, then read into the new file.
        format!(
            "{}CREATE n0.rrd {AT} -r {base}/p0.rrd {D}\nPENDING p0.rrd\nFETCH n0.rrd {READ}\n",
            pend("p0.rrd")
        ),
        format!(
            "{}CREATE n1.rrd -t {base}/p1.rrd\nPENDING p1.rrd\nLAST n1.rrd\n",
            pend("p1.rrd")
        ),
        // Other names of the same file leave the values pending.
        format!(
            "{}CREATE n2.rrd {AT} -r p2.rrd -r {base}/./p2.rrd -r {base}//p2.rrd {D}\n\
             CREATE n3.rrd -t p2.rrd\nPENDING p2.rrd\nFETCH n2.rrd {READ}\nLAST n3.rrd\n",
            pend("p2.rrd")
        ),
        // An entry made under an unnormalized name has that name.
        format!(
            "{}CREATE n4.rrd {AT} -r {base}/p3.rrd {D}\nPENDING {base}/./p3.rrd\n\
             CREATE n4.rrd {AT} -r {base}/./p3.rrd {D}\nPENDING {base}/./p3.rrd\n\
             FETCH n4.rrd {READ}\n",
            pend(&format!("{base}/./p3.rrd"))
        ),
        // Every -r and -t, also a replaced -t and one after the definitions.
        format!(
            "{}{}{}CREATE n5.rrd {AT} -t {base}/p4.rrd -t {base}/p5.rrd \
             DS:z:GAUGE:600:U:U -r {base}/p6.rrd\n\
             PENDING p4.rrd\nPENDING p5.rrd\nPENDING p6.rrd\n",
            pend("p4.rrd"),
            pend("p5.rrd"),
            pend("p6.rrd")
        ),
        // Requests that fail after the option was read.
        format!(
            "{}{}CREATE n6.rrd -r {base}/p7.rrd -z 1 -r {base}/p8.rrd {D}\n\
             PENDING p7.rrd\nPENDING p8.rrd\n",
            pend("p7.rrd"),
            pend("p8.rrd")
        ),
        format!(
            "{}CREATE n6.rrd -b 5 -r {base}/p9.rrd {D}\nPENDING p9.rrd\n",
            pend("p9.rrd")
        ),
        format!(
            "{}CREATE a.rrd -O {AT} -r {base}/p10.rrd {D}\nPENDING p10.rrd\n",
            pend("p10.rrd")
        ),
        format!(
            "{}CREATE n6.rrd {AT} -r {base}/p11.rrd DS:bad\nPENDING p11.rrd\n",
            pend("p11.rrd")
        ),
        format!(
            "{}CREATE n6.rrd {AT} -r {base}/p12.rrd -r {base}/missing.rrd {D}\n\
             PENDING p12.rrd\n",
            pend("p12.rrd")
        ),
        format!(
            "{}CREATE n6.rrd {AT} -r {base}/p13.rrd -r\nPENDING p13.rrd\n",
            pend("p13.rrd")
        ),
        // A suspended entry stays as it is.
        format!(
            "{}SUSPEND p14.rrd\nCREATE n7.rrd {AT} -r {base}/p14.rrd {D}\n\
             PENDING p14.rrd\nFETCH n7.rrd {READ}\n",
            pend("p14.rrd")
        ),
        "STATS\n".to_owned(),
    ];
    const WRITTEN: usize = 12;
    let stats = sessions.len() - 1;
    let sessions = sessions.iter().map(String::as_bytes).collect::<Vec<_>>();
    for options in [&["-B"][..], &[][..]] {
        let observed = work.differential_with(options, &sessions, |base| {
            for index in 0..=14 {
                std::fs::copy(base.join("a.rrd"), base.join(format!("p{index}.rrd"))).unwrap();
            }
        });
        let upstream = &observed[0];
        assert!(
            upstream[0].contains("\n0 updates pending\n")
                && upstream[0].contains("\n1000000200: 1.00000000000000000e+00\n"),
            "{}",
            upstream[0]
        );
        assert!(
            upstream[1].contains("\n0 updates pending\n"),
            "{}",
            upstream[1]
        );
        assert!(
            upstream[2].contains("\n2 updates pending\n"),
            "{}",
            upstream[2]
        );
        // The write is no FLUSH request. Upstream can answer STATS before
        // it has counted its writes (RC-55), so those counters are checked
        // on Rondi only.
        for replies in &observed {
            assert!(
                replies[stats].contains("\nFlushesReceived: 0\n"),
                "{}",
                replies[stats]
            );
        }
        assert!(
            observed[1][stats].contains(&format!(
                "\nUpdatesWritten: {WRITTEN}\nDataSetsWritten: {}\n",
                2 * WRITTEN
            )),
            "{}",
            observed[1][stats]
        );
        assert_eq!(observed[1][..stats], upstream[..stats]);
    }
}

/// Rules the protocol rewrite settled by black-box runs
/// (docs/compatibility/rrdcached.md, "Rules settled by black-box runs").
#[test]
fn settled_rules_match_upstream() {
    let Some(work) = Work::new() else { return };
    const D: &str = "DS:a:GAUGE:120:U:U RRA:AVERAGE:0.5:1:5";
    let sessions = [
        "UPDATE a.rrd 1000000310:1:2\nLAST a.rrd\n".to_owned(),
        "UPDATE\nFLUSH\nSTATS\n".to_owned(),
        "UPDATE sub/d.rrd\nSTATS\nPENDING sub/d.rrd\n".to_owned(),
        "UPDATE sub/deep/f.rrd \t1000000300:1:2\nUPDATE sub/deep/f.rrd inf:1\n\
         UPDATE sub/deep/f.rrd nan:1\nUPDATE sub/deep/f.rrd 1000000300.123456789:1\n\
         UPDATE sub/deep/f.rrd 1000000300.1234567891:1\n\
         UPDATE sub/deep/f.rrd 1000000300.1234567892:1\n"
            .to_owned(),
        "BATCH\nFLUSH a.rrd\n.\nSTATS\n".to_owned(),
        "CREATE n1.rrd DS:a:GAUGE:120:U:U -b 100 RRA:AVERAGE:0.5:1:5\n".to_owned(),
        "CREATE n2.rrd -b 1000000000 RRA:AVERAGE:0.5:1:5 DS:a:GAUGE:120:U:U -s 60\n\
         LAST n2.rrd\n"
            .to_owned(),
        format!("CREATE n3.rrd -b 1000000000 - {D}\n"),
        format!("CREATE n4.rrd -b 100 -z {D}\n"),
        format!("CREATE a.rrd/ -b 1000000000 {D}\n"),
        format!("CREATE missing.rrd/ -b 1000000000 {D}\n"),
        "TUNE missing.rrd 2 tune -q\n".to_owned(),
        // Upstream repeats an earlier failure's text for -b on the same
        // connection, so it runs first on its own (RC-90 note).
        "TUNE a.rrd 3 tune -b x\n".to_owned(),
        "TUNE a.rrd 3 tune -x 0.5\nTUNE a.rrd 3 tune -x 2\nTUNE a.rrd 3 tune -x abc\n\
         TUNE a.rrd 3 tune -s 1\nTUNE a.rrd 3 tune -f 29\nTUNE a.rrd 3 tune -p x\n\
         TUNE a.rrd 3 tune -D foo\nTUNE a.rrd 3 tune -t 0\n\
         TUNE a.rrd 3 tune --heart x:5\nTUNE a.rrd 3 tune -i x:U5\n\
         TUNE a.rrd 3 tune -h abcdefghijklmnopqrst:5\n"
            .to_owned(),
        "TUNE sub/d.rrd 3 tune -r x:abcdefghijklmnopqrstuvwxyz\nINFO sub/d.rrd\n".to_owned(),
        "TUNE sub/deep/f.rrd 3 tune -r x:bad!\nINFO sub/deep/f.rrd\n".to_owned(),
        "LIST RECURSIVE sub\nLIST /x..y\nLIST /sub/..\nLIST RECURSIVE missing\n".to_owned(),
    ];
    /// The session that asks for `STATS` right after a `FLUSH`.
    const FLUSHED: usize = 4;
    assert!(sessions[FLUSHED].contains("FLUSH a.rrd\n.\nSTATS\n"));
    let sessions = sessions.iter().map(String::as_bytes).collect::<Vec<_>>();
    for options in [&["-B"][..], &[][..]] {
        let mut observed = work.differential(options, &sessions);
        assert!(
            observed[0][0].ends_with("\n0 1000000200\n"),
            "{}",
            observed[0][0]
        );
        // RC-55: upstream can answer this STATS before it has counted the
        // write the FLUSH waited for, so each of its two write counters is
        // either settled or still 0. Rondi's are settled.
        let (settled, rest) = split_write_counters(&observed[1][FLUSHED]);
        assert_eq!(settled, ["UpdatesWritten: 1", "DataSetsWritten: 1"]);
        let (upstream, upstream_rest) = split_write_counters(&observed[0][FLUSHED]);
        assert_eq!(rest, upstream_rest);
        assert_eq!(upstream.len(), settled.len());
        for (count, settled) in upstream.iter().zip(&settled) {
            let behind = settled.replace(": 1", ": 0");
            assert!(count == settled || *count == behind, "{count}");
        }
        observed[0][FLUSHED] = observed[1][FLUSHED].clone();
        assert_same(&observed);
    }
}
