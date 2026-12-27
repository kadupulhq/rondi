//! `update` and `updatev`: readings become amounts, PDPs, archive rows and
//! file bytes (docs/compatibility/update.md, compute.md CP-10 to CP-16).

#![forbid(unsafe_code)]

pub(crate) mod amount;
mod arguments;
mod consolidate;
mod holt_winters;
mod pdp;

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use amount::{DsKind, amount, reading_skipped, stored_text};
use arguments::{Argument, ArgumentError, parse_argument, template_order};
use consolidate::{ArchiveKind, RowQueue, RowRange, consolidate_all, consolidate_run};
use holt_winters::{Group, Seasons, smooth};
use pdp::{Completed, PdpState, StepPlan, Time, advance, plan, runs_into};

use crate::holt_winters::{MAX_WINDOW_LEN, param};
use crate::rpn::ComputeProgram;
use crate::rrd_binary::{
    CDP_PREP_LEN, DS_DEF_LEN, PDP_PREP_LEN, RRA_DEF_LEN, RRA_PTR_LEN, RrdArchiveInfo, RrdFileLock,
    RrdInfo, STAT_HEAD_LEN, VALUE_LEN, divides_by_zero, open_rrd_write, read_info_and_header,
    rrd_nan, rrd_strerror,
};
use crate::storage::StoreError;

/// One row written by `updatev`, as printed (UP-31, UP-32).
#[derive(Clone, Debug, PartialEq)]
pub struct RrdUpdateSummary {
    pub timestamp: i64,
    pub consolidation: String,
    pub pdp_per_row: u64,
    pub values: Vec<f64>,
}

/// One update given as a time and one reading per data source; `None` is
/// the reading `U`.
#[derive(Clone, Debug, PartialEq)]
pub struct RrdRawUpdate<'a> {
    pub timestamp: i64,
    pub timestamp_usec: u64,
    pub values: Vec<Option<&'a str>>,
}

/// Applies `rrdtool update` arguments to the file at `path`. The summaries
/// cover every argument applied, also when a later one fails (UP-31).
pub fn update_rrd_text(
    path: impl AsRef<Path>,
    template: Option<&str>,
    arguments: &[&str],
    skip_past_updates: bool,
) -> (Vec<RrdUpdateSummary>, Result<(), StoreError>) {
    let path = path.as_ref();
    match open_rrd_write(path) {
        Ok(file) => update_rrd_text_file(file, path, template, arguments, skip_past_updates),
        Err(error) => (Vec::new(), Err(error)),
    }
}

/// [`update_rrd_text`] on a file the caller opened for reading and
/// writing. `path` names it in errors.
pub fn update_rrd_text_file(
    file: File,
    path: &Path,
    template: Option<&str>,
    arguments: &[&str],
    skip_past_updates: bool,
) -> (Vec<RrdUpdateSummary>, Result<(), StoreError>) {
    let input = Input::Text {
        template,
        arguments,
    };
    let mut summaries = Vec::new();
    let result = apply(file, path, &input, skip_past_updates, Some(&mut summaries));
    (summaries, result)
}

/// [`update_rrd_text`] without the summaries, which a long gap would
/// otherwise build one per row.
pub fn update_rrd_text_quiet(
    path: impl AsRef<Path>,
    template: Option<&str>,
    arguments: &[&str],
    skip_past_updates: bool,
) -> Result<(), StoreError> {
    let path = path.as_ref();
    update_rrd_text_file_quiet(
        open_rrd_write(path)?,
        path,
        template,
        arguments,
        skip_past_updates,
    )
}

/// [`update_rrd_text_quiet`] on a file the caller opened for reading and
/// writing. `path` names it in errors.
pub fn update_rrd_text_file_quiet(
    file: File,
    path: &Path,
    template: Option<&str>,
    arguments: &[&str],
    skip_past_updates: bool,
) -> Result<(), StoreError> {
    let input = Input::Text {
        template,
        arguments,
    };
    apply(file, path, &input, skip_past_updates, None)
}

/// Applies updates whose readings are already split per data source.
///
/// Raw and numeric updates take one value per data source in definition
/// order, computed sources included, unlike text arguments (CP-10). The
/// value given for a computed source is ignored: the source is evaluated
/// as usual and its last value is stored as `U`, as for a text argument
/// that leaves it out.
pub fn update_rrd_raw_batch(
    path: impl AsRef<Path>,
    updates: &[RrdRawUpdate<'_>],
    skip_past_updates: bool,
) -> Result<Vec<RrdUpdateSummary>, StoreError> {
    let path = path.as_ref();
    update_rrd_raw_batch_file(open_rrd_write(path)?, path, updates, skip_past_updates)
}

/// [`update_rrd_raw_batch`] on a file the caller opened for reading and
/// writing. `path` names it in errors.
pub fn update_rrd_raw_batch_file(
    file: File,
    path: &Path,
    updates: &[RrdRawUpdate<'_>],
    skip_past_updates: bool,
) -> Result<Vec<RrdUpdateSummary>, StoreError> {
    let mut summaries = Vec::new();
    apply(
        file,
        path,
        &Input::Raw(updates),
        skip_past_updates,
        Some(&mut summaries),
    )?;
    Ok(summaries)
}

/// Updates a one-DS file with one value.
///
/// Raw and numeric updates take one value per data source in definition
/// order, computed sources included, unlike text arguments (CP-10). The
/// value given for a computed source is ignored: the source is evaluated
/// as usual and its last value is stored as `U`, as for a text argument
/// that leaves it out.
pub fn update_rrd_file(
    path: impl AsRef<Path>,
    timestamp: i64,
    value: Option<f64>,
) -> Result<(), StoreError> {
    update_rrd_file_precise(path, timestamp, 0, value)
}

/// Updates a one-DS file with one value at a time with microseconds.
pub fn update_rrd_file_precise(
    path: impl AsRef<Path>,
    timestamp: i64,
    timestamp_usec: u64,
    value: Option<f64>,
) -> Result<(), StoreError> {
    // A file with more than one data source fails the reading count.
    let reading = numeric_reading(value);
    run_raw(
        path.as_ref(),
        timestamp,
        timestamp_usec,
        &[Some(reading.as_str())],
        false,
    )
    .map(drop)
}

/// Updates every data source with one value each.
///
/// Raw and numeric updates take one value per data source in definition
/// order, computed sources included, unlike text arguments (CP-10). The
/// value given for a computed source is ignored: the source is evaluated
/// as usual and its last value is stored as `U`, as for a text argument
/// that leaves it out.
pub fn update_rrd_values(
    path: impl AsRef<Path>,
    timestamp: i64,
    values: &[Option<f64>],
) -> Result<(), StoreError> {
    let readings: Vec<String> = values.iter().copied().map(numeric_reading).collect();
    let readings: Vec<Option<&str>> = readings.iter().map(|text| Some(text.as_str())).collect();
    run_raw(path.as_ref(), timestamp, 0, &readings, false).map(drop)
}

/// Updates every data source with one reading each.
///
/// Raw and numeric updates take one value per data source in definition
/// order, computed sources included, unlike text arguments (CP-10). The
/// value given for a computed source is ignored: the source is evaluated
/// as usual and its last value is stored as `U`, as for a text argument
/// that leaves it out.
pub fn update_rrd_raw_values(
    path: impl AsRef<Path>,
    timestamp: i64,
    values: &[Option<&str>],
) -> Result<(), StoreError> {
    run_raw(path.as_ref(), timestamp, 0, values, false).map(drop)
}

/// [`update_rrd_raw_values`] at a time with microseconds.
pub fn update_rrd_raw_values_precise(
    path: impl AsRef<Path>,
    timestamp: i64,
    timestamp_usec: u64,
    values: &[Option<&str>],
) -> Result<(), StoreError> {
    run_raw(path.as_ref(), timestamp, timestamp_usec, values, false).map(drop)
}

/// [`update_rrd_values`], returning the rows written.
pub fn update_rrd_values_verbose(
    path: impl AsRef<Path>,
    timestamp: i64,
    values: &[Option<f64>],
) -> Result<Vec<RrdUpdateSummary>, StoreError> {
    let readings: Vec<String> = values.iter().copied().map(numeric_reading).collect();
    let readings: Vec<Option<&str>> = readings.iter().map(|text| Some(text.as_str())).collect();
    run_raw(path.as_ref(), timestamp, 0, &readings, true)
}

/// [`update_rrd_raw_values`], returning the rows written.
pub fn update_rrd_raw_values_verbose(
    path: impl AsRef<Path>,
    timestamp: i64,
    values: &[Option<&str>],
) -> Result<Vec<RrdUpdateSummary>, StoreError> {
    run_raw(path.as_ref(), timestamp, 0, values, true)
}

/// [`update_rrd_raw_values_precise`], returning the rows written.
pub fn update_rrd_raw_values_precise_verbose(
    path: impl AsRef<Path>,
    timestamp: i64,
    timestamp_usec: u64,
    values: &[Option<&str>],
) -> Result<Vec<RrdUpdateSummary>, StoreError> {
    run_raw(path.as_ref(), timestamp, timestamp_usec, values, true)
}

/// Applies one raw update. Only a `verbose` call builds the summaries; the
/// others return an empty list.
fn run_raw(
    path: &Path,
    timestamp: i64,
    timestamp_usec: u64,
    values: &[Option<&str>],
    verbose: bool,
) -> Result<Vec<RrdUpdateSummary>, StoreError> {
    let update = RrdRawUpdate {
        timestamp,
        timestamp_usec,
        values: values.to_vec(),
    };
    let mut summaries = Vec::new();
    apply(
        open_rrd_write(path)?,
        path,
        &Input::Raw(std::slice::from_ref(&update)),
        false,
        verbose.then_some(&mut summaries),
    )?;
    Ok(summaries)
}

/// The reading text for a numeric value.
fn numeric_reading(value: Option<f64>) -> String {
    match value {
        None => "U".to_string(),
        Some(x) if x.is_nan() => "U".to_string(),
        Some(x) if x == f64::INFINITY => "inf".to_string(),
        Some(x) if x == f64::NEG_INFINITY => "-inf".to_string(),
        Some(x) => {
            // A reading longer than the 29 characters a stored reading
            // keeps (UP-13) is given in exponent form, which keeps every
            // digit of the shortest round-trip text.
            let plain = format!("{x}");
            if plain.len() <= 29 {
                plain
            } else {
                format!("{x:e}")
            }
        }
    }
}

/// Where the arguments of one call come from.
enum Input<'a, 'b> {
    Text {
        template: Option<&'a str>,
        arguments: &'a [&'b str],
    },
    Raw(&'a [RrdRawUpdate<'b>]),
}

