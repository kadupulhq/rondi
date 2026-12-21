//! Read and fetch support for RRDtool versions 0003-0005 on the common 64-bit
//! little-endian layout. Operations reject source/archive features they do not implement.

use crate::storage::StoreError;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[cfg(unix)]
use rustix::fs::OFlags;

pub(crate) const STAT_HEAD_LEN: usize = 128;
pub(crate) const DS_DEF_LEN: usize = 120;
pub(crate) const RRA_DEF_LEN: usize = 120;
pub(crate) const LIVE_HEAD_LEN: usize = 16;
pub(crate) const PDP_PREP_LEN: usize = 112;
pub(crate) const CDP_PREP_LEN: usize = 80;
pub(crate) const RRA_PTR_LEN: usize = 8;
pub(crate) const VALUE_LEN: usize = 8;
pub(crate) const FLOAT_COOKIE: f64 = 8.642135E130;

/// Match the NaN produced by RRDtool's DNAN: the pinned x86_64
/// build uses a negative quiet NaN, while aarch64 and the other supported
/// targets use the positive quiet NaN representation.
#[inline]
pub(crate) fn rrd_nan() -> f64 {
    #[cfg(target_arch = "x86_64")]
    {
        f64::from_bits(0xfff8_0000_0000_0000)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        f64::NAN
    }
}

/// Evaluate `a * b + c` the way the pinned RRDtool builds do. GCC and Clang
/// contract this pattern into a fused multiply-add on aarch64, which always
/// has the instruction, while baseline x86_64 builds round the product first
/// because the compiler may not assume FMA hardware there. Callers pass the
/// operand split observed from the pinned build's output (update.md UP-35),
/// since only one product of an `a * b - c * d` expression is fused.
#[inline]
pub(crate) fn rrd_mul_add(a: f64, b: f64, c: f64) -> f64 {
    #[cfg(target_arch = "aarch64")]
    {
        a.mul_add(b, c)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        a * b + c
    }
}

/// Create an RRDtool file from `DS:` and `RRA:` definitions; the data
/// sources are parsed before the archives. A step of 0 means the default.
pub fn create_rrd_file(
    path: impl AsRef<Path>,
    start: i64,
    step: u64,
    data_sources: &[String],
    archives: &[String],
    no_overwrite: bool,
) -> Result<(), StoreError> {
    if start < 315_360_000 {
        return Err(StoreError::Rrd(
            "the first entry to the RRD should be after 1980".into(),
        ));
    }
    let path = path.as_ref();
    let filename = path
        .to_str()
        .ok_or_else(|| StoreError::RrdUnsupported("RRD path is not UTF-8".into()))?;
    let argv = data_sources
        .iter()
        .chain(archives)
        .cloned()
        .collect::<Vec<_>>();
    let options = crate::rrd_create::CreateOptions {
        step: (step != 0).then_some(step),
        start: Some(start),
        no_overwrite,
        template: None,
        sources: &[],
    };
    crate::rrd_create::create_rrd(filename, &options, &argv)
}

/// The parts of an existing file that `create` copies from a `--template`:
/// its step, last update and the raw DS and RRA definitions.
pub(crate) struct TemplateDefinitions {
    pub(crate) pdp_step: u64,
    pub(crate) last_up: i64,
    pub(crate) ds_defs: Vec<[u8; DS_DEF_LEN]>,
    pub(crate) rra_defs: Vec<[u8; RRA_DEF_LEN]>,
}

/// Reads the definitions of the template `path`, already open and locked.
pub(crate) fn read_template_definitions(
    mut file: RrdFileLock,
    path: &Path,
) -> Result<TemplateDefinitions, StoreError> {
    let info = read_info(&mut file, path)?;
    let ds_count = info.data_sources.len();
    let rra_count = info.archives.len();
    let live_start = STAT_HEAD_LEN + ds_count * DS_DEF_LEN + rra_count * RRA_DEF_LEN;
    let mut header = vec![0; live_start];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut header)?;
    let definitions = |start: usize, count: usize, length: usize| {
        (0..count)
            .map(|index| {
                let offset = start + index * length;
                header[offset..offset + length].try_into().unwrap()
            })
            .collect::<Vec<[u8; 120]>>()
    };
    Ok(TemplateDefinitions {
        pdp_step: info.step,
        last_up: info.last_update,
        ds_defs: definitions(STAT_HEAD_LEN, ds_count, DS_DEF_LEN),
        rra_defs: definitions(
            STAT_HEAD_LEN + ds_count * DS_DEF_LEN,
            rra_count,
            RRA_DEF_LEN,
        ),
    })
}

