//! `fetch` and `first` on `.rrd` files.
//!
//! Written from `docs/compatibility/fetch.md` (FE-1 to FE-5, FE-10, FE-11),
//! `docs/compatibility/open.md` OP-9 and OP-10 and
//! `docs/compatibility/cli.md` CLI-64. The file is opened and checked by
//! `rrd_open`; everything read here is bounds-checked against the file,
//! since a damaged header can describe rows the file does not hold
//! (`docs/COMPATIBILITY_DEFECTS.md` ID-001).

use crate::format::{RrdFetchResult, RrdFetchRow};
use crate::rrd_binary::{
    RrdArchiveInfo, RrdFileLock, RrdInfo, VALUE_LEN, cf_conv_error, divides_by_zero, inspect_path,
    open_rrd_read, read_info, require_rows_in_file, rrd_strerror,
};
use crate::storage::StoreError;
use std::cmp::Reverse;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

/// The most rows a fetch collected in memory may return (FE-11).
const MAX_COLLECTED_FETCH_ROWS: usize = 10_000_000;

/// Fetches from the `.rrd` file at `path` and collects the rows; see
/// [`fetch_rrd_open_file`].
pub fn fetch_rrd_file(
    path: impl AsRef<Path>,
    consolidation: &str,
    start: i64,
    end: i64,
    resolution: u64,
) -> Result<RrdFetchResult, StoreError> {
    let path = path.as_ref();
    fetch_rrd_open_file(
        open_rrd_read(path)?,
        path,
        consolidation,
        start,
        end,
        resolution,
    )
}

/// Fetches from a file the caller opened, under a shared RRD lock, and
/// collects the rows in memory. `path` names the file in errors.
// Rondi policy: a collected result of more than 10,000,000 rows is refused
// before anything is read (fetch.md FE-11).
pub fn fetch_rrd_open_file(
    file: File,
    path: &Path,
    consolidation: &str,
    requested_start: i64,
    requested_end: i64,
    requested_step: u64,
) -> Result<RrdFetchResult, StoreError> {
    let fetched = fetch(
        file,
        path,
        consolidation,
        requested_start,
        requested_end,
        requested_step,
        Some(MAX_COLLECTED_FETCH_ROWS),
    )?;
    let rows = fetched.rows().collect();
    Ok(RrdFetchResult {
        start: fetched.start,
        end: fetched.end,
        step: fetched.step,
        data_sources: fetched.data_sources,
        rows,
    })
}

/// Fetches from the `.rrd` file at `path`, leaving the rows to be produced
/// one at a time by [`RrdFetchRows::rows`]. The number of rows is not
/// limited; memory is bounded by the archive rows the window overlaps.
pub fn fetch_rrd_rows(
    path: impl AsRef<Path>,
    consolidation: &str,
    start: i64,
    end: i64,
    resolution: u64,
) -> Result<RrdFetchRows, StoreError> {
    let path = path.as_ref();
    fetch(
        open_rrd_read(path)?,
        path,
        consolidation,
        start,
        end,
        resolution,
        None,
    )
}

/// [`fetch_rrd_rows`] on a file the caller opened, under a shared RRD lock.
/// `path` names the file in errors.
pub fn fetch_rrd_open_rows(
    file: File,
    path: &Path,
    consolidation: &str,
    start: i64,
    end: i64,
    resolution: u64,
) -> Result<RrdFetchRows, StoreError> {
    fetch(file, path, consolidation, start, end, resolution, None)
}

/// The result of a fetch, whose rows are produced on demand.
#[derive(Debug)]
pub struct RrdFetchRows {
    /// The window start moved down to a row boundary: one step before the
    /// first row's stamp.
    pub start: i64,
    /// The last row's stamp.
    pub end: i64,
    /// Seconds per row of the archive read.
    pub step: u64,
    /// The names of `raw_data_sources` as text; bytes that are not UTF-8
    /// read as U+FFFD.
    pub data_sources: Vec<String>,
    /// The names of the data sources as a fetch reports them: the first 19
    /// bytes of each stored name.
    pub raw_data_sources: Vec<Vec<u8>>,
    /// The error for the last archive whose consolidation function name
    /// is unknown, which `rrdtool fetch` reports after printing the rows.
    pub consolidation_name_error: Option<Vec<u8>>,
    stamps: Stamps,
    /// The result rows the archive holds, and their values in row order,
    /// `data_sources.len()` per row.
    held: Range<usize>,
    values: Vec<f64>,
}