impl Input<'_, '_> {
    fn len(&self) -> usize {
        match self {
            Input::Text { arguments, .. } => arguments.len(),
            Input::Raw(updates) => updates.len(),
        }
    }
}

/// Byte offsets of the live parts of the header (`create.md` CR-38 to
/// CR-44).
struct Layout {
    live: usize,
    pdp: usize,
    cdp: usize,
    end: usize,
}

impl Layout {
    fn new(info: &RrdInfo) -> Layout {
        // read_info has already checked that these sums fit in the file.
        let sources = info.data_sources.len();
        let archives = info.archives.len();
        let live = STAT_HEAD_LEN + sources * DS_DEF_LEN + archives * RRA_DEF_LEN;
        let pdp = live + info.live_head_len;
        let cdp = pdp + sources * PDP_PREP_LEN;
        Layout {
            live,
            pdp,
            cdp,
            end: info.header_size,
        }
    }

    fn pdp_entry(&self, source: usize) -> usize {
        self.pdp + source * PDP_PREP_LEN
    }

    fn cdp_entry(&self, sources: usize, archive: usize, source: usize) -> usize {
        self.cdp + (archive * sources + source) * CDP_PREP_LEN
    }

    fn pointer(&self, sources: usize, archives: usize, archive: usize) -> usize {
        self.cdp + sources * archives * CDP_PREP_LEN + archive * RRA_PTR_LEN
    }
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn put_f64(bytes: &mut [u8], offset: usize, value: f64) {
    put_u64(bytes, offset, value.to_bits());
}

/// Writes `bytes` at `offset` with one positioned write; the file position
/// is left alone, as every read here seeks first.
fn write_at(file: &mut File, offset: u64, bytes: &[u8]) -> Result<(), StoreError> {
    file.write_all_at(bytes, offset)?;
    Ok(())
}

fn now() -> Time {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    Time {
        secs: i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX),
        usec: u64::from(elapsed.subsec_micros()),
    }
}

fn argument_error(error: ArgumentError) -> StoreError {
    match error {
        ArgumentError::Message(message) => StoreError::RrdExpression(message),
        ArgumentError::Time(message) => StoreError::RrdTimestamp(message),
    }
}

/// One raw update as an argument. `computed` marks each data source that
/// is computed; the value given for one is replaced by `U`.
fn raw_argument<'a>(
    update: &RrdRawUpdate<'a>,
    computed: &[bool],
) -> Result<Argument<'a>, StoreError> {
    let sources = computed.len();
    if update.values.len() != sources {
        return Err(StoreError::RrdExpression(format!(
            "expected {sources} data source readings (got {}) from {}",
            update.values.len(),
            update.timestamp
        )));
    }
    Ok(Argument {
        time: Time {
            secs: update.timestamp,
            usec: update.timestamp_usec,
        },
        readings: update
            .values
            .iter()
            .zip(computed)
            .map(|(value, &computed)| match value {
                Some(text) if !computed => *text,
                _ => "U",
            })
            .collect(),
    })
}

/// The PDP values of one completed step shape, one per DS, taken from or
/// put back into a list of completed PDPs.
fn pick(completed: &[Completed], rest: bool) -> Vec<f64> {
    completed
        .iter()
        .map(|c| match *c {
            Completed::None => rrd_nan(),
            Completed::Whole(value) => value,
            Completed::Split { first, .. } if !rest => first,
            Completed::Split { rest, .. } => rest,
        })
        .collect()
}

/// Replaces each computed source's PDPs with its expression evaluated over
/// the PDPs of the same step (CP-12, CP-13). Nothing is evaluated when no
/// step completes (CP-16).
///
/// `values` holds one value per data source for the whole command, 0.0
/// before its first pass. A pass runs over the PDPs of the whole update, or
/// of its first step and then of the rest when the update is split. It
/// takes the sources in order: an input source's value becomes its PDP, and
/// a computed source's value becomes unknown and is then replaced by its
/// expression evaluated over the current values.
// Compatibility: so a reference to the source itself reads unknown, and
// one to a later source reads that source's value from the command's
// previous pass, or 0.0 before its first.
// Provenance: black-box; docs/compatibility/tune-modify.md TM-67 (the
// passes follow the whole and split updates of update.md UP-20).
fn evaluate_computed(
    programs: &[Option<Option<ComputeProgram>>],
    completed: &mut [Completed],
    values: &mut [f64],
) -> Result<(), String> {
    if !programs.iter().any(Option::is_some) {
        return Ok(());
    }
    let shapes: &[bool] = match completed.first() {
        None | Some(Completed::None) => return Ok(()),
        Some(Completed::Whole(_)) => &[false],
        Some(Completed::Split { .. }) => &[false, true],
    };
    for &rest in shapes {
        let pdps = pick(completed, rest);
        for (index, program) in programs.iter().enumerate() {
            let Some(program) = program else {
                values[index] = pdps[index];
                continue;
            };
            values[index] = rrd_nan();
            // An expression whose stored nodes do not decode yields unknown.
            values[index] = match program {
                Some(program) => program
                    .evaluate(values)
                    .map_err(|error| error.to_string())?,
                None => rrd_nan(),
            };
            completed[index] = match completed[index] {
                Completed::Split { first, .. } if rest => Completed::Split {
                    first,
                    rest: values[index],
                },
                Completed::Split { rest: later, .. } => Completed::Split {
                    first: values[index],
                    rest: later,
                },
                _ => Completed::Whole(values[index]),
            };
        }
    }
    Ok(())
}

/// A command's file writes, held until it ends. Nothing reads archive rows
/// back while a command runs (Holt-Winters seasons are loaded before its
/// first argument), and the file stays locked exclusively for the whole
/// command, so storing its net changes once at the end leaves the same
/// bytes as storing each argument's changes in turn, with far fewer
/// writes. The smoothing pass's rows (HW-18) are queued after every other
/// row of the command.
struct Writes {
    /// The span of the header that changed.
    header: Option<(usize, usize)>,
    rows: RowQueue,
}

impl Writes {
    /// Marks `header[from..to]` for [`Writes::commit`]. The header buffer
    /// only accumulates changes, so writing its final state once stores
    /// what writing each span in turn would.
    fn header(&mut self, from: usize, to: usize) {
        self.header = Some(match self.header {
            Some((start, end)) => (start.min(from), end.max(to)),
            None => (from, to),
        });
    }

    /// Stores the held writes: the rows in order, then the header. A process
    /// killed in between leaves a file that says the update did not happen,
    /// so repeating it, as a journal replay does, stores its rows. They are
    /// the same rows except in Holt-Winters seasonal archives, whose stored
    /// rows feed the next ones and are then adapted twice.
    /// The other order leaves a file that refuses the repeat and lacks the
    /// rows.
    /// Ranges that continue the previous range of their archive in ring
    /// order are merged into one run, so an archive's rows normally take
    /// one write, or two where the run wraps to row 0. A range that does
    /// not continue its archive's run stores that run first, so a later
    /// range still overwrites an earlier one.
    fn commit(
        self,
        file: &mut File,
        header: &[u8],
        archives: &[RrdArchiveInfo],
        row_len: usize,
    ) -> Result<(), StoreError> {
        if row_len > 0 {
            self.store_rows(file, archives, row_len)?;
        }
        if let Some((from, to)) = self.header {
            write_at(file, from as u64, &header[from..to])?;
        }
        Ok(())
    }

    fn store_rows(
        &self,
        file: &mut File,
        archives: &[RrdArchiveInfo],
        row_len: usize,
    ) -> Result<(), StoreError> {
        let mut runs: Vec<Option<Run>> = (0..archives.len()).map(|_| None).collect();
        for range in &self.rows.ranges {
            let values = self.rows.values(range);
            if range.count == 0 {
                continue;
            }
            let archive = &archives[range.archive];
            let slot = &mut runs[range.archive];
            let continues = range.count <= archive.rows
                && slot
                    .as_ref()
                    .is_some_and(|run| run.next_row(archive.rows) == range.first_row);
            if !continues {
                if let Some(run) = slot.take() {
                    run.store(file, archive, row_len)?;
                }
                if range.count > archive.rows {
                    // Wraps over itself: only the original path knows
                    // which copy of each row is last.
                    write_range(file, archive, row_len, range, values)?;
                    continue;
                }
                *slot = Some(Run {
                    first_row: range.first_row,
                    rows: 0,
                    written: 0,
                    bytes: Vec::new(),
                });
            }
            if let Some(run) = slot {
                run.push(values, range.count, archive.rows);
            }
        }
        for (run, archive) in runs.into_iter().zip(archives) {
            if let Some(run) = run {
                run.store(file, archive, row_len)?;
            }
        }
        Ok(())
    }
}

/// Consecutive rows of one archive, in ring order from `first_row`,
/// waiting to be stored together. Once the run has gone round the whole
/// archive, later rows replace the copies they overwrite in the file, so
/// the run holds at most one copy of each row and is stored in at most two
/// writes however many rows the command wrote.
struct Run {
    first_row: u64,
    /// The rows `bytes` holds: at most the archive's row count.
    rows: u64,
    /// The rows pushed, counting the ones overwritten.
    written: u64,
    bytes: Vec<u8>,
}