/// Parse RRDtool's integer or suffixed duration syntax, reporting
/// The duration parser's text without a prefix.
pub fn parse_rrd_scaled_duration(text: &str, divisor: u64) -> Result<u64, StoreError> {
    rrd_scaled_duration(text, divisor).map_err(|reason| StoreError::Rrd(reason.into()))
}

/// RRDtool's duration parser: a bare count is not scaled; a
/// suffixed duration must divide evenly. A count beyond 2^64-1 saturates and
/// the suffix multiplication wraps modulo 2^64 (create.md CR-13).
pub(crate) fn rrd_scaled_duration(token: &str, divisor: u64) -> Result<u64, &'static str> {
    let bytes = token.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_digit) {
        return Err("value must be (suffixed) positive number");
    }
    let digits = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    let mut value = bytes[..digits].iter().fold(0_u64, |total, digit| {
        total
            .checked_mul(10)
            .and_then(|total| total.checked_add(u64::from(digit - b'0')))
            .unwrap_or(u64::MAX)
    });
    if divisor == 0 {
        return Err("INTERNAL ERROR: Zero divisor");
    }
    let multiplier = match bytes.get(digits) {
        None => 0,
        Some(b's') => 1,
        Some(b'm') => 60,
        Some(b'h') => 60 * 60,
        Some(b'd') => 24 * 60 * 60,
        Some(b'w') => 7 * 24 * 60 * 60,
        Some(b'M') => 31 * 24 * 60 * 60,
        Some(b'y') => 366 * 24 * 60 * 60,
        Some(_) => return Err("value has trailing garbage"),
    };
    if multiplier != 0 {
        value = value.wrapping_mul(multiplier);
    }
    if value == 0 {
        return Err("value must be positive");
    }
    if multiplier != 0 {
        if value % divisor != 0 {
            return Err("value would truncate when scaled");
        }
        value /= divisor;
    }
    Ok(value)
}

