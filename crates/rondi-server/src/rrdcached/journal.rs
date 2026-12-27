//! The `-j` journal: files named `rrd.journal.<seconds>.<microseconds>`
//! holding one request per line (RCD-30 to RCD-32).
//!
//! Lines are kept in a buffer of the file's block size and written in
//! whole blocks, so a daemon that is killed leaves the same prefix on disk
//! as the reference's buffered stream. The buffer is written out when a
//! file is closed: at rotation and at shutdown.

use super::config::LogLevel;
use super::files::{file_type, open_at, stat_at};
use super::log;
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;
use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

const PREFIX: &[u8] = b"rrd.journal";

/// The name of an unfinished copy, which a replay does not read.
const COPY: &str = "rondi.journal.copy";

/// A replayed line longer than this is skipped, like an overlong request.
const REPLAY_LINE_MAX: usize = 2 * 4096;

/// Group and other write permission.
const SHARED_WRITE: u32 = 0o022;

/// The sticky bit.
const STICKY: u32 = 0o1000;

pub(crate) struct Journal {
    directory: File,
    path: PathBuf,
    /// Files by generation: replayed files and the first file are
    /// generation 0, each rotation starts the next.
    files: Vec<(CString, u64)>,
    generation: u64,
    current: Option<File>,
    buffer: Vec<u8>,
    block: usize,
    /// Bytes handed to the journal since startup (`JournalBytes`).
    pub(crate) bytes: u64,
    /// Rotations since startup (`JournalRotate`).
    pub(crate) rotations: u64,
}

/// The end of the name of a copy that holds everything still needed from the
/// files before it.
const SUPERSEDES: &[u8] = b".full";

fn copy_name() -> CString {
    CString::new(COPY).expect("no NUL")
}

/// The time in a journal file's name. Names with another number of digits
/// do not sort by time and give none.
fn named_time(name: &CString) -> Option<Duration> {
    let text = name.to_str().ok()?.strip_prefix("rrd.journal.")?;
    let (seconds, rest) = text.split_once('.')?;
    let micros = rest.split('.').next()?;
    if seconds.len() != 10 || micros.len() != 6 {
        return None;
    }
    let seconds = Duration::from_secs(seconds.parse().ok()?);
    let time = seconds + Duration::from_micros(micros.parse().ok()?);
    (time.as_secs() < 9_999_999_999).then_some(time)
}

impl Journal {
    /// Opens the journal directory and lists the files to replay.
    // Rondi policy (RCD-30): a directory writable by group or others is
    // refused unless it is sticky and owned by the daemon user, so another
    // account cannot plant or swap journal files.
    pub(crate) fn open(path: &Path) -> io::Result<(Self, Vec<CString>)> {
        let directory = super::files::open_directory_path(path)?;
        let metadata = directory.metadata()?;
        let user = rustix::process::geteuid().as_raw();
        let shared = metadata.mode() & SHARED_WRITE != 0;
        let sticky = metadata.mode() & STICKY != 0;
        if shared && !(sticky && metadata.uid() == user) {
            return Err(io::Error::other(format!(
                "journal directory {} is writable by other users",
                path.display()
            )));
        }
        let mut journal = Self {
            directory,
            path: path.to_path_buf(),
            files: Vec::new(),
            generation: 0,
            current: None,
            buffer: Vec::new(),
            block: 4096,
            bytes: 0,
            rotations: 0,
        };
        // Left by a daemon that stopped while it copied.
        journal.remove(&copy_name());
        let replay = journal.existing()?;
        for name in &replay {
            journal.files.push((name.clone(), 0));
        }
        Ok((journal, replay))
    }

    /// The journal files present, in name order. A file named exactly
    /// `rrd.journal` is renamed to `rrd.journal.0001` first (RCD-31).
    fn existing(&self) -> io::Result<Vec<CString>> {
        let mut names = super::listing::read_names(&self.directory)?
            .into_iter()
            .map(|(name, _)| name)
            .filter(|name| name.starts_with(PREFIX))
            .collect::<Vec<_>>();
        if let Some(at) = names.iter().position(|name| name == PREFIX) {
            let from = CString::new(PREFIX).expect("no NUL");
            let to = CString::new(b"rrd.journal.0001".to_vec()).expect("no NUL");
            let renamed = rustix::fs::renameat(&self.directory, &from, &self.directory, &to);
            if renamed.is_ok() {
                names[at] = to.into_bytes();
            } else {
                names.remove(at);
            }
        }
        names.sort();
        names.dedup();
        Ok(names
            .into_iter()
            .filter_map(|name| CString::new(name).ok())
            .collect())
    }

