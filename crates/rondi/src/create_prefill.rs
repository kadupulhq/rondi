//! `create --source`: filling a new file from existing RRD files.
//!
//! The behavior is specified in docs/compatibility/create.md section 12
//! (CR-55 to CR-59 and CR-81 to CR-96), which was derived by black-box
//! testing only; the rule numbers are cited below.
//!
//! Each source is read once into a [`Source`]: its header and, for the data
//! sources a new data source can match and the archives whose consolidation
//! function can feed the new file, its rows in time order. Memory for a
//! source is therefore bounded by the size of its file. A [`Prefill`] then
//! answers what the new file needs: the PDP and CDP records, and the row
//! values, which are produced one row at a time while the file is written so
//! a large new archive never has to fit in memory.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::holt_winters::Role;
use crate::rrd_binary::{
    CDP_PREP_LEN, DS_DEF_LEN, PDP_PREP_LEN, RRA_DEF_LEN, RrdFileLock, STAT_HEAD_LEN, VALUE_LEN,
    read_info_and_header, require_rows_in_file, rrd_mul_add, rrd_nan,
};
use crate::rrd_definitions::{
    SourceLookup, stored_archive_shape, stored_cf, stored_ds_kind, stored_xff,
};
use crate::storage::StoreError;

/// A time or a length in seconds. Slot lengths are kept below 2^64 and row
/// counts below 2^61 (both are bounded by a file's size), so no product or
/// sum of them with a last update overflows this type.
type Time = i128;

const AVERAGE: &[u8] = b"AVERAGE";
/// Bytes read from a source archive at a time.
const READ_CHUNK: usize = 1 << 16;
/// The PDP threshold when no target archive supplies one (CR-90).
const DEFAULT_PDP_THRESHOLD: f64 = 0.5;

/// `x mod y`, non-negative, as section 12 uses it.
fn floor_to(time: Time, slot: Time) -> Time {
    time - time.rem_euclid(slot)
}

/// What a computed value is written as: unknown is the platform NaN.
fn stored(value: f64) -> f64 {
    if value.is_nan() { rrd_nan() } else { value }
}

/// One `--source` file as prefill reads it (CR-82). The version,
/// microseconds, xff and Holt-Winters parameters are not kept: they play no
/// part.
pub(crate) struct Source {
    step: u64,
    last_update: i64,
    data_sources: Vec<SourceDataSource>,
    /// The first data source of each name.
    names: HashMap<Vec<u8>, usize>,
    archives: Vec<SourceArchive>,
    /// Whether an archive has a consolidation function that can feed the
    /// new file (CR-88, first condition).
    feeds: bool,
    /// Per consolidation function and PDPs per row, the archive whose CDP
    /// records are copied (CR-89).
    copied_state: HashMap<(Vec<u8>, u64), usize>,
    /// The file's length when it was read, which bounds what was loaded.
    file_len: u64,
}

struct SourceDataSource {
    name: Vec<u8>,
    kind: Vec<u8>,
    has_last_value: bool,
    /// The PDP record as stored (CR-88).
    pdp: [u8; PDP_PREP_LEN],
}

struct SourceArchive {
    cf: Vec<u8>,
    pdp_per_row: u64,
    rows: u64,
    /// Per data source, the CDP record as stored (CR-89).
    cdp: Vec<[u8; CDP_PREP_LEN]>,
    /// Per data source, its rows oldest first; loaded only where some new
    /// data source can use them.
    columns: Vec<Option<Vec<f64>>>,
}

/// What the new file needs from its sources, to decide what to load.
pub(crate) struct Wanted<'a> {
    lookups: &'a [SourceLookup],
    /// The consolidation functions of source archives that can feed a new
    /// archive or the PDP series (CR-83, CR-90): `AVERAGE` and those of the
    /// new archives.
    cfs: HashSet<Vec<u8>>,
}

impl<'a> Wanted<'a> {
    pub(crate) fn new(lookups: &'a [SourceLookup], archives: &[[u8; RRA_DEF_LEN]]) -> Self {
        let mut cfs: HashSet<Vec<u8>> = archives
            .iter()
            .map(|record| stored_cf(record).to_vec())
            .collect();
        cfs.insert(AVERAGE.to_vec());
        Self { lookups, cfs }
    }
}