#[derive(Debug, Clone, PartialEq)]
pub struct RrdInfo {
    pub version: String,
    pub step: u64,
    pub last_update: i64,
    /// Microsecond component of the RRDtool live header's last update time.
    pub last_update_usec: u64,
    pub header_size: usize,
    /// 16, or 8 for a version 0001/0002 file whose live head is a time_t.
    pub(crate) live_head_len: usize,
    pub data_sources: Vec<RrdDataSourceInfo>,
    pub archives: Vec<RrdArchiveInfo>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RrdDataSourceInfo {
    pub name: String,
    pub kind: String,
    pub heartbeat: u64,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
    pub last_value: String,
    /// The on-disk bytes behind `name`, `kind` and `last_value`, which
    /// RRDtool prints as they are even when they are not UTF-8.
    pub raw_name: Vec<u8>,
    pub raw_kind: Vec<u8>,
    pub raw_last_value: Vec<u8>,
    pub pdp_value: f64,
    pub unknown_seconds: u64,
    /// For a `COMPUTE` source, its expression as `info` and `dump` show it
    /// (CP-8); `None` for every other type.
    pub cdef: Option<Vec<u8>>,
    /// The compiled expression of a `COMPUTE` source, when its stored
    /// nodes decode.
    pub(crate) program: Option<crate::rpn::ComputeProgram>,
}

impl RrdDataSourceInfo {
    /// Whether this is a computed source (CP-5).
    pub(crate) fn is_computed(&self) -> bool {
        self.raw_kind == b"COMPUTE"
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RrdArchiveInfo {
    pub consolidation: String,
    /// The on-disk bytes behind `consolidation`.
    pub raw_consolidation: Vec<u8>,
    pub rows: u64,
    pub pdp_per_row: u64,
    pub xff: f64,
    /// The ten parameter slots as raw little-endian words (RS-53); slot 0
    /// is `xff`.
    pub(crate) param_words: [u64; 10],
    pub current_row: u64,
    pub cdp_prep: Vec<RrdCdpPrepInfo>,
    pub(crate) data_offset: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RrdCdpPrepInfo {
    pub value: f64,
    pub unknown_datapoints: u64,
    pub primary_value: f64,
    pub secondary_value: f64,
    /// The ten CDP slots as raw words (RS-53); words 0, 1, 8 and 9 agree
    /// with `value`, `unknown_datapoints`, `primary_value` and
    /// `secondary_value`.
    pub(crate) words: [u64; 10],
}

pub(crate) fn inspect_path(path: &Path) -> Result<RrdInfo, StoreError> {
    let mut file = RrdFileLock::shared(open_rrd_read(path)?)?;
    read_info(&mut file, path)
}

/// [`inspect_rrd_file`] on a file the caller opened, so the header comes
/// from the descriptor it checked. `path` names it in errors.
pub fn inspect_rrd_open_file(file: File, path: &Path) -> Result<RrdInfo, StoreError> {
    let mut file = RrdFileLock::shared(file)?;
    file.seek(SeekFrom::Start(0))?;
    read_info(&mut file, path)
}

/// The layout a `tune` command reads its file with: the one the file's
/// version selected when the command first opened it. `--smoothing-window`
/// and `--smoothing-window-deviation` can raise a version 0001 or 0002 file
/// to `0004`; the options and structure words after them still read it
/// with the 8-byte live head (docs/compatibility/holt-winters.md HW-34b).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TuneLayout {
    live_head_len: usize,
}

impl TuneLayout {
    /// The layout `info` was read with.
    pub fn of(info: &RrdInfo) -> Self {
        Self {
            live_head_len: info.live_head_len,
        }
    }

    pub(crate) fn live_head_len(self) -> usize {
        self.live_head_len
    }

    /// Reads the header of the file at `path` in this layout.
    pub fn inspect_path(self, path: &Path) -> Result<RrdInfo, StoreError> {
        self.inspect(open_rrd_read(path)?, path)
    }

    /// Reads the header of `file`, which the caller opened, in this layout.
    /// `path` names it in errors.
    pub fn inspect(self, file: File, path: &Path) -> Result<RrdInfo, StoreError> {
        let mut file = RrdFileLock::shared(file)?;
        file.seek(SeekFrom::Start(0))?;
        read_info_pinned(&file, path, self.live_head_len)
    }
}

/// Refuses an archive whose rows, sized without wrapping, do not fit in the
/// file. RRDtool accepts such a file because it checks only the wrapped
/// total; the readers that walk every row then hang or read outside the
/// mapping (docs/COMPATIBILITY_DEFECTS.md ID-001).
pub(crate) fn require_rows_in_file(
    info: &RrdInfo,
    archive: &RrdArchiveInfo,
    file_len: u64,
) -> Result<(), StoreError> {
    let row_bytes = info.data_sources.len() as u64 * VALUE_LEN as u64;
    let in_file = archive
        .rows
        .checked_mul(row_bytes)
        .and_then(|length| archive.data_offset.checked_add(length))
        .is_some_and(|end| end <= file_len);
    if in_file {
        Ok(())
    } else {
        Err(StoreError::RrdFormat(
            "RRA rows extend past the end of the file".into(),
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RrdResizeAction {
    Grow,
    Shrink,
}

/// Inspect the bounded metadata header of a supported RRDtool file.
pub fn inspect_rrd_file(path: impl AsRef<Path>) -> Result<RrdInfo, StoreError> {
    inspect_path(path.as_ref())
}

// `dump` lives in `rrd_dump`.
pub use crate::rrd_dump::{
    RrdDump, RrdDumpHeader, cf_conv_error, dst_conv_error, dump_rrd_file,
    dump_rrd_file_with_header, dump_rrd_file_with_header_bytes, dump_rrd_open_file,
    dump_rrd_open_file_bytes, rrd_name_error,
};
pub(crate) use crate::rrd_dump::{format_rrd_float, format_rrd_value};

// `fetch` and `first` live in `rrd_fetch`.
pub use crate::rrd_fetch::{
    RrdFetchRows, fetch_rrd_file, fetch_rrd_open_file, fetch_rrd_open_rows, fetch_rrd_rows,
    first_rrd_time, first_rrd_time_from_info,
};

// The reader that opens and checks a file lives in `rrd_open`.
pub(crate) use crate::rrd_open::{
    open_rrd_read, read_info, read_info_and_header, read_info_pinned, rrd_strerror, version_number,
};

/// A descriptor holding RRDtool's whole-file `fcntl` lock.
///
/// `fcntl` record locks belong to the process, so they never exclude another
/// thread, and closing any descriptor for the file drops every lock the
/// process holds on it. Locked access is therefore also serialized per inode
/// inside the process, and the descriptor is closed before the next thread may
/// open its own lock on that inode.
pub(crate) struct RrdFileLock {
    file: Option<File>,
    #[cfg(unix)]
    key: (u64, u64),
}

/// The inodes this process holds locked, and how many threads wait for one
/// of them to be released.
#[cfg(unix)]
struct LockTable {
    held: std::collections::BTreeSet<(u64, u64)>,
    waiting: usize,
}

#[cfg(unix)]
static LOCKED_RRD_FILES: std::sync::Mutex<LockTable> = std::sync::Mutex::new(LockTable {
    held: std::collections::BTreeSet::new(),
    waiting: 0,
});
#[cfg(unix)]
static LOCKED_RRD_FILE_RELEASED: std::sync::Condvar = std::sync::Condvar::new();

#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum RrdLockMode {
    Try,
    Block,
    None,
}

#[cfg(unix)]
thread_local! {
    static LOCK_MODE_OPTION: std::cell::Cell<Option<RrdLockMode>> =
        const { std::cell::Cell::new(None) };
}

/// Parses a locking mode; an empty string is the default.
#[cfg(unix)]
fn parse_rrd_lock_mode(mode: &str) -> Option<RrdLockMode> {
    match mode {
        "" | "try" => Some(RrdLockMode::Try),
        "block" => Some(RrdLockMode::Block),
        "none" => Some(RrdLockMode::None),
        _ => None,
    }
}

/// Whether `rrdtool update --locking` accepts `mode`.
pub fn is_rrd_locking_mode(mode: &str) -> bool {
    #[cfg(unix)]
    {
        parse_rrd_lock_mode(mode).is_some()
    }
    #[cfg(not(unix))]
    {
        matches!(mode, "" | "try" | "block" | "none")
    }
}

/// Runs `f` with the mode `update --locking` selected
/// in place of `$RRD_LOCKING`. An
/// empty mode leaves `$RRD_LOCKING` in charge.
pub fn with_rrd_locking<T>(mode: &str, f: impl FnOnce() -> T) -> T {
    #[cfg(unix)]
    {
        let selected = if mode.is_empty() {
            None
        } else {
            parse_rrd_lock_mode(mode)
        };
        let previous = LOCK_MODE_OPTION.with(|cell| cell.replace(selected));
        let result = f();
        LOCK_MODE_OPTION.with(|cell| cell.set(previous));
        result
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
        f()
    }
}

/// RRDtool reads `$RRD_LOCKING` on every open and defaults to a single
/// non-blocking attempt, so a held lock fails with "could not lock RRD".
#[cfg(unix)]
fn rrd_lock_mode() -> RrdLockMode {
    if let Some(mode) = LOCK_MODE_OPTION.with(std::cell::Cell::get) {
        return mode;
    }
    match std::env::var_os("RRD_LOCKING") {
        None => RrdLockMode::Try,
        Some(value) => match value.to_str() {
            Some("" | "try") => RrdLockMode::Try,
            Some("block") => RrdLockMode::Block,
            Some("none") => RrdLockMode::None,
            _ => {
                eprintln!(
                    "unsupported locking mode '{}' in $RRD_LOCKING; assuming 'try'",
                    value.to_string_lossy()
                );
                RrdLockMode::Try
            }
        },
    }
}

impl RrdFileLock {
    #[cfg(unix)]
    pub(crate) fn shared(file: File) -> Result<Self, StoreError> {
        Self::lock(file, false)
    }

    #[cfg(unix)]
    pub(crate) fn exclusive(file: File) -> Result<Self, StoreError> {
        Self::lock(file, true)
    }

    #[cfg(unix)]
    fn lock(file: File, exclusive: bool) -> Result<Self, StoreError> {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        let key = (metadata.dev(), metadata.ino());
        {
            let mut table = LOCKED_RRD_FILES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while table.held.contains(&key) {
                table.waiting += 1;
                table = LOCKED_RRD_FILE_RELEASED
                    .wait(table)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                table.waiting -= 1;
            }
            table.held.insert(key);
        }
        // From here on, Drop closes the descriptor and releases the inode.
        let guard = Self {
            file: Some(file),
            key,
        };
        use rustix::fs::FlockOperation;
        // A whole-file POSIX record lock, the kind RRDtool takes, so the two
        // exclude each other.
        let operation = match (rrd_lock_mode(), exclusive) {
            (RrdLockMode::None, _) => return Ok(guard),
            (RrdLockMode::Try, true) => FlockOperation::NonBlockingLockExclusive,
            (RrdLockMode::Try, false) => FlockOperation::NonBlockingLockShared,
            (RrdLockMode::Block, true) => FlockOperation::LockExclusive,
            (RrdLockMode::Block, false) => FlockOperation::LockShared,
        };
        let file = guard
            .file
            .as_ref()
            .expect("locked RRD file is open until drop");
        rustix::fs::fcntl_lock(file, operation).map_err(|_| StoreError::RrdLocked)?;
        Ok(guard)
    }

    #[cfg(not(unix))]
    pub(crate) fn shared(_file: File) -> Result<Self, StoreError> {
        Err(StoreError::RrdUnsupported(
            "RRDtool-compatible advisory locking is unavailable on this platform".into(),
        ))
    }

    #[cfg(not(unix))]
    pub(crate) fn exclusive(_file: File) -> Result<Self, StoreError> {
        Err(StoreError::RrdUnsupported(
            "RRDtool-compatible advisory locking is unavailable on this platform".into(),
        ))
    }
}

impl std::ops::Deref for RrdFileLock {
    type Target = File;

    fn deref(&self) -> &File {
        self.file
            .as_ref()
            .expect("locked RRD file is open until drop")
    }
}

impl std::ops::DerefMut for RrdFileLock {
    fn deref_mut(&mut self) -> &mut File {
        self.file
            .as_mut()
            .expect("locked RRD file is open until drop")
    }
}

impl Drop for RrdFileLock {
    fn drop(&mut self) {
        // Closing the descriptor releases the fcntl lock. It must happen
        // before another thread can lock the inode, or this close would drop
        // that thread's lock as well.
        drop(self.file.take());
        #[cfg(unix)]
        {
            let mut table = LOCKED_RRD_FILES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            table.held.remove(&self.key);
            // Waking costs a system call; skip it when nobody waits.
            if table.waiting > 0 {
                LOCKED_RRD_FILE_RELEASED.notify_all();
            }
        }
    }
}

pub(crate) fn open_rrd_write(path: &Path) -> Result<File, StoreError> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true);
    options.open(path).map_err(|error| open_error(path, &error))
}

/// Opens an output file of a command for writing, as RRDtool does: the
/// path is followed like any other (a symbolic link to its target, which is
/// created when missing), a new file gets mode 0666 less the umask, and an
/// existing file keeps its mode. With `exclusive` the open fails when the
/// name exists, a symbolic link included. A FIFO is opened write-only, so
/// the open waits for a reader. The file is not truncated; callers that
/// truncate do so after any check of what was opened.
// Compatibility: RRDtool writes outputs through symbolic links, hard links,
// FIFOs and devices, and creates them with mode 0666 less the umask.
// Provenance: black-box; cli.md CLI-80.
pub fn open_output_file(path: &Path, exclusive: bool) -> std::io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    if exclusive {
        options.create_new(true);
    } else {
        options.create(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A terminal named as the output must not become the controlling
        // terminal. New files keep the standard creation mode, 0666 less
        // the umask, as RRDtool's outputs do (cli.md CLI-80).
        options.custom_flags(crate::safe_fs::custom_flags(
            OFlags::CLOEXEC | OFlags::NOCTTY,
        ));
    }
    options.open(path)
}

/// Closes an unlocked [`File`] handle to an RRD candidate only while no thread
/// in this process holds an advisory RRD file lock on the same `(dev, ino)`, so
/// `close(2)` cannot release another thread's POSIX `fcntl` record lock.
pub fn close_rrd_unlocked(file: File) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(metadata) = file.metadata() {
            let key = (metadata.dev(), metadata.ino());
            {
                let mut table = LOCKED_RRD_FILES
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                while table.held.contains(&key) {
                    table.waiting += 1;
                    table = LOCKED_RRD_FILE_RELEASED
                        .wait(table)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    table.waiting -= 1;
                }
                table.held.insert(key);
            }
            drop(file);
            let mut table = LOCKED_RRD_FILES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            table.held.remove(&key);
            if table.waiting > 0 {
                LOCKED_RRD_FILE_RELEASED.notify_all();
            }
            return;
        }
    }
    drop(file);
}

fn open_error(path: &Path, error: &std::io::Error) -> StoreError {
    StoreError::RrdFile(format!(
        "opening '{}': {}",
        path.display(),
        rrd_strerror(error)
    ))
}

/// RRDtool opens files with a zero step, pdp_cnt or row_cnt and then divides
/// by it, which traps on x86_64 and yields garbage on aarch64.
pub(crate) fn divides_by_zero() -> StoreError {
    StoreError::RrdUnsupported("RRD step, pdp_cnt or row_cnt is zero".into())
}

#[cfg(all(test, unix))]
mod lock_tests {
    use super::*;
    use std::process::Command;