    /// Opens a journal file for replay. Returns `None` for a name that is
    /// not a single-link regular file owned by the daemon user, including a
    /// symbolic link, which is skipped rather than followed.
    pub(crate) fn open_for_replay(&self, name: &CString) -> io::Result<Option<File>> {
        let file = match open_at(&self.directory, name, OFlags::RDONLY, Mode::empty()) {
            Ok(file) => file,
            Err(error) if Errno::from_io_error(&error) == Some(Errno::LOOP) => return Ok(None),
            Err(error) => return Err(error),
        };
        let metadata = file.metadata()?;
        let owned = metadata.uid() == rustix::process::geteuid().as_raw();
        if !metadata.is_file() || metadata.nlink() != 1 || !owned {
            return Ok(None);
        }
        Ok(Some(file))
    }

    /// The files to replay: those from the last copy that supersedes the
    /// older ones on. Only a file that would itself be replayed counts, or
    /// another account could hide the journals of a shared directory.
    pub(crate) fn to_replay<'a>(&self, files: &'a [CString]) -> &'a [CString] {
        let last = files.iter().rposition(|name| {
            name.as_bytes().ends_with(SUPERSEDES)
                && matches!(self.open_for_replay(name), Ok(Some(_)))
        });
        &files[last.unwrap_or(0)..]
    }

    /// Starts the first journal file.
    pub(crate) fn start(&mut self) -> io::Result<()> {
        self.begin_file()
    }

    // Rondi policy (RCD-31): a replay reads the files in name order, so a
    // new file is named later than every other one even when the clock went
    // back.
    fn begin_file(&mut self) -> io::Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let tick = Duration::from_micros(1);
        let newest = self.files.iter().filter_map(|(name, _)| named_time(name));
        let mut time = newest.max().map_or(now, |newest| now.max(newest + tick));
        for _ in 0..1000 {
            let name = CString::new(format!(
                "rrd.journal.{}.{:06}",
                time.as_secs(),
                time.subsec_micros()
            ))
            .expect("no NUL");
            match open_at(
                &self.directory,
                &name,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::APPEND,
                Mode::from_raw_mode(0o600),
            ) {
                Ok(file) => {
                    let metadata = file.metadata()?;
                    self.block = usize::try_from(metadata.blksize())
                        .unwrap_or(4096)
                        .clamp(512, 1 << 20);
                    self.files.push((name, self.generation));
                    self.current = Some(file);
                    return Ok(());
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => time += tick,
                Err(error) => return Err(error),
            }
        }
        Err(Errno::EXIST.into())
    }

    /// Adds one line (without its LF).
    pub(crate) fn append(&mut self, line: &[u8]) {
        if self.current.is_none() {
            return;
        }
        self.bytes += line.len() as u64 + 1;
        self.buffer.extend_from_slice(line);
        self.buffer.push(b'\n');
        while self.buffer.len() >= self.block {
            let block = self.buffer.drain(..self.block).collect::<Vec<_>>();
            self.write(&block);
        }
    }

    fn write(&mut self, bytes: &[u8]) {
        if let Some(file) = &mut self.current
            && let Err(error) = file.write_all(bytes)
        {
            log::report(
                LogLevel::Err,
                &format!(
                    "cannot write the journal in {}: {error}",
                    self.path.display()
                ),
            );
            tracing::error!(
                journal = %self.path.display(),
                error = %error,
                "rrdcached_journal_write_failed"
            );
        }
    }

    fn close_current(&mut self) {
        let rest = std::mem::take(&mut self.buffer);
        if !rest.is_empty() {
            self.write(&rest);
        }
        self.current = None;
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Starts a copy of waiting values, which `finish_copy` names.
    pub(crate) fn start_copy(&self) -> io::Result<File> {
        let copy = copy_name();
        self.remove(&copy);
        open_at(
            &self.directory,
            &copy,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
            Mode::from_raw_mode(0o600),
        )
    }

    /// Names a complete copy, so that a replay reads it after the files older
    /// than generation `closed` and before that generation. The values an
    /// entry had when `closed` ended are all there or written, so that file
    /// only repeats them. Until the copy has its name a replay ignores it.
    /// With `supersedes` a replay ignores the older files from then on, so
    /// they can be removed one after the other.
    pub(crate) fn finish_copy(&mut self, closed: u64, supersedes: bool) -> io::Result<()> {
        let (old, kept): (Vec<_>, Vec<_>) = self
            .files
            .iter()
            .partition(|(_, generation)| *generation < closed);
        let last = old.iter().map(|(name, _)| name).max();
        let mut name = last
            .map_or(&b"rrd.journal.0"[..], |name| name.as_bytes())
            .to_vec();
        name.extend_from_slice(if supersedes { SUPERSEDES } else { b".copy" });
        let name = CString::new(name).expect("no NUL");
        if kept.iter().any(|(kept, _)| *kept <= name) {
            // Files named by something else are in the directory.
            return Err(io::Error::other("journal files are not in order"));
        }
        rustix::fs::renameat(&self.directory, copy_name(), &self.directory, &name)?;
        self.files.push((name, closed));
        Ok(())
    }

    /// Reports a copy that failed and removes what there is of it.
    pub(crate) fn abandon_copy(&self, error: &io::Error) {
        self.remove(&copy_name());
        log::report(
            LogLevel::Err,
            &format!(
                "cannot copy waiting updates to a new journal file in {}: {error}; older files \
                 are kept",
                self.path.display()
            ),
        );
        tracing::error!(
            journal = %self.path.display(),
            error = %error,
            "rrdcached_journal_copy_failed"
        );
    }

    /// Starts a new file. Returns whether there is one.
    pub(crate) fn begin_next(&mut self) -> bool {
        self.close_current();
        self.generation += 1;
        self.rotations += 1;
        let started = self.begin_file();
        if let Err(error) = &started {
            log::report(
                LogLevel::Err,
                &format!(
                    "cannot start a journal file in {}: {error}; updates are not journaled",
                    self.path.display()
                ),
            );
            tracing::error!(
                journal = %self.path.display(),
                error = %error,
                "rrdcached_journal_rotate_failed"
            );
        }
        started.is_ok()
    }

    /// Says that no file was removed, because they add up while this lasts.
    pub(crate) fn report_kept(&self) {
        log::report(
            LogLevel::Warning,
            &format!(
                "older journal files in {} are kept: updates in them are not written yet",
                self.path.display()
            ),
        );
        tracing::warn!(
            journal = %self.path.display(),
            files = self.files.len(),
            "rrdcached_journal_files_kept"
        );
    }

    /// Removes the files older than the previous one, in replay order, so that
    /// a `forget` never goes before what it drops.
    // Compatibility: each -f interval starts a new journal and deletes the
    // set before the previous one, so two generations remain (RCD-31,
    // rrdcached_journal_shutdown_and_rotation_match_upstream).
    // Provenance: rrdcached(1) and black-box compatibility test.
    pub(crate) fn remove_old(&mut self) {
        let keep = self.generation.saturating_sub(1);
        let (mut old, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.files)
            .into_iter()
            .partition(|(_, generation)| *generation < keep);
        self.files = kept;
        old.sort();
        for (name, _) in old {
            self.remove(&name);
        }
    }

    /// Writes out the buffer and closes the journal, removing every
    /// journal file when the pending values were written.
    pub(crate) fn finish(&mut self, remove: bool) {
        self.close_current();
        if remove {
            for (name, _) in std::mem::take(&mut self.files) {
                self.remove(&name);
            }
        }
    }

    fn remove(&self, name: &CString) {
        // Only a regular file is removed; anything else under the name is
        // not one of ours.
        if stat_at(&self.directory, name)
            .is_ok_and(|status| file_type(&status) == FileType::RegularFile)
        {
            let _ = rustix::fs::unlinkat(&self.directory, name.as_c_str(), AtFlags::empty());
        }
    }

    pub(crate) fn display(&self, name: &CString) -> PathBuf {
        self.path.join(OsStr::from_bytes(name.as_bytes()))
    }
}