impl Source {
    /// Reads one source, already open and locked, refusing one longer
    /// than `max_len`. Any failure is reported by the caller as
    /// `Cannot open source RRD <name>` (CR-56).
    pub(crate) fn read(
        mut file: RrdFileLock,
        path: &Path,
        wanted: &Wanted<'_>,
        max_len: Option<u64>,
    ) -> Result<Self, StoreError> {
        let (info, header, file_len) = read_info_and_header(&file, path)?;
        // Checked on the length every later read is bounded by, so a file
        // that grows after it was opened cannot exceed the bound.
        if max_len.is_some_and(|max_len| file_len > max_len) {
            return Err(StoreError::Rrd("input file too large".into()));
        }
        if info.step == 0 {
            // A source without a step has no row grid; RRDtool's result for
            // one is not specified.
            return Err(StoreError::RrdFormat("source step is zero".into()));
        }
        for archive in &info.archives {
            require_rows_in_file(&info, archive, file_len)?;
        }
        let ds_count = info.data_sources.len();
        let pdp_start = STAT_HEAD_LEN
            + ds_count * DS_DEF_LEN
            + info.archives.len() * RRA_DEF_LEN
            + info.live_head_len;
        let data_sources: Vec<SourceDataSource> = info
            .data_sources
            .iter()
            .enumerate()
            .map(|(index, source)| {
                let at = pdp_start + index * PDP_PREP_LEN;
                let pdp = header
                    .get(at..at + PDP_PREP_LEN)
                    .and_then(|bytes| bytes.try_into().ok())
                    .ok_or_else(|| StoreError::RrdFormat("truncated PDP record".into()))?;
                Ok(SourceDataSource {
                    name: source.raw_name.clone(),
                    kind: source.raw_kind.clone(),
                    has_last_value: source.raw_last_value != b"U",
                    pdp,
                })
            })
            .collect::<Result<_, StoreError>>()?;

        let mut names: HashMap<Vec<u8>, usize> = HashMap::new();
        for (index, source) in data_sources.iter().enumerate() {
            names.entry(source.name.clone()).or_insert(index);
        }
        // The data sources some lookup can match, whatever its source
        // index: the file may be given at several positions.
        let mut matched = vec![false; ds_count];
        for lookup in wanted.lookups {
            if let Some(&index) = names.get(&lookup.name) {
                matched[index] = true;
            }
        }
        let columns_wanted: Vec<usize> = (0..ds_count).filter(|&index| matched[index]).collect();

        let mut archives = Vec::with_capacity(info.archives.len());
        for archive in &info.archives {
            let mut columns: Vec<Option<Vec<f64>>> = vec![None; ds_count];
            if archive.rows > 0
                && !columns_wanted.is_empty()
                && wanted.cfs.contains(&archive.raw_consolidation)
            {
                let loaded = read_columns(
                    &mut file,
                    archive.data_offset,
                    archive.rows,
                    archive.current_row,
                    ds_count,
                    &columns_wanted,
                )?;
                for (index, column) in columns_wanted.iter().zip(loaded) {
                    columns[*index] = Some(column);
                }
            }
            archives.push(SourceArchive {
                cf: archive.raw_consolidation.clone(),
                pdp_per_row: archive.pdp_per_row,
                rows: archive.rows,
                cdp: archive
                    .cdp_prep
                    .iter()
                    .map(|prep| {
                        let mut record = [0_u8; CDP_PREP_LEN];
                        for (chunk, word) in record
                            .as_chunks_mut::<VALUE_LEN>()
                            .0
                            .iter_mut()
                            .zip(prep.words)
                        {
                            *chunk = word.to_le_bytes();
                        }
                        record
                    })
                    .collect(),
                columns,
            });
        }
        // Compatibility: of several archives with the same consolidation
        // function and PDPs per row, the one with the most rows (the first
        // on ties) gives the copied CDP records.
        // Provenance: black-box; docs/compatibility/create.md CR-89.
        let mut copied_state: HashMap<(Vec<u8>, u64), usize> = HashMap::new();
        for (index, archive) in archives.iter().enumerate() {
            copied_state
                .entry((archive.cf.clone(), archive.pdp_per_row))
                .and_modify(|best| {
                    if archive.rows > archives[*best].rows {
                        *best = index;
                    }
                })
                .or_insert(index);
        }
        let feeds = archives
            .iter()
            .any(|archive| wanted.cfs.contains(&archive.cf));
        Ok(Self {
            step: info.step,
            last_update: info.last_update,
            data_sources,
            names,
            archives,
            feeds,
            copied_state,
            file_len,
        })
    }

    fn first_named(&self, name: &[u8]) -> Option<usize> {
        self.names.get(name).copied()
    }

    pub(crate) fn last_update(&self) -> i64 {
        self.last_update
    }

    pub(crate) fn file_len(&self) -> u64 {
        self.file_len
    }

    /// The archive `index` as a candidate for data source `ds`, when its
    /// rows were loaded and its slot length is usable.
    fn candidate(&self, index: usize, ds: usize) -> Option<Candidate<'_>> {
        let archive = &self.archives[index];
        let values = archive.columns.get(ds)?.as_deref()?;
        let slot = self
            .step
            .checked_mul(archive.pdp_per_row)
            .filter(|&slot| slot > 0)?;
        let slot = Time::from(slot);
        Some(Candidate {
            values,
            slot,
            end: floor_to(Time::from(self.last_update), slot),
            index,
            average: archive.cf == AVERAGE,
        })
    }

    /// Whether the source's current PDP ends inside the new file's current
    /// PDP (CR-88, last condition).
    fn pdp_aligned(&self, step: u64, last_update: i64) -> bool {
        let target_step = Time::from(step);
        let target_pdp = floor_to(Time::from(last_update), target_step);
        let source_step = Time::from(self.step);
        let source_end = floor_to(Time::from(self.last_update), source_step) + source_step;
        target_pdp < source_end && source_end <= target_pdp + target_step
    }
}