impl RrdFetchRows {
    /// The number of rows.
    pub fn len(&self) -> usize {
        self.stamps.count
    }

    pub fn is_empty(&self) -> bool {
        self.stamps.count == 0
    }

    /// The rows, oldest first. A row the archive does not hold, or whose
    /// stored value is NaN, is unknown.
    pub fn rows(&self) -> impl Iterator<Item = RrdFetchRow> + Send + '_ {
        let width = self.data_sources.len();
        (0..self.stamps.count).map(move |index| {
            let values = match index.checked_sub(self.held.start) {
                Some(offset) if self.held.contains(&index) => self.values
                    [offset * width..(offset + 1) * width]
                    .iter()
                    .map(|&value| (!value.is_nan()).then_some(value))
                    .collect(),
                _ => vec![None; width],
            };
            RrdFetchRow {
                timestamp: self.stamps.at(index),
                values,
            }
        })
    }
}

/// The rows of a result: `count` stamps `step` seconds apart from `first`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamps {
    first: i64,
    step: i64,
    count: usize,
}

impl Stamps {
    /// The stamps of a window read from an archive with `step`-second rows.
    // Provenance: specification; fetch.md FE-5 (rows stamped at the ends of their
    // intervals, from floor(s / D)·D + D to floor(e / D)·D + D) and
    // graph.md GR-48. A start more than a row after the end is refused as
    // rrdcached.md RC-71a records; a start after the end but in the same
    // row gives that row (RC-71).
    fn of_window(start: i64, end: i64, step: i64) -> Result<Self, StoreError> {
        let step_wide = i128::from(step);
        let row_end = |time: i64| floor_to(time, step) + step_wide;
        let (first, last) = (row_end(start), row_end(end));
        if last < first {
            return Err(StoreError::Rrd("malloc fetch data area".into()));
        }
        // The reported start, one row before the first stamp, and the last
        // stamp must be representable; every stamp between them then is.
        let fits = |time: i128| i64::try_from(time).map_err(|_| unrepresentable());
        fits(first - step_wide)?;
        fits(last)?;
        Ok(Self {
            first: fits(first)?,
            step,
            count: usize::try_from((last - first) / step_wide + 1)
                .map_err(|_| unrepresentable())?,
        })
    }

    fn at(&self, index: usize) -> i64 {
        // Every stamp up to the last was checked to fit, so the wrapping
        // arithmetic gives the exact stamp.
        self.first
            .wrapping_add((index as i64).wrapping_mul(self.step))
    }

    fn last(&self) -> i64 {
        self.at(self.count - 1)
    }
}

/// An archive's place in time (fetch.md, Terms).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    /// Seconds per row, *D*.
    step: i64,
    /// Rows in the archive.
    rows: u64,
    /// The end of the newest row written, *L*.
    newest: i128,
    /// The database's last update, *lu*.
    last_update: i64,
}

impl Span {
    // Compatibility: a zero row length has no defined result (open.md
    // OP-9); Rondi refuses it, and a row length beyond i64.
    // Provenance: black-box compatibility test.
    fn of(info: &RrdInfo, archive: &RrdArchiveInfo) -> Result<Self, StoreError> {
        let step = i64::try_from(row_length(info, archive)?).map_err(|_| unrepresentable())?;
        Ok(Self {
            step,
            rows: archive.rows,
            newest: floor_to(info.last_update, step),
            last_update: info.last_update,
        })
    }

    /// The first time the archive covers, *L* − *rows*·*D* (FE-3).
    fn covered_from(&self) -> i128 {
        self.newest
            .saturating_sub(i128::from(self.rows).saturating_mul(i128::from(self.step)))
    }

    /// How much of `start..end` the archive covers; zero or negative when
    /// the window lies outside it (FE-3).
    fn overlap(&self, start: i64, end: i64) -> i128 {
        i128::from(end.min(self.last_update)) - i128::from(start).max(self.covered_from())
    }
}

/// The functions among which a one-PDP row stands for any other.
const STANDARD_FUNCTIONS: [&[u8]; 4] = [b"AVERAGE", b"MIN", b"MAX", b"LAST"];

