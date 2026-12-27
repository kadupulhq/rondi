use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(unix)]
struct PidGuard(Option<i32>);

#[cfg(unix)]
impl Drop for PidGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.0.take() {
            // SAFETY: `pid` was read from our disposable test daemon's PID file.
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
        }
    }
}

fn run(root: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_rondi"))
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn local_cli_create_update_fetch_persists_across_processes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("storage");
    let created = run(
        &root,
        &[
            "create",
            "temperature",
            "--step",
            "10",
            "--heartbeat",
            "25",
            "--rows",
            "6",
            "--start",
            "1700000000",
        ],
    );
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let updated = run(&root, &["update", "temperature", "1700000010", "21.5"]);
    assert!(
        updated.status.success(),
        "{}",
        String::from_utf8_lossy(&updated.stderr)
    );
    let fetched = run(&root, &["fetch", "temperature"]);
    assert!(
        fetched.status.success(),
        "{}",
        String::from_utf8_lossy(&fetched.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&fetched.stdout).unwrap();
    assert_eq!(json["points"][0]["value"], 21.5);
}

#[test]
fn local_cli_health_unknown_values_max_rows_and_lang_errors() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("storage");

    // Local health check reports ok and current format version.
    let health = run(&root, &["health"]);
    assert!(health.status.success());
    let health_json: serde_json::Value = serde_json::from_slice(&health.stdout).unwrap();
    assert_eq!(health_json["status"], "ok");
    assert_eq!(health_json["format_version"], rondi::FORMAT_VERSION);

    // `--max-rows` enforces row ceiling on `create`.
    let too_big = run(
        &root,
        &[
            "--max-rows",
            "3",
            "create",
            "small",
            "--step",
            "10",
            "--heartbeat",
            "20",
            "--rows",
            "4",
            "--start",
            "1700000000",
        ],
    );
    assert!(!too_big.status.success());

    let ok = run(
        &root,
        &[
            "--max-rows",
            "3",
            "create",
            "small",
            "--step",
            "10",
            "--heartbeat",
            "20",
            "--rows",
            "3",
            "--start",
            "1700000000",
        ],
    );
    assert!(ok.status.success());

    // `U` and `UNKNOWN` store null values; invalid float text fails cleanly.
    for (ts, val) in [("1700000010", "U"), ("1700000020", "UNKNOWN")] {
        let up = run(&root, &["update", "small", ts, val]);
        assert!(up.status.success(), "{val}");
    }
    let bad_val = run(&root, &["update", "small", "1700000030", "not-a-float"]);
    assert!(!bad_val.status.success());

    let fetched = run(&root, &["fetch", "small"]);
    let json: serde_json::Value = serde_json::from_slice(&fetched.stdout).unwrap();
    assert!(json["points"][0]["value"].is_null());
    assert!(json["points"][1]["value"].is_null());

    // Invalid `--lang` exits with status 2 in both English and non-English env locales.
    for env_lang in ["C", "de_DE.UTF-8"] {
        let bad_lang = Command::new(env!("CARGO_BIN_EXE_rondi"))
            .env("LC_ALL", env_lang)
            .args(["--lang", "zz-INVALID", "health"])
            .output()
            .unwrap();
        assert_eq!(bad_lang.status.code(), Some(2));
        assert!(!bad_lang.stderr.is_empty());
    }
}