/// Reads the `wanted` columns of an archive of `rows` rows of `ds_count`
/// values at `offset`, and returns them oldest row first: the row after the
/// current row is the oldest (CR-46). The caller has checked that the rows
/// lie inside the file.
fn read_columns(
    file: &mut std::fs::File,
    offset: u64,
    rows: u64,
    current_row: u64,
    ds_count: usize,
    wanted: &[usize],
) -> Result<Vec<Vec<f64>>, StoreError> {
    let row_len = ds_count * VALUE_LEN;
    let rows = usize::try_from(rows).map_err(|_| StoreError::RrdFormat("too many rows".into()))?;
    let mut columns: Vec<Vec<f64>> = Vec::with_capacity(wanted.len());
    for _ in wanted {
        let mut column = Vec::new();
        column
            .try_reserve_exact(rows)
            .map_err(|_| StoreError::Rrd("cannot allocate memory".into()))?;
        columns.push(column);
    }
    file.seek(SeekFrom::Start(offset))?;
    let chunk_rows = (READ_CHUNK / row_len).max(1);
    let mut buffer = vec![0_u8; chunk_rows.min(rows) * row_len];
    let mut left = rows;
    while left > 0 {
        let count = left.min(chunk_rows);
        let bytes = &mut buffer[..count * row_len];
        file.read_exact(bytes)?;
        for row in bytes.chunks_exact(row_len) {
            for (column, &index) in columns.iter_mut().zip(wanted) {
                let at = index * VALUE_LEN;
                let word: [u8; VALUE_LEN] = row[at..at + VALUE_LEN].try_into().unwrap_or_default();
                column.push(f64::from_le_bytes(word));
            }
        }
        left -= count;
    }
    let oldest = ((current_row % rows as u64) + 1) % rows as u64;
    for column in &mut columns {
        column.rotate_left(oldest as usize);
    }
    Ok(columns)
}

/// A source archive that may fill a new archive's rows (CR-83, CR-85).
#[derive(Clone, Copy)]
struct Candidate<'a> {
    /// Oldest first.
    values: &'a [f64],
    slot: Time,
    /// Where the newest row ends.
    end: Time,
    /// Position in the source file.
    index: usize,
    average: bool,
}

impl Candidate<'_> {
    fn rows(&self) -> Time {
        self.values.len() as Time
    }

    fn start(&self) -> Time {
        self.end - self.rows() * self.slot
    }

    /// CR-85: `(from, to]` lies inside the archive and does not touch every
    /// one of its rows.
    /// Provenance: black-box; docs/compatibility/create.md CR-85.
    fn usable(&self, from: Time, to: Time) -> bool {
        let start = self.start();
        if from < start || to > self.end {
            return false;
        }
        let first = (from - start) / self.slot;
        let last = (to - start - 1) / self.slot;
        last - first + 1 < self.rows()
    }
}

/// The span from the earliest start to the latest end of `candidates`
/// that can be used at all: an archive of one row never is (CR-85).
fn hull(candidates: &[Candidate<'_>]) -> Option<(Time, Time)> {
    candidates
        .iter()
        .filter(|candidate| candidate.rows() > 1)
        .fold(None, |span, candidate| {
            let (start, end) = (candidate.start(), candidate.end);
            Some(match span {
                None => (start, end),
                Some((low, high)) => (Time::min(low, start), Time::max(high, end)),
            })
        })
}

/// Compatibility: several exact candidates of one source are tried in an
/// order RRDtool does not reduce to a rule; these are the observed orders,
/// as positions in the list sorted by rows ascending, by the number of
/// exact candidates and of the source's other candidates (3 or more uses
/// the last column). Outside the table Rondi tries more rows first.
/// Provenance: black-box; docs/compatibility/create.md CR-96.
fn exact_order(count: usize, others: usize) -> Option<&'static [usize]> {
    Some(match (count, others.min(3)) {
        (2, 0) => &[0, 1],
        (2, _) => &[1, 0],
        (3, 0) => &[1, 0, 2],
        (3, 1) => &[2, 1, 0],
        (3, 2) => &[0, 1, 2],
        (3, _) => &[0, 2, 1],
        (4, 0) => &[2, 1, 0, 3],
        (4, 1) => &[3, 2, 1, 0],
        (4, 2) => &[0, 3, 1, 2],
        (4, _) => &[0, 1, 2, 3],
        _ => return None,
    })
}

/// A target data source's match: data source `ds` of `source` (CR-81).
#[derive(Clone, Copy)]
struct Match<'a> {
    source: &'a Source,
    /// Which loaded source this is, to recognize a repeated file.
    file: usize,
    ds: usize,
}