/// The archive a fetch reads (FE-2 to FE-4).
// Provenance: specification; fetch.md FE-2 (candidates: the requested
// function, or one PDP per row; the one-PDP fallback holds only between
// AVERAGE, MIN, MAX and LAST, not for Holt-Winters functions or archives,
// as csrc_header.rs and probes show) and FE-4 (largest overlap, then the
// row length nearest the resolution, then the archive defined first).
fn choose_archive(
    info: &RrdInfo,
    consolidation: &str,
    start: i64,
    end: i64,
    resolution: u64,
) -> Result<usize, StoreError> {
    let ranked = info
        .archives
        .iter()
        .enumerate()
        .filter(|(_, archive)| {
            let standard = |cf: &[u8]| STANDARD_FUNCTIONS.contains(&cf);
            archive.raw_consolidation == consolidation.as_bytes()
                || (archive.pdp_per_row == 1
                    && standard(consolidation.as_bytes())
                    && standard(&archive.raw_consolidation))
        })
        .map(|(index, archive)| {
            let span = Span::of(info, archive)?;
            let distance = span.step.unsigned_abs().abs_diff(resolution);
            Ok((index, (Reverse(span.overlap(start, end)), distance)))
        })
        .collect::<Result<Vec<_>, StoreError>>()?;
    // `min_by_key` keeps the first of equal keys: the archive defined first.
    ranked
        .into_iter()
        .min_by_key(|&(_, key)| key)
        .map(|(index, _)| index)
        .ok_or_else(|| {
            StoreError::Rrd("the RRD does not contain an RRA matching the chosen CF".into())
        })
}

/// The ring position of an archive's oldest row, from its current-row
/// word `current` and its `rows` (non-zero).
// Compatibility: the row after the current-row word is the oldest: the
// word plus one, modulo 2^64 and then modulo the row count, even when the
// word is out of range. This gives row 1 and row 0 for words 5 and 99 of a
// five-row archive, row 0 for 2^64 - 1, and the rows the relabelled open
// vectors pin for a word of 0x3ff0000000000000. Words from 2^63 - 1 to
// 2^64 - 2 are undefined in open.md OP-10.
// Provenance: black-box; open.md OP-10, fetch.md FE-10, the open vectors.
fn oldest_row(current: u64, rows: u64) -> u64 {
    current.wrapping_add(1) % rows
}

/// A fetch whose archive and rows are chosen but not yet read.
struct Located {
    file: RrdFileLock,
    info: RrdInfo,
    archive: usize,
    span: Span,
    stamps: Stamps,
    /// The result rows the archive holds.
    held: Range<usize>,
    file_len: u64,
}

impl Located {
    fn new(
        file: File,
        path: &Path,
        consolidation: &str,
        start: i64,
        end: i64,
        resolution: u64,
        row_limit: Option<usize>,
    ) -> Result<Self, StoreError> {
        let mut file = RrdFileLock::shared(file)?;
        let info = read_info(&mut file, path)?;
        let index = choose_archive(&info, consolidation, start, end, resolution)?;
        let archive = &info.archives[index];
        let span = Span::of(&info, archive)?;
        // Compatibility: a window reaching an archive of zero rows has no
        // defined result (open.md OP-9); Rondi refuses it. A window wholly
        // before such an archive is all unknown.
        // Provenance: black-box compatibility test.
        if archive.rows == 0 && span.overlap(start, end) >= 0 {
            return Err(divides_by_zero());
        }
        let stamps = Stamps::of_window(start, end, span.step)?;
        if row_limit.is_some_and(|limit| stamps.count > limit) {
            return Err(StoreError::RrdUnsupported(
                "RRD fetch range exceeds the 10 million row safety limit".into(),
            ));
        }
        let file_len = file.metadata()?.len();
        require_rows_in_file(&info, archive, file_len)?;
        let held = held_rows(&stamps, &span);
        Ok(Self {
            file,
            info,
            archive: index,
            span,
            stamps,
            held,
            file_len,
        })
    }

    /// The error for the last archive whose function name RRDtool does
    /// not know, reported once the rows are out.
    // Compatibility: every archive's function name is checked and the last
    // unknown one is reported after the rows (cli.md, fetch; graph.md
    // GR-123 for DEFs).
    // Provenance: black-box compatibility test.
    fn consolidation_name_error(&self) -> Option<Vec<u8>> {
        self.info
            .archives
            .iter()
            .rev()
            .find_map(|archive| cf_conv_error(&archive.raw_consolidation))
    }

    /// The names of the data sources as a fetch reports them.
    fn data_sources(&self) -> Vec<Vec<u8>> {
        // Compatibility: a fetch names each source by the first 19 bytes of
        // its name (fetch.md FE-12), as the header and DEF lookups show.
        // Provenance: black-box; fetch.md FE-12.
        self.info
            .data_sources
            .iter()
            .map(|source| fetched_name_bytes(&source.raw_name).to_vec())
            .collect()
    }

