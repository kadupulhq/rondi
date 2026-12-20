use crate::data_source::apply_update;
use crate::definition::{new_database, validate_definition};
use crate::format::{
    ArchiveFetch, Consolidation, DatabaseConfig, DatabaseDefinition, DatabaseFile, FetchResult,
    RangeFetch, RrdFetchResult, Update,
};
use crate::import_export::{decode_snapshot, encode_snapshot};
use crate::native_dump;
use crate::native_info;
use crate::native_log::{self, CHECKPOINT_EVERY, Layout, Loaded};
use crate::native_restore;
use crate::queries::{self, fetch_archive, fetch_retained};
use crate::rrd_binary::{RrdDumpHeader, RrdInfo, fetch_rrd_file, inspect_path};
use crate::update::update_rrd_file;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("invalid database name; use 1-64 ASCII letters, digits, '_' or '-'")]
    InvalidName,
    #[error("database already exists: {0}")]
    AlreadyExists(String),
    #[error("database not found: {0}")]
    NotFound(String),
    #[error("invalid database configuration: {0}")]
    InvalidConfig(String),
    #[error("update timestamp {incoming} must be later than {last}")]
    OutOfOrder { incoming: i64, last: i64 },
    #[error("request ID was already used with different update contents")]
    RequestIdConflict,
    #[error("invalid sample value")]
    InvalidValue,
    #[error("invalid RRD timestamp: {0}")]
    RrdTimestamp(String),
    #[error("unsupported storage format version {0}")]
    FormatVersion(u32),
    #[error("invalid RRD file: {0}")]
    RrdFormat(String),
    #[error("unsupported RRD operation: {0}")]
    RrdUnsupported(String),
    /// An RPN expression error reported with RRDtool's own wording.
    #[error("{0}")]
    RrdExpression(String),
    /// Raw byte counterpart of `RrdExpression` when an `.rrd` header field is not UTF-8.
    #[error("{}", String::from_utf8_lossy(.0))]
    RrdExpressionBytes(Vec<u8>),
    /// An RRDtool error message, with no Rondi prefix.
    #[error("{0}")]
    Rrd(String),
    /// Raw byte counterpart of `Rrd` when an `.rrd` header field is not UTF-8.
    #[error("{}", String::from_utf8_lossy(.0))]
    RrdBytes(Vec<u8>),
    /// An `.rrd` file that could not open, map or read, with
    /// RRDtool's exact text.
    #[error("{0}")]
    RrdFile(String),
    #[error("storage ownership lock is held by another process")]
    Owned,
    #[error("could not lock RRD")]
    RrdLocked,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("storage format error: {0}")]
    Json(#[from] serde_json::Error),
}

impl StoreError {
    pub(crate) fn rrd_from_bytes(bytes: Vec<u8>) -> Self {
        match String::from_utf8(bytes) {
            Ok(text) => Self::Rrd(text),
            Err(error) => Self::RrdBytes(error.into_bytes()),
        }
    }

    pub(crate) fn rrd_expression_from_bytes(bytes: Vec<u8>) -> Self {
        match String::from_utf8(bytes) {
            Ok(text) => Self::RrdExpression(text),
            Err(error) => Self::RrdExpressionBytes(error.into_bytes()),
        }
    }
}

/// Every update rewrites the whole snapshot and a long gap materializes up to
/// `rows` points, so the row count bounds per-update work and file size.
pub const DEFAULT_MAX_ROWS: usize = 100_000;

/// How long a durable request ID stays available for retry deduplication.
pub const DEFAULT_IDEMPOTENCY_WINDOW: Duration = Duration::from_secs(24 * 60 * 60);

/// Compaction runs once the journal holds this many records, or twice the
/// number kept by the previous compaction, whichever is larger, so its cost
/// stays amortized over the appends that triggered it.
const COMPACT_MIN_RECORDS: usize = 1024;

const JOURNAL: &str = "rondi.journal";
const JOURNAL_COMPACT_TMP: &str = "rondi.journal.compact.tmp";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreOptions {
    /// Largest `rows` value accepted by `create` and `import_snapshot`.
    pub max_rows: usize,
    /// Minimum time a journaled request ID is kept for retry deduplication.
    pub idempotency_window: Duration,
}