impl Run {
    /// The row after the run's last one.
    fn next_row(&self, archive_rows: u64) -> u64 {
        // first_row < archive_rows, so the sum stays in range for any
        // count of rows a command can write.
        ((u128::from(self.first_row) + u128::from(self.written)) % u128::from(archive_rows)) as u64
    }

    /// Appends `count` rows of `values`, `count` at most `archive_rows`.
    fn push(&mut self, values: &[f64], count: u64, archive_rows: u64) {
        let row: Vec<u8> = values
            .iter()
            .flat_map(|value| value.to_bits().to_le_bytes())
            .collect();
        let row_len = row.len();
        for _ in 0..count {
            if self.rows < archive_rows {
                self.bytes.extend_from_slice(&row);
                self.rows += 1;
            } else {
                // Slot i holds row first_row + i, so the row after a full
                // ring goes where its earlier copy was.
                let at = (self.written % archive_rows) as usize * row_len;
                self.bytes[at..at + row_len].copy_from_slice(&row);
            }
            self.written += 1;
        }
    }

    /// Writes the run: once, or twice when it wraps past the archive's
    /// last row.
    fn store(
        self,
        file: &mut File,
        archive: &RrdArchiveInfo,
        row_len: usize,
    ) -> Result<(), StoreError> {
        let before_wrap = self.rows.min(archive.rows - self.first_row) as usize * row_len;
        let offset = archive.data_offset + self.first_row * row_len as u64;
        write_at(file, offset, &self.bytes[..before_wrap])?;
        if before_wrap < self.bytes.len() {
            write_at(file, archive.data_offset, &self.bytes[before_wrap..])?;
        }
        Ok(())
    }
}

/// Why an argument that completes a PDP is refused, although the
/// arguments before it, and those that complete none, are applied.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Blocked {
    /// An archive has no rows.
    EmptyArchive,
    /// Holt-Winters links that Rondi does not model (HW-26, HW-27).
    Links,
}

impl Blocked {
    fn error(self) -> StoreError {
        match self {
            Blocked::EmptyArchive => divides_by_zero(),
            Blocked::Links => StoreError::RrdUnsupported(
                "Holt-Winters archives whose dependency links name an archive of a type, or an \
                 index, that Rondi does not model are not supported by Rondi"
                    .into(),
            ),
        }
    }
}

/// The Holt-Winters groups of a file, after the checks that let Rondi
/// update them; empty for a file without Holt-Winters archives, and
/// `None` for links Rondi does not model.
fn holt_winters_groups(
    info: &RrdInfo,
    kinds: &[ArchiveKind],
) -> Result<Option<Vec<Group>>, StoreError> {
    if !kinds
        .iter()
        .any(|kind| matches!(kind, ArchiveKind::HoltWinters(_)))
    {
        return Ok(Some(Vec::new()));
    }
    let Some(groups) = Group::find_all(kinds, &info.archives) else {
        return Ok(None);
    };
    // Compatibility: a group whose archives differ in PDPs per row, some 1
    // and some more, updates in a way no rule found reproduces; Rondi
    // refuses such a file before writing anything. A group whose archives
    // all take more than one PDP per row is updated as HW-22 says.
    // Provenance: black-box; docs/compatibility/holt-winters.md HW-22, HW-23.
    if groups.iter().any(|group| {
        group
            .archives()
            .any(|index| (info.archives[index].pdp_per_row > 1) != group.stretched)
    }) {
        return Err(StoreError::RrdUnsupported(
            "a Holt-Winters group whose archives differ in PDPs per row is not supported by Rondi"
                .into(),
        ));
    }
    // Compatibility: a FAILURES window above 28 (only in a crafted file)
    // fails the update before anything is written, where RRDtool would
    // overwrite the CDP state beyond the history.
    // Provenance: specification (docs/compatibility/holt-winters.md HW-5).
    for &index in groups.iter().flat_map(|group| &group.failures) {
        let window_len = info.archives[index].param_u64(param::WINDOW_LEN);
        if window_len > MAX_WINDOW_LEN {
            return Err(StoreError::Rrd(format!(
                "FAILURES window length {window_len} exceeds {MAX_WINDOW_LEN}"
            )));
        }
    }
    // Links that name an archive of another type are followed as
    // Group::find_all describes (HW-26); the shapes it does not model, and
    // links past the last archive, block every PDP (see Blocked).
    Ok(Some(groups))
}

/// The most bytes [`write_range`] writes at once.
const WRITE_CHUNK: usize = 1 << 20;

/// Stores a range of rows, wrapping to row 0 at the archive's row count
/// (UP-30), in writes of at most [`WRITE_CHUNK`] bytes.
/// `row_len` is the archive's row width in bytes, one value per data
/// source.
fn write_range(
    file: &mut File,
    archive: &RrdArchiveInfo,
    row_len: usize,
    range: &RowRange,
    values: &[f64],
) -> Result<(), StoreError> {
    if range.count == 0 || row_len == 0 {
        return Ok(());
    }
    let row: Vec<u8> = values
        .iter()
        .flat_map(|value| value.to_bits().to_le_bytes())
        .collect();
    debug_assert_eq!(row.len(), row_len);
    let chunk_rows = (WRITE_CHUNK / row_len).max(1) as u64;
    let row_len = row_len as u64;
    let chunk = row.repeat(chunk_rows.min(range.count) as usize);
    let mut next = range.first_row;
    let mut remaining = range.count;
    while remaining > 0 {
        let rows = remaining.min(archive.rows - next).min(chunk_rows);
        // Every queued row lies inside the file (`rows_in_file`), so this
        // offset cannot overflow.
        let offset = archive.data_offset + next * row_len;
        write_at(file, offset, &chunk[..(rows * row_len) as usize])?;
        next += rows;
        if next == archive.rows {
            next = 0;
        }
        remaining -= rows;
    }
    Ok(())
}

/// Opens the file's state and applies every argument in turn, each
/// completely before the next is examined (UP-3, UP-34). Rows of applied
/// arguments are appended to `summaries`, when the caller asked for them.
fn apply(
    file: File,
    path: &Path,
    input: &Input<'_, '_>,
    skip_past_updates: bool,
    summaries: Option<&mut Vec<RrdUpdateSummary>>,
) -> Result<(), StoreError> {
    let mut file = RrdFileLock::exclusive(file)?;
    let (info, mut header, file_len) = read_info_and_header(&file, path)?;

    // Provenance: specification (docs/compatibility/update.md UP-4, UP-5;
    // compute.md CP-10).
    let names: Vec<&str> = info.data_sources.iter().map(|s| s.name.as_str()).collect();
    let order = match input {
        Input::Text {
            template: Some(template),
            ..
        } => template_order(Some(template), &names).map_err(StoreError::Rrd)?,
        _ if info.data_sources.iter().any(|s| s.is_computed()) => Some(
            (0..info.data_sources.len())
                .filter(|&index| !info.data_sources[index].is_computed())
                .collect(),
        ),
        _ => None,
    };

    // Compatibility: a DS type or consolidation function RRDtool does not
    // know fails the argument that reads it, not the opening of the file.
    // Provenance: black-box; docs/compatibility/update.md UP-39 to UP-41.
    let kinds: Vec<Option<DsKind>> = info
        .data_sources
        .iter()
        .map(|source| DsKind::from_raw(&source.raw_kind))
        .collect();
    // Compatibility: a file with an unknown DS type starts the command with
    // the last such type's error pending.
    // Provenance: black-box; docs/compatibility/update.md UP-40.
    let pending = info
        .data_sources
        .iter()
        .zip(&kinds)
        .rev()
        .find(|(_, kind)| kind.is_none())
        .map(|(source, _)| unknown_type_message(&source.raw_kind));
    let mut archive_kinds = Vec::with_capacity(info.archives.len());
    let mut unknown_cf = None;
    for (index, archive) in info.archives.iter().enumerate() {
        match ArchiveKind::from_raw(&archive.raw_consolidation) {
            Ok(kind) => archive_kinds.push(kind),
            Err(message) => {
                unknown_cf = Some(UnknownCf {
                    archive: index,
                    message,
                    holt_winters: info.archives.iter().any(|archive| {
                        matches!(
                            ArchiveKind::from_raw(&archive.raw_consolidation),
                            Ok(ArchiveKind::HoltWinters(_))
                        )
                    }),
                });
                break;
            }
        }
    }
    if info.step == 0 || info.archives.iter().any(|archive| archive.pdp_per_row == 0) {
        return Err(divides_by_zero());
    }
    // Compatibility: an archive of 0 rows, or Holt-Winters links outside
    // what Rondi models, matter only once a PDP is completed; arguments
    // that complete none, and the time and value errors before that point,
    // behave as for any other file. The argument that would complete a PDP
    // is refused before any archive is read (safety divergence: RRDtool
    // then reads outside its arrays or the file).
    // Provenance: black-box; docs/compatibility/holt-winters.md HW-27, HW-28.
    // Every run stops at an unknown consolidation function, so no
    // Holt-Winters group is ever updated in such a file; an empty archive
    // still blocks the first PDP, before any archive is consolidated.
    let groups = if unknown_cf.is_some() {
        Some(Vec::new())
    } else {
        holt_winters_groups(&info, &archive_kinds)?
    };
    let blocked = if info.archives.iter().any(|archive| archive.rows == 0) {
        Some(Blocked::EmptyArchive)
    } else if groups.is_none() {
        Some(Blocked::Links)
    } else {
        None
    };
    let groups = groups.unwrap_or_default();

    let layout = Layout::new(&info);
    // The header read_info_and_header validated is normally exactly the
    // span the update rewrites.
    if header.len() != layout.end {
        let have = header.len().min(layout.end);
        header.resize(layout.end, 0);
        file.read_exact_at(&mut header[have..], have as u64)?;
    }

    let source_count = info.data_sources.len();
    // Rows of each archive that lie inside the file; a damaged row count
    // can claim more.
    let row_bytes = (source_count * VALUE_LEN) as u64;
    let rows_in_file: Vec<u64> = info
        .archives
        .iter()
        .map(|archive| match file_len.checked_sub(archive.data_offset) {
            Some(_) if row_bytes == 0 => u64::MAX,
            Some(room) => room / row_bytes,
            None => 0,
        })
        .collect();
    let computed: Vec<bool> = info.data_sources.iter().map(|s| s.is_computed()).collect();
    let programs: Vec<Option<Option<ComputeProgram>>> = info
        .data_sources
        .iter()
        .map(|source| source.is_computed().then(|| source.program.clone()))
        .collect();
    let pass_values = vec![0.0; programs.len()];
    let seasons = if groups.is_empty() || blocked.is_some() {
        Seasons::default()
    } else {
        Seasons::load(&mut file, &info, &groups)?
    };
    let row_len = source_count * VALUE_LEN;
    let mut command = Command {
        file: &mut file,
        file_len,
        writes: Writes {
            header: None,
            rows: RowQueue::default(),
        },
        scratch: Scratch::default(),
        info,
        header,
        layout,
        order,
        kinds,
        archive_kinds,
        unknown_cf,
        pending,
        groups,
        rows_in_file,
        computed,
        programs,
        pass_values,
        seasons,
        triggered: false,
        blocked,
    };
    let mut result = apply_arguments(&mut command, input, skip_past_updates, summaries);
    // The archives' CDP entries and current rows are encoded once, after
    // the last argument. An argument that fails before consolidating has
    // not changed them, and only header spans marked by an argument are
    // written, so this stores what encoding after each argument did.
    encode_archives(&mut command.header, &command.layout, &command.info);
    // Compatibility: one smoothing pass follows the last argument of a
    // command whose season counters triggered; its rows are stored after
    // every other write of the command and are not printed. A command that
    // fails runs no pass (UP-34 keeps what it applied).
    // Provenance: specification (docs/compatibility/holt-winters.md HW-18;
    // the failure rule is the Holt-Winters plan's ruling on HW-18's open
    // point).
    // Compatibility: a smoothing pass that fails (HW-26) still stores the
    // command's updates and the rows it smoothed before failing.
    // Provenance: black-box; docs/compatibility/holt-winters.md HW-26.
    if result.is_ok() && command.triggered {
        result = smooth(
            &command.groups,
            &mut command.info.archives,
            &mut command.seasons,
            &command.info.version,
            &mut command.writes.rows,
        );
        encode_archives(&mut command.header, &command.layout, &command.info);
        let Command { writes, layout, .. } = &mut command;
        writes.header(layout.cdp, layout.end);
    }
    let Command {
        file,
        writes,
        header,
        info,
        ..
    } = command;
    // The held writes are stored even after a failed argument (UP-34); when
    // both fail, the argument's error is the one reported.
    let committed = writes.commit(file, &header, &info.archives, row_len);
    result.and(committed)
}