    /// Reads the held rows, keeping every value or only those of data
    /// source `column`, and adds them to `values`.
    fn read_held(
        &mut self,
        column: Option<usize>,
        values: &mut Vec<f64>,
    ) -> Result<(), StoreError> {
        let held = self.held.clone();
        if held.is_empty() {
            return Ok(());
        }
        let archive = &self.info.archives[self.archive];
        let rows = archive.rows;
        let first_stamp = i128::from(self.stamps.at(held.start));
        // Age 0 is the newest row; the oldest held row is `age` rows older.
        let age = ((self.span.newest - first_stamp) / i128::from(self.span.step)) as u64;
        // Both terms are below `rows`, so the sum fits in 128 bits.
        let position = ((u128::from(oldest_row(archive.current_row, rows))
            + u128::from(rows - 1 - age))
            % u128::from(rows)) as u64;
        let count = held.len() as u64;
        let before_wrap = count.min(rows - position);
        let width = self.info.data_sources.len();
        let row_len = width * VALUE_LEN;
        let mut keep = |block: &[u8]| match column {
            None => values.extend(
                block
                    .as_chunks::<VALUE_LEN>()
                    .0
                    .iter()
                    .map(|&value| f64::from_le_bytes(value)),
            ),
            Some(column) => values.extend(block.chunks_exact(row_len).map(|row| {
                let (value, _) = row[column * VALUE_LEN..]
                    .split_first_chunk::<VALUE_LEN>()
                    .expect("a row holds every data source");
                f64::from_le_bytes(*value)
            })),
        };
        let mut reader = RowReader {
            file: &mut self.file,
            data_offset: archive.data_offset,
            row_len: row_len as u64,
            file_len: self.file_len,
        };
        reader.read(position, before_wrap, &mut keep)?;
        reader.read(0, count - before_wrap, &mut keep)
    }
}

fn fetch(
    file: File,
    path: &Path,
    consolidation: &str,
    start: i64,
    end: i64,
    resolution: u64,
    row_limit: Option<usize>,
) -> Result<RrdFetchRows, StoreError> {
    let mut located = Located::new(file, path, consolidation, start, end, resolution, row_limit)?;
    let mut values = Vec::with_capacity(located.held.len() * located.info.data_sources.len());
    located.read_held(None, &mut values)?;
    let Located {
        span, stamps, held, ..
    } = &located;
    let raw_data_sources = located.data_sources();
    Ok(RrdFetchRows {
        start: stamps.first - stamps.step,
        end: stamps.last(),
        step: span.step.unsigned_abs(),
        data_sources: raw_data_sources.iter().map(|name| lossy(name)).collect(),
        raw_data_sources,
        consolidation_name_error: located.consolidation_name_error(),
        stamps: *stamps,
        held: held.clone(),
        values,
    })
}

/// One data source of a fetch with a value for every row, as `graph` and
/// `xport` hold a DEF.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RrdFetchColumn {
    /// One step before the first row's stamp.
    pub(crate) start: i64,
    /// Seconds per row of the archive read.
    pub(crate) step: u64,
    /// The values, unknown ones as NaN; `None` when the file has no data
    /// source of that name.
    pub(crate) values: Option<Vec<f64>>,
    /// The unknown archive function name error the fetch leaves set.
    pub(crate) consolidation_name_error: Option<Vec<u8>>,
}

/// `error` with its text as the carrier of argument text that the graph
/// commands expect, which is what keeps the bytes of the file name.
///
/// The storage layer writes the file's name into its messages as the lossy
/// text of the path, which cannot tell a file named with the invalid byte
/// `\xff` from one named U+FFFD, and whose genuine characters in
/// U+10FF80 to U+10FFFF would be read as bytes. So the name is replaced by
/// the spelling of the path's own bytes, and every other character of the
/// message, which is genuine text, is escaped.
// Compatibility: a message about a file names it by its bytes.
// Provenance: black-box; docs/compatibility/graph.md GR-126.
fn spelled(error: StoreError, path: &Path) -> StoreError {
    let respell = |message: String| {
        let shown = path.display().to_string();
        if shown.is_empty() {
            return crate::ArgText::from_text(&message).parse_str().to_owned();
        }
        let name = crate::ArgText::from_os(path.as_os_str());
        let mut spelling = String::new();
        for (index, piece) in message.split(shown.as_str()).enumerate() {
            if index > 0 {
                spelling.push_str(name.parse_str());
            }
            spelling.push_str(crate::ArgText::from_text(piece).parse_str());
        }
        spelling
    };
    match error {
        StoreError::Rrd(message) => StoreError::Rrd(respell(message)),
        StoreError::RrdFile(message) => StoreError::RrdFile(respell(message)),
        other => other,
    }
}