/// CR-83: the candidates for a new archive of consolidation function `cf`
/// and slot length `slot`, source by source in command-line order.
fn candidates<'a>(matches: &[Match<'a>], cf: &[u8], slot: Time) -> Vec<Candidate<'a>> {
    let mut list = Vec::new();
    for found in matches {
        let source = found.source;
        let mut exact = Vec::new();
        let mut others = Vec::new();
        for (index, archive) in source.archives.iter().enumerate() {
            let same_cf = archive.cf == cf;
            if !same_cf && archive.cf != AVERAGE {
                continue;
            }
            let Some(candidate) = source.candidate(index, found.ds) else {
                continue;
            };
            if same_cf && candidate.slot == slot {
                exact.push(candidate);
            } else {
                others.push(candidate);
            }
        }
        exact.sort_by_key(|candidate| (candidate.rows(), candidate.index));
        match exact_order(exact.len(), others.len()) {
            Some(order) => list.extend(order.iter().map(|&position| exact[position])),
            None => list.extend(exact.iter().rev()),
        }
        others.sort_by_key(|candidate| {
            (
                !candidate.average,
                candidate.slot,
                Reverse(candidate.rows()),
                Reverse(candidate.index),
            )
        });
        list.extend(others);
    }
    list
}

/// The classic consolidation functions.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Classic {
    Average,
    Min,
    Max,
    Last,
}

impl Classic {
    fn from_cf(cf: &[u8]) -> Option<Self> {
        match cf {
            b"AVERAGE" => Some(Self::Average),
            b"MIN" => Some(Self::Min),
            b"MAX" => Some(Self::Max),
            b"LAST" => Some(Self::Last),
            _ => None,
        }
    }
}

/// How the contributions to one interval become its value.
#[derive(Clone, Copy)]
enum Rule {
    /// CR-86, with the archive's xff or the PDP threshold.
    Classic(Classic, f64),
    /// CR-87.
    HoltWinters,
}

/// Contributions to one interval of length `length` (CR-86, CR-87).
struct Contributions {
    rule: Rule,
    length: Time,
    value: Option<f64>,
    known: Time,
}

impl Contributions {
    fn add(&mut self, value: f64, seconds: Time) {
        self.known += seconds;
        let average = |sum: Option<f64>| {
            let share = value / self.length as f64;
            match sum {
                None => share * seconds as f64,
                // Compatibility: later terms are fused on arm64 and aarch64
                // and rounded twice on x86_64.
                // Provenance: black-box; docs/compatibility/create.md CR-94.
                Some(sum) => rrd_mul_add(share, seconds as f64, sum),
            }
        };
        self.value = Some(match (self.rule, self.value) {
            (Rule::HoltWinters | Rule::Classic(Classic::Average, _), sum) => average(sum),
            // Contributed values are known, so these compare totally; the
            // earlier value wins a tie.
            (Rule::Classic(Classic::Min, _), Some(low)) if value >= low => low,
            (Rule::Classic(Classic::Max, _), Some(high)) if value <= high => high,
            _ => value,
        });
    }

    fn finish(&self) -> f64 {
        let Some(value) = self.value else {
            return rrd_nan();
        };
        match self.rule {
            Rule::HoltWinters => stored(value),
            // A NaN threshold is never exceeded.
            Rule::Classic(_, threshold)
                if self.known as f64 / self.length as f64 <= threshold || threshold.is_nan() =>
            {
                rrd_nan()
            }
            Rule::Classic(Classic::Average, _) => {
                stored(value / self.known as f64 * self.length as f64)
            }
            Rule::Classic(..) => value,
        }
    }
}

/// Reusable gap lists for [`Resampler::value`].
#[derive(Default)]
struct Resampler {
    gaps: Vec<(Time, Time)>,
    left: Vec<(Time, Time)>,
}

impl Resampler {
    /// The value of the interval `(from, to]` from `candidates` (CR-86,
    /// CR-87): each usable candidate fills the gaps its predecessors left.
    fn value(&mut self, candidates: &[Candidate<'_>], rule: Rule, from: Time, to: Time) -> f64 {
        let mut sum = Contributions {
            rule,
            length: to - from,
            value: None,
            known: 0,
        };
        self.gaps.clear();
        self.gaps.push((from, to));
        for candidate in candidates {
            if self.gaps.is_empty() {
                break;
            }
            if !candidate.usable(from, to) {
                continue;
            }
            self.left.clear();
            let start = candidate.start();
            // Compatibility: when the candidate's first piece of the whole
            // interval is known, its later pieces of exactly one second
            // are treated as unknown and stay gaps.
            // Provenance: black-box; docs/compatibility/create.md CR-86.
            let first_row = (from - start) / candidate.slot;
            let first_known = !candidate.values[first_row as usize].is_nan();
            let piece = |row: Time| {
                let row_start = start + row * candidate.slot;
                Time::min(row_start + candidate.slot, to) - Time::max(row_start, from)
            };
            // Compatibility: a known row contributes once, with all the
            // seconds it fills across the gaps, in row order.
            // Provenance: black-box; docs/compatibility/create.md CR-86.
            let mut pending: Option<(Time, f64, Time)> = None;
            for &(gap_start, gap_end) in &self.gaps {
                // The row holding the first second of the gap.
                let mut row = (gap_start - start) / candidate.slot;
                let mut row_start = start + row * candidate.slot;
                while row_start < gap_end {
                    let row_end = row_start + candidate.slot;
                    let low = Time::max(row_start, gap_start);
                    let high = Time::min(row_end, gap_end);
                    let value = candidate.values[row as usize];
                    let dropped = first_known && row != first_row && piece(row) == 1;
                    if value.is_nan() || dropped {
                        match self.left.last_mut() {
                            Some(last) if last.1 == low => last.1 = high,
                            _ => self.left.push((low, high)),
                        }
                    } else {
                        match &mut pending {
                            Some((same, _, seconds)) if *same == row => *seconds += high - low,
                            _ => {
                                if let Some((_, value, seconds)) = pending {
                                    sum.add(value, seconds);
                                }
                                pending = Some((row, value, high - low));
                            }
                        }
                    }
                    row += 1;
                    row_start = row_end;
                }
            }
            if let Some((_, value, seconds)) = pending {
                sum.add(value, seconds);
            }
            std::mem::swap(&mut self.gaps, &mut self.left);
        }
        sum.finish()
    }
}

/// The PDPs of one new data source (CR-90): `at(t)` is the PDP that ends
/// at `t`.
struct PdpSeries<'a> {
    candidates: Vec<Candidate<'a>>,
    hull: Option<(Time, Time)>,
    step: Time,
    threshold: f64,
}

