#![cfg(unix)]
//! `open_output_file` opens a command's output as RRDtool does (cli.md
//! CLI-80): links, FIFOs and devices are written through.
use rondi::open_output_file;
use std::io::Write;
use std::os::unix::fs::FileTypeExt;

fn mkfifo(path: &std::path::Path) {
    let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: name is a valid NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
}

fn close_on_exec(file: &std::fs::File) -> bool {
    // SAFETY: the descriptor is open.
    let flags = unsafe { libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(file), libc::F_GETFD) };
    flags & libc::FD_CLOEXEC != 0
}

#[test]
fn symbolic_links_are_followed() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    std::fs::write(&target, b"old").unwrap();
    let linked = dir.path().join("linked");
    std::os::unix::fs::symlink(&target, &linked).unwrap();
    let mut file = open_output_file(&linked, false).unwrap();
    assert!(close_on_exec(&file));
    file.write_all(b"new").unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"new");

    let missing = dir.path().join("missing");
    let dangling = dir.path().join("dangling");
    std::os::unix::fs::symlink(&missing, &dangling).unwrap();
    open_output_file(&dangling, false).unwrap();
    assert!(missing.is_file());

    let nowhere = dir.path().join("nowhere");
    std::os::unix::fs::symlink(dir.path().join("nodir/x"), &nowhere).unwrap();
    let error = open_output_file(&nowhere, false).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::ENOENT));
}

#[test]
fn exclusive_creation_fails_on_any_existing_name() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out");
    open_output_file(&path, true).unwrap();
    std::fs::write(&path, b"keep").unwrap();
    let error = open_output_file(&path, true).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::EEXIST));
    assert_eq!(std::fs::read(&path).unwrap(), b"keep");
    let dangling = dir.path().join("dangling");
    std::os::unix::fs::symlink(dir.path().join("missing"), &dangling).unwrap();
    let error = open_output_file(&dangling, true).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::EEXIST));
    assert!(!dir.path().join("missing").exists());
}

#[test]
fn hard_linked_files_are_opened_without_truncation() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("target");
    std::fs::write(&target, b"unchanged").unwrap();
    let linked = dir.path().join("linked");
    std::fs::hard_link(&target, &linked).unwrap();
    open_output_file(&linked, false).unwrap();
    assert_eq!(std::fs::read(target).unwrap(), b"unchanged");
}

#[test]
fn a_fifo_opens_once_a_reader_does() {
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("fifo");
    mkfifo(&fifo);
    let reader = {
        let fifo = fifo.clone();
        std::thread::spawn(move || std::fs::read(fifo).unwrap())
    };
    let mut file = open_output_file(&fifo, false).unwrap();
    file.write_all(b"through").unwrap();
    drop(file);
    assert_eq!(reader.join().unwrap(), b"through");
}

#[test]
fn character_devices_open_directly_and_through_a_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let device = open_output_file(std::path::Path::new("/dev/null"), false).unwrap();
    assert!(device.metadata().unwrap().file_type().is_char_device());
    let linked = dir.path().join("null");
    std::os::unix::fs::symlink("/dev/null", &linked).unwrap();
    let mut device = open_output_file(&linked, false).unwrap();
    assert!(device.metadata().unwrap().file_type().is_char_device());
    device.write_all(b"discarded").unwrap();
}

#[test]
fn files_owned_by_another_user_are_written() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    // Ownership changes require root; the Linux oracle job runs as root.
    if !rustix::process::geteuid().is_root() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("foreign");
    std::fs::write(&path, b"old").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
    let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: name is a valid NUL-terminated path.
    assert_eq!(unsafe { libc::chown(name.as_ptr(), 65534, 65534) }, 0);
    assert_eq!(std::fs::metadata(&path).unwrap().uid(), 65534);
    open_output_file(&path, false)
        .unwrap()
        .write_all(b"new")
        .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"new");
}
