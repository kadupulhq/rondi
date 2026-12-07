#![cfg(unix)]
use std::os::unix::{fs::PermissionsExt, process::CommandExt};
use std::process::Command;

fn alias(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rondi"), &path).unwrap();
    path
}

fn seed(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("seed.rrd");
    rondi::create_rrd_file(
        &path,
        1_000_000_000,
        10,
        &["DS:v:GAUGE:20:U:U".to_owned()],
        &["RRA:AVERAGE:0.5:1:8".to_owned()],
        true,
    )
    .unwrap();
    path
}

// Compatibility: an existing resize.rrd is rewritten in place; only one
// that is the input itself is refused (Rondi policy, RZ-13).
// Provenance: black-box; docs/compatibility/resize.md RZ-12.
#[test]
fn resize_rewrites_a_precreated_destination_but_never_its_input() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let seed_path = seed(dir.path());
    let seed_bytes = std::fs::read(&seed_path).unwrap();
    let output = dir.path().join("resize.rrd");
    std::fs::write(&output, b"keep").unwrap();
    std::fs::set_permissions(&output, std::fs::Permissions::from_mode(0o640)).unwrap();
    let rrdtool = alias(dir.path(), "rrdtool");
    let resize = || {
        Command::new(&rrdtool)
            .current_dir(dir.path())
            .args(["resize", "seed.rrd", "0", "GROW", "2"])
            .output()
            .unwrap()
    };
    let result = resize();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        std::fs::read(&output).unwrap().len(),
        seed_bytes.len() + 2 * 8
    );
    assert_eq!(
        std::fs::metadata(&output).unwrap().permissions().mode() & 0o777,
        0o640
    );
    std::fs::remove_file(&output).unwrap();
    std::os::unix::fs::symlink("seed.rrd", &output).unwrap();
    let result = resize();
    assert!(!result.status.success());
    assert_eq!(std::fs::read(&seed_path).unwrap(), seed_bytes);
}

// Compatibility: how resize.rrd fails or is created when it is not a plain
// file: a dangling link creates its target, a write-only file, a FIFO and a
// link to a device fail with `Can't create 'resize.rrd'`, and a failed
// sizing leaves the file empty instead of removing it.
// Provenance: black-box; docs/compatibility/resize.md RZ-12.
#[test]
fn resize_output_edge_cases() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let seed_len = std::fs::metadata(seed(dir.path())).unwrap().len();
    let output = dir.path().join("resize.rrd");
    let rrdtool = alias(dir.path(), "rrdtool");
    let resize = |limit: bool| {
        let mut command = Command::new(&rrdtool);
        command
            .current_dir(dir.path())
            .args(["resize", "seed.rrd", "0", "GROW", "2"]);
        if limit {
            // Under coverage the limit truncates the child's profile; keep
            // that file out of the merged report.
            command.env("LLVM_PROFILE_FILE", dir.path().join("limited-%p.profraw"));
            // Only the child receives this file-size limit and signal
            // disposition.
            unsafe {
                command.pre_exec(|| {
                    let limit = libc::rlimit {
                        rlim_cur: 512,
                        rlim_max: 512,
                    };
                    if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
                    Ok(())
                });
            }
        }
        let result = command.output().unwrap();
        (
            result.status.code(),
            String::from_utf8_lossy(&result.stderr).into_owned(),
        )
    };
    let failed = |text: &str| {
        (
            Some(1),
            format!("ERROR: Can't create 'resize.rrd': {text}\n"),
        )
    };

    std::os::unix::fs::symlink("target.rrd", &output).unwrap();
    assert_eq!(resize(false), (Some(0), String::new()));
    assert_eq!(
        std::fs::metadata(dir.path().join("target.rrd"))
            .unwrap()
            .len(),
        seed_len + 2 * 8
    );
    std::fs::remove_file(&output).unwrap();

    // Root may read a write-only file, so the open succeeds there.
    if unsafe { libc::geteuid() } != 0 {
        std::fs::write(&output, b"keep").unwrap();
        std::fs::set_permissions(&output, std::fs::Permissions::from_mode(0o200)).unwrap();
        assert_eq!(resize(false), failed("Permission denied"));
        std::fs::remove_file(&output).unwrap();
    }

    let fifo = std::ffi::CString::new(output.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    if cfg!(target_os = "macos") {
        assert_eq!(resize(false), failed("Operation not supported"));
    } else {
        assert_eq!(resize(false).0, Some(1));
    }
    std::fs::remove_file(&output).unwrap();

    std::os::unix::fs::symlink("/dev/null", &output).unwrap();
    if cfg!(target_os = "macos") {
        assert_eq!(resize(false), failed("Operation not supported by device"));
    } else {
        assert_eq!(resize(false).0, Some(1));
    }
    std::fs::remove_file(&output).unwrap();

    std::fs::write(&output, b"keep").unwrap();
    // Under coverage instrumentation the same limit also stops the profile
    // write, which adds its own line after Rondi's error.
    let (status, stderr) = resize(true);
    let (want_status, want_stderr) = failed("File too large");
    assert_eq!(status, want_status);
    assert_eq!(
        stderr.lines().next(),
        want_stderr.lines().next(),
        "{stderr}"
    );
    assert_eq!(std::fs::read(&output).unwrap(), b"");
}

#[test]
fn force_restore_write_failure_keeps_an_existing_destination() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let seed = seed(dir.path());
    let xml = dir.path().join("seed.xml");
    std::fs::write(&xml, rondi::dump_rrd_file(seed).unwrap()).unwrap();
    let output = dir.path().join("existing.rrd");
    std::fs::write(&output, b"keep").unwrap();
    let mut command = Command::new(alias(dir.path(), "rrdtool"));
    command.args([
        "restore",
        "-f",
        xml.to_str().unwrap(),
        output.to_str().unwrap(),
    ]);
    // Under coverage the limit truncates the child's profile; keep that file
    // out of the merged report.
    command.env("LLVM_PROFILE_FILE", dir.path().join("limited-%p.profraw"));
    // Only the child receives this file-size limit and signal disposition.
    unsafe {
        command.pre_exec(|| {
            let limit = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            Ok(())
        });
    }
    let result = command.output().unwrap();
    assert!(!result.status.success());
    assert!(output.exists());
    assert_eq!(std::fs::read(output).unwrap(), b"keep");
}

#[test]
fn root_without_base_confinement_never_publishes_a_listener() {
    if unsafe { libc::geteuid() } != 0 {
        return;
    }
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let socket = dir.path().join("daemon.sock");
    let daemon = alias(dir.path(), "rrdcached");
    for extra in [vec![], vec!["-B"]] {
        let result = Command::new(&daemon)
            .arg("-g")
            .args(extra)
            .arg("-l")
            .arg(&socket)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("refuses to run as root"));
        assert!(!socket.exists());
    }
}

#[test]
fn unprivileged_daemon_rejects_a_nonsticky_shared_socket_directory() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let run = dir.path().join("shared");
    std::fs::create_dir(&run).unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o777)).unwrap();
    let socket = run.join("daemon.sock");
    let mut command = Command::new(alias(dir.path(), "rrdcached"));
    if unsafe { libc::geteuid() } == 0 {
        let name = std::ffi::CString::new(run.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::chown(name.as_ptr(), 65534, 65534) }, 0);
        command.uid(65534).gid(65534);
    }
    let result = command.args(["-g", "-l"]).arg(&socket).output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("refusing socket directory"));
    assert!(!socket.exists());
}