impl PdpSeries<'_> {
    fn at(&self, resampler: &mut Resampler, end: Time) -> f64 {
        match self.hull {
            Some((low, high)) if low <= end - self.step && end <= high => resampler.value(
                &self.candidates,
                Rule::Classic(Classic::Average, self.threshold),
                end - self.step,
                end,
            ),
            _ => rrd_nan(),
        }
    }

    /// Folds the `count` PDPs ending at `first`, `first + step`, ... into
    /// `fold`. PDPs outside the candidates' span are unknown without being
    /// computed, so the work is bounded by that span.
    fn fold(&self, resampler: &mut Resampler, fold: &mut Fold, first: Time, count: u64) {
        let count = Time::from(count);
        let (low, high) = match self.hull {
            // PDP i ends at first + i·step and starts one step earlier.
            Some((low, high)) => (
                Time::max(
                    0,
                    (low + self.step - first + self.step - 1).div_euclid(self.step),
                ),
                Time::min(count, (high - first).div_euclid(self.step) + 1),
            ),
            None => (0, 0),
        };
        let computed = Time::max(0, high - low);
        fold.unknown += (count - computed) as u64;
        for index in low..high {
            fold.add(self.at(resampler, first + index * self.step));
        }
    }
}

/// A consolidation in progress (CR-91).
struct Fold {
    cf: Classic,
    value: f64,
    unknown: u64,
}

impl Fold {
    fn new(cf: Classic) -> Self {
        let value = match cf {
            Classic::Average => 0.0,
            Classic::Min => f64::INFINITY,
            Classic::Max => f64::NEG_INFINITY,
            Classic::Last => rrd_nan(),
        };
        Self {
            cf,
            value,
            unknown: 0,
        }
    }

    fn add(&mut self, pdp: f64) {
        if pdp.is_nan() {
            self.unknown += 1;
            return;
        }
        match self.cf {
            Classic::Average => self.value += pdp,
            Classic::Min if pdp < self.value => self.value = pdp,
            Classic::Max if pdp > self.value => self.value = pdp,
            Classic::Last => self.value = pdp,
            Classic::Min | Classic::Max => {}
        }
    }

    /// The finished row of `pdps` PDPs whose last PDP is `last`.
    fn finish(&self, pdps: u64, xff: f64, last: f64) -> f64 {
        if self.unknown as f64 > xff * pdps as f64 {
            return rrd_nan();
        }
        match self.cf {
            Classic::Average => stored(self.value / (pdps - self.unknown) as f64),
            Classic::Last if last.is_nan() => rrd_nan(),
            _ => self.value,
        }
    }
}

/// A new archive as prefill sees it.
struct TargetArchive {
    cf: Vec<u8>,
    kind: Option<ArchiveKind>,
    rows: u64,
    pdp_per_row: u64,
    /// `None` when the slot length does not fit in 64 bits.
    slot: Option<Time>,
    xff: f64,
}

#[derive(Clone, Copy)]
enum ArchiveKind {
    Classic(Classic),
    HoltWinters,
}

/// The prefill of one new file from its sources.
pub(crate) struct Prefill<'a> {
    step: u64,
    last_update: i64,
    /// Per new data source: its type, and which of `lists` holds its
    /// matches.
    kinds: Vec<Vec<u8>>,
    list_of: Vec<usize>,
    /// The distinct match lists, each in command-line order (CR-81). Data
    /// sources with the same matches share candidates and PDP series.
    lists: Vec<Vec<Match<'a>>>,
    archives: Vec<TargetArchive>,
    pdp_threshold: f64,
}