/// Fetches the rows of data source `data_source` from the `.rrd` file
/// `file_name`. Only that source's values are kept: eight bytes per row,
/// read from the file in blocks. The file is opened by the bytes of its
/// name, and the data source is compared as bytes.
pub(crate) fn fetch_rrd_column(
    file_name: &crate::ArgText,
    consolidation: &str,
    start: i64,
    end: i64,
    resolution: u64,
    data_source: &[u8],
) -> Result<RrdFetchColumn, StoreError> {
    let path = file_name.to_path();
    let file = File::open(&path).map_err(|error| {
        StoreError::RrdFile(format!(
            "opening '{}': {}",
            file_name.parse_str(),
            rrd_strerror(&error)
        ))
    })?;
    let mut located = Located::new(file, &path, consolidation, start, end, resolution, None)
        .map_err(|error| spelled(error, &path))?;
    let stamps = located.stamps;
    let step = located.span.step.unsigned_abs();
    let consolidation_name_error = located.consolidation_name_error();
    let result = |values| RrdFetchColumn {
        start: stamps.first - stamps.step,
        step,
        values,
        consolidation_name_error,
    };
    // Compatibility: names are compared as bytes, the file's first 19 bytes
    // against the request's.
    // Provenance: black-box; docs/compatibility/graph.md GR-126.
    let Some(column) = located
        .data_sources()
        .iter()
        .position(|name| name.as_slice() == data_source)
    else {
        return Ok(result(None));
    };
    let held = located.held.clone();
    let mut values = Vec::new();
    // Compatibility: a window too long to hold in memory fails with the
    // fetch allocation error.
    // Provenance: black-box compatibility test (xport and graph -Z over
    // windows of about 10^14 seconds at a 1 s step).
    values
        .try_reserve_exact(stamps.count)
        .map_err(|_| StoreError::Rrd("malloc fetch data area".into()))?;
    values.resize(held.start, crate::rrd_binary::rrd_nan());
    located
        .read_held(Some(column), &mut values)
        .map_err(|error| spelled(error, &path))?;
    for value in &mut values[held.start..] {
        // Every unknown value reads as the one NaN the graph code uses.
        if value.is_nan() {
            *value = crate::rrd_binary::rrd_nan();
        }
    }
    values.resize(stamps.count, crate::rrd_binary::rrd_nan());
    Ok(result(Some(values)))
}

/// The result rows whose stamps the archive holds: from the oldest row,
/// *L* − (*rows* − 1)·*D*, to the newest, *L* (FE-5).
fn held_rows(stamps: &Stamps, span: &Span) -> Range<usize> {
    let step = i128::from(span.step);
    let first = i128::from(stamps.first);
    let oldest = span
        .newest
        .saturating_sub((i128::from(span.rows) - 1).saturating_mul(step));
    // Stamps and row ends are both multiples of the step.
    let clamp = |rows: i128| rows.clamp(0, stamps.count as i128) as usize;
    clamp(oldest.saturating_sub(first) / step)..clamp((span.newest - first) / step + 1)
}

/// Reads whole archive rows from the file in blocks.
struct RowReader<'f> {
    file: &'f mut File,
    data_offset: u64,
    row_len: u64,
    file_len: u64,
}

impl RowReader<'_> {
    /// The most bytes read at once, rounded down to whole rows.
    const BLOCK: u64 = 1 << 20;

    /// Reads `count` rows from ring position `position`, refusing any byte
    /// outside the file, and hands them to `keep` a block at a time.
    fn read(
        &mut self,
        position: u64,
        count: u64,
        keep: &mut impl FnMut(&[u8]),
    ) -> Result<(), StoreError> {
        let outside = || StoreError::RrdFormat("RRA rows extend past the end of the file".into());
        let offset = position
            .checked_mul(self.row_len)
            .and_then(|offset| self.data_offset.checked_add(offset))
            .ok_or_else(outside)?;
        let length = count.checked_mul(self.row_len).ok_or_else(outside)?;
        if offset
            .checked_add(length)
            .is_none_or(|end| end > self.file_len)
        {
            return Err(outside());
        }
        if length == 0 {
            return Ok(());
        }
        let block_rows = (Self::BLOCK / self.row_len.max(1)).max(1);
        let block_len = block_rows * self.row_len;
        let mut buffer = vec![0; usize::try_from(block_len.min(length)).map_err(|_| outside())?];
        self.file.seek(SeekFrom::Start(offset))?;
        let mut left = length;
        while left > 0 {
            // `buffer` holds at least `left.min(block_len)` bytes.
            let bytes = &mut buffer[..left.min(block_len) as usize];
            self.file.read_exact(bytes)?;
            keep(bytes);
            left -= bytes.len() as u64;
        }
        Ok(())
    }
}

