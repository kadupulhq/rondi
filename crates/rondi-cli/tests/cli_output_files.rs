#![cfg(unix)]
//! Output files the CLI writes itself (graph and graphv images and data
//! exports, dump XML, restore targets) are opened as RRDtool opens them
//! (cli.md CLI-80): new files get mode 0666 less the umask, and symbolic
//! links, hard links, FIFOs and devices are written through. `dump` removes
//! its output when the input cannot be read (dump.md DU-13) and refuses an
//! output that is its input (COMPATIBILITY_DEFECTS.md ID-004).

mod common;

use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Output};

fn rrdtool(dir: &Path, args: &[&str]) -> Output {
    let alias = dir.join("rrdtool");
    if !alias.exists() {
        symlink(env!("CARGO_BIN_EXE_rondi"), &alias).unwrap();
    }
    Command::new(&alias)
        .current_dir(dir)
        .args(args)
        .env_remove("RRDCACHED_ADDRESS")
        .output()
        .unwrap()
}

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let created = rrdtool(
        dir.path(),
        &[
            "create",
            "a.rrd",
            "--start",
            "1700000000",
            "--step",
            "300",
            "DS:x:GAUGE:600:U:U",
            "RRA:AVERAGE:0.5:1:10",
        ],
    );
    assert!(created.status.success(), "{created:?}");
    let updated = rrdtool(
        dir.path(),
        &["update", "a.rrd", "1700000300:1", "1700000600:2"],
    );
    assert!(updated.status.success(), "{updated:?}");
    std::fs::write(dir.path().join("victim"), b"keep me").unwrap();
    dir
}

const GRAPH: [&str; 6] = [
    "--start",
    "1700000000",
    "--end",
    "1700000600",
    "DEF:x=a.rrd:x:AVERAGE",
    "LINE1:x#ff0000",
];

fn graph(dir: &Path, command: &str, output: &str) -> Output {
    let mut args = vec![command, output];
    args.extend(GRAPH);
    rrdtool(dir, &args)
}

/// Runs the `rrdtool` alias in `dir` under `umask`.
fn rrdtool_with_umask(dir: &Path, umask: &str, args: &[&str]) -> Output {
    let alias = dir.join("rrdtool");
    if !alias.exists() {
        symlink(env!("CARGO_BIN_EXE_rondi"), &alias).unwrap();
    }
    Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("umask {umask}; exec \"$0\" \"$@\""))
        .arg(&alias)
        .args(args)
        .current_dir(dir)
        .env_remove("RRDCACHED_ADDRESS")
        .output()
        .unwrap()
}

fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

#[test]
fn new_outputs_get_0666_less_the_umask() {
    let dir = fixture();
    let xml = rrdtool(dir.path(), &["dump", "a.rrd"]);
    assert!(xml.status.success(), "{xml:?}");
    std::fs::write(dir.path().join("a.xml"), xml.stdout).unwrap();
    for (umask, expected) in [("022", 0o644), ("077", 0o600), ("002", 0o664)] {
        let png = format!("g{umask}.png");
        let mut args = vec!["graph", png.as_str()];
        args.extend(GRAPH);
        let xml = format!("d{umask}.xml");
        let rrd = format!("r{umask}.rrd");
        for args in [
            args,
            vec!["dump", "a.rrd", xml.as_str()],
            vec!["restore", "a.xml", rrd.as_str()],
        ] {
            let run = rrdtool_with_umask(dir.path(), umask, &args);
            assert!(run.status.success(), "{args:?}: {run:?}");
        }
        for name in [&png, &xml, &rrd] {
            assert_eq!(mode(&dir.path().join(name)), expected, "{name}");
        }
    }
}

#[test]
fn an_existing_output_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let dir = fixture();
    let out = dir.path().join("out.png");
    std::fs::write(&out, vec![b'x'; 100_000]).unwrap();
    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o640)).unwrap();
    let run = graph(dir.path(), "graph", "out.png");
    assert!(run.status.success(), "{run:?}");
    let image = std::fs::read(&out).unwrap();
    assert!(image.starts_with(b"\x89PNG"));
    assert!(image.len() < 100_000);
    assert_eq!(mode(&out), 0o640);
}