impl<'a> Prefill<'a> {
    pub(crate) fn new(
        step: u64,
        last_update: i64,
        data_sources: &[[u8; DS_DEF_LEN]],
        lookups: &[SourceLookup],
        archives: &[[u8; RRA_DEF_LEN]],
        sources: &'a [Source],
        occurrences: &[usize],
    ) -> Self {
        let mut lists: Vec<Vec<Match<'a>>> = Vec::new();
        let mut known: HashMap<Vec<(usize, usize)>, usize> = HashMap::new();
        let mut list_of = Vec::with_capacity(lookups.len());
        for lookup in lookups {
            let mut list: Vec<Match<'a>> = Vec::new();
            // A lookup finds the same data source in every copy of a file.
            let mut seen: HashSet<usize> = HashSet::new();
            for (&file, position) in occurrences.iter().zip(1_u64..) {
                if lookup.index.is_some_and(|index| index != position) {
                    continue;
                }
                let source = &sources[file];
                let Some(ds) = source.first_named(&lookup.name) else {
                    continue;
                };
                // A file matched again adds nothing: its candidates fill
                // no gap the first time left (CR-81), and the first match
                // decides the PDP and CDP copies. (A repeated source with
                // one-second pieces is a second candidate in the open
                // patterns of CR-96; Rondi does not model those.)
                if seen.insert(file) {
                    list.push(Match { source, file, ds });
                }
            }
            let key: Vec<(usize, usize)> =
                list.iter().map(|found| (found.file, found.ds)).collect();
            let next = lists.len();
            let index = *known.entry(key).or_insert(next);
            if index == next {
                lists.push(list);
            }
            list_of.push(index);
        }
        let archives: Vec<TargetArchive> = archives
            .iter()
            .map(|record| {
                let cf = stored_cf(record);
                let (rows, pdp_per_row) = stored_archive_shape(record);
                let kind = match Classic::from_cf(cf) {
                    Some(classic) => Some(ArchiveKind::Classic(classic)),
                    None => Role::from_cf(cf).map(|_| ArchiveKind::HoltWinters),
                };
                TargetArchive {
                    cf: cf.to_vec(),
                    kind,
                    rows,
                    pdp_per_row,
                    slot: step
                        .checked_mul(pdp_per_row)
                        .filter(|&slot| slot > 0)
                        .map(Time::from),
                    xff: stored_xff(record),
                }
            })
            .collect();
        let pdp_threshold = pdp_threshold(&archives);
        Self {
            step,
            last_update,
            kinds: data_sources
                .iter()
                .map(|record| stored_ds_kind(record).to_vec())
                .collect(),
            list_of,
            lists,
            archives,
            pdp_threshold,
        }
    }