#[cfg(unix)]
#[test]
fn socket_cli_roundtrip_and_localized_server_errors() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("srv_store");
    let sock = temp.path().join("rondi.sock");

    // `rondi --socket <sock> server` is rejected as a client-only flag combination.
    let bad_combo = Command::new(env!("CARGO_BIN_EXE_rondi"))
        .arg("--lang")
        .arg("de")
        .arg("--socket")
        .arg(&sock)
        .arg("server")
        .output()
        .unwrap();
    assert!(!bad_combo.status.success());

    let _server = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_rondi"))
            .arg("--root")
            .arg(&root)
            .arg("server")
            .arg("--listen")
            .arg(&sock)
            .arg("--queue-capacity")
            .arg("32")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );

    let deadline = Instant::now() + Duration::from_secs(5);
    while !sock.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(sock.exists(), "server did not publish socket in time");

    let run_sock = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_rondi"))
            .arg("--socket")
            .arg(&sock)
            .args(extra)
            .output()
            .unwrap()
    };

    let health = run_sock(&["health"]);
    assert!(
        health.status.success(),
        "{}",
        String::from_utf8_lossy(&health.stderr)
    );

    let created = run_sock(&[
        "create",
        "remote_temp",
        "--step",
        "10",
        "--heartbeat",
        "20",
        "--rows",
        "5",
        "--start",
        "1700000000",
    ]);
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );

    let updated = run_sock(&["update", "remote_temp", "1700000010", "33.25"]);
    assert!(updated.status.success());

    let fetched = run_sock(&["fetch", "remote_temp"]);
    assert!(fetched.status.success());
    let json: serde_json::Value = serde_json::from_slice(&fetched.stdout).unwrap();
    assert_eq!(json["database"], "remote_temp");
    assert_eq!(json["points"][0]["value"], 33.25);

    // Fetching a missing database over `--socket` surfaces the localized HTTP error.
    let missing = run_sock(&["--lang", "de", "fetch", "no_such_db"]);
    assert!(!missing.status.success());
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("404"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn non_utf8_rrd_filenames_and_closed_stdio_rrdcached_background_startup() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::net::UnixStream;

    let temp = tempfile::tempdir().unwrap();
    let bin_dir = temp.path().join("bin");
    std::fs::create_dir(&bin_dir).unwrap();
    let exe = env!("CARGO_BIN_EXE_rondi");
    let rrdtool_bin = bin_dir.join("rrdtool");
    let rrdcached_bin = bin_dir.join("rrdcached");
    let rrdproxy_bin = bin_dir.join("rrdtool-proxy");
    std::os::unix::fs::symlink(exe, &rrdtool_bin).unwrap();
    std::os::unix::fs::symlink(exe, &rrdcached_bin).unwrap();
    std::os::unix::fs::symlink(exe, &rrdproxy_bin).unwrap();

    // `rrdtool-proxy --help` succeeds cleanly.
    let proxy_help = Command::new(&rrdproxy_bin).arg("--help").output().unwrap();
    assert!(proxy_help.status.success());
    assert!(!proxy_help.stdout.is_empty());

    // Real non-UTF-8 `.rrd` file on disk (when the host filesystem accepts raw
    // bytes; APFS rejects non-UTF-8 filenames with EILSEQ, in which case we
    // verify the raw bytes are preserved in the error message!).
    let raw_name = b"m\xffetric.rrd";
    let raw_os = OsStr::from_bytes(raw_name);
    let raw_path = temp.path().join(raw_os);
    let create_out = Command::new(&rrdtool_bin)
        .arg("create")
        .arg(&raw_path)
        .args([
            "--start",
            "1700000000",
            "--step",
            "10",
            "DS:v:GAUGE:20:U:U",
            "RRA:AVERAGE:0.5:1:4",
        ])
        .output()
        .unwrap();
    if create_out.status.success() {
        let up = Command::new(&rrdtool_bin)
            .arg("update")
            .arg(&raw_path)
            .arg("1700000010:7")
            .output()
            .unwrap();
        assert!(up.status.success());

        let info = Command::new(&rrdtool_bin)
            .arg("info")
            .arg(&raw_path)
            .output()
            .unwrap();
        assert!(info.status.success());
        assert!(info.stdout.windows(raw_name.len()).any(|w| w == raw_name));
    } else {
        // On APFS (`EILSEQ`), `last <non-utf8>` still echoes the exact raw bytes!
        let last_err = Command::new(&rrdtool_bin)
            .current_dir(temp.path())
            .arg("last")
            .arg(raw_os)
            .output()
            .unwrap();
        assert!(!last_err.status.success());
        assert!(
            last_err
                .stderr
                .windows(raw_name.len())
                .any(|w| w == raw_name),
            "raw filename bytes missing from {:?}",
            last_err.stderr
        );
    }

    // Non-UTF-8 target AND non-UTF-8 `--template` path preserve raw template bytes
    // in `Cannot open template RRD <raw>` without leaking `ArgText` pieces.
    let raw_tpl = b"tpl\xfe.rrd";
    let tpl_err = Command::new(&rrdtool_bin)
        .current_dir(temp.path())
        .arg("create")
        .arg(raw_os)
        .arg("--template")
        .arg(OsStr::from_bytes(raw_tpl))
        .arg("RRA:AVERAGE:0.5:1:4")
        .output()
        .unwrap();
    assert!(!tpl_err.status.success());
    let expected_tpl = b"Cannot open template RRD tpl\xfe.rrd";
    assert!(
        tpl_err
            .stderr
            .windows(expected_tpl.len())
            .any(|w| w == expected_tpl),
        "raw template bytes missing from {:?}",
        tpl_err.stderr
    );
    assert!(
        !tpl_err.stderr.windows(3).any(|w| w == b"\xf4\x8f\xbf"),
        "private-use ArgText bytes leaked into {:?}",
        tpl_err.stderr
    );

    // Regression: starting `rrdcached` in background mode (without `-g`) when
    // inherited stdin, stdout, and stderr are ALL closed must not clobber
    // internal `-o` log, socket, lock, or reactor descriptors during `detach()`.
    let canon = std::fs::canonicalize(temp.path()).unwrap();
    let base = canon.join("cached_base");
    std::fs::create_dir(&base).unwrap();
    let sock = canon.join("cached.sock");
    let pid_file = canon.join("cached.pid");
    let log_file = canon.join("cached.log");

    let launched = Command::new("sh")
        .arg("-c")
        .arg(r#"exec 0<&- 1>&- 2>&- "$1" -l "unix:$2" -p "$3" -B -b "$4" -o "$5""#)
        .arg("sh")
        .arg(&rrdcached_bin)
        .arg(&sock)
        .arg(&pid_file)
        .arg(&base)
        .arg(&log_file)
        .status()
        .unwrap();
    assert!(
        launched.success(),
        "rrdcached failed to detach with closed stdio"
    );

    let pid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let daemon_guard = PidGuard(Some(pid));
    let mut stream = UnixStream::connect(&sock).unwrap();
    stream.write_all(b"PING\n").unwrap();
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line).unwrap();
    assert!(line.starts_with("0 "), "unexpected PING reply: {line:?}");
    drop(stream);

    // Cleanly terminate the detached daemon and verify `-o` log received events
    // (proving fd 0 was not assigned to `-o` and later overwritten by detach()).
    drop(daemon_guard);
    let deadline = Instant::now() + Duration::from_secs(5);
    while pid_file.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let log_contents = std::fs::read_to_string(&log_file).unwrap();
    assert!(log_contents.contains("rrdcached_started"), "{log_contents}");
}

#[test]
fn local_cli_errors_are_messages_not_debug_output() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("storage");
    let error = |args: &[&str]| {
        let output = run(&root, args);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        String::from_utf8(output.stderr).unwrap()
    };
    assert_eq!(
        error(&["fetch", "nope"]),
        "error: database not found: nope\n"
    );
    assert_eq!(
        error(&["update", "nope", "1", "abc"]),
        "error: invalid value 'abc': invalid float literal\n"
    );
    let missing = temp.path().join("s");
    let missing = missing.to_str().unwrap();
    assert_eq!(
        error(&["--socket", missing, "health"]),
        format!("error: cannot connect to {missing}: No such file or directory (os error 2)\n")
    );
}