impl Default for StoreOptions {
    fn default() -> Self {
        Self {
            max_rows: DEFAULT_MAX_ROWS,
            idempotency_window: DEFAULT_IDEMPOTENCY_WINDOW,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct JournalRecord {
    id: String,
    database: String,
    update: Update,
    /// Unix seconds when the record was journaled. Records written before
    /// this field existed read as 0 and are treated as outside the window.
    #[serde(default)]
    accepted: i64,
}

struct JournalIndex {
    ids: HashMap<String, JournalRecord>,
    records: usize,
    compact_at: usize,
}

impl JournalIndex {
    fn new(records: Vec<JournalRecord>) -> Self {
        let count = records.len();
        Self {
            ids: index_journal(records),
            records: count,
            compact_at: count.saturating_mul(2).max(COMPACT_MIN_RECORDS),
        }
    }
}

/// A process-exclusive store. Mutations through one `Store` instance are
/// serialized so read-modify-write and journal idempotency remain atomic for
/// callers that share it across threads. The OS releases its advisory lock on
/// exit, so a daemon crash does not leave stale ownership behind.
pub struct Store {
    root: PathBuf,
    _lock: File,
    options: StoreOptions,
    mutations: RwLock<()>,
    /// Journal records by request ID, loaded on first use so durable updates
    /// do not re-read the whole journal. Only touched while `mutations` is held.
    journal_ids: Mutex<Option<JournalIndex>>,
}

impl Store {
    pub fn open(root: impl AsRef<Path>) -> Result<Self, StoreError> {
        Self::open_with(root, StoreOptions::default())
    }

    pub fn open_with(root: impl AsRef<Path>, options: StoreOptions) -> Result<Self, StoreError> {
        if options.max_rows == 0 {
            return Err(StoreError::InvalidConfig(
                "maximum rows must be positive".into(),
            ));
        }
        if options.idempotency_window.is_zero() {
            return Err(StoreError::InvalidConfig(
                "idempotency window must be positive".into(),
            ));
        }
        fs::create_dir_all(root.as_ref())?;
        let root = fs::canonicalize(root.as_ref())?;
        let mut lock_options = OpenOptions::new();
        lock_options
            .read(true)
            .write(true)
            .create(true)
            .truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            lock_options
                .custom_flags(crate::safe_fs::custom_flags(rustix::fs::OFlags::NOFOLLOW))
                .mode(0o600);
        }
        let lock = lock_options.open(root.join(".rondi.lock"))?;
        rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive).map_err(
            |error| match error {
                rustix::io::Errno::WOULDBLOCK => StoreError::Owned,
                error => StoreError::Io(error.into()),
            },
        )?;
        Ok(Self {
            root,
            _lock: lock,
            options,
            mutations: RwLock::new(()),
            journal_ids: Mutex::new(None),
        })
    }

    /// Create a database with one `GAUGE` data source named `value` and
    /// one `AVERAGE` archive (NS-6).
    pub fn create(&self, name: &str, config: DatabaseConfig) -> Result<(), StoreError> {
        if config.step == 0 || config.heartbeat == 0 || config.rows == 0 {
            return Err(StoreError::InvalidConfig(
                "step, heartbeat, and rows must be positive".into(),
            ));
        }
        self.create_database(name, config.into())
    }

    /// Create a database from a full definition
    /// (`docs/compatibility/native-store.md` section 1).
    pub fn create_database(
        &self,
        name: &str,
        definition: DatabaseDefinition,
    ) -> Result<(), StoreError> {
        let _mutation = self.mutation_guard()?;
        validate_name(name)?;
        validate_definition(&definition)?;
        self.check_rows(total_rows(&definition))?;
        let path = self.path(name);
        self.write_new_db(name, &path, &new_database(definition))
    }

    /// Update a database with one data source.
    pub fn update(&self, name: &str, update: Update) -> Result<(), StoreError> {
        let _mutation = self.mutation_guard()?;
        self.update_unlocked(name, update.timestamp, &[update.value])
    }

    /// Update a database with one reading per data source, in definition
    /// order; `None` is an unknown reading.
    pub fn update_values(
        &self,
        name: &str,
        timestamp: i64,
        readings: &[Option<f64>],
    ) -> Result<(), StoreError> {
        let _mutation = self.mutation_guard()?;
        self.update_unlocked(name, timestamp, readings)
    }

    fn update_unlocked(
        &self,
        name: &str,
        timestamp: i64,
        readings: &[Option<f64>],
    ) -> Result<(), StoreError> {
        // One handle serves the read and the append that follows it.
        let (file, Loaded { mut db, layout }) = self.open_db(name, true)?;
        apply_update(&mut db, timestamp, readings)?;
        self.persist(name, layout, &db, timestamp, readings, Some(&file))
    }

    /// Record an update already applied to `db`: append it to the log, or
    /// rewrite the file as a checkpoint when the log is due for one, is a
    /// version 1 snapshot, or cannot safely be written in place. `opened`
    /// is the writable handle `db` was read from, if the caller has one.
    fn persist(
        &self,
        name: &str,
        layout: Layout,
        db: &DatabaseFile,
        timestamp: i64,
        readings: &[Option<f64>],
        opened: Option<&File>,
    ) -> Result<(), StoreError> {
        let path = self.path(name);
        if let Layout::Log { updates, end } = layout
            && updates < CHECKPOINT_EVERY
            && self.append_update(&path, opened, end, timestamp, readings)?
        {
            return Ok(());
        }
        self.write_db(&path, db)
    }

    /// Write one update frame at `end`, through `opened` or a new handle,
    /// and sync the file's data. Inside the
    /// zeros reserved after a checkpoint the file keeps its length, so the
    /// sync has only data to write. Returns `false`, having written nothing,
    /// when the file is not a private regular file, such as a hard link
    /// planted to an outside file; the caller's rewrite then replaces the
    /// link instead of writing through it.
    #[cfg(unix)]
    fn append_update(
        &self,
        path: &Path,
        opened: Option<&File>,
        end: u64,
        timestamp: i64,
        readings: &[Option<f64>],
    ) -> Result<bool, StoreError> {
        use std::os::unix::fs::FileExt;
        let frame = native_log::encode_update(timestamp, readings)?;
        let reopened;
        let file = match opened {
            Some(file) => file,
            None => {
                reopened = open_nofollow(path, true)?;
                &reopened
            }
        };
        if check_private_file(file, "database").is_err() {
            return Ok(false);
        }
        // A torn frame at `end` is never longer than this one, so it is
        // overwritten whole, and only zeros can follow.
        file.write_all_at(&frame, end)?;
        file.sync_data()?;
        Ok(true)
    }

    #[cfg(not(unix))]
    fn append_update(
        &self,
        _: &Path,
        _: Option<&File>,
        _: u64,
        _: i64,
        _: &[Option<f64>],
    ) -> Result<bool, StoreError> {
        Ok(false)
    }

    /// Journal first, sync it, then update and sync the round-robin file. A
    /// successful return means both operations crossed the filesystem sync
    /// boundary. Recovery can replay a journal record after a crash between
    /// these writes.
    pub fn update_durable(&self, name: &str, update: Update, id: &str) -> Result<(), StoreError> {
        let _mutation = self.mutation_guard()?;
        validate_name(name)?;
        if id.is_empty() || id.len() > 128 {
            return Err(StoreError::InvalidConfig(
                "request id must contain 1-128 bytes".into(),
            ));
        }
        let mut journal_ids = self.journal_ids()?;
        let index = journal_ids.as_mut().expect("journal index is loaded");
        if let Some(prior) = index.ids.get(id) {
            if prior.database != name || prior.update != update {
                return Err(StoreError::RequestIdConflict);
            }
            let Loaded { mut db, layout } = self.load_db(name)?;
            if db.last_update < update.timestamp {
                apply_update(&mut db, update.timestamp, &[update.value])?;
                self.persist(name, layout, &db, update.timestamp, &[update.value], None)?;
            }
            return Ok(());
        }
        let Loaded { mut db, layout } = self.load_db(name)?;
        // Validate before acknowledging the journal record.
        apply_update(&mut db, update.timestamp, &[update.value])?;
        let mut journal_options = OpenOptions::new();
        journal_options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            journal_options
                .custom_flags(crate::safe_fs::custom_flags(
                    rustix::fs::OFlags::NOFOLLOW
                        | rustix::fs::OFlags::NONBLOCK
                        | rustix::fs::OFlags::CLOEXEC,
                ))
                .mode(0o600);
        }
        let mut journal = journal_options.open(self.root.join(JOURNAL))?;
        check_native_journal_handle(&journal)?;
        let created = journal.metadata()?.len() == 0;
        let record = JournalRecord {
            id: id.into(),
            database: name.into(),
            update,
            accepted: unix_now(),
        };
        let mut line = serde_json::to_vec(&record)?;
        line.push(b'\n');
        // A new journal's directory entry must be durable too, or a crash can
        // lose a record that was already acknowledged.
        let synced = journal.write_all(&line).and_then(|()| journal.sync_all());
        let synced = synced.and_then(|()| {
            if created {
                File::open(&self.root)?.sync_all()
            } else {
                Ok(())
            }
        });
        if let Err(error) = synced {
            // A failed append can leave a partial line. Reloading the index
            // truncates it before the next record is appended.
            *journal_ids = None;
            return Err(error.into());
        }
        index.ids.insert(record.id.clone(), record.clone());
        index.records += 1;
        self.persist(
            name,
            layout,
            &db,
            record.update.timestamp,
            &[record.update.value],
            None,
        )?;
        if index.records >= index.compact_at {
            // Every journaled record is now applied, so compaction only has
            // to honor the idempotency window.
            self.compact_journal(&mut journal_ids, unix_now())?;
        }
        Ok(())
    }

    pub fn recover(&self) -> Result<usize, StoreError> {
        self.recover_counting_skipped()
            .map(|(replayed, _)| replayed)
    }

    /// [`Store::recover`], also returning how many journal records named a
    /// database that no longer exists. Those are skipped rather than stopping
    /// startup; compaction drops them once they leave the idempotency window.
    pub fn recover_counting_skipped(&self) -> Result<(usize, usize), StoreError> {
        let _mutation = self.mutation_guard()?;
        let mut journal_ids = self.journal_ids_lock()?;
        let records = self.read_journal()?;
        let mut replayed = 0;
        let mut skipped = 0;
        for record in &records {
            let db = match self.read_db_unlocked(&record.database) {
                Ok(db) => db,
                Err(StoreError::NotFound(_) | StoreError::InvalidName) => {
                    skipped += 1;
                    continue;
                }
                Err(error) => return Err(error),
            };
            if record.update.timestamp <= db.last_update {
                continue;
            }
            self.update_unlocked(
                &record.database,
                record.update.timestamp,
                &[record.update.value],
            )?;
            replayed += 1;
        }
        *journal_ids = Some(JournalIndex::new(records));
        self.compact_journal(&mut journal_ids, unix_now())?;
        Ok((replayed, skipped))
    }