    fn rrdtool_1110_available() -> bool {
        Command::new("rrdtool")
            .arg("--version")
            .output()
            .is_ok_and(|output| {
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1.11.0")
            })
    }

    #[test]
    fn another_thread_reading_the_file_does_not_drop_the_process_lock() {
        if !rrdtool_1110_available() {
            eprintln!("skipping lock retention check: pinned RRDtool 1.11.0 is not installed");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("held.rrd");
        create_rrd_file(
            &path,
            1_000_000_000,
            10,
            &["DS:value:GAUGE:30:U:U".to_owned()],
            &["RRA:AVERAGE:0.5:1:8".to_owned()],
            true,
        )
        .unwrap();
        let held = RrdFileLock::exclusive(open_rrd_write(&path).unwrap()).unwrap();
        let reader = {
            let path = path.clone();
            std::thread::spawn(move || inspect_path(&path).map(|info| info.last_update))
        };
        std::thread::sleep(std::time::Duration::from_millis(200));
        // A second descriptor closed by the reader would release this
        // process's lock and let an external writer in.
        let external = Command::new("rrdtool")
            .args(["update", path.to_str().unwrap(), "1000000010:1"])
            .env_remove("RRD_LOCKING")
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&external.stderr),
            "ERROR: could not lock RRD\n"
        );
        assert!(!reader.is_finished());
        drop(held);
        assert_eq!(reader.join().unwrap().unwrap(), 1_000_000_000);
    }

    #[test]
    fn closing_an_unlocked_handle_waits_for_held_process_lock() {
        if !rrdtool_1110_available() {
            eprintln!("skipping lock retention check: pinned RRDtool 1.11.0 is not installed");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("held_unlocked.rrd");
        create_rrd_file(
            &path,
            1_000_000_000,
            10,
            &["DS:value:GAUGE:30:U:U".to_owned()],
            &["RRA:AVERAGE:0.5:1:8".to_owned()],
            true,
        )
        .unwrap();
        let extra = open_rrd_write(&path).unwrap();
        let held = RrdFileLock::exclusive(open_rrd_write(&path).unwrap()).unwrap();
        let closer = std::thread::spawn(move || close_rrd_unlocked(extra));
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert!(!closer.is_finished());
        let external = Command::new("rrdtool")
            .args(["update", path.to_str().unwrap(), "1000000010:1"])
            .env_remove("RRD_LOCKING")
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&external.stderr),
            "ERROR: could not lock RRD\n"
        );
        drop(held);
        closer.join().unwrap();
    }
}