/// The time of the oldest row of archive `archive_index` of the file at
/// `path` (cli.md CLI-64).
pub fn first_rrd_time(path: impl AsRef<Path>, archive_index: usize) -> Result<i64, StoreError> {
    first_rrd_time_from_info(&inspect_path(path.as_ref())?, archive_index)
}

/// [`first_rrd_time`] for a header already read.
// Provenance: specification; cli.md CLI-64 (L − (rows − 1)·D,
// with L the last update rounded down to the archive's row length).
pub fn first_rrd_time_from_info(info: &RrdInfo, archive_index: usize) -> Result<i64, StoreError> {
    let archive = info
        .archives
        .get(archive_index)
        .ok_or_else(|| StoreError::Rrd("invalid rraindex number".into()))?;
    row_end_time(info, archive, archive.rows.wrapping_sub(1))
}

/// Seconds per row of an archive: its PDP count times the step, modulo
/// 2^64.
// Compatibility: the product wraps, and a zero product is refused (open.md
// OP-9). Provenance: black-box compatibility test (csrc_header.rs
// huge_pdp_count_wraps_in_first_and_dump).
fn row_length(info: &RrdInfo, archive: &RrdArchiveInfo) -> Result<u64, StoreError> {
    match archive.pdp_per_row.wrapping_mul(info.step) {
        0 => Err(divides_by_zero()),
        step => Ok(step),
    }
}

/// The end of the archive row `back` rows before its newest, as `first`
/// and `dump` report it.
// Compatibility: the last update is rounded down to the row length and the
// result taken modulo 2^64, all on unsigned 64-bit words, so a wrapped row
// length or `back` of 2^64 - 1 (one row after the newest, for `first` on an
// archive of no rows) give the observed times.
// Provenance: black-box compatibility test; cli.md CLI-64.
pub(crate) fn row_end_time(
    info: &RrdInfo,
    archive: &RrdArchiveInfo,
    back: u64,
) -> Result<i64, StoreError> {
    let step = row_length(info, archive)?;
    let last_update = info.last_update as u64;
    let newest = last_update - last_update % step;
    Ok(newest.wrapping_sub(back.wrapping_mul(step)) as i64)
}

/// `time` rounded down to a multiple of the positive `step`, without
/// overflowing.
fn floor_to(time: i64, step: i64) -> i128 {
    i128::from(time.div_euclid(step)) * i128::from(step)
}

/// Rondi policy: a time that does not fit in 64 bits is refused.
fn unrepresentable() -> StoreError {
    StoreError::RrdUnsupported("RRD fetch time is outside the representable range".into())
}

/// The most bytes of a source name a fetch reports (FE-12).
pub(crate) const FETCHED_NAME_LEN: usize = 19;