/// Puts every archive's CDP entries and current row into `header`.
fn encode_archives(header: &mut [u8], layout: &Layout, info: &RrdInfo) {
    let source_count = info.data_sources.len();
    let archive_count = info.archives.len();
    for (rra, archive) in info.archives.iter().enumerate() {
        for (ds, cdp) in archive.cdp_prep.iter().enumerate() {
            // Classic consolidation changes the named fields only;
            // Holt-Winters state lives in words 2 to 7 (RS-53), which
            // classic archives carry through unchanged.
            let offset = layout.cdp_entry(source_count, rra, ds);
            put_f64(header, offset, cdp.value);
            put_u64(header, offset + 8, cdp.unknown_datapoints);
            for slot in 2..8 {
                put_u64(header, offset + 8 * slot, cdp.words[slot]);
            }
            put_f64(header, offset + 64, cdp.primary_value);
            put_f64(header, offset + 72, cdp.secondary_value);
        }
        put_u64(
            header,
            layout.pointer(source_count, archive_count, rra),
            archive.current_row,
        );
    }
}

/// The state of one `update` command, read once before its arguments.
struct Command<'a> {
    file: &'a mut File,
    file_len: u64,
    info: RrdInfo,
    header: Vec<u8>,
    layout: Layout,
    order: Option<Vec<usize>>,
    /// Each data source's type; `None` for a type RRDtool does not know.
    kinds: Vec<Option<DsKind>>,
    /// The archives' kinds, up to the first unknown consolidation function
    /// when there is one.
    archive_kinds: Vec<ArchiveKind>,
    unknown_cf: Option<UnknownCf>,
    /// The error of an unknown DS type that fails a later step of the
    /// command (UP-40): the last such type's at the start, then that of
    /// the last one met with a skipped reading.
    pending: Option<Vec<u8>>,
    /// The Holt-Winters groups; empty without Holt-Winters archives.
    groups: Vec<Group>,
    rows_in_file: Vec<u64>,
    computed: Vec<bool>,
    programs: Vec<Option<Option<ComputeProgram>>>,
    /// The values computed sources read, kept across the command's
    /// arguments (TM-67).
    pass_values: Vec<f64>,
    seasons: Seasons,
    /// Set when a season counter reaches a smoothing point (HW-17).
    triggered: bool,
    /// Set when no PDP may be completed (see [`Blocked`]).
    blocked: Option<Blocked>,
    writes: Writes,
    scratch: Scratch,
}

/// The first archive whose consolidation function RRDtool does not know.
struct UnknownCf {
    archive: usize,
    /// `unknown consolidation function '<cf>'`.
    message: Vec<u8>,
    /// Whether the file has Holt-Winters archives, so 0-row or unlinked
    /// Holt-Winters archives do not mask UP-41's error (HW-28).
    holt_winters: bool,
}

/// How the runs of one argument stopped early.
enum Stopped {
    /// A row lies past the end of the file (UP-38).
    PastEnd,
    /// The first run failed with this error (UP-40, UP-41).
    Failed(Vec<u8>),
    /// The file is blocked (HW-27, HW-28); not reached in practice.
    Blocked,
}

/// Applies every argument in turn, each completely before the next is
/// examined (UP-3, UP-34), appending the rows of applied arguments to
/// `summaries`.
fn apply_arguments(
    command: &mut Command<'_>,
    input: &Input<'_, '_>,
    skip_past_updates: bool,
    mut summaries: Option<&mut Vec<RrdUpdateSummary>>,
) -> Result<(), StoreError> {
    for index in 0..input.len() {
        command.apply_argument(input, index, skip_past_updates, summaries.as_deref_mut())?;
    }
    // Compatibility: an unknown DS type met only with skipped readings
    // fails the command after its last argument, without the file name.
    // Provenance: black-box; docs/compatibility/update.md UP-40.
    match command.pending.take() {
        Some(message) => Err(StoreError::rrd_from_bytes(message)),
        None => Ok(()),
    }
}

/// The PDP state of every data source before and after one argument, and
/// the PDPs that argument completes.
#[derive(Default)]
struct Advanced {
    before: Vec<PdpState>,
    states: Vec<PdpState>,
    completed: Vec<Completed>,
}

/// Advances every data source over `plan` by its amount, into `advanced`.
fn advance_sources(
    info: &RrdInfo,
    amounts: &[Option<f64>],
    plan: &StepPlan,
    advanced: &mut Advanced,
) {
    let Advanced {
        before,
        states,
        completed,
    } = advanced;
    before.clear();
    states.clear();
    completed.clear();
    for (source, &found) in info.data_sources.iter().zip(amounts) {
        let mut state = PdpState {
            unknown_seconds: source.unknown_seconds,
            value: source.pdp_value,
        };
        before.push(state);
        completed.push(advance(
            &mut state,
            found,
            plan,
            info.step,
            source.heartbeat,
        ));
        states.push(state);
    }
}

/// Buffers one argument fills, reused across the arguments of a command.
#[derive(Default)]
struct Scratch {
    amounts: Vec<Option<f64>>,
    advanced: Advanced,
    runs: Vec<pdp::Run>,
}

/// Puts the stored text and PDP state of data source `ds` into `header`.
fn encode_source(
    header: &mut [u8],
    layout: &Layout,
    argument: &Argument,
    ds: usize,
    state: &PdpState,
) {
    let offset = layout.pdp_entry(ds);
    header[offset..offset + 30].copy_from_slice(&stored_text(argument.readings[ds]));
    put_u64(header, offset + 32, state.unknown_seconds);
    put_f64(header, offset + 40, state.value);
}

/// `unknown data acquisition function '<type>'`.
fn unknown_type_message(raw_kind: &[u8]) -> Vec<u8> {
    crate::rrd_binary::dst_conv_error(raw_kind).unwrap_or_default()
}

/// Restores the PDP state of every source of a split update whose first run
/// failed, as UP-25 gives it for a tail of 0.
fn rewind_split(info: &RrdInfo, plan: &StepPlan, amounts: &[Option<f64>], advanced: &mut Advanced) {
    let at_boundary = StepPlan { tail: 0.0, ..*plan };
    for (ds, source) in info.data_sources.iter().enumerate() {
        let mut state = advanced.before[ds];
        advance(
            &mut state,
            amounts[ds],
            &at_boundary,
            info.step,
            source.heartbeat,
        );
        advanced.states[ds] = state;
    }
}