#[test]
fn symbolic_links_at_the_output_path_are_followed() {
    let dir = fixture();
    let path = |name: &str| dir.path().join(name);
    // A dangling link creates its target.
    symlink("new.png", path("l1.png")).unwrap();
    for command in ["graph", "graphv"] {
        let run = graph(dir.path(), command, "l1.png");
        assert!(run.status.success(), "{run:?}");
        assert!(
            std::fs::read(path("new.png"))
                .unwrap()
                .starts_with(b"\x89PNG")
        );
        assert!(
            std::fs::symlink_metadata(path("l1.png"))
                .unwrap()
                .is_symlink()
        );
    }
    // An existing target is emptied and written.
    symlink("victim", path("l2.xml")).unwrap();
    let run = rrdtool(dir.path(), &["dump", "a.rrd", "l2.xml"]);
    assert!(run.status.success(), "{run:?}");
    assert!(std::fs::read(path("victim")).unwrap().starts_with(b"<?xml"));
    let mut args = vec!["graph", "l2.xml", "--imgformat", "CSV"];
    args.extend(GRAPH);
    let run = rrdtool(dir.path(), &args);
    assert!(run.status.success(), "{run:?}");
    assert!(!std::fs::read(path("victim")).unwrap().starts_with(b"<?xml"));
    // A link into a missing directory fails like any unwritable path.
    symlink("nodir/x.png", path("l3.png")).unwrap();
    let run = graph(dir.path(), "graph", "l3.png");
    assert_eq!(run.status.code(), Some(1), "{run:?}");
    assert_eq!(
        String::from_utf8_lossy(&run.stderr),
        "ERROR: Could not save png to 'l3.png'\n"
    );
}

#[test]
fn restore_follows_a_link_only_with_force() {
    let dir = fixture();
    let path = |name: &str| dir.path().join(name);
    let xml = rrdtool(dir.path(), &["dump", "a.rrd"]);
    std::fs::write(path("a.xml"), xml.stdout).unwrap();
    symlink("t4.rrd", path("l4.rrd")).unwrap();
    let run = rrdtool(dir.path(), &["restore", "a.xml", "l4.rrd"]);
    assert_eq!(run.status.code(), Some(1), "{run:?}");
    assert_eq!(
        String::from_utf8_lossy(&run.stderr),
        "ERROR: creating 'l4.rrd': File exists\n"
    );
    assert!(!path("t4.rrd").exists());
    symlink("victim", path("l5.rrd")).unwrap();
    let run = rrdtool(dir.path(), &["restore", "-f", "a.xml", "l5.rrd"]);
    assert!(run.status.success(), "{run:?}");
    let run = rrdtool(dir.path(), &["restore", "a.xml", "plain.rrd"]);
    assert!(run.status.success(), "{run:?}");
    assert_eq!(
        std::fs::read(path("victim")).unwrap(),
        std::fs::read(path("plain.rrd")).unwrap()
    );
}

#[test]
fn hard_linked_outputs_are_written() {
    let dir = fixture();
    let path = |name: &str| dir.path().join(name);
    std::fs::hard_link(path("victim"), path("h.xml")).unwrap();
    let run = rrdtool(dir.path(), &["dump", "a.rrd", "h.xml"]);
    assert!(run.status.success(), "{run:?}");
    let expected = rrdtool(dir.path(), &["dump", "a.rrd"]).stdout;
    assert_eq!(std::fs::read(path("victim")).unwrap(), expected);
}