    /// Rewrite the journal without records that are both applied to their
    /// database and older than the idempotency window. The replacement is
    /// synced before the rename and the directory after it, so a crash leaves
    /// either the old or the new journal; a leftover temporary file is
    /// truncated by the next compaction and never read.
    fn compact_journal(
        &self,
        journal_ids: &mut MutexGuard<'_, Option<JournalIndex>>,
        now: i64,
    ) -> Result<(), StoreError> {
        let window = i64::try_from(self.options.idempotency_window.as_secs()).unwrap_or(i64::MAX);
        let cutoff = now.saturating_sub(window);
        let records = self.read_journal()?;
        let total = records.len();
        let mut last_updates: HashMap<String, Option<i64>> = HashMap::new();
        let mut kept = Vec::with_capacity(total);
        for record in records {
            if record.accepted >= cutoff {
                kept.push(record);
                continue;
            }
            let last_update = match last_updates.get(&record.database) {
                Some(last_update) => *last_update,
                None => {
                    let last_update = match self.read_db_unlocked(&record.database) {
                        Ok(db) => Some(db.last_update),
                        Err(StoreError::NotFound(_) | StoreError::InvalidName) => None,
                        Err(error) => return Err(error),
                    };
                    last_updates.insert(record.database.clone(), last_update);
                    last_update
                }
            };
            // Keep anything recovery could still need to replay.
            if last_update.is_none_or(|last| record.update.timestamp > last) {
                kept.push(record);
            }
        }
        if kept.len() < total {
            let mut bytes = Vec::new();
            for record in &kept {
                serde_json::to_writer(&mut bytes, record)?;
                bytes.push(b'\n');
            }
            let tmp = self.root.join(JOURNAL_COMPACT_TMP);
            let mut options = OpenOptions::new();
            options.write(true).create(true).truncate(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options
                    .custom_flags(crate::safe_fs::custom_flags(
                        rustix::fs::OFlags::NOFOLLOW
                            | rustix::fs::OFlags::NONBLOCK
                            | rustix::fs::OFlags::CLOEXEC,
                    ))
                    .mode(0o600);
            }
            let mut file = options.open(&tmp)?;
            check_native_journal_handle(&file)?;
            file.set_len(0)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, self.root.join(JOURNAL))?;
            File::open(&self.root)?.sync_all()?;
        }
        **journal_ids = Some(JournalIndex::new(kept));
        Ok(())
    }

    /// `rows` is the total over a database's archives, so the limit bounds
    /// the work of each read and update however the rows are divided.
    fn check_rows(&self, rows: usize) -> Result<(), StoreError> {
        if rows > self.options.max_rows {
            return Err(StoreError::InvalidConfig(format!(
                "rows must not exceed {}",
                self.options.max_rows
            )));
        }
        Ok(())
    }

    fn journal_ids_lock(&self) -> Result<MutexGuard<'_, Option<JournalIndex>>, StoreError> {
        self.journal_ids
            .lock()
            .map_err(|_| StoreError::InvalidConfig("journal index lock is poisoned".into()))
    }

    fn journal_ids(&self) -> Result<MutexGuard<'_, Option<JournalIndex>>, StoreError> {
        let mut journal_ids = self.journal_ids_lock()?;
        if journal_ids.is_none() {
            *journal_ids = Some(JournalIndex::new(self.read_journal()?));
        }
        Ok(journal_ids)
    }

    /// Read every complete journal record. A crash mid-append can leave a
    /// partial last line that was never acknowledged; it is cut off and
    /// synced so the next append starts on a new line.
    fn read_journal(&self) -> Result<Vec<JournalRecord>, StoreError> {
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(crate::safe_fs::custom_flags(
                rustix::fs::OFlags::NOFOLLOW
                    | rustix::fs::OFlags::NONBLOCK
                    | rustix::fs::OFlags::CLOEXEC,
            ));
        }
        let mut journal = match options.open(self.root.join(JOURNAL)) {
            Ok(journal) => journal,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        check_native_journal_handle(&journal)?;
        let input = read_bounded(&mut journal, 512 * 1024 * 1024, "journal")?;
        let complete_length = input
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |index| index + 1);
        if complete_length < input.len() {
            journal.set_len(complete_length as u64)?;
            journal.sync_all()?;
        }
        input[..complete_length]
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .enumerate()
            .map(|(line_no, line)| {
                serde_json::from_slice(line).map_err(|error| {
                    StoreError::InvalidConfig(format!("journal line {}: {error}", line_no + 1))
                })
            })
            .collect()
    }

    pub fn fetch(&self, name: &str) -> Result<FetchResult, StoreError> {
        let db = self.read_db(name)?;
        fetch_retained(name, db)
    }

    /// The retained rows of archive `index`, in definition order, for
    /// every data source, with their names.
    pub fn fetch_archive(&self, name: &str, index: usize) -> Result<ArchiveFetch, StoreError> {
        fetch_archive(name, self.read_db(name)?, index)
    }

    /// The rows from `start` to `end` of the archive `rrdtool fetch` would
    /// read for `consolidation` at `resolution` seconds per row
    /// (`docs/compatibility/fetch.md`).
    pub fn fetch_range(
        &self,
        name: &str,
        consolidation: Consolidation,
        start: i64,
        end: i64,
        resolution: u64,
    ) -> Result<RangeFetch, StoreError> {
        queries::fetch_range(
            name,
            self.read_db(name)?,
            consolidation,
            start,
            end,
            resolution,
        )
    }

    /// The database as `rrdtool dump` would write it
    /// (`docs/compatibility/dump.md`).
    pub fn dump(&self, name: &str, header: RrdDumpHeader) -> Result<String, StoreError> {
        Ok(native_dump::dump(&self.read_db(name)?, header))
    }

    /// The database as `rrdtool info` would print it, with `filename` as
    /// its first item (`docs/compatibility/info.md`).
    pub fn info(&self, name: &str, filename: &str) -> Result<String, StoreError> {
        Ok(native_info::info(&self.read_db(name)?, filename))
    }

    /// Create a database from the XML `rrdtool dump` writes, read as
    /// `rrdtool restore` reads it, with `range_check` as its `-r`
    /// (`docs/compatibility/dump.md`).
    pub fn restore(&self, name: &str, xml: &[u8], range_check: bool) -> Result<(), StoreError> {
        let _mutation = self.mutation_guard()?;
        validate_name(name)?;
        let db = native_restore::database_from_xml(xml, range_check)?;
        self.check_rows(total_rows(&db.definition))?;
        let path = self.path(name);
        self.write_new_db(name, &path, &db)
    }

    /// The definition a database was created with.
    pub fn definition(&self, name: &str) -> Result<DatabaseDefinition, StoreError> {
        Ok(self.read_db(name)?.definition)
    }

    /// Inspect structural metadata in a native `.rrd` file without modifying it.
    /// Only the common 64-bit little-endian v3 layout is currently recognized.
    pub fn inspect_rrd(&self, name: &str) -> Result<RrdInfo, StoreError> {
        validate_name(name)?;
        inspect_path(&self.root.join(format!("{name}.rrd")))
    }

    /// Fetch archived values from an existing RRDtool file using RRDtool's
    /// archive selection and ring-buffer range rules. This is read-only.
    pub fn fetch_rrd(
        &self,
        name: &str,
        consolidation: &str,
        start: i64,
        end: i64,
        resolution: u64,
    ) -> Result<RrdFetchResult, StoreError> {
        validate_name(name)?;
        fetch_rrd_file(
            self.root.join(format!("{name}.rrd")),
            consolidation,
            start,
            end,
            resolution,
        )
    }

    /// Update an existing RRDtool file in place for the supported RRD subset.
    /// The RRD's own whole-file write lock is used for upstream coordination.
    pub fn update_rrd(
        &self,
        name: &str,
        timestamp: i64,
        value: Option<f64>,
    ) -> Result<(), StoreError> {
        let _mutation = self.mutation_guard()?;
        validate_name(name)?;
        update_rrd_file(self.root.join(format!("{name}.rrd")), timestamp, value)
    }

    /// Return a snapshot using Rondi's versioned JSON format.
    pub fn export_snapshot(&self, name: &str) -> Result<Vec<u8>, StoreError> {
        encode_snapshot(&self.read_db(name)?)
    }

    /// Import a Rondi snapshot as a new database under the configured root.
    /// This does not read or convert an RRDtool `.rrd` file.
    pub fn import_snapshot(&self, name: &str, snapshot: &[u8]) -> Result<(), StoreError> {
        let _mutation = self.mutation_guard()?;
        validate_name(name)?;
        let path = self.path(name);
        let db = decode_snapshot(snapshot)?;
        self.check_rows(total_rows(&db.definition))?;
        self.write_new_db(name, &path, &db)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(format!("{name}.rondi"))
    }

    fn mutation_guard(&self) -> Result<RwLockWriteGuard<'_, ()>, StoreError> {
        self.mutations
            .write()
            .map_err(|_| StoreError::InvalidConfig("store mutation lock is poisoned".into()))
    }

    fn read_guard(&self) -> Result<RwLockReadGuard<'_, ()>, StoreError> {
        self.mutations
            .read()
            .map_err(|_| StoreError::InvalidConfig("store mutation lock is poisoned".into()))
    }

    fn max_db_bytes(&self) -> u64 {
        (64 * 1024 * 1024_u64)
            .max((self.options.max_rows as u64).saturating_mul(600))
            .min(1 << 30)
    }

    fn read_db(&self, name: &str) -> Result<DatabaseFile, StoreError> {
        validate_name(name)?;
        let path = self.path(name);
        let bytes = {
            let _read = self.read_guard()?;
            let mut file = match open_nofollow(&path, false) {
                Ok(file) => file,
                Err(_) if !path.exists() => return Err(StoreError::NotFound(name.into())),
                Err(error) => return Err(error.into()),
            };
            read_bounded(&mut file, self.max_db_bytes(), "database")?
        };
        native_log::decode(&bytes).map(|loaded| loaded.db)
    }

    fn read_db_unlocked(&self, name: &str) -> Result<DatabaseFile, StoreError> {
        self.load_db(name).map(|loaded| loaded.db)
    }

    fn load_db(&self, name: &str) -> Result<Loaded, StoreError> {
        self.open_db(name, false).map(|(_, loaded)| loaded)
    }

    /// Open a database, also for writing when `writable`, and read it.
    fn open_db(&self, name: &str, writable: bool) -> Result<(File, Loaded), StoreError> {
        validate_name(name)?;
        let path = self.path(name);
        // Only a failed open pays for the existence check, which keeps a
        // dangling link reported as a missing database.
        let mut file = match open_nofollow(&path, writable) {
            Ok(file) => file,
            Err(_) if !path.exists() => return Err(StoreError::NotFound(name.into())),
            Err(error) => return Err(error.into()),
        };
        let bytes = read_bounded(&mut file, self.max_db_bytes(), "database")?;
        let loaded = native_log::decode(&bytes)?;
        Ok((file, loaded))
    }

    fn write_db(&self, path: &Path, db: &DatabaseFile) -> Result<(), StoreError> {
        let tmp = self.write_temp(path, db)?;
        fs::rename(&tmp, path)?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }

    fn write_new_db(&self, name: &str, path: &Path, db: &DatabaseFile) -> Result<(), StoreError> {
        let tmp = self.write_temp(path, db)?;
        match fs::hard_link(&tmp, path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&tmp);
                return Err(StoreError::AlreadyExists(name.into()));
            }
            Err(error) => {
                let _ = fs::remove_file(&tmp);
                return Err(StoreError::Io(error));
            }
        }
        fs::remove_file(tmp)?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }

    fn write_temp(&self, path: &Path, db: &DatabaseFile) -> Result<PathBuf, StoreError> {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let mut tmp_name = path
            .file_name()
            .ok_or(StoreError::InvalidName)?
            .to_os_string();
        tmp_name.push(format!(".tmp.{}.{}", std::process::id(), nonce));
        let tmp = path.with_file_name(tmp_name);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options
                .custom_flags(crate::safe_fs::custom_flags(rustix::fs::OFlags::NOFOLLOW))
                .mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(&native_log::encode_checkpoint(db)?)?;
        file.write_all(&vec![0; native_log::reserved_tail(db)])?;
        file.sync_all()?;
        Ok(tmp)
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

fn read_bounded(file: &mut File, max_bytes: u64, what: &str) -> Result<Vec<u8>, StoreError> {
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(StoreError::InvalidConfig(format!(
            "{what} exceeds {max_bytes} byte limit"
        )));
    }
    Ok(bytes)
}