    fn series(&self, list: usize) -> PdpSeries<'a> {
        let step = Time::from(self.step);
        let candidates = candidates(&self.lists[list], AVERAGE, step);
        PdpSeries {
            hull: hull(&candidates),
            candidates,
            step,
            threshold: self.pdp_threshold,
        }
    }

    /// Writes the PDP records (`pdp`, one per data source) and CDP records
    /// (`cdp`, archive-major) of the new file over the fresh ones.
    pub(crate) fn fill_state(&self, pdp: &mut [u8], cdp: &mut [u8]) {
        let ds_count = self.kinds.len();
        let mut resampler = Resampler::default();
        let series: Vec<PdpSeries<'a>> = (0..self.lists.len())
            .map(|list| self.series(list))
            .collect();
        for (ds, &list) in self.list_of.iter().enumerate() {
            let matches = &self.lists[list];
            if let Some(found) = self.pdp_source(ds) {
                let record = &found.source.data_sources[found.ds].pdp;
                pdp[ds * PDP_PREP_LEN..(ds + 1) * PDP_PREP_LEN].copy_from_slice(record);
            }
            let series = &series[list];
            for (index, archive) in self.archives.iter().enumerate() {
                let at = (index * ds_count + ds) * CDP_PREP_LEN;
                let record = &mut cdp[at..at + CDP_PREP_LEN];
                if let Some(copied) = self.cdp_source(matches, archive) {
                    record.copy_from_slice(copied);
                } else {
                    self.compute_cdp(series, &mut resampler, archive, record);
                }
            }
        }
    }

    /// CR-88: the first match whose PDP record is copied.
    fn pdp_source(&self, ds: usize) -> Option<Match<'a>> {
        self.lists[self.list_of[ds]].iter().copied().find(|found| {
            let source = found.source;
            let data_source = &source.data_sources[found.ds];
            source.feeds
                && data_source.kind == self.kinds[ds]
                && data_source.has_last_value
                && source.pdp_aligned(self.step, self.last_update)
        })
    }

    /// CR-89: the CDP record copied for `archive`, if any.
    fn cdp_source(
        &self,
        matches: &[Match<'a>],
        archive: &TargetArchive,
    ) -> Option<&'a [u8; CDP_PREP_LEN]> {
        matches.iter().find_map(|found| {
            let source = found.source;
            if source.step != self.step || !source.pdp_aligned(self.step, self.last_update) {
                return None;
            }
            let index = source
                .copied_state
                .get(&(archive.cf.clone(), archive.pdp_per_row))?;
            source.archives[*index].cdp.get(found.ds)
        })
    }

    /// CR-91 to CR-93: the CDP state computed from the PDP series.
    fn compute_cdp(
        &self,
        series: &PdpSeries<'_>,
        resampler: &mut Resampler,
        archive: &TargetArchive,
        record: &mut [u8],
    ) {
        let put = |record: &mut [u8], word: usize, bits: u64| {
            record[word * VALUE_LEN..(word + 1) * VALUE_LEN].copy_from_slice(&bits.to_le_bytes());
        };
        let step = Time::from(self.step);
        let last_pdp = floor_to(Time::from(self.last_update), step);
        let cf = match archive.kind {
            Some(ArchiveKind::HoltWinters) => {
                put(record, 8, stored(series.at(resampler, last_pdp)).to_bits());
                return;
            }
            Some(ArchiveKind::Classic(cf)) => cf,
            None => return,
        };
        let pdps = archive.pdp_per_row;
        if pdps == 1 {
            put(record, 8, stored(series.at(resampler, last_pdp)).to_bits());
            return;
        }
        let Some(slot) = archive.slot else {
            return;
        };
        let row_end = floor_to(last_pdp, slot);
        // Compatibility: with a 1-second step the PDPs are taken one PDP
        // earlier, and the primary value folds one PDP fewer while still
        // being finished against `pdps`.
        // Provenance: black-box; docs/compatibility/create.md CR-91.
        let (shift, folded) = if step == 1 { (1, pdps - 1) } else { (0, pdps) };
        let mut current = Fold::new(cf);
        series.fold(
            resampler,
            &mut current,
            row_end + step - shift,
            ((last_pdp - row_end) / step) as u64,
        );
        let mut previous = Fold::new(cf);
        series.fold(resampler, &mut previous, row_end - slot + step, folded);
        let last = series.at(resampler, row_end - shift);
        put(record, 0, stored(current.value).to_bits());
        put(record, 1, current.unknown);
        put(
            record,
            8,
            previous.finish(pdps, archive.xff, last).to_bits(),
        );
        put(record, 9, stored(last).to_bits());
    }

    /// Writes the rows of archive `index` in file order: the current row
    /// (the newest, since the new file's current row is 0) first, then the
    /// others oldest first.
    pub(crate) fn write_rows(&self, index: usize, out: &mut impl Write) -> io::Result<()> {
        let archive = &self.archives[index];
        let ds_count = self.kinds.len();
        let rows = Time::from(archive.rows);
        let unknown_rows = |out: &mut dyn Write, count: Time| {
            crate::rrd_create::write_unknown(out, count as u64 * ds_count as u64)
        };
        let (Some(kind), Some(slot)) = (archive.kind, archive.slot) else {
            return unknown_rows(out, rows);
        };
        let rule = match kind {
            ArchiveKind::Classic(cf) => Rule::Classic(cf, archive.xff),
            ArchiveKind::HoltWinters => Rule::HoltWinters,
        };
        let lists: Vec<Vec<Candidate<'a>>> = self
            .lists
            .iter()
            .map(|matches| candidates(matches, &archive.cf, slot))
            .collect();
        let span = lists
            .iter()
            .filter_map(|list| hull(list))
            .reduce(|(low, high), (start, end)| (Time::min(low, start), Time::max(high, end)));
        let Some((low, high)) = span else {
            return unknown_rows(out, rows);
        };
        // CR-84: row i (0 oldest) covers (E − (n−i)·T, E − (n−1−i)·T].
        let newest_end = floor_to(Time::from(self.last_update), slot);
        let row_end = |row: Time| newest_end - (rows - 1 - row) * slot;
        // Only rows inside the candidates' span can be known.
        let first = Time::max(0, rows - (newest_end - low).div_euclid(slot));
        let last = Time::min(
            rows - 1,
            rows - 1 - (newest_end - high + slot - 1).div_euclid(slot),
        );
        let mut resampler = Resampler::default();
        let mut values = vec![0.0; lists.len()];
        let mut line = Vec::with_capacity(ds_count * VALUE_LEN);
        let mut write_row = |out: &mut dyn Write, row: Time| {
            let end = row_end(row);
            for (value, list) in values.iter_mut().zip(&lists) {
                *value = if list.is_empty() {
                    rrd_nan()
                } else {
                    resampler.value(list, rule, end - slot, end)
                };
            }
            line.clear();
            for &list in &self.list_of {
                line.extend_from_slice(&values[list].to_le_bytes());
            }
            out.write_all(&line)
        };
        if rows == 0 {
            return Ok(());
        }
        if (first..=last).contains(&(rows - 1)) {
            write_row(out, rows - 1)?;
        } else {
            unknown_rows(out, 1)?;
        }
        // The older rows, 0 to n−2.
        let older_last = Time::min(last, rows - 2);
        if first > older_last {
            return unknown_rows(out, rows - 1);
        }
        unknown_rows(out, first)?;
        for row in first..=older_last {
            write_row(out, row)?;
        }
        unknown_rows(out, rows - 2 - older_last)
    }
}