/// Calls `each` with every LF-terminated line of a journal file, reading
/// it in pieces so a large file is never held whole. A line longer than
/// [`REPLAY_LINE_MAX`] is skipped; a last line without LF was never
/// completely written and is not replayed (RCD-32).
pub(crate) fn each_line(reader: impl Read, mut each: impl FnMut(&[u8])) -> Result<(), String> {
    let mut reader = std::io::BufReader::new(reader);
    let mut line = Vec::new();
    let mut overlong = false;
    loop {
        let available =
            std::io::BufRead::fill_buf(&mut reader).map_err(|error| error.to_string())?;
        if available.is_empty() {
            return Ok(());
        }
        let (taken, complete) = match available.iter().position(|&byte| byte == b'\n') {
            Some(at) => (at, true),
            None => (available.len(), false),
        };
        if !overlong {
            if line.len() + taken > REPLAY_LINE_MAX {
                overlong = true;
                line.clear();
            } else {
                line.extend_from_slice(&available[..taken]);
            }
        }
        std::io::BufRead::consume(&mut reader, taken + usize::from(complete));
        if complete {
            if !overlong {
                each(&line);
            }
            line.clear();
            overlong = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Journal {
        fn rotate(&mut self) {
            if self.begin_next() {
                self.remove_old();
            }
        }
    }
    use std::os::unix::fs::PermissionsExt;

    fn lines(text: &[u8]) -> Vec<Vec<u8>> {
        let mut found = Vec::new();
        each_line(text, |line| {
            found.push(line.to_vec());
        })
        .unwrap();
        found
    }

    // Rondi policy (RCD-31): files from a clock that ran ahead still sort
    // before the ones started after it was corrected.
    #[test]
    fn new_files_sort_last_when_the_clock_went_back() {
        let temp = tempfile::tempdir().unwrap();
        for name in ["rrd.journal.0001", "rrd.journal.5000000000.999999"] {
            std::fs::write(temp.path().join(name), b"").unwrap();
        }
        let (mut journal, _) = Journal::open(temp.path()).unwrap();
        journal.start().unwrap();
        journal.rotate();
        let names = journal.files.iter().map(|(name, _)| name.to_str().unwrap());
        assert_eq!(
            names.collect::<Vec<_>>(),
            [
                "rrd.journal.0001",
                "rrd.journal.5000000000.999999",
                "rrd.journal.5000000001.000000",
                "rrd.journal.5000000001.000001",
            ]
        );
    }

    #[test]
    fn only_complete_lines_replay() {
        assert_eq!(lines(b"a\nb\nc"), [b"a".to_vec(), b"b".to_vec()]);
        assert_eq!(
            lines(b"a\n\nb\n"),
            [b"a".to_vec(), Vec::new(), b"b".to_vec()]
        );
        assert!(lines(b"partial").is_empty());
        assert!(lines(b"").is_empty());
        let long = [vec![b'x'; REPLAY_LINE_MAX + 1], b"\nok\n".to_vec()].concat();
        assert_eq!(lines(&long), [b"ok".to_vec()]);
        let exact = [vec![b'x'; REPLAY_LINE_MAX], b"\n".to_vec()].concat();
        assert_eq!(lines(&exact)[0].len(), REPLAY_LINE_MAX);
    }

    #[test]
    fn lines_reach_the_file_in_whole_blocks() {
        let temp = tempfile::tempdir().unwrap();
        let (mut journal, replay) = Journal::open(temp.path()).unwrap();
        assert!(replay.is_empty());
        journal.start().unwrap();
        let block = journal.block;
        journal.append(b"update a.rrd 1:1");
        let name = journal.files[0].0.clone();
        let on_disk =
            || std::fs::read(temp.path().join(OsStr::from_bytes(name.as_bytes()))).unwrap();
        assert!(on_disk().is_empty());
        let line = vec![b'x'; block];
        journal.append(&line);
        assert_eq!(on_disk().len(), block);
        journal.finish(false);
        assert_eq!(on_disk().len(), 17 + block + 1);
        assert_eq!(journal.bytes, 17 + block as u64 + 1);
        let mode = std::fs::metadata(temp.path().join(OsStr::from_bytes(name.as_bytes())))
            .unwrap()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn rotation_keeps_two_generations() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("rrd.journal"), b"update a.rrd 1:1\n").unwrap();
        std::fs::write(temp.path().join("other.file"), b"x").unwrap();
        let (mut journal, replay) = Journal::open(temp.path()).unwrap();
        assert_eq!(replay, [CString::new("rrd.journal.0001").unwrap()]);
        let mut text = Vec::new();
        journal
            .open_for_replay(&replay[0])
            .unwrap()
            .unwrap()
            .read_to_end(&mut text)
            .unwrap();
        assert_eq!(text, b"update a.rrd 1:1\n");
        journal.start().unwrap();
        let count = || {
            std::fs::read_dir(temp.path())
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .unwrap()
                        .file_name()
                        .as_bytes()
                        .starts_with(PREFIX)
                })
                .count()
        };
        assert_eq!(count(), 2);
        journal.rotate();
        assert_eq!(count(), 3);
        std::thread::sleep(std::time::Duration::from_millis(2));
        journal.rotate();
        assert_eq!(count(), 2);
        assert_eq!(journal.rotations, 2);
        journal.finish(true);
        assert_eq!(count(), 0);
        assert!(temp.path().join("other.file").exists());
    }

    #[test]
    fn shared_directories_must_be_sticky_and_owned() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(Journal::open(temp.path()).is_err());
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o1777)).unwrap();
        assert!(Journal::open(temp.path()).is_ok());
    }

    #[test]
    fn linked_or_foreign_files_are_not_replayed() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("rrd.journal.1.000000"), b"x\n").unwrap();
        std::fs::hard_link(
            temp.path().join("rrd.journal.1.000000"),
            temp.path().join("rrd.journal.2.000000"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            "rrd.journal.1.000000",
            temp.path().join("rrd.journal.3.000000"),
        )
        .unwrap();
        let (journal, replay) = Journal::open(temp.path()).unwrap();
        assert_eq!(replay.len(), 3);
        for name in &replay {
            assert!(journal.open_for_replay(name).unwrap().is_none());
        }
    }

    // A file that is not replayed must not make a replay skip others.
    #[test]
    fn only_a_replayable_copy_supersedes_older_files() {
        let temp = tempfile::tempdir().unwrap();
        for name in ["1.000000", "1.000000.full", "2.000000"] {
            std::fs::write(temp.path().join(format!("rrd.journal.{name}")), b"x\n").unwrap();
        }
        let link = temp.path().join("rrd.journal.2.000000.full");
        std::os::unix::fs::symlink("rrd.journal.1.000000", &link).unwrap();
        std::fs::create_dir(temp.path().join("rrd.journal.3.full")).unwrap();
        let (journal, files) = Journal::open(temp.path()).unwrap();
        assert_eq!(files.len(), 5);
        assert_eq!(journal.to_replay(&files), &files[1..]);
        std::fs::remove_file(temp.path().join("rrd.journal.1.000000.full")).unwrap();
        let (journal, files) = Journal::open(temp.path()).unwrap();
        assert_eq!(journal.to_replay(&files), files);
    }

    #[test]
    fn failed_rotation_preserves_older_generations_and_stops_counting_unwritten_bytes() {
        if rustix::process::geteuid().is_root() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let (mut journal, _) = Journal::open(temp.path()).unwrap();
        journal.start().unwrap();
        journal.append(b"update a.rrd 1:1");
        std::thread::sleep(std::time::Duration::from_millis(2));
        journal.rotate();
        journal.append(b"update a.rrd 2:2");
        let count_journals = || {
            std::fs::read_dir(temp.path())
                .unwrap()
                .filter(|e| {
                    e.as_ref()
                        .unwrap()
                        .file_name()
                        .as_bytes()
                        .starts_with(PREFIX)
                })
                .count()
        };
        assert_eq!(count_journals(), 2);

        // Revoke write permission so begin_file() fails during rotate().
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        journal.rotate();
        let recorded = journal.bytes;
        journal.append(b"update a.rrd 3:3");
        assert_eq!(journal.bytes, recorded);
        std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(count_journals(), 2);
        journal.finish(true);
    }
}