/// A source's name as a fetch reports it: its first 19 bytes.
fn fetched_name_bytes(raw: &[u8]) -> &[u8] {
    &raw[..raw.len().min(FETCHED_NAME_LEN)]
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetched_names_keep_their_first_19_bytes() {
        assert_eq!(
            fetched_name_bytes(b"abcdefghijklmnopqrstGAUGE"),
            b"abcdefghijklmnopqrs"
        );
        assert_eq!(fetched_name_bytes(b"short"), b"short");
        assert_eq!(
            fetched_name_bytes("\u{e9}".repeat(10).as_bytes()),
            &"\u{e9}".repeat(10).as_bytes()[..19]
        );
    }

    fn archive(cf: &str, pdp_per_row: u64, rows: u64) -> RrdArchiveInfo {
        RrdArchiveInfo {
            consolidation: cf.to_owned(),
            raw_consolidation: cf.as_bytes().to_vec(),
            rows,
            pdp_per_row,
            xff: 0.5,
            param_words: [0; 10],
            current_row: 0,
            cdp_prep: Vec::new(),
            data_offset: 0,
        }
    }

    fn database(step: u64, last_update: i64, archives: Vec<RrdArchiveInfo>) -> RrdInfo {
        RrdInfo {
            version: "0003".to_owned(),
            step,
            last_update,
            last_update_usec: 0,
            header_size: 0,
            live_head_len: 16,
            data_sources: Vec::new(),
            archives,
        }
    }

    const LU: i64 = 1_000_000_000;

    #[test]
    fn ties_go_to_the_archive_defined_first() {
        // FE-4: 60 s and 30 s rows, both covering the window, -r 45.
        let sixty_first = database(
            10,
            LU,
            vec![archive("AVERAGE", 6, 100), archive("AVERAGE", 3, 100)],
        );
        assert_eq!(
            choose_archive(&sixty_first, "AVERAGE", LU - 600, LU, 45).unwrap(),
            0
        );
        let thirty_first = database(
            10,
            LU,
            vec![archive("AVERAGE", 3, 100), archive("AVERAGE", 6, 100)],
        );
        assert_eq!(
            choose_archive(&thirty_first, "AVERAGE", LU - 600, LU, 45).unwrap(),
            0
        );
        // The nearest row length wins among full covers.
        assert_eq!(
            choose_archive(&thirty_first, "AVERAGE", LU - 600, LU, 50).unwrap(),
            1
        );
        assert_eq!(
            choose_archive(&thirty_first, "AVERAGE", LU - 600, LU, 1).unwrap(),
            0
        );
    }

    #[test]
    fn candidates_are_the_function_or_one_pdp_rows() {
        // FE-2: a MAX fetch reads an AVERAGE archive with one PDP per row.
        let info = database(
            10,
            LU,
            vec![archive("AVERAGE", 3, 10), archive("AVERAGE", 1, 10)],
        );
        assert_eq!(choose_archive(&info, "MAX", LU - 50, LU, 10).unwrap(), 1);
        let none = database(10, LU, vec![archive("AVERAGE", 3, 10)]);
        assert_eq!(
            choose_archive(&none, "MAX", LU - 50, LU, 10)
                .unwrap_err()
                .to_string(),
            "the RRD does not contain an RRA matching the chosen CF"
        );
        // No one-PDP fallback to or from a Holt-Winters function.
        let seasonal = database(
            10,
            LU,
            vec![archive("HWPREDICT", 1, 10), archive("AVERAGE", 3, 10)],
        );
        assert!(choose_archive(&seasonal, "MAX", LU - 50, LU, 10).is_err());
        assert_eq!(
            choose_archive(&seasonal, "AVERAGE", LU - 50, LU, 10).unwrap(),
            1
        );
        assert!(choose_archive(&info, "HWPREDICT", LU - 50, LU, 10).is_err());
        let empty = database(10, LU, Vec::new());
        assert!(choose_archive(&empty, "AVERAGE", LU - 50, LU, 10).is_err());
    }

    #[test]
    fn coverage_starts_rows_before_the_newest_row_end() {
        // 10 rows of 10 s ending at L = LU cover LU - 100 to LU (FE-3).
        let info = database(
            10,
            LU,
            vec![archive("AVERAGE", 1, 10), archive("AVERAGE", 6, 100)],
        );
        // Fully covered by both: the 10 s archive is nearest -r 10.
        assert_eq!(
            choose_archive(&info, "AVERAGE", LU - 100, LU, 10).unwrap(),
            0
        );
        // One second earlier only the 60 s archive covers it all.
        assert_eq!(
            choose_archive(&info, "AVERAGE", LU - 101, LU, 10).unwrap(),
            1
        );
        // Coverage ends at the last update, not at the newest row end.
        let span = Span::of(&database(10, LU + 7, vec![]), &archive("AVERAGE", 1, 10)).unwrap();
        assert_eq!(span.newest, i128::from(LU));
        assert_eq!(span.covered_from(), i128::from(LU - 100));
        assert_eq!(span.overlap(LU - 100, LU + 7), 107);
        assert_eq!(span.overlap(LU - 100, LU + 50), 107);
        assert_eq!(span.overlap(LU + 20, LU + 50), -13);
    }

    #[test]
    fn largest_overlap_beats_a_nearer_row_length() {
        // Neither covers LU - 1000..LU; the 60 s archive overlaps more.
        let info = database(
            10,
            LU,
            vec![archive("AVERAGE", 1, 10), archive("AVERAGE", 6, 5)],
        );
        assert_eq!(
            choose_archive(&info, "AVERAGE", LU - 1000, LU, 10).unwrap(),
            1
        );
    }

    #[test]
    fn rows_are_stamped_at_the_ends_of_their_intervals() {
        // GR-48: a 300 s archive, a window starting and ending inside rows.
        let stamps = Stamps::of_window(1_000_007_450, 1_000_014_450, 300).unwrap();
        assert_eq!(stamps.first, 1_000_007_700);
        assert_eq!(stamps.last(), 1_000_014_600);
        assert_eq!(stamps.count, 24);
        // A window on row boundaries still starts one row later.
        let stamps = Stamps::of_window(1_000_000_000, 1_000_000_600, 300).unwrap();
        assert_eq!(
            (stamps.first - stamps.step, stamps.last()),
            (999_999_900, 1_000_000_800)
        );
        // FE-1: start equal to end gives one row; so does a start after the
        // end in the same row (RC-71), and a later start is refused (RC-71a).
        assert_eq!(Stamps::of_window(LU, LU, 10).unwrap().count, 1);
        assert_eq!(Stamps::of_window(LU + 5, LU + 1, 10).unwrap().count, 1);
        assert_eq!(
            Stamps::of_window(LU + 10, LU, 10).unwrap_err().to_string(),
            "malloc fetch data area"
        );
        assert!(Stamps::of_window(i64::MIN, i64::MIN + 10, 10).is_err());
        assert!(Stamps::of_window(0, i64::MAX, 10).is_err());
        let wide = Stamps::of_window(i64::MIN + 10, i64::MAX - 20, 10).unwrap();
        assert_eq!(wide.last(), i64::MAX - 17);
    }

    #[test]
    fn held_rows_are_those_between_the_oldest_and_newest_row_ends() {
        let span = Span::of(&database(10, LU + 3, vec![]), &archive("AVERAGE", 1, 5)).unwrap();
        // Held stamps are LU - 40 to LU.
        let stamps = Stamps::of_window(LU - 100, LU + 30, 10).unwrap();
        assert_eq!(stamps.first, LU - 90);
        assert_eq!(held_rows(&stamps, &span), 5..10);
        let before = Stamps::of_window(LU - 200, LU - 100, 10).unwrap();
        assert!(held_rows(&before, &span).is_empty());
        let after = Stamps::of_window(LU + 10, LU + 100, 10).unwrap();
        assert!(held_rows(&after, &span).is_empty());
    }

    #[test]
    fn the_row_after_the_current_row_word_is_the_oldest() {
        // OP-10: in-range words, and words at or past the row count.
        assert_eq!(oldest_row(2, 5), 3);
        assert_eq!(oldest_row(4, 5), 0);
        assert_eq!(oldest_row(5, 5), 1);
        assert_eq!(oldest_row(99, 5), 0);
        assert_eq!(oldest_row((1 << 32) - 1, 5), (1 << 32) % 5);
        assert_eq!(oldest_row(u64::MAX, 5), 0);
        assert_eq!(oldest_row(0x3ff0_0000_0000_0000, 5), 4);
    }

    #[test]
    fn first_is_the_oldest_row_end() {
        // CLI-64: L = floor(lu / D)·D, then rows - 1 rows earlier.
        let info = database(
            10,
            1_000_000_005,
            vec![archive("AVERAGE", 3, 5), archive("MAX", 1, 0)],
        );
        assert_eq!(first_rrd_time_from_info(&info, 0).unwrap(), 999_999_870);
        // An archive of no rows starts one row after L.
        assert_eq!(first_rrd_time_from_info(&info, 1).unwrap(), 1_000_000_010);
        assert_eq!(
            first_rrd_time_from_info(&info, 2).unwrap_err().to_string(),
            "invalid rraindex number"
        );
        let zero_step = database(0, LU, vec![archive("AVERAGE", 1, 5)]);
        assert!(first_rrd_time_from_info(&zero_step, 0).is_err());
        // A wrapped row length: (2^62 + 2) * 300 is 600 s, and
        // (2^64 - 1) * 300 is 2^64 - 300 (black-box, rrdtool first).
        let wrapped = database(
            300,
            1_000_001_200,
            vec![
                archive("LAST", (1 << 62) + 2, 10),
                archive("AVERAGE", u64::MAX, 20),
            ],
        );
        assert_eq!(first_rrd_time_from_info(&wrapped, 0).unwrap(), 999_995_400);
        assert_eq!(first_rrd_time_from_info(&wrapped, 1).unwrap(), 5_700);
    }
}