#[test]
fn a_fifo_output_is_written_once_a_reader_opens_it() {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = fixture();
    let fifo = dir.path().join("fifo.xml");
    let name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: name is a valid NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let reader = {
        let fifo = fifo.clone();
        std::thread::spawn(move || std::fs::read(fifo).unwrap())
    };
    let run = rrdtool(dir.path(), &["dump", "a.rrd", "fifo.xml"]);
    // Should the command fail before opening the FIFO, a writer gives the
    // reader its end of file so the test cannot hang. The open fails until
    // the reader has opened its end, so it is retried.
    while !reader.is_finished() {
        let _ = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let received = reader.join().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(received, rrdtool(dir.path(), &["dump", "a.rrd"]).stdout);
}

#[test]
fn dump_removes_its_output_when_the_input_cannot_be_read() {
    let dir = fixture();
    let path = |name: &str| dir.path().join(name);
    std::fs::write(path("short.rrd"), b"RRD\0").unwrap();
    std::fs::create_dir(path("dir.rrd")).unwrap();
    for (input, error) in [
        (
            "missing.rrd",
            "ERROR: opening 'missing.rrd': No such file or directory\n",
        ),
        (
            "short.rrd",
            "ERROR: reached EOF while loading header rrd->stat_head\n",
        ),
        ("dir.rrd", "ERROR: mmaping file 'dir.rrd': "),
    ] {
        std::fs::write(path("out.xml"), b"old").unwrap();
        let run = rrdtool(dir.path(), &["dump", input, "out.xml"]);
        assert_eq!(run.status.code(), Some(1), "{input}: {run:?}");
        assert!(
            String::from_utf8_lossy(&run.stderr).starts_with(error),
            "{input}: {run:?}"
        );
        assert!(!path("out.xml").exists(), "{input}");
    }
    // The link is removed and its target stays empty.
    symlink("victim", path("link.xml")).unwrap();
    let run = rrdtool(dir.path(), &["dump", "missing.rrd", "link.xml"]);
    assert_eq!(run.status.code(), Some(1), "{run:?}");
    assert!(std::fs::symlink_metadata(path("link.xml")).is_err());
    assert_eq!(std::fs::read(path("victim")).unwrap(), b"");
    // An output that cannot be opened makes dump silent, before the input
    // is looked at.
    std::fs::create_dir(path("out.d")).unwrap();
    let run = rrdtool(dir.path(), &["dump", "missing.rrd", "out.d"]);
    assert_eq!(run.status.code(), Some(0), "{run:?}");
    assert!(run.stderr.is_empty(), "{run:?}");
}

#[test]
fn dump_keeps_an_empty_output_it_cannot_remove() {
    use std::os::unix::fs::PermissionsExt;
    // Root removes the file regardless of the directory's mode.
    if rustix::process::geteuid().is_root() {
        return;
    }
    let dir = fixture();
    let locked = dir.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::write(locked.join("out.xml"), b"old").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    let run = rrdtool(dir.path(), &["dump", "missing.rrd", "locked/out.xml"]);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(run.status.code(), Some(1), "{run:?}");
    assert_eq!(
        String::from_utf8_lossy(&run.stderr),
        "ERROR: opening 'missing.rrd': No such file or directory\n"
    );
    assert_eq!(std::fs::read(locked.join("out.xml")).unwrap(), b"");
}

#[test]
fn dump_refuses_to_write_over_its_input_under_any_name() {
    let dir = fixture();
    let path = |name: &str| dir.path().join(name);
    let original = std::fs::read(path("a.rrd")).unwrap();
    symlink("a.rrd", path("soft.rrd")).unwrap();
    std::fs::hard_link(path("a.rrd"), path("hard.rrd")).unwrap();
    for (input, output) in [
        ("a.rrd", "a.rrd"),
        ("a.rrd", "./a.rrd"),
        ("a.rrd", "soft.rrd"),
        ("a.rrd", "hard.rrd"),
        ("soft.rrd", "a.rrd"),
    ] {
        let run = rrdtool(dir.path(), &["dump", input, output]);
        assert_eq!(run.status.code(), Some(1), "{output}: {run:?}");
        assert_eq!(
            String::from_utf8_lossy(&run.stderr),
            format!("ERROR: refusing to write the dump over its input '{input}'\n")
        );
        assert_eq!(std::fs::read(path("a.rrd")).unwrap(), original, "{output}");
    }
}

fn sides() -> Option<common::Sides> {
    common::Sides::new(
        &[&[
            "create",
            "a.rrd",
            "--start",
            "1700000000",
            "--step",
            "300",
            "DS:x:GAUGE:600:U:U",
            "RRA:AVERAGE:0.5:1:10",
        ]],
        &[],
    )
}

#[test]
fn unwritable_output_paths_report_like_rrdtool() {
    let Some(sides) = sides() else { return };
    // RRDtool's dump returns -1 from a failed fopen without setting an
    // error, so dump is silent; the cairo PNG writer reports its own text.
    sides.assert_same(&["dump", "a.rrd", "/nonexistent/x"]);
    for command in ["graph", "graphv"] {
        let mut args = vec![command, "/nonexistent/x.png"];
        args.extend(GRAPH);
        sides.assert_same(&args);
    }
}

#[test]
fn fetch_resolution_beyond_i64_aligns_like_rrdtool() {
    let Some(sides) = sides() else { return };
    // RRDtool computes start % step in unsigned long.
    for resolution in ["9999999999999999999", "18446744073709551615"] {
        sides.assert_same(&[
            "fetch",
            "a.rrd",
            "AVERAGE",
            "-a",
            "-s",
            "1700000000",
            "-e",
            "1700000600",
            "-r",
            resolution,
        ]);
    }
}

#[test]
fn data_graphs_to_an_unwritable_path_print_the_data() {
    let Some(sides) = sides() else { return };
    // RRDtool's graph export keeps the buffer when the file cannot be opened, so the data
    // goes to stdout, followed by 0x0 for graph, and the exit status is 0.
    for command in ["graph", "graphv"] {
        for format in ["CSV", "TSV", "SSV", "XML", "XMLENUM", "JSON", "JSONTIME"] {
            let mut args = vec![command, "/nonexistent/x", "--imgformat", format];
            args.extend(GRAPH);
            sides.assert_same(&args);
        }
    }
}

#[test]
fn fetch_align_rejects_a_zero_resolution_like_rrdtool() {
    let Some(sides) = sides() else { return };
    for resolution in ["0", "0s", "0m"] {
        sides.assert_same(&["fetch", "a.rrd", "AVERAGE", "-a", "-r", resolution]);
    }
}

#[test]
fn graph_and_dump_write_to_character_devices() {
    let Some(sides) = sides() else { return };
    for command in ["graph", "graphv"] {
        let mut args = vec![command, "/dev/null"];
        args.extend(GRAPH);
        sides.assert_same(&args);
        let mut args = vec![command, "/dev/null", "--imgformat", "CSV"];
        args.extend(GRAPH);
        sides.assert_same(&args);
    }
    sides.assert_same(&["dump", "a.rrd", "/dev/null"]);
}

#[test]
fn output_through_a_symlink_reaches_a_device() {
    let dir = fixture();
    symlink("/dev/null", dir.path().join("null")).unwrap();
    let run = graph(dir.path(), "graph", "null");
    assert!(run.status.success(), "{run:?}");
    let run = rrdtool(dir.path(), &["dump", "a.rrd", "null"]);
    assert!(run.status.success(), "{run:?}");
    // A failed dump removes the link, as RRDtool does, and not the device.
    let run = rrdtool(dir.path(), &["dump", "missing.rrd", "null"]);
    assert_eq!(run.status.code(), Some(1), "{run:?}");
    assert!(std::fs::symlink_metadata(dir.path().join("null")).is_err());
    let run = rrdtool(dir.path(), &["dump", "missing.rrd", "/dev/null"]);
    assert_eq!(run.status.code(), Some(1), "{run:?}");
    assert!(Path::new("/dev/null").exists());
}