impl Command<'_> {
    /// Applies argument `index` of `input`.
    fn apply_argument(
        &mut self,
        input: &Input<'_, '_>,
        index: usize,
        skip_past_updates: bool,
        summaries: Option<&mut Vec<RrdUpdateSummary>>,
    ) -> Result<(), StoreError> {
        let step = self.info.step;
        let source_count = self.info.data_sources.len();
        // Provenance: specification (docs/compatibility/update.md UP-6 to UP-8).
        let argument = match input {
            Input::Text { arguments, .. } => {
                parse_argument(arguments[index], source_count, self.order.as_deref(), now())
                    .map_err(argument_error)?
            }
            Input::Raw(updates) => raw_argument(&updates[index], &self.computed)?,
        };

        // Provenance: specification (docs/compatibility/update.md UP-9).
        let last = Time {
            secs: self.info.last_update,
            usec: self.info.last_update_usec,
        };
        if argument.time <= last {
            if skip_past_updates {
                // Compatibility: a skipped argument clears the pending DS
                // type error.
                // Provenance: black-box; docs/compatibility/update.md UP-40.
                self.pending = None;
                return Ok(());
            }
            return Err(StoreError::RrdExpression(format!(
                "illegal attempt to update using time {} when last update time is {} (minimum one second step)",
                argument.time.secs, last.secs
            )));
        }
        let plan = plan(last, argument.time, step);

        let mut scratch = std::mem::take(&mut self.scratch);
        let result = self.apply_parsed(&argument, &plan, &mut scratch, summaries);
        self.scratch = scratch;
        result
    }

    /// Applies `argument`, whose step plan is `plan`, using the reusable
    /// buffers in `scratch`.
    fn apply_parsed(
        &mut self,
        argument: &Argument,
        plan: &StepPlan,
        scratch: &mut Scratch,
        summaries: Option<&mut Vec<RrdUpdateSummary>>,
    ) -> Result<(), StoreError> {
        let Scratch {
            amounts,
            advanced,
            runs,
        } = scratch;
        self.read_amounts(argument, plan, amounts)?;
        if plan.n > 0
            && let Some(blocked) = self.blocked
            && !self.first_run_fails_in_bounds()
        {
            return Err(blocked.error());
        }

        // Provenance: specification (docs/compatibility/update.md UP-19 to
        // UP-25; compute.md CP-15).
        advance_sources(&self.info, amounts, plan, advanced);

        // Provenance: specification (docs/compatibility/compute.md CP-12,
        // CP-13, CP-16; tune-modify.md TM-67).
        if let Err(error) = evaluate_computed(
            &self.programs,
            &mut advanced.completed,
            &mut self.pass_values,
        ) {
            return self.store_computed_failure(argument, &advanced.states, error);
        }

        // Provenance: specification (docs/compatibility/update.md UP-23,
        // UP-28 to UP-32).
        let mut written = Vec::new();
        let stopped = self
            .consolidate_runs(
                plan,
                amounts,
                advanced,
                runs,
                summaries.is_some().then_some(&mut written),
            )
            .err();

        self.store_argument(argument, advanced, stopped.is_some());
        if let Some(summaries) = summaries {
            summaries.append(&mut written);
        }
        match stopped {
            None => {}
            Some(Stopped::PastEnd) => {
                let unwritten = std::io::Error::from_raw_os_error(0);
                return Err(StoreError::RrdExpression(format!(
                    "writing rrd: {}",
                    rrd_strerror(&unwritten)
                )));
            }
            Some(Stopped::Failed(message)) => {
                return Err(StoreError::rrd_expression_from_bytes(message));
            }
            Some(Stopped::Blocked) => {
                return Err(self.blocked.map_or_else(divides_by_zero, Blocked::error));
            }
        }

        self.info.last_update = argument.time.secs;
        self.info.last_update_usec = argument.time.usec;
        Ok(())
    }

    /// Puts the amount of every reading of `argument` in `amounts`. A
    /// reading that fails keeps the stored texts of the readings before it.
    // Provenance: specification (docs/compatibility/update.md UP-10 to
    // UP-18, UP-13, UP-34).
    // Compatibility: a skipped reading of unknown type makes its error
    // pending; a read source of unknown type fails, and a read source of
    // known type is converted and then fails with a pending error.
    // Provenance: black-box; docs/compatibility/update.md UP-39, UP-40.
    fn read_amounts(
        &mut self,
        argument: &Argument,
        plan: &StepPlan,
        amounts: &mut Vec<Option<f64>>,
    ) -> Result<(), StoreError> {
        amounts.clear();
        for (ds, reading) in argument.readings.iter().enumerate() {
            let source = &self.info.data_sources[ds];
            let skipped =
                self.computed[ds] || reading_skipped(reading, plan.interval, source.heartbeat);
            let found: Result<Option<f64>, Vec<u8>> = match self.kinds[ds] {
                None if skipped => {
                    self.pending = Some(unknown_type_message(&source.raw_kind));
                    Ok(None)
                }
                None => Err([
                    b"rrd contains unknown DS type : '".as_slice(),
                    &source.raw_kind,
                    b"'",
                ]
                .concat()),
                Some(kind) => amount(
                    kind,
                    reading,
                    &source.raw_last_value,
                    plan.interval,
                    source.heartbeat,
                    source.minimum,
                    source.maximum,
                )
                .map_err(String::into_bytes)
                .and_then(|value| match self.pending.take() {
                    Some(message) if !skipped => Err(message),
                    unused => {
                        self.pending = unused;
                        Ok(value)
                    }
                }),
            };
            match found {
                Ok(value) => amounts.push(value),
                Err(message) => {
                    for (earlier, text) in argument.readings[..ds].iter().enumerate() {
                        let offset = self.layout.pdp_entry(earlier);
                        self.header[offset..offset + 30].copy_from_slice(&stored_text(text));
                    }
                    self.writes.header(self.layout.pdp, self.layout.cdp);
                    return Err(StoreError::rrd_expression_from_bytes(message));
                }
            }
        }
        Ok(())
    }

    /// Stores the PDP state of every source that is not computed, then
    /// reports `error` from evaluating the computed ones.
    fn store_computed_failure(
        &mut self,
        argument: &Argument,
        states: &[PdpState],
        error: String,
    ) -> Result<(), StoreError> {
        for (ds, state) in states.iter().enumerate() {
            if !self.computed[ds] {
                encode_source(&mut self.header, &self.layout, argument, ds, state);
            }
        }
        self.writes.header(self.layout.pdp, self.layout.cdp);
        Err(StoreError::RrdExpression(error))
    }

    /// Consolidates each run of the argument into the archives, queueing
    /// their rows, and says why it stopped early, if it did.
    fn consolidate_runs(
        &mut self,
        plan: &StepPlan,
        amounts: &[Option<f64>],
        advanced: &mut Advanced,
        run_buffer: &mut Vec<pdp::Run>,
        mut written: Option<&mut Vec<RrdUpdateSummary>>,
    ) -> Result<(), Stopped> {
        let step = self.info.step;
        let runs = runs_into(plan, step, &advanced.completed, run_buffer);
        if let Some(message) = runs.first().and_then(|run| self.first_run_error(run)) {
            // Compatibility: the PDP state is stored as for UP-38's failing
            // first run.
            // Provenance: black-box; docs/compatibility/update.md UP-40, UP-41.
            if plan.split {
                rewind_split(&self.info, plan, amounts, advanced);
            }
            return Err(Stopped::Failed(message));
        }
        // A blocked file reaches this point only when the first run failed
        // above (see first_run_fails_in_bounds).
        if self.blocked.is_some() && !runs.is_empty() {
            return Err(Stopped::Blocked);
        }
        for (position, run) in runs.iter().enumerate() {
            let early_first_row = position == 0 && plan.early_first_print;
            let consolidated = consolidate_all(
                &mut self.info.archives,
                &self.archive_kinds,
                run,
                step,
                early_first_row,
                &self.rows_in_file,
                &mut self.writes.rows,
                written.as_deref_mut(),
                (!self.groups.is_empty()).then_some((
                    self.groups.as_slice(),
                    &mut self.seasons,
                    &mut self.triggered,
                )),
            );
            if consolidated.is_err() {
                // Compatibility: a split update failing in its first run
                // keeps the PDP state UP-25 gives for a tail of 0.
                // Provenance: specification (docs/compatibility/update.md UP-38).
                if position == 0 && plan.split {
                    rewind_split(&self.info, plan, amounts, advanced);
                }
                return Err(Stopped::PastEnd);
            }
        }
        Ok(())
    }

    /// Whether the first run of an argument that completes a PDP fails
    /// with UP-40's or UP-41's error before it could reach an archive of
    /// 0 rows or a Holt-Winters link outside what Rondi models.
    // Compatibility: in a file whose update is blocked (HW-27, HW-28), a
    // pending DS type error and an unknown consolidation function are
    // still reported, with the state UP-40 and UP-41 leave, wherever the
    // unknown function lies. In a file without Holt-Winters archives, the
    // archives before the unknown function are consolidated, so an archive
    // of 0 rows among them blocks first.
    // Provenance: black-box; docs/compatibility/holt-winters.md HW-28.
    fn first_run_fails_in_bounds(&self) -> bool {
        if self.pending.is_some() {
            return true;
        }
        let Some(unknown) = &self.unknown_cf else {
            return false;
        };
        unknown.archive == 0
            || unknown.holt_winters
            || self.info.archives[..unknown.archive]
                .iter()
                .all(|archive| archive.rows > 0)
    }

    /// The error that stops an argument's first run, after changing the
    /// CDP state of the archives before an unknown consolidation function.
    // Compatibility: archive 0's consolidation function is checked before
    // a pending DS type error, the other archives' after it. Archives
    // before the first unknown function change their CDP state for the
    // run, including Holt-Winters Phase-1 updates; no row or current row
    // is written.
    // Provenance: black-box; docs/compatibility/update.md UP-40, UP-41.
    fn first_run_error(&mut self, run: &pdp::Run) -> Option<Vec<u8>> {
        if let Some(unknown) = &self.unknown_cf
            && unknown.archive == 0
        {
            return Some(unknown.message.clone());
        }
        if let Some(message) = self.pending.take() {
            return Some(message);
        }
        let unknown = self.unknown_cf.as_ref()?;
        let mut discarded = RowQueue::default();
        let archives = &mut self.info.archives[..unknown.archive];
        for (index, (archive, &kind)) in archives.iter_mut().zip(&self.archive_kinds).enumerate() {
            match kind {
                ArchiveKind::Classic(_) => {
                    if archive.pdp_per_row == 1 && run.len <= 2 {
                        continue;
                    }
                    let current_row = archive.current_row;
                    // Rows are not written, so none can lie past the end.
                    let _ = consolidate_run(
                        index,
                        archive,
                        kind,
                        run,
                        self.info.step,
                        false,
                        u64::MAX,
                        &mut discarded,
                        None,
                    );
                    archive.current_row = current_row;
                }
                ArchiveKind::HoltWinters(role) => {
                    holt_winters::update_cdp_before_unknown_cf(
                        self.file,
                        self.file_len,
                        index,
                        archive,
                        role,
                        run,
                        self.info.step,
                    );
                }
            }
        }
        Some(unknown.message.clone())
    }

    /// Writes the argument's PDP and CDP state, current rows and rows.
    // Provenance: specification (docs/compatibility/update.md UP-33,
    // UP-38). When a row falls past the end of the file, the PDP and
    // CDP state, current rows and earlier rows are written but the last
    // update time is not, and the update fails.
    fn store_argument(&mut self, argument: &Argument, advanced: &Advanced, past_end: bool) {
        if !past_end {
            put_u64(
                &mut self.header,
                self.layout.live,
                argument.time.secs as u64,
            );
            if self.info.live_head_len >= 16 {
                put_u64(&mut self.header, self.layout.live + 8, argument.time.usec);
            }
        }
        for (ds, state) in advanced.states.iter().enumerate() {
            encode_source(&mut self.header, &self.layout, argument, ds, state);
            let source = &mut self.info.data_sources[ds];
            let text = stored_text(argument.readings[ds]);
            let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
            source.raw_last_value.clear();
            source.raw_last_value.extend_from_slice(&text[..end]);
            source.unknown_seconds = state.unknown_seconds;
            source.pdp_value = state.value;
        }
        self.writes.header(self.layout.live, self.layout.end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // An update whose rows were not stored must leave the header alone, so
    // that it can be repeated. A row offset no file can have stands for the
    // interruption.
    #[test]
    fn the_header_is_written_after_the_rows() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("a.rrd");
        create(&path);
        let mut archives = crate::inspect_rrd_file(&path).unwrap().archives;
        let before = std::fs::read(&path).unwrap();
        archives[0].data_offset = u64::MAX - 1000;
        let mut rows = RowQueue::default();
        rows.push(0, 0, 1, &[1.0, 2.0]);
        let mut writes = Writes { header: None, rows };
        writes.header(0, 8);
        let mut file = open_rrd_write(&path).unwrap();
        assert!(writes.commit(&mut file, &[0; 8], &archives, 16).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    fn create(path: &Path) {
        crate::create_rrd_file(
            path,
            1_000_000_000,
            10,
            &[
                "DS:a:COUNTER:600:U:U".to_string(),
                "DS:b:COUNTER:600:U:U".to_string(),
            ],
            &["RRA:AVERAGE:0.5:1:10".to_string()],
            false,
        )
        .unwrap();
    }

    #[test]
    fn failed_argument_keeps_earlier_stored_texts() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("partial.rrd");
        let first_only = temp.path().join("first.rrd");
        create(&path);
        std::fs::copy(&path, &first_only).unwrap();

        let (summaries, result) = update_rrd_text(
            &path,
            None,
            &["1000000010:5:6", "1000000020:7:x", "1000000030:8:9"],
            false,
        );
        let (expected, first) = update_rrd_text(&first_only, None, &["1000000010:5:6"], false);

        assert!(result.is_err(), "{result:?}");
        first.unwrap();
        assert!(!expected.is_empty());
        // Rows are compared by bits, since unknown values are NaN.
        let bits = |rows: &[RrdUpdateSummary]| {
            rows.iter()
                .map(|row| {
                    let values: Vec<u64> = row.values.iter().map(|v| v.to_bits()).collect();
                    (
                        row.timestamp,
                        row.consolidation.clone(),
                        row.pdp_per_row,
                        values,
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(bits(&summaries), bits(&expected));
        let info = crate::inspect_rrd_file(&path).unwrap();
        assert_eq!(info.last_update, 1_000_000_010);
        assert_eq!(info.data_sources[0].raw_last_value, b"7");
        assert_eq!(info.data_sources[1].raw_last_value, b"6");
    }

    /// A file with no data sources: one archive of `rows` rows.
    fn write_zero_source_file(path: &Path, rows: u64) {
        let mut bytes = vec![0u8; STAT_HEAD_LEN + RRA_DEF_LEN];
        bytes[..4].copy_from_slice(b"RRD\0");
        bytes[4..9].copy_from_slice(b"0003\0");
        bytes[16..24].copy_from_slice(&crate::rrd_binary::FLOAT_COOKIE.to_le_bytes());
        bytes[32..40].copy_from_slice(&1u64.to_le_bytes());
        bytes[40..48].copy_from_slice(&300u64.to_le_bytes());
        let rra = STAT_HEAD_LEN;
        bytes[rra..rra + 7].copy_from_slice(b"AVERAGE");
        bytes[rra + 24..rra + 32].copy_from_slice(&rows.to_le_bytes());
        bytes[rra + 32..rra + 40].copy_from_slice(&1u64.to_le_bytes());
        bytes[rra + 40..rra + 48].copy_from_slice(&0.5f64.to_le_bytes());
        bytes.extend_from_slice(&1_000_000_000i64.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        std::fs::write(path, bytes).unwrap();
    }

    fn hw_input(name: &str) -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../rondi-cli/tests/data/hw/inputs")
            .join(format!("{name}.rrd"))
    }

    /// Copies Holt-Winters input `name` into `dir`, with its version text
    /// replaced by `version` when given.
    fn hw_copy(dir: &Path, name: &str, version: Option<&[u8; 4]>) -> std::path::PathBuf {
        let mut bytes = std::fs::read(hw_input(name)).unwrap();
        if let Some(version) = version {
            bytes[4..8].copy_from_slice(version);
        }
        let path = dir.join(format!(
            "{name}-{}.rrd",
            String::from_utf8_lossy(version.map_or(b"same", |v| v))
        ));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// One-PDP arguments for hwsm10 from 1000000010 on.
    fn hwsm10_arguments(count: i64) -> Vec<String> {
        (1..=count)
            .map(|i| format!("{}:{}", 1_000_000_000 + 10 * i, 50 + (i * 7) % 13))
            .collect()
    }

    /// The centred circular mean of each DS-0 row with half-width 1.
    fn centred_1(rows: &[Vec<f64>]) -> Vec<f64> {
        let p = rows.len();
        (0..p)
            .map(|i| (rows[(i + p - 1) % p][0] + rows[i][0] + rows[(i + 1) % p][0]) / 3.0)
            .collect()
    }

    fn close(a: &[f64], b: &[f64]) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(x, y)| (x - y).abs() <= 1e-12 * y.abs().max(1.0))
    }

    #[test]
    fn smoothing_pass_runs_once_after_command() {
        // hwsm10: version 0004, P = 10, stored window 0.3, so h = 1 and the
        // model is additive. The same file at 0003 uses 0.05 (h = 0) and
        // never smooths, so it shows the command without its pass.
        let temp = tempfile::tempdir().unwrap();
        let smoothed = hw_copy(temp.path(), "hwsm10", None);
        let plain = hw_copy(temp.path(), "hwsm10", Some(b"0003"));
        let flag = |path: &Path| {
            crate::inspect_rrd_file(path).unwrap().archives[1].cdp_prep[0]
                .word_u64(crate::holt_winters::cdp::INIT_FLAG)
        };
        let before = flag(&smoothed);
        // 30 PDPs pass SEASONAL's row 0 three times; six PDPs follow the
        // last trigger.
        let arguments = hwsm10_arguments(30);
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let (verbose, result) = update_rrd_text(&smoothed, None, &arguments, false);
        result.unwrap();
        let (plain_rows, result) = update_rrd_text(&plain, None, &arguments, false);
        result.unwrap();
        assert!(flag(&smoothed) >= before + 2, "two or more triggers");
        // The pass prints nothing: updatev shows what the plain file shows.
        assert_eq!(format!("{verbose:?}"), format!("{plain_rows:?}"));

        // One pass over the rows the last argument left.
        let seasonal = centred_1(&stored_rows(&plain, 1));
        let mean = seasonal.iter().sum::<f64>() / seasonal.len() as f64;
        let expected: Vec<f64> = seasonal.iter().map(|v| v - mean).collect();
        let got = |path: &Path, archive| -> Vec<f64> {
            stored_rows(path, archive)
                .iter()
                .map(|row| row[0])
                .collect()
        };
        assert!(
            close(&got(&smoothed, 1), &expected),
            "{:?}",
            got(&smoothed, 1)
        );
        assert!(close(
            &got(&smoothed, 2),
            &centred_1(&stored_rows(&plain, 2))
        ));
        let intercept = |path: &Path| {
            crate::inspect_rrd_file(path).unwrap().archives[0].cdp_prep[0]
                .word_f64(crate::holt_winters::cdp::INTERCEPT)
        };
        assert!(close(&[intercept(&smoothed)], &[intercept(&plain) + mean]));

        // Nothing else differs: later PDPs saw the rows and intercept as
        // they were before the pass.
        let info = crate::inspect_rrd_file(&plain).unwrap();
        let layout = Layout::new(&info);
        let (a, b) = (
            std::fs::read(&smoothed).unwrap(),
            std::fs::read(&plain).unwrap(),
        );
        let intercept_at = layout.cdp_entry(1, 0, 0) + 8 * crate::holt_winters::cdp::INTERCEPT;
        let season_rows =
            info.archives[1].data_offset as usize..info.archives[3].data_offset as usize;
        for (offset, (x, y)) in a.iter().zip(&b).enumerate() {
            let expected_change = (4..8).contains(&offset)
                || (intercept_at..intercept_at + 8).contains(&offset)
                || season_rows.contains(&offset);
            assert!(x == y || expected_change, "byte {offset} differs");
        }
    }

    #[test]
    fn failed_command_skips_smoothing_pass() {
        let temp = tempfile::tempdir().unwrap();
        let smoothed = hw_copy(temp.path(), "hwsm10", None);
        let plain = hw_copy(temp.path(), "hwsm10", Some(b"0003"));
        let mut arguments = hwsm10_arguments(30);
        arguments.push("1000000310:x".into());
        arguments.push("1000000320:5".into());
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let (rows, result) = update_rrd_text(&smoothed, None, &arguments, false);
        assert!(
            matches!(result, Err(StoreError::RrdExpression(_))),
            "{result:?}"
        );
        assert_eq!(rows.len(), 30 * 5);
        let (_, plain_result) = update_rrd_text(&plain, None, &arguments, false);
        assert!(plain_result.is_err());
        // UP-34 keeps the 30 applied arguments; no pass runs, so the files
        // differ only in the version text.
        let (mut a, b) = (
            std::fs::read(&smoothed).unwrap(),
            std::fs::read(&plain).unwrap(),
        );
        a[4..8].copy_from_slice(b"0003");
        assert!(a == b);
        assert_eq!(
            crate::inspect_rrd_file(&smoothed).unwrap().last_update,
            1_000_000_300
        );
    }

    #[test]
    fn quiet_and_verbose_write_same_hw_bytes() {
        let temp = tempfile::tempdir().unwrap();
        // hwsm10 smooths; hwruns gets runs of two and of many PDPs, gaps and
        // split updates.
        let mut runs = hwsm10_arguments(12);
        runs.extend([
            "1000000140:7".to_string(),
            "1000000185:U".to_string(),
            "1000000700:9.5".to_string(),
            "1000000712:3".to_string(),
        ]);
        for (name, arguments) in [("hwsm10", hwsm10_arguments(40)), ("hwruns", runs)] {
            let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
            let verbose = hw_copy(temp.path(), name, None);
            let quiet = temp.path().join(format!("{name}-quiet.rrd"));
            let raw = temp.path().join(format!("{name}-raw.rrd"));
            std::fs::copy(&verbose, &quiet).unwrap();
            std::fs::copy(&verbose, &raw).unwrap();
            let before = std::fs::read(&verbose).unwrap();
            let (rows, result) = update_rrd_text(&verbose, None, &arguments, false);
            result.unwrap();
            assert!(!rows.is_empty());
            update_rrd_text_quiet(&quiet, None, &arguments, false).unwrap();
            let updates: Vec<RrdRawUpdate<'_>> = arguments
                .iter()
                .map(|argument| {
                    let (time, value) = argument.split_once(':').unwrap();
                    RrdRawUpdate {
                        timestamp: time.parse().unwrap(),
                        timestamp_usec: 0,
                        values: vec![(value != "U").then_some(value)],
                    }
                })
                .collect();
            update_rrd_raw_batch(&raw, &updates, false).unwrap();
            let written = std::fs::read(&verbose).unwrap();
            assert_ne!(written, before, "{name}");
            assert!(std::fs::read(&quiet).unwrap() == written, "{name}: quiet");
            assert!(std::fs::read(&raw).unwrap() == written, "{name}: raw");
        }
    }

    #[test]
    fn classic_cdp_words_2_to_7_are_written_back() {
        // Compatibility: update changes only words 0, 1, 8 and 9 of a
        // classic archive's CDP entries; any other bytes stay as they were.
        // Provenance: specification (docs/compatibility/update.md UP-33).
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("words.rrd");
        create(&path);
        let info = crate::inspect_rrd_file(&path).unwrap();
        let layout = Layout::new(&info);
        let mut bytes = std::fs::read(&path).unwrap();
        let patterns: Vec<u64> = (2..8u64).map(|slot| 0x1111_1111_1111_1111 * slot).collect();
        for ds in 0..2 {
            let entry = layout.cdp_entry(2, 0, ds);
            for (slot, word) in (2..8).zip(&patterns) {
                put_u64(&mut bytes, entry + 8 * slot, *word);
            }
        }
        std::fs::write(&path, &bytes).unwrap();

        let (rows, result) =
            update_rrd_text(&path, None, &["1000000010:5:6", "1000000020:9:9"], false);
        result.unwrap();
        assert_eq!(rows.len(), 2);
        let after = std::fs::read(&path).unwrap();
        for ds in 0..2 {
            let entry = layout.cdp_entry(2, 0, ds);
            assert_eq!(
                after[entry + 16..entry + 64],
                bytes[entry + 16..entry + 64],
                "DS {ds}"
            );
            // Words 8 and 9 did change.
            assert_ne!(after[entry + 64..entry + 80], bytes[entry + 64..entry + 80]);
        }
    }

    #[test]
    fn zero_source_file_with_huge_rows_finishes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("empty.rrd");
        write_zero_source_file(&path, u64::MAX);
        let steps: u64 = 2_000_000_000;
        let timestamp = 1_000_000_000 + (steps * 300) as i64;
        let update = RrdRawUpdate {
            timestamp,
            timestamp_usec: 0,
            values: Vec::new(),
        };
        let summaries = update_rrd_raw_batch(&path, &[update], false).unwrap();
        assert!(summaries.is_empty());
        let info = crate::inspect_rrd_file(&path).unwrap();
        // The starting row 0 advances once per PDP (UP-30).
        assert_eq!(info.archives[0].current_row, steps);
        assert_eq!(info.last_update, timestamp);
    }

    /// The stored values of an archive's rows, one `Vec` per row.
    fn stored_rows(path: &Path, archive: usize) -> Vec<Vec<f64>> {
        let info = crate::inspect_rrd_file(path).unwrap();
        let bytes = std::fs::read(path).unwrap();
        let sources = info.data_sources.len();
        let archive = &info.archives[archive];
        let start = archive.data_offset as usize;
        bytes[start..start + archive.rows as usize * sources * VALUE_LEN]
            .chunks(sources * VALUE_LEN)
            .map(|row| {
                row.chunks(VALUE_LEN)
                    .map(|value| f64::from_le_bytes(value.try_into().unwrap()))
                    .collect()
            })
            .collect()
    }

    #[test]
    fn long_gap_fills_every_row_in_bounded_writes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("long.rrd");
        let rows = 2_000_000u64;
        crate::create_rrd_file(
            &path,
            1_000_000_000,
            1,
            &["DS:a:GAUGE:10000000:U:U".to_string()],
            &[format!("RRA:AVERAGE:0.5:1:{rows}")],
            false,
        )
        .unwrap();
        update_rrd_values(&path, 1_000_000_001, &[Some(1.0)]).unwrap();
        let before = crate::inspect_rrd_file(&path).unwrap().archives[0].current_row;

        update_rrd_values(&path, 1_003_000_001, &[Some(5.0)]).unwrap();

        let info = crate::inspect_rrd_file(&path).unwrap();
        // Three million rows into two million: UP-29 writes each row once,
        // so the current row comes back to where it was.
        assert_eq!(info.archives[0].current_row, before);
        let stored = stored_rows(&path, 0);
        for row in [
            0,
            1,
            524_287,
            524_288,
            1_000_000,
            before as usize,
            1_999_999,
        ] {
            assert_eq!(stored[row], vec![5.0], "row {row}");
        }
        assert!(stored.iter().all(|row| row == &[5.0]));
    }

    /// Coalescing the rows of a whole command must leave the bytes that
    /// storing every argument separately leaves: rings that wrap, gaps
    /// longer than an archive (which overwrite rows more than once),
    /// several consolidation levels, and a failure part way through.
    #[test]
    fn one_command_stores_what_one_command_per_argument_does() {
        let temp = tempfile::tempdir().unwrap();
        let template = temp.path().join("template.rrd");
        crate::create_rrd_file(
            &template,
            1_000_000_000,
            10,
            &[
                "DS:a:GAUGE:600:U:U".to_string(),
                "DS:b:COUNTER:600:U:U".to_string(),
            ],
            &[
                "RRA:AVERAGE:0.5:1:7".to_string(),
                "RRA:MAX:0.5:3:5".to_string(),
                "RRA:LAST:0.5:2:13".to_string(),
            ],
            false,
        )
        .unwrap();
        // Irregular steps, a gap of 9 rows past the 7-row ring, unknowns.
        let mut time = 1_000_000_000_i64;
        let mut arguments = Vec::new();
        for index in 0..60_i64 {
            time += match index % 11 {
                3 => 1,
                7 => 160,
                9 => 37,
                _ => 10,
            };
            let a = if index % 5 == 0 {
                "U".to_string()
            } else {
                (index * 3 % 17).to_string()
            };
            arguments.push(format!("{time}:{a}:{}", index * 41));
        }
        for failing in [None, Some(23)] {
            let mut arguments = arguments.clone();
            if let Some(at) = failing {
                arguments[at] = format!("{}:1:x", time + 1);
            }
            let batched = temp.path().join("batched.rrd");
            let single = temp.path().join("single.rrd");
            std::fs::copy(&template, &batched).unwrap();
            std::fs::copy(&template, &single).unwrap();
            let texts: Vec<&str> = arguments.iter().map(String::as_str).collect();
            let (_, result) = update_rrd_text(&batched, None, &texts, false);
            assert_eq!(result.is_err(), failing.is_some(), "{result:?}");
            for text in &texts {
                if update_rrd_text(&single, None, &[text], false).1.is_err() {
                    break;
                }
            }
            assert_eq!(
                std::fs::read(&batched).unwrap(),
                std::fs::read(&single).unwrap(),
                "failing argument {failing:?}"
            );
        }
    }

    #[test]
    fn non_verbose_updates_store_what_verbose_ones_do() {
        let temp = tempfile::tempdir().unwrap();
        let quiet = temp.path().join("quiet.rrd");
        let loud = temp.path().join("loud.rrd");
        create(&quiet);
        std::fs::copy(&quiet, &loud).unwrap();
        let updates = [
            RrdRawUpdate {
                timestamp: 1_000_000_010,
                timestamp_usec: 0,
                values: vec![Some("1"), Some("2")],
            },
            RrdRawUpdate {
                timestamp: 1_000_000_095,
                timestamp_usec: 250_000,
                values: vec![Some("300"), None],
            },
        ];
        let rows = update_rrd_raw_batch(&loud, &updates, false).unwrap();
        assert_eq!(rows.len(), 9);
        apply(
            open_rrd_write(&quiet).unwrap(),
            &quiet,
            &Input::Raw(&updates),
            false,
            None,
        )
        .unwrap();
        assert_eq!(
            std::fs::read(&quiet).unwrap(),
            std::fs::read(&loud).unwrap()
        );
    }

    #[test]
    fn long_numeric_readings_keep_their_digits() {
        for x in [
            1e30,
            1e30 + 1e16,
            1.234_567_890_123_456_7e-15,
            -1.5e300,
            0.1,
            42.0,
        ] {
            let text = numeric_reading(Some(x));
            assert!(text.len() <= 29, "{text}");
            assert_eq!(
                text.parse::<f64>().unwrap().to_bits(),
                x.to_bits(),
                "{text}"
            );
        }
        assert_eq!(numeric_reading(Some(42.0)), "42");
        assert_eq!(numeric_reading(None), "U");
        assert_eq!(numeric_reading(Some(f64::NAN)), "U");
        assert_eq!(numeric_reading(Some(f64::INFINITY)), "inf");
        assert_eq!(numeric_reading(Some(f64::NEG_INFINITY)), "-inf");

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("dderive.rrd");
        crate::create_rrd_file(
            &path,
            1_000_000_000,
            10,
            &["DS:a:DDERIVE:600:U:U".to_string()],
            &["RRA:LAST:0.5:1:5".to_string()],
            false,
        )
        .unwrap();
        update_rrd_values(&path, 1_000_000_010, &[Some(1e30)]).unwrap();
        let rows = update_rrd_values_verbose(&path, 1_000_000_020, &[Some(1e30 + 1e16)]).unwrap();
        assert_eq!(rows.len(), 1);
        // 1e16 over 10 s; the difference of the two readings is exact to
        // within a unit in the last place of 1e30.
        let rate = rows[0].values[0];
        assert!((rate - 1e15).abs() < 2e13, "{rate}");
    }

    #[test]
    fn undecodable_compute_program_is_unknown() {
        // Rondi's own fallback for a damaged program. RRDtool 1.11.0 does
        // not decode such files this way; flagged for provenance review.
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("compute.rrd");
        crate::create_rrd_file(
            &path,
            1_000_000_000,
            10,
            &[
                "DS:a:GAUGE:600:U:U".to_string(),
                "DS:y:COMPUTE:a,2,*".to_string(),
            ],
            &["RRA:LAST:0.5:1:5".to_string()],
            false,
        )
        .unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        // The first node of the second definition's program gets a code
        // no node has.
        bytes[STAT_HEAD_LEN + DS_DEF_LEN + 40] = 250;
        std::fs::write(&path, bytes).unwrap();

        let (rows, result) = update_rrd_text(&path, None, &["1000000010:3"], false);
        result.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].values[0], 3.0);
        assert!(rows[0].values[1].is_nan());
    }

    /// A file whose computed source `tune` deletions left reading other
    /// positions: created with `sources`, then `words` applied.
    fn tuned(path: &Path, sources: &[&str], words: &[crate::RrdStructureOp]) {
        let sources: Vec<String> = sources.iter().map(|s| (*s).to_string()).collect();
        crate::create_rrd_file(
            path,
            1_100_000_040,
            60,
            &sources,
            &["RRA:LAST:0.5:1:20".to_string()],
            false,
        )
        .unwrap();
        let layout = crate::TuneLayout::of(&crate::inspect_rrd_file(path).unwrap());
        crate::modify_rrd_file(path, words, -1, layout).unwrap();
    }

    /// The value of source `source` in each row one update command stores.
    fn stored(path: &Path, arguments: &[&str], source: usize) -> Vec<f64> {
        let (rows, result) = update_rrd_text(path, None, arguments, false);
        result.unwrap();
        rows.iter().map(|row| row.values[source]).collect()
    }

    #[test]
    fn references_left_by_tune_read_the_command_passes() {
        use crate::RrdStructureOp::{AddSource, DeleteSource};
        let temp = tempfile::tempdir().unwrap();
        // c = d,10,* with d after c.
        let forward = temp.path().join("forward.rrd");
        tuned(
            &forward,
            &[
                "DS:a:GAUGE:300:U:U",
                "DS:b:GAUGE:300:U:U",
                "DS:c:COMPUTE:b,10,*",
            ],
            &[
                DeleteSource("a".into()),
                DeleteSource("b".into()),
                AddSource("d:GAUGE:300:U:U".into()),
            ],
        );
        let copy = |name: &str| {
            let path = temp.path().join(name);
            std::fs::copy(&forward, &path).unwrap();
            path
        };
        let one = copy("one.rrd");
        assert_eq!(
            stored(&one, &["1100000100:2", "1100000160:4"], 0),
            [0.0, 20.0]
        );
        let two = copy("two.rrd");
        assert_eq!(stored(&two, &["1100000100:2"], 0), [0.0]);
        assert_eq!(stored(&two, &["1100000160:4"], 0), [0.0]);
        // Split after an unaligned update: the first step reads the
        // previous pass, the rest read the first step's d.
        let split = copy("split.rrd");
        let values = stored(&split, &["1100000070:2", "1100000290:4"], 0);
        assert_eq!(values, [0.0, 30.0, 30.0, 30.0]);

        // c = c,1,ADDNAN: the source itself reads unknown.
        let itself = temp.path().join("self.rrd");
        tuned(
            &itself,
            &[
                "DS:a:GAUGE:300:U:U",
                "DS:c:COMPUTE:a,1,ADDNAN",
                "DS:d:GAUGE:300:U:U",
            ],
            &[DeleteSource("a".into())],
        );
        assert_eq!(
            stored(&itself, &["1100000100:2", "1100000160:4"], 0),
            [1.0, 1.0]
        );

        // e = a,<index 2>,+ in a file of two sources: past the end reads 0.
        let dangling = temp.path().join("dangling.rrd");
        tuned(
            &dangling,
            &[
                "DS:a:GAUGE:300:U:U",
                "DS:b:GAUGE:300:U:U",
                "DS:c:GAUGE:300:U:U",
                "DS:e:COMPUTE:a,c,+",
            ],
            &[DeleteSource("b".into()), DeleteSource("c".into())],
        );
        assert_eq!(stored(&dangling, &["1100000100:2"], 1), [2.0]);
    }

    #[test]
    fn microsecond_difference_is_an_integer_subtraction() {
        // Compatibility: the microsecond difference is subtracted as
        // integers before it becomes a double; RRDtool 1.11.0 stores a PDP
        // value of 2806.775807 here, where subtracting doubles gives
        // 2806.775808.
        // Provenance: black-box compatibility test (rrdtool 1.11.0, macOS
        // arm64); specification (docs/compatibility/update.md UP-14).
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("usec.rrd");
        crate::create_rrd_file(
            &path,
            1_000_000_000,
            10,
            &["DS:a:GAUGE:9223372036854775807:U:U".to_string()],
            &["RRA:LAST:0.5:1:5".to_string()],
            false,
        )
        .unwrap();
        let (_, first) = update_rrd_text(&path, None, &["9223381260226809856:U"], false);
        let (_, second) = update_rrd_text(&path, None, &["inf:1"], false);
        if cfg!(target_arch = "aarch64") {
            first.unwrap();
            second.unwrap();
            let info = crate::inspect_rrd_file(&path).unwrap();
            let value = info.data_sources[0].pdp_value;
            assert_eq!(format!("{value:.6}"), "2806.775807", "{value}");
        } else {
            // Elsewhere the first time is refused (UP-9).
            assert!(first.is_err() || second.is_err(), "{first:?} {second:?}");
        }
    }

    #[test]
    fn raw_value_for_a_computed_source_is_ignored() {
        let temp = tempfile::tempdir().unwrap();
        let raw = temp.path().join("raw.rrd");
        let text = temp.path().join("text.rrd");
        crate::create_rrd_file(
            &raw,
            1_000_000_000,
            10,
            &[
                "DS:a:GAUGE:600:U:U".to_string(),
                "DS:y:COMPUTE:a,2,*".to_string(),
            ],
            &["RRA:LAST:0.5:1:5".to_string()],
            false,
        )
        .unwrap();
        std::fs::copy(&raw, &text).unwrap();

        let rows =
            update_rrd_raw_values_verbose(&raw, 1_000_000_010, &[Some("3"), Some("123")]).unwrap();
        let (expected, result) = update_rrd_text(&text, None, &["1000000010:3"], false);
        result.unwrap();
        assert_eq!(rows, expected);
        assert_eq!(rows[0].values, vec![3.0, 6.0]);
        let info = crate::inspect_rrd_file(&raw).unwrap();
        assert_eq!(info.data_sources[1].raw_last_value, b"U");
        assert_eq!(std::fs::read(&raw).unwrap(), std::fs::read(&text).unwrap());

        // A numeric value for it is ignored too.
        update_rrd_values(&raw, 1_000_000_020, &[Some(4.0), Some(99.0)]).unwrap();
        let info = crate::inspect_rrd_file(&raw).unwrap();
        assert_eq!(info.data_sources[1].raw_last_value, b"U");
    }
}