/// CR-90: the xff of the new `AVERAGE` archive with one PDP per row and
/// the most rows (the first on ties), when it has at least twice as many
/// rows as the largest PDPs per row of any new archive; 0.5 otherwise.
fn pdp_threshold(archives: &[TargetArchive]) -> f64 {
    let largest = archives
        .iter()
        .map(|archive| archive.pdp_per_row)
        .max()
        .unwrap_or(0);
    let mut chosen: Option<&TargetArchive> = None;
    for archive in archives {
        if archive.cf == AVERAGE
            && archive.pdp_per_row == 1
            && chosen.is_none_or(|best| archive.rows > best.rows)
        {
            chosen = Some(archive);
        }
    }
    match chosen {
        Some(archive) if u128::from(archive.rows) >= 2 * u128::from(largest) => archive.xff,
        _ => DEFAULT_PDP_THRESHOLD,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(values: &[f64], slot: Time, end: Time) -> Candidate<'_> {
        Candidate {
            values,
            slot,
            end,
            index: 0,
            average: true,
        }
    }

    /// CR-85: a candidate that would contribute all of its rows is skipped.
    #[test]
    fn usable_needs_a_spare_row() {
        let values = [1.0, 2.0, 3.0];
        let c = candidate(&values, 60, 180);
        assert!(c.usable(0, 60));
        assert!(c.usable(0, 120));
        assert!(!c.usable(0, 180));
        assert!(!c.usable(-1, 60));
        assert!(!c.usable(130, 181));
        let one = [1.0];
        assert!(!candidate(&one, 60, 60).usable(0, 60));
    }

    /// CR-86: a later candidate fills only the gaps of the earlier ones.
    #[test]
    fn gaps_are_filled_in_candidate_order() {
        let fine = [4.0, f64::NAN, 6.0];
        let coarse = [5.0, 5.0];
        let list = [candidate(&fine, 60, 180), candidate(&coarse, 180, 180)];
        let mut resampler = Resampler::default();
        let rule = Rule::Classic(Classic::Last, 0.5);
        // (30, 120]: 4 for 30 s, then the unknown row's 60 s come from 5.
        assert_eq!(resampler.value(&list, rule, 30, 120), 5.0);
        let rule = Rule::Classic(Classic::Average, 0.5);
        let value = resampler.value(&list, rule, 30, 120);
        assert!((value - (4.0 * 30.0 + 5.0 * 60.0) / 90.0).abs() < 1e-12);
        // Nothing covers it: unknown.
        assert!(resampler.value(&list, rule, 200, 290).is_nan());
    }

    /// CR-86: a row that fills two gaps contributes one term. Values from a
    /// random case where RRDtool's result told the two orders apart; both
    /// roundings of CR-94 give the same result.
    #[test]
    fn a_row_spanning_gaps_is_one_term() {
        let nan = f64::NAN;
        let mut fine = vec![nan; 25];
        fine[2..17].copy_from_slice(&[
            nan,
            nan,
            nan,
            nan,
            nan,
            23.3,
            23.3,
            nan,
            nan,
            0.85,
            2.3375,
            2.6,
            nan,
            14.650000000000002,
            nan,
        ]);
        let mut coarse = vec![nan; 9];
        coarse[7] = 23.3;
        coarse[8] = 5.109375;
        let list = [candidate(&fine, 20, 460), candidate(&coarse, 120, 300)];
        let rule = Rule::Classic(Classic::Average, 0.5);
        let value = Resampler::default().value(&list, rule, 0, 300);
        assert_eq!(value.to_bits(), 14.2046875_f64.to_bits());
    }

    /// CR-86: after a known first piece, later one-second pieces stay
    /// gaps, which a later candidate may fill.
    #[test]
    fn one_second_pieces_after_a_known_first_piece_are_gaps() {
        let seconds = [5.0, 7.0, 9.0, 11.0];
        let fine = candidate(&seconds, 1, 4);
        let average = |xff| Rule::Classic(Classic::Average, xff);
        let mut resampler = Resampler::default();
        assert_eq!(resampler.value(&[fine], average(0.1), 0, 2), 5.0);
        assert!(resampler.value(&[fine], average(0.75), 0, 2).is_nan());
        let unknown_first = [f64::NAN, 7.0, 9.0, 11.0];
        let later = candidate(&unknown_first, 1, 4);
        assert_eq!(resampler.value(&[later], average(0.1), 0, 3), 8.0);
        let coarse = [3.0, 3.0];
        let filled = [fine, candidate(&coarse, 2, 4)];
        assert_eq!(resampler.value(&filled, average(0.75), 0, 2), 4.0);
    }

    #[test]
    fn exact_orders_follow_the_observed_table() {
        assert_eq!(exact_order(3, 7), Some(&[0, 2, 1][..]));
        assert_eq!(exact_order(5, 0), None);
    }
}