fn index_journal(records: Vec<JournalRecord>) -> HashMap<String, JournalRecord> {
    let mut ids = HashMap::with_capacity(records.len());
    for record in records {
        ids.entry(record.id.clone()).or_insert(record);
    }
    ids
}

fn check_native_journal_handle(file: &File) -> Result<(), StoreError> {
    check_private_file(file, "journal")
}

fn check_private_file(file: &File, what: &str) -> Result<(), StoreError> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(StoreError::InvalidConfig(format!(
            "{what} is not a regular file"
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1
            || metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.mode() & 0o022 != 0
        {
            return Err(StoreError::InvalidConfig(format!(
                "{what} must be owned by the daemon, unshared, and not group/world writable"
            )));
        }
    }
    Ok(())
}

/// The rows of all of a database's archives.
fn total_rows(definition: &DatabaseDefinition) -> usize {
    definition.archives.iter().fold(0, |total: usize, archive| {
        total.saturating_add(archive.rows)
    })
}

fn validate_name(name: &str) -> Result<(), StoreError> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(StoreError::InvalidName);
    }
    Ok(())
}

/// Open `path` without following a final symbolic link. A writable open
/// is also nonblocking, so a planted FIFO cannot stall it.
fn open_nofollow(path: &Path, writable: bool) -> Result<File, std::io::Error> {
    let mut options = OpenOptions::new();
    options.read(true).write(writable);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let nonblock = if writable {
            rustix::fs::OFlags::NONBLOCK
        } else {
            rustix::fs::OFlags::empty()
        };
        options.custom_flags(crate::safe_fs::custom_flags(
            rustix::fs::OFlags::NOFOLLOW | nonblock,
        ));
    }
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Open a store, waiting out a lock still shared with a child process
    /// that another test thread forked while an earlier store was open: the
    /// child holds the `flock` until it executes its program.
    fn open_store(root: impl AsRef<Path>) -> Store {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            match Store::open(root.as_ref()) {
                Err(StoreError::Owned) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                result => return result.unwrap(),
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn recovery_rejects_hard_link_without_truncating_external_file() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("store")).unwrap();
        let external = temp.path().join("external");
        let contents = b"outside file without a journal newline";
        fs::write(&external, contents).unwrap();
        fs::hard_link(&external, store.root.join(JOURNAL)).unwrap();
        assert!(store.recover().is_err());
        assert_eq!(fs::read(&external).unwrap(), contents);
    }

    #[cfg(unix)]
    #[test]
    fn append_and_compaction_reject_planted_hard_links() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("store")).unwrap();
        store.create("cpu", config()).unwrap();
        store
            .update_durable(
                "cpu",
                Update {
                    timestamp: 1_700_000_010,
                    value: Some(1.0),
                },
                "first",
            )
            .unwrap();
        let external = temp.path().join("external");
        let contents = b"protected outside data";
        fs::write(&external, contents).unwrap();
        fs::hard_link(&external, store.root.join(JOURNAL_COMPACT_TMP)).unwrap();
        let mut index = store.journal_ids().unwrap();
        assert!(store.compact_journal(&mut index, i64::MAX).is_err());
        drop(index);
        fs::remove_file(store.root.join(JOURNAL)).unwrap();
        fs::hard_link(&external, store.root.join(JOURNAL)).unwrap();
        assert!(
            store
                .update_durable(
                    "cpu",
                    Update {
                        timestamp: 1_700_000_020,
                        value: Some(2.0)
                    },
                    "second"
                )
                .is_err()
        );
        assert_eq!(fs::read(&external).unwrap(), contents);
    }

    fn config() -> DatabaseConfig {
        DatabaseConfig {
            step: 10,
            heartbeat: 15,
            rows: 3,
            start: 1_700_000_000,
        }
    }

    #[test]
    fn bucket_boundaries_and_retention_rollover() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        store.create("cpu", config()).unwrap();
        for (timestamp, value) in [
            (1_700_000_010, 2.0),
            (1_700_000_020, 4.0),
            (1_700_000_030, 8.0),
            (1_700_000_040, 16.0),
        ] {
            store
                .update(
                    "cpu",
                    Update {
                        timestamp,
                        value: Some(value),
                    },
                )
                .unwrap();
        }
        let points = store.fetch("cpu").unwrap().points;
        assert_eq!(
            points.iter().map(|p| p.value.unwrap()).collect::<Vec<_>>(),
            [4.0, 8.0, 16.0]
        );
        assert_eq!(points[0].timestamp, 1_700_000_020);
    }

    #[test]
    fn concurrent_retries_with_one_request_id_append_one_record() {
        let dir = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(open_store(dir.path()));
        store.create("cpu", config()).unwrap();
        let update = Update {
            timestamp: 1_700_000_010,
            value: Some(3.5),
        };
        let start = std::sync::Arc::new(std::sync::Barrier::new(3));
        let workers = (0..2)
            .map(|_| {
                let store = std::sync::Arc::clone(&store);
                let start = std::sync::Arc::clone(&start);
                let update = update.clone();
                std::thread::spawn(move || {
                    start.wait();
                    store.update_durable("cpu", update, "retry-1")
                })
            })
            .collect::<Vec<_>>();
        start.wait();
        for worker in workers {
            worker.join().unwrap().unwrap();
        }

        let journal = fs::read_to_string(dir.path().join("rondi.journal")).unwrap();
        assert_eq!(journal.lines().count(), 1);
        assert_eq!(store.fetch("cpu").unwrap().points[0].value, Some(3.5));
    }

    #[test]
    fn large_gap_processes_only_bounded_retention_rows() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        store
            .create(
                "cpu",
                DatabaseConfig {
                    step: 1,
                    heartbeat: 2_000_000,
                    rows: 3,
                    start: 1_700_000_000,
                },
            )
            .unwrap();
        store
            .update(
                "cpu",
                Update {
                    timestamp: 1_701_000_000,
                    value: Some(6.0),
                },
            )
            .unwrap();
        let points = store.fetch("cpu").unwrap().points;
        assert_eq!(points.len(), 3);
        assert_eq!(points[0].timestamp, 1_700_999_998);
        assert!(points.iter().all(|point| point.value == Some(6.0)));
    }

    #[test]
    fn irregular_samples_are_time_weighted() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        store.create("cpu", config()).unwrap();
        store
            .update(
                "cpu",
                Update {
                    timestamp: 1_700_000_004,
                    value: Some(2.0),
                },
            )
            .unwrap();
        store
            .update(
                "cpu",
                Update {
                    timestamp: 1_700_000_010,
                    value: Some(8.0),
                },
            )
            .unwrap();
        assert_eq!(store.fetch("cpu").unwrap().points[0].value, Some(5.6));
    }

    #[test]
    fn unaligned_start_uses_the_next_epoch_step_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        let mut cfg = config();
        cfg.start += 3;
        store.create("cpu", cfg.clone()).unwrap();
        store
            .update(
                "cpu",
                Update {
                    timestamp: cfg.start + 7,
                    value: Some(4.0),
                },
            )
            .unwrap();
        let point = &store.fetch("cpu").unwrap().points[0];
        assert_eq!(point.timestamp, 1_700_000_010);
        assert_eq!(point.value, Some(4.0));
    }

    #[test]
    fn heartbeat_expiry_and_unknown_values_make_unknown_buckets() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        let mut cfg = config();
        cfg.rows = 6;
        store.create("cpu", cfg).unwrap();
        store
            .update(
                "cpu",
                Update {
                    timestamp: 1_700_000_010,
                    value: Some(1.0),
                },
            )
            .unwrap();
        store
            .update(
                "cpu",
                Update {
                    timestamp: 1_700_000_020,
                    value: None,
                },
            )
            .unwrap();
        store
            .update(
                "cpu",
                Update {
                    timestamp: 1_700_000_040,
                    value: Some(5.0),
                },
            )
            .unwrap();
        store
            .update(
                "cpu",
                Update {
                    timestamp: 1_700_000_050,
                    value: Some(5.0),
                },
            )
            .unwrap();
        let values = store
            .fetch("cpu")
            .unwrap()
            .points
            .into_iter()
            .map(|p| p.value)
            .collect::<Vec<_>>();
        assert_eq!(values, [Some(1.0), None, None, None, Some(5.0)]);
    }

    #[test]
    fn closing_interval_beyond_heartbeat_makes_the_whole_pdp_unknown() {
        // RRDtool 1.11.0 fetches 1000000010 as nan for these updates.
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        store
            .create(
                "cpu",
                DatabaseConfig {
                    step: 10,
                    heartbeat: 5,
                    rows: 5,
                    start: 1_000_000_000,
                },
            )
            .unwrap();
        for (timestamp, value) in [
            (1_000_000_003, 4.0),
            (1_000_000_006, 4.0),
            (1_000_000_012, 8.0),
        ] {
            store
                .update(
                    "cpu",
                    Update {
                        timestamp,
                        value: Some(value),
                    },
                )
                .unwrap();
        }
        let points = store.fetch("cpu").unwrap().points;
        assert_eq!(points[0].timestamp, 1_000_000_010);
        assert_eq!(points[0].value, None);
    }

    #[test]
    fn reopen_and_out_of_order_validation() {
        let dir = tempfile::tempdir().unwrap();
        {
            let store = open_store(dir.path());
            store.create("cpu", config()).unwrap();
            store
                .update(
                    "cpu",
                    Update {
                        timestamp: 1_700_000_010,
                        value: Some(3.0),
                    },
                )
                .unwrap();
        }
        let store = open_store(dir.path());
        assert_eq!(store.fetch("cpu").unwrap().points[0].value, Some(3.0));
        assert!(matches!(
            store.update(
                "cpu",
                Update {
                    timestamp: 1_700_000_009,
                    value: Some(1.0)
                }
            ),
            Err(StoreError::OutOfOrder { .. })
        ));
        assert!(matches!(
            store.update(
                "cpu",
                Update {
                    timestamp: 1_700_000_010,
                    value: Some(2.0)
                }
            ),
            Err(StoreError::OutOfOrder { .. })
        ));
    }

    #[test]
    fn exactly_half_known_seconds_produce_a_known_pdp() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        store.create("cpu", config()).unwrap();
        store
            .update(
                "cpu",
                Update {
                    timestamp: 1_700_000_005,
                    value: None,
                },
            )
            .unwrap();
        store
            .update(
                "cpu",
                Update {
                    timestamp: 1_700_000_010,
                    value: Some(5.0),
                },
            )
            .unwrap();
        assert_eq!(store.fetch("cpu").unwrap().points[0].value, Some(5.0));
    }

    #[test]
    fn journal_replays_an_accepted_write_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot;
        {
            let store = open_store(dir.path());
            store.create("cpu", config()).unwrap();
            snapshot = std::fs::read(dir.path().join("cpu.rondi")).unwrap();
            store
                .update_durable(
                    "cpu",
                    Update {
                        timestamp: 1_700_000_010,
                        value: Some(7.0),
                    },
                    "req-1",
                )
                .unwrap();
            use std::io::Write as _;
            std::fs::OpenOptions::new()
                .append(true)
                .open(dir.path().join("rondi.journal"))
                .unwrap()
                .write_all(b"{\"id\":\"truncated")
                .unwrap();
        }
        // Simulate a crash after the journal sync and before database rename.
        std::fs::write(dir.path().join("cpu.rondi"), snapshot).unwrap();
        let store = open_store(dir.path());
        assert_eq!(store.recover().unwrap(), 1);
        assert_eq!(store.fetch("cpu").unwrap().points[0].value, Some(7.0));
        assert_eq!(store.recover().unwrap(), 0);
    }

    #[test]
    fn recovery_skips_records_for_a_removed_database() {
        let dir = tempfile::tempdir().unwrap();
        {
            let store = open_store(dir.path());
            for name in ["cpu", "gone"] {
                store.create(name, config()).unwrap();
                store
                    .update_durable(
                        name,
                        Update {
                            timestamp: 1_700_000_010,
                            value: Some(7.0),
                        },
                        &format!("req-{name}"),
                    )
                    .unwrap();
            }
        }
        std::fs::remove_file(dir.path().join("gone.rondi")).unwrap();
        let store = open_store(dir.path());
        assert_eq!(store.recover_counting_skipped().unwrap(), (0, 1));
        assert_eq!(store.fetch("cpu").unwrap().points[0].value, Some(7.0));
    }

    #[test]
    fn recovery_truncates_a_torn_journal_tail() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        {
            let store = open_store(dir.path());
            store.create("cpu", config()).unwrap();
            store
                .update_durable(
                    "cpu",
                    Update {
                        timestamp: 1_700_000_010,
                        value: Some(1.0),
                    },
                    "req-1",
                )
                .unwrap();
            std::fs::OpenOptions::new()
                .append(true)
                .open(dir.path().join("rondi.journal"))
                .unwrap()
                .write_all(b"{\"id\":\"torn")
                .unwrap();
        }
        let store = open_store(dir.path());
        store.recover().unwrap();
        for (timestamp, id) in [(1_700_000_020, "req-2"), (1_700_000_030, "req-3")] {
            store
                .update_durable(
                    "cpu",
                    Update {
                        timestamp,
                        value: Some(2.0),
                    },
                    id,
                )
                .unwrap();
        }
        store.recover().unwrap();
        let journal = fs::read_to_string(dir.path().join("rondi.journal")).unwrap();
        assert_eq!(journal.lines().count(), 3);
        assert!(!journal.contains("torn"));
    }

    #[test]
    fn durable_update_after_a_torn_tail_starts_a_new_journal_line() {
        let dir = tempfile::tempdir().unwrap();
        {
            let store = open_store(dir.path());
            store.create("cpu", config()).unwrap();
            std::fs::write(dir.path().join("rondi.journal"), b"{\"id\":\"torn").unwrap();
        }
        {
            let store = open_store(dir.path());
            store
                .update_durable(
                    "cpu",
                    Update {
                        timestamp: 1_700_000_010,
                        value: Some(1.0),
                    },
                    "req-1",
                )
                .unwrap();
        }
        let store = open_store(dir.path());
        assert_eq!(store.recover().unwrap(), 0);
        assert_eq!(
            fs::read_to_string(dir.path().join("rondi.journal"))
                .unwrap()
                .lines()
                .count(),
            1
        );
    }

    #[test]
    fn create_rejects_row_counts_above_the_store_limit() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        let mut cfg = config();
        cfg.rows = usize::MAX;
        assert!(matches!(
            store.create("cpu", cfg),
            Err(StoreError::InvalidConfig(_))
        ));
        let mut cfg = config();
        cfg.rows = DEFAULT_MAX_ROWS;
        store.create("cpu", cfg).unwrap();
    }

    fn compact_at(store: &Store, now: i64) {
        let mut ids = store.journal_ids().unwrap();
        store.compact_journal(&mut ids, now).unwrap();
    }

    fn journal_lines(dir: &Path) -> usize {
        fs::read_to_string(dir.join(JOURNAL))
            .unwrap()
            .lines()
            .count()
    }

    const WINDOW: i64 = 24 * 60 * 60;

    #[test]
    fn store_options_reject_zero_limits() {
        let dir = tempfile::tempdir().unwrap();
        for options in [
            StoreOptions {
                max_rows: 0,
                ..StoreOptions::default()
            },
            StoreOptions {
                idempotency_window: Duration::ZERO,
                ..StoreOptions::default()
            },
        ] {
            assert!(matches!(
                Store::open_with(dir.path(), options),
                Err(StoreError::InvalidConfig(_))
            ));
        }
    }

    #[test]
    fn configured_row_cap_applies_to_create_and_import() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_with(
            dir.path(),
            StoreOptions {
                max_rows: 10,
                ..StoreOptions::default()
            },
        )
        .unwrap();
        let mut cfg = config();
        cfg.rows = 11;
        assert!(matches!(
            store.create("big", cfg),
            Err(StoreError::InvalidConfig(message)) if message == "rows must not exceed 10"
        ));
        let mut cfg = config();
        cfg.rows = 10;
        store.create("cpu", cfg).unwrap();
        let other = tempfile::tempdir().unwrap();
        let source = open_store(other.path());
        let mut cfg = config();
        cfg.rows = 11;
        source.create("big", cfg).unwrap();
        let snapshot = source.export_snapshot("big").unwrap();
        assert!(matches!(
            store.import_snapshot("big", &snapshot),
            Err(StoreError::InvalidConfig(_))
        ));
    }

    #[test]
    fn retry_inside_the_window_stays_idempotent_after_compaction() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        store.create("cpu", config()).unwrap();
        let update = Update {
            timestamp: 1_700_000_010,
            value: Some(7.0),
        };
        store
            .update_durable("cpu", update.clone(), "req-1")
            .unwrap();
        compact_at(&store, unix_now() + WINDOW - 60);
        assert_eq!(journal_lines(dir.path()), 1);
        store.update_durable("cpu", update, "req-1").unwrap();
        assert!(matches!(
            store.update_durable(
                "cpu",
                Update {
                    timestamp: 1_700_000_010,
                    value: Some(9.0),
                },
                "req-1"
            ),
            Err(StoreError::RequestIdConflict)
        ));
    }

    #[test]
    fn retry_after_the_window_is_a_new_request() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        store.create("cpu", config()).unwrap();
        let update = Update {
            timestamp: 1_700_000_010,
            value: Some(7.0),
        };
        store
            .update_durable("cpu", update.clone(), "req-1")
            .unwrap();
        compact_at(&store, unix_now() + WINDOW + 60);
        assert_eq!(journal_lines(dir.path()), 0);
        // The ID is forgotten, so the old sample is rejected as stale rather
        // than acknowledged as a duplicate.
        assert!(matches!(
            store.update_durable("cpu", update, "req-1"),
            Err(StoreError::OutOfOrder { .. })
        ));
        store
            .update_durable(
                "cpu",
                Update {
                    timestamp: 1_700_000_020,
                    value: Some(9.0),
                },
                "req-1",
            )
            .unwrap();
        assert_eq!(journal_lines(dir.path()), 1);
    }

    #[test]
    fn compaction_keeps_records_recovery_still_needs() {
        let dir = tempfile::tempdir().unwrap();
        {
            let store = open_store(dir.path());
            store.create("cpu", config()).unwrap();
        }
        // A record older than the window whose database write never landed.
        fs::write(
            dir.path().join(JOURNAL),
            b"{\"id\":\"req-1\",\"database\":\"cpu\",\"update\":{\"timestamp\":1700000010,\"value\":7.0},\"accepted\":1}\n",
        )
        .unwrap();
        let store = open_store(dir.path());
        compact_at(&store, unix_now());
        assert_eq!(journal_lines(dir.path()), 1);
        assert_eq!(store.recover().unwrap(), 1);
        assert_eq!(store.fetch("cpu").unwrap().points[0].value, Some(7.0));
        // Applied and outside the window, so recovery's compaction drops it.
        assert_eq!(journal_lines(dir.path()), 0);
        assert_eq!(store.recover().unwrap(), 0);
    }

    #[test]
    fn records_without_an_acceptance_time_compact_once_applied() {
        let dir = tempfile::tempdir().unwrap();
        {
            let store = open_store(dir.path());
            store.create("cpu", config()).unwrap();
            store
                .update_durable(
                    "cpu",
                    Update {
                        timestamp: 1_700_000_010,
                        value: Some(7.0),
                    },
                    "req-1",
                )
                .unwrap();
        }
        let legacy = fs::read_to_string(dir.path().join(JOURNAL))
            .unwrap()
            .replace(",\"accepted\":", ",\"ignored\":");
        fs::write(dir.path().join(JOURNAL), legacy).unwrap();
        let store = open_store(dir.path());
        assert_eq!(store.recover().unwrap(), 0);
        assert_eq!(journal_lines(dir.path()), 0);
    }

    // A directory that can be searched and written but not read lets the
    // journal be created while File::open on the directory itself fails, which
    // is how a failed directory fsync surfaces here.
    #[cfg(unix)]
    #[test]
    fn durable_update_syncs_the_directory_after_creating_the_journal() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        store.create("cpu", config()).unwrap();
        let unreadable = fs::Permissions::from_mode(0o300);
        fs::set_permissions(dir.path(), unreadable).unwrap();
        // root ignores the mode, which leaves nothing to observe.
        let enforced = File::open(dir.path()).is_err();
        let result = store.update_durable(
            "cpu",
            Update {
                timestamp: 1_700_000_010,
                value: Some(7.0),
            },
            "req-1",
        );
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        if !enforced {
            return;
        }
        assert!(result.is_err());
        // The record was acknowledged before the sync failed, so the database
        // write waits for recovery rather than landing unsynced.
        assert_eq!(journal_lines(dir.path()), 1);
        let points = store.fetch("cpu").unwrap().points;
        assert!(points.iter().all(|point| point.value.is_none()));
    }

    #[test]
    fn durable_updates_compact_once_the_threshold_is_reached() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        store.create("cpu", config()).unwrap();
        // An applied record from outside the window.
        fs::write(
            dir.path().join(JOURNAL),
            b"{\"id\":\"old\",\"database\":\"cpu\",\"update\":{\"timestamp\":1700000000,\"value\":1.0},\"accepted\":1}\n",
        )
        .unwrap();
        store.journal_ids().unwrap().as_mut().unwrap().compact_at = 2;
        store
            .update_durable(
                "cpu",
                Update {
                    timestamp: 1_700_000_010,
                    value: Some(7.0),
                },
                "req-1",
            )
            .unwrap();
        let journal = fs::read_to_string(dir.path().join(JOURNAL)).unwrap();
        assert_eq!(journal.lines().count(), 1);
        assert!(journal.contains("req-1"));
        let ids = store.journal_ids().unwrap();
        let index = ids.as_ref().unwrap();
        assert!(!index.ids.contains_key("old"));
        assert_eq!(index.compact_at, COMPACT_MIN_RECORDS);
    }

    #[test]
    fn interrupted_compaction_leaves_a_usable_journal() {
        let dir = tempfile::tempdir().unwrap();
        {
            let store = open_store(dir.path());
            store.create("cpu", config()).unwrap();
            store
                .update_durable(
                    "cpu",
                    Update {
                        timestamp: 1_700_000_010,
                        value: Some(7.0),
                    },
                    "req-1",
                )
                .unwrap();
        }
        // A crash before the rename leaves a stray, possibly partial, file.
        fs::write(dir.path().join(JOURNAL_COMPACT_TMP), b"{\"id\":\"par").unwrap();
        let store = open_store(dir.path());
        assert_eq!(store.recover().unwrap(), 0);
        assert_eq!(journal_lines(dir.path()), 1);
        store
            .update_durable(
                "cpu",
                Update {
                    timestamp: 1_700_000_010,
                    value: Some(7.0),
                },
                "req-1",
            )
            .unwrap();
        compact_at(&store, unix_now() + WINDOW + 60);
        assert_eq!(journal_lines(dir.path()), 0);
        assert!(!dir.path().join(JOURNAL_COMPACT_TMP).exists());
        assert_eq!(store.fetch("cpu").unwrap().points[0].value, Some(7.0));
    }

    #[test]
    fn durable_retry_requires_matching_request_id_contents() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        store.create("cpu", config()).unwrap();
        let update = Update {
            timestamp: 1_700_000_010,
            value: Some(7.0),
        };
        store
            .update_durable("cpu", update.clone(), "req-1")
            .unwrap();
        store.update_durable("cpu", update, "req-1").unwrap();
        assert!(matches!(
            store.update_durable(
                "cpu",
                Update {
                    timestamp: 1_700_000_010,
                    value: Some(9.0),
                },
                "req-1"
            ),
            Err(StoreError::RequestIdConflict)
        ));
    }

    #[test]
    fn storage_file_has_persistent_format_version() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        store.create("cpu", config()).unwrap();
        let contents = std::fs::read(dir.path().join("cpu.rondi")).unwrap();
        assert_eq!(&contents[..8], native_log::MAGIC);
        assert_eq!(&contents[8..12], &native_log::LOG_VERSION.to_le_bytes());
        // The checkpoint frame starts with the snapshot format version.
        assert_eq!(
            &contents[21..25],
            &crate::format::FORMAT_VERSION.to_le_bytes()
        );
    }

    fn sample(offset: i64) -> Update {
        Update {
            timestamp: 1_700_000_000 + offset,
            value: Some((offset % 7) as f64),
        }
    }

    fn layout(dir: &Path) -> Layout {
        native_log::decode(&fs::read(dir.join("cpu.rondi")).unwrap())
            .unwrap()
            .layout
    }

    /// The state the updates produce applied in memory, without the log.
    fn expected_points(updates: &[Update]) -> Vec<crate::format::ArchivePoint> {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        store.create("cpu", config()).unwrap();
        let mut db = store.read_db("cpu").unwrap();
        for update in updates {
            apply_update(&mut db, update.timestamp, &[update.value]).unwrap();
        }
        fetch_retained("cpu", db).unwrap().points
    }

    #[test]
    fn updates_append_to_the_log_and_checkpoint_periodically() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        store.create("cpu", config()).unwrap();
        let length = || fs::metadata(dir.path().join("cpu.rondi")).unwrap().len();
        let Layout::Log { end: created, .. } = layout(dir.path()) else {
            panic!("a written file must be a log");
        };
        let mut checkpoint_length = length();
        let updates: Vec<Update> = (1..=CHECKPOINT_EVERY as i64 + 3)
            .map(|step| sample(step * 3))
            .collect();
        for (done, update) in updates.iter().enumerate() {
            store.update("cpu", update.clone()).unwrap();
            let appended = (done + 1) % (CHECKPOINT_EVERY + 1);
            match layout(dir.path()) {
                Layout::Log { updates, end } => {
                    assert_eq!(updates, appended, "after update {}", done + 1);
                    if appended == 0 {
                        checkpoint_length = length();
                    } else {
                        // Appends fill the zeros reserved after the
                        // checkpoint without changing the file's length.
                        assert!(end > created);
                        assert_eq!(length(), checkpoint_length, "after update {}", done + 1);
                    }
                    assert!(end <= length());
                }
                Layout::Snapshot => panic!("a written file must be a log"),
            }
        }
        assert_eq!(
            store.fetch("cpu").unwrap().points,
            expected_points(&updates)
        );
        drop(store);
        let reopened = open_store(dir.path());
        assert_eq!(
            reopened.fetch("cpu").unwrap().points,
            expected_points(&updates)
        );
    }

    #[test]
    fn version_one_files_are_read_and_migrated_on_write() {
        let dir = tempfile::tempdir().unwrap();
        let first = [sample(4), sample(13)];
        {
            let store = open_store(dir.path());
            store.create("cpu", config()).unwrap();
            for update in &first {
                store.update("cpu", update.clone()).unwrap();
            }
            // Leave the database as an older release wrote it.
            let snapshot = store.export_snapshot("cpu").unwrap();
            fs::write(dir.path().join("cpu.rondi"), snapshot).unwrap();
        }
        assert_eq!(layout(dir.path()), Layout::Snapshot);
        let store = open_store(dir.path());
        assert_eq!(store.fetch("cpu").unwrap().points, expected_points(&first));
        let mut all = first.to_vec();
        all.push(sample(29));
        store.update("cpu", sample(29)).unwrap();
        assert!(matches!(layout(dir.path()), Layout::Log { updates: 0, .. }));
        store.update("cpu", sample(41)).unwrap();
        all.push(sample(41));
        assert!(matches!(layout(dir.path()), Layout::Log { updates: 1, .. }));
        assert_eq!(store.fetch("cpu").unwrap().points, expected_points(&all));
    }

    #[test]
    fn a_torn_append_is_ignored_and_then_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cpu.rondi");
        let acknowledged = [sample(4), sample(13)];
        let lost = sample(22);
        let store = open_store(dir.path());
        store.create("cpu", config()).unwrap();
        for update in &acknowledged {
            store.update("cpu", update.clone()).unwrap();
        }
        let frames_end = |bytes: &[u8]| match native_log::decode(bytes).unwrap().layout {
            Layout::Log { end, .. } => end as usize,
            Layout::Snapshot => panic!("a written file must be a log"),
        };
        let before = fs::read(&path).unwrap();
        let acknowledged_end = frames_end(&before);
        store.update("cpu", lost).unwrap();
        let after = fs::read(&path).unwrap();
        let lost_end = frames_end(&after);
        assert_eq!(after.len(), before.len(), "the append fills reserved zeros");
        // Every crash point inside the unacknowledged append reads as the
        // acknowledged state: over the reserved zeros, as this build writes
        // it, and at the end of a file without them, as earlier builds and
        // a zero-filled tail of any length do.
        let mut tails = Vec::new();
        for cut in acknowledged_end..lost_end {
            let mut over_zeros = after.clone();
            over_zeros[cut..lost_end].fill(0);
            tails.push(over_zeros);
            tails.push(after[..cut].to_vec());
        }
        let mut zeroed = before[..acknowledged_end].to_vec();
        zeroed.extend(std::iter::repeat_n(0, 8192));
        tails.push(zeroed);
        for torn in tails {
            fs::write(&path, &torn).unwrap();
            assert_eq!(
                store.fetch("cpu").unwrap().points,
                expected_points(&acknowledged)
            );
            let next = sample(35);
            store.update("cpu", next.clone()).unwrap();
            let mut all = acknowledged.to_vec();
            all.push(next);
            let written = fs::read(&path).unwrap();
            assert_eq!(&written[..acknowledged_end], &before[..acknowledged_end]);
            assert_eq!(
                layout(dir.path()),
                Layout::Log {
                    updates: acknowledged.len() + 1,
                    end: lost_end as u64
                }
            );
            assert!(written[lost_end..].iter().all(|&byte| byte == 0));
            assert_eq!(store.fetch("cpu").unwrap().points, expected_points(&all));
        }
    }

    #[test]
    fn damage_inside_acknowledged_frames_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cpu.rondi");
        let store = open_store(dir.path());
        store.create("cpu", config()).unwrap();
        let Layout::Log {
            end: checkpoint, ..
        } = layout(dir.path())
        else {
            panic!("a written file must be a log");
        };
        let checkpoint = checkpoint as usize;
        store.update("cpu", sample(4)).unwrap();
        store.update("cpu", sample(13)).unwrap();
        let mut bytes = fs::read(&path).unwrap();
        bytes[checkpoint + 12] ^= 0x01;
        fs::write(&path, &bytes).unwrap();
        assert!(store.fetch("cpu").is_err());
        assert!(store.update("cpu", sample(22)).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    #[cfg(unix)]
    #[test]
    fn appends_never_write_through_a_planted_hard_link() {
        use std::os::unix::fs::MetadataExt;
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path().join("store")).unwrap();
        store.create("cpu", config()).unwrap();
        store.update("cpu", sample(4)).unwrap();
        let path = store.root.join("cpu.rondi");
        let external = temp.path().join("external");
        fs::hard_link(&path, &external).unwrap();
        let outside = fs::read(&external).unwrap();
        store.update("cpu", sample(13)).unwrap();
        store.update_durable("cpu", sample(22), "linked").unwrap();
        assert_eq!(fs::read(&external).unwrap(), outside);
        assert_eq!(fs::metadata(&path).unwrap().nlink(), 1);
        assert_eq!(
            store.fetch("cpu").unwrap().points,
            expected_points(&[sample(4), sample(13), sample(22)])
        );
    }

    #[test]
    fn a_durable_update_lost_with_its_append_is_replayed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cpu.rondi");
        {
            let store = open_store(dir.path());
            store.create("cpu", config()).unwrap();
            store.update_durable("cpu", sample(4), "one").unwrap();
            let before = fs::read(&path).unwrap();
            store.update_durable("cpu", sample(13), "two").unwrap();
            // A crash after the journal sync and before the database append
            // reached the disk.
            fs::write(&path, before).unwrap();
        }
        let store = open_store(dir.path());
        assert_eq!(store.recover().unwrap(), 1);
        assert_eq!(
            store.fetch("cpu").unwrap().points,
            expected_points(&[sample(4), sample(13)])
        );
        assert_eq!(store.recover().unwrap(), 0);
    }

    #[test]
    fn snapshot_export_import_round_trips_into_a_new_database() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        store.create("cpu", config()).unwrap();
        store
            .update(
                "cpu",
                Update {
                    timestamp: 1_700_000_010,
                    value: Some(3.5),
                },
            )
            .unwrap();

        let snapshot = store.export_snapshot("cpu").unwrap();
        store.import_snapshot("copy", &snapshot).unwrap();
        let original = store.fetch("cpu").unwrap();
        let imported = store.fetch("copy").unwrap();
        assert_eq!(imported.step, original.step);
        assert_eq!(imported.points, original.points);
        assert!(matches!(
            store.import_snapshot("copy", &snapshot),
            Err(StoreError::AlreadyExists(_))
        ));
    }

    #[test]
    fn store_ownership_is_exclusive_and_released_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let first = open_store(dir.path());
        assert!(matches!(Store::open(dir.path()), Err(StoreError::Owned)));
        drop(first);
        open_store(dir.path());
    }

    #[test]
    fn concurrent_create_never_replaces_the_winning_database() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path());
        let outcomes = std::thread::scope(|scope| {
            (0..8)
                .map(|_| scope.spawn(|| store.create("cpu", config()).is_ok()))
                .map(|thread| thread.join().unwrap())
                .filter(|created| *created)
                .count()
        });
        assert_eq!(outcomes, 1);
        assert!(store.fetch("cpu").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn database_symlinks_are_not_followed_outside_the_storage_root() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let external_file = outside.path().join("external.rondi");
        std::fs::write(&external_file, b"keep this file unchanged").unwrap();
        let store = open_store(dir.path());
        symlink(&external_file, dir.path().join("cpu.rondi")).unwrap();
        assert!(matches!(store.fetch("cpu"), Err(StoreError::Io(_))));
        assert_eq!(
            std::fs::read(external_file).unwrap(),
            b"keep this file unchanged"
        );
    }
}
