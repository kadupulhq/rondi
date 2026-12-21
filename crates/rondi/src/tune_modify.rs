//! `rrdtool tune` structure changes: adding and deleting data sources and
//! archives, resizing archives and changing the step.
//!
//! The required behavior is specified in docs/compatibility/tune-modify.md,
//! whose rule numbers (TM-n) are cited below. The file is read into an owned
//! [`Model`], the requested changes are validated into a [`Plan`], the plan is
//! applied to the model and the result is written to a new file that replaces
//! the original.

use crate::holt_winters::Role;
use crate::rrd_binary::{
    CDP_PREP_LEN, DS_DEF_LEN, FLOAT_COOKIE, LIVE_HEAD_LEN, PDP_PREP_LEN, RRA_DEF_LEN, RRA_PTR_LEN,
    RrdFileLock, STAT_HEAD_LEN, TuneLayout, VALUE_LEN, open_rrd_write, rrd_nan,
};
use crate::rrd_definitions::{CreateArchive, SourceWord};
use crate::storage::StoreError;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

const NAME_LEN: usize = 20;
const CF_LEN: usize = 20;
// Field offsets inside the fixed-size records (TM terms section).
const RRA_ROWS_OFFSET: usize = 24;
const RRA_PDP_OFFSET: usize = 32;
const PDP_UNKNOWN_SEC_OFFSET: usize = 32;
const PDP_VALUE_OFFSET: usize = 40;
const CDP_VALUE_OFFSET: usize = 0;
const CDP_UNKNOWN_OFFSET: usize = 8;
const CDP_PRIMARY_OFFSET: usize = 64;
const CDP_SECONDARY_OFFSET: usize = 72;
/// Largest row count `RRA#i:+N` may produce (TM-36).
const MAX_GROWN_ROWS: u64 = i32::MAX as u64;

/// How `RRA#index:<op><number>` changes an archive's row count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RrdRowChange {
    /// `=N`
    Set(u32),
    /// `+N`
    Grow(u32),
    /// `-N`
    Shrink(u32),
}

/// One `tune` operation word, already classified and, for `RRA#` and
/// `DELRRA:`, parsed (TM-8 to TM-13).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RrdStructureOp {
    /// `DEL:name`
    DeleteSource(String),
    /// `DS:spec`, holding the text after `DS:`.
    AddSource(String),
    /// `DELRRA:index`
    DeleteArchive(u32),
    /// `RRA#index:<op><number>`
    ResizeArchive { index: u32, change: RrdRowChange },
    /// `RRA:spec`, holding the text after `RRA:`.
    AddArchive(String),
}

/// Applies `ops` to the RRD file at `path` and replaces the file with the
/// result. `new_step` is the `--step` value read as C `atoi`; zero or less
/// leaves the step alone (TM-49). The file is read in the `layout` the command
/// first read it with (TM-75).
pub fn modify_rrd_file(
    path: impl AsRef<Path>,
    ops: &[RrdStructureOp],
    new_step: i32,
    layout: TuneLayout,
) -> Result<(), StoreError> {
    let path = path.as_ref();
    // TM-56: the original stays locked from open until the replacement.
    let mut file = RrdFileLock::exclusive(open_rrd_write(path)?)?;
    file.seek(SeekFrom::Start(0))?;
    let mut input = Vec::new();
    file.read_to_end(&mut input)?;
    let output = restructure(&input, ops, new_step, usize::MAX, layout.live_head_len())?;
    replace_file(path, &file, &output)?;
    drop(file);
    Ok(())
}

/// [`modify_rrd_file`] for rrdcached's `TUNE`: `file` is the RRD already
/// opened read-write as `name` in `directory`, and the replacement is
/// staged in a private directory there and renamed over `name` through the
/// directory descriptor, so no path is resolved again. The rewritten file
/// may be at most `max_bytes` long, or as long as the original if that is
/// longer; past that the change is refused with
/// [`StoreError::RrdUnsupported`] and the file is left alone. Before the
/// rename the name must still lead to the file that was read; with
/// `follow_links` false it must be that file itself, not a link to it.
#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
pub fn modify_rrd_file_at(
    directory: &std::fs::File,
    name: &std::ffi::CStr,
    file: std::fs::File,
    ops: &[RrdStructureOp],
    new_step: i32,
    max_bytes: u64,
    follow_links: bool,
    layout: TuneLayout,
) -> Result<(), StoreError> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    // TM-56: the original stays locked from open until the replacement.
    let mut file = RrdFileLock::exclusive(file)?;
    let original = file.metadata()?;
    file.seek(SeekFrom::Start(0))?;
    let mut input = Vec::new();
    file.read_to_end(&mut input)?;
    let limit = usize::try_from(max_bytes)
        .unwrap_or(usize::MAX)
        .max(input.len());
    let output =
        restructure(&input, ops, new_step, limit, layout.live_head_len()).map_err(|error| {
            match error {
                StoreError::Rrd(text) if text == "out of memory" => {
                    StoreError::RrdUnsupported(format!(
                        "the file would exceed the daemon's {} MiB limit",
                        max_bytes >> 20
                    ))
                }
                other => other,
            }
        })?;
    // TM-53: the reference's text when no file can be made beside the
    // original.
    let staging = crate::safe_fs::PrivateDirectory::create(directory)
        .map_err(|_| StoreError::Rrd("Cannot create temporary file".into()))?;
    let mut temporary = crate::safe_fs::open_at(
        &staging.directory,
        c"rrd",
        rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::CREATE | rustix::fs::OFlags::EXCL,
        rustix::fs::Mode::from_raw_mode(0o600),
    )?;
    temporary.write_all(&output)?;
    // TM-52 applies the original's permission bits; Rondi policy: without
    // set-user-ID, set-group-ID or sticky bits, which would otherwise pass
    // to a file the daemon owns.
    temporary.set_permissions(std::fs::Permissions::from_mode(original.mode() & 0o777))?;
    temporary.sync_all()?;
    drop(temporary);
    // Rondi policy: a name that no longer leads to the file read above is
    // left alone rather than replaced with content derived from another
    // file.
    let flags = if follow_links {
        rustix::fs::AtFlags::empty()
    } else {
        rustix::fs::AtFlags::SYMLINK_NOFOLLOW
    };
    let current = rustix::fs::statat(directory, name, flags).map_err(std::io::Error::from)?;
    if current.st_dev as u64 != original.dev() || current.st_ino as u64 != original.ino() {
        return Err(std::io::Error::from(rustix::io::Errno::STALE).into());
    }
    rustix::fs::renameat(&staging.directory, c"rrd", directory, name)
        .map_err(std::io::Error::from)?;
    drop(staging);
    drop(file);
    Ok(())
}

/// The whole change on file contents, without touching the file system.
/// `max_bytes` bounds the size of any file this builds.
fn restructure(
    input: &[u8],
    ops: &[RrdStructureOp],
    new_step: i32,
    max_bytes: usize,
    live_head_len: usize,
) -> Result<Vec<u8>, StoreError> {
    let model = Model::parse_in(input, live_head_len)?;
    let plan = Plan::new(&model, ops, new_step)?;
    // TM-51: a step change first rewrites the file with no operations and
    // stretches it; the operations then apply to that file.
    let model = match plan.stretch {
        Some(factor) => model.rotated()?.stretched(factor)?,
        None => model,
    };
    let input = Input {
        bytes: input,
        extra_reads: std::cell::Cell::new(0),
    };
    model.apply(&plan, max_bytes, &input)?.to_bytes(max_bytes)
}

fn invalid(message: &str) -> StoreError {
    StoreError::RrdFormat(message.into())
}

fn out_of_memory() -> StoreError {
    StoreError::Rrd("out of memory".into())
}

fn get_u64(bytes: &[u8], offset: usize) -> u64 {
    let mut word = [0_u8; 8];
    word.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(word)
}

fn set_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn get_f64(bytes: &[u8], offset: usize) -> f64 {
    f64::from_bits(get_u64(bytes, offset))
}

fn set_f64(bytes: &mut [u8], offset: usize, value: f64) {
    set_u64(bytes, offset, value.to_bits());
}

/// The bytes of a NUL-padded text field up to its first NUL.
fn field_text(field: &[u8]) -> &[u8] {
    let end = field
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(field.len());
    &field[..end]
}

fn unknown() -> u64 {
    rrd_nan().to_bits()
}

/// Reserves room for `count` items or reports the change as too large.
fn reserve<T>(vec: &mut Vec<T>, count: usize) -> Result<(), StoreError> {
    vec.try_reserve_exact(count).map_err(|_| out_of_memory())
}

/// Sequential reader over the input file that never reads past its end.
struct Cursor<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8], StoreError> {
        let end = self
            .position
            .checked_add(length)
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| invalid("file is shorter than its header says"))?;
        let slice = &self.bytes[self.position..end];
        self.position = end;
        Ok(slice)
    }

    fn records<const N: usize>(&mut self, count: usize) -> Result<Vec<[u8; N]>, StoreError> {
        let length = count
            .checked_mul(N)
            .ok_or_else(|| invalid("record count overflows"))?;
        Ok(self.take(length)?.as_chunks::<N>().0.to_vec())
    }
}

#[derive(Clone, Debug)]
struct Source {
    def: [u8; DS_DEF_LEN],
    pdp: [u8; PDP_PREP_LEN],
}

impl Source {
    fn name(&self) -> &[u8] {
        field_text(&self.def[..NAME_LEN])
    }

    fn unknown_seconds(&self) -> u64 {
        get_u64(&self.pdp, PDP_UNKNOWN_SEC_OFFSET)
    }
}

/// The classic consolidation functions, the only ones back-fill fills
/// (TM-38).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Classic {
    Average,
    Min,
    Max,
    Last,
}

/// An archive's consolidation function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cf {
    Classic(Classic),
    HoltWinters(Role),
}

impl Cf {
    const AVERAGE: Self = Self::Classic(Classic::Average);

    fn from_field(field: &[u8]) -> Option<Self> {
        let classic = match field_text(field) {
            b"AVERAGE" => Classic::Average,
            b"MIN" => Classic::Min,
            b"MAX" => Classic::Max,
            b"LAST" => Classic::Last,
            other => return Role::from_cf(other).map(Self::HoltWinters),
        };
        Some(Self::Classic(classic))
    }
}

#[derive(Clone, Debug)]
struct Archive {
    def: [u8; RRA_DEF_LEN],
    cf: Cf,
    /// One consolidation state record per data source.
    cdp: Vec<[u8; CDP_PREP_LEN]>,
    /// The stored `cur_row`, which a damaged file may hold at or past the
    /// row count (TM-76).
    cur_row: u64,
    /// Byte offset of the first row in the file the archive was read from;
    /// 0 for an archive built in memory. The stretched archives of a
    /// `--step` change keep it, but their pointers are then on their last
    /// row, so nothing outside them is read.
    rows_at: usize,
    /// Rows in storage order, one value per data source, as raw bits so
    /// copied NaNs keep their sign and payload.
    values: Vec<u64>,
}

impl Archive {
    fn rows(&self) -> u64 {
        get_u64(&self.def, RRA_ROWS_OFFSET)
    }

    fn pdp_per_row(&self) -> u64 {
        get_u64(&self.def, RRA_PDP_OFFSET)
    }

    /// The row pointer as back-fill and consolidation preparation use it:
    /// its low 32 bits read as a signed number.
    fn pointer(&self) -> i32 {
        // Compatibility: these steps keep only the low 32 bits of `cur_row`,
        // as a signed value, so 2^32 + 3 reads as 3 and 2^64 - 5 as -5.
        // Provenance: black-box; docs/compatibility/tune-modify.md TM-76.
        self.cur_row as u32 as i32
    }

    /// Storage positions of the rows, oldest first (TM-27).
    fn rotation(&self) -> impl Iterator<Item = u64> {
        let rows = self.rows();
        // Compatibility: row i of the rewritten archive is stored row
        // ((cur_row + 1 + i) mod 2^64) mod rows, so a `cur_row` at or past
        // the row count still reads only this archive's rows, and one that
        // wraps 2^64 repeats some rows and drops others.
        // Provenance: black-box; docs/compatibility/tune-modify.md TM-76.
        let oldest = self.cur_row.wrapping_add(1);
        (0..rows).map(move |offset| oldest.wrapping_add(offset) % rows)
    }

    /// The bits of the value of input source `source` in storage row `row`,
    /// which may lie outside the archive: such a read takes the 8 bytes the
    /// file holds where that row would be stored.
    fn read(
        &self,
        row: i64,
        source: usize,
        sources: usize,
        image: &[u8],
    ) -> Result<f64, StoreError> {
        if let Ok(inside) = u64::try_from(row)
            && inside < self.rows()
        {
            return Ok(self.value(inside, source, sources));
        }
        // Compatibility: a row pointer past the row count makes RRDtool read
        // the file's bytes before or after the archive's rows, at the value
        // position row * sources + source computed in 32-bit signed
        // arithmetic, wrapping. Rondi policy: where those bytes lie outside
        // the file, RRDtool reads unrelated memory or dies from a signal, so
        // the change is refused and the file left unchanged
        // (COMPATIBILITY_DEFECTS.md ID-009).
        // Provenance: black-box; docs/compatibility/tune-modify.md TM-77.
        let position = (row as i32)
            .wrapping_mul(sources as i32)
            .wrapping_add(source as i32);
        let offset = i128::from(position) * VALUE_LEN as i128
            + i128::try_from(self.rows_at).unwrap_or(i128::MAX);
        let offset = usize::try_from(offset)
            .ok()
            .filter(|offset| {
                offset
                    .checked_add(VALUE_LEN)
                    .is_some_and(|end| end <= image.len())
            })
            .ok_or_else(|| {
                StoreError::RrdUnsupported(
                    "tune cannot change the structure of a file whose archive row pointer \
                     leads outside it"
                        .into(),
                )
            })?;
        Ok(get_f64(image, offset))
    }

    fn value(&self, row: u64, source: usize, sources: usize) -> f64 {
        usize::try_from(row)
            .ok()
            .and_then(|row| row.checked_mul(sources))
            .and_then(|start| start.checked_add(source))
            .and_then(|index| self.values.get(index))
            .map_or(f64::NAN, |bits| f64::from_bits(*bits))
    }
}

/// An RRD file held in memory.
#[derive(Clone, Debug)]
struct Model {
    version: [u8; 4],
    step: u64,
    live: [u8; LIVE_HEAD_LEN],
    sources: Vec<Source>,
    archives: Vec<Archive>,
}

impl Model {
    /// A file in the version 0003 layout, for the tests.
    #[cfg(test)]
    fn parse(bytes: &[u8]) -> Result<Self, StoreError> {
        Self::parse_in(bytes, LIVE_HEAD_LEN)
    }

    /// Reads `bytes` with a live head of `live_head_len` bytes: 16, or 8
    /// when the command first read a version below 3 (TM-75).
    fn parse_in(bytes: &[u8], live_head_len: usize) -> Result<Self, StoreError> {
        let mut cursor = Cursor { bytes, position: 0 };
        let head = cursor.take(STAT_HEAD_LEN)?;
        if &head[..4] != b"RRD\0" {
            return Err(invalid("not an RRD file"));
        }
        // Rondi policy (TM-75, ID-008): RRDtool overflows its copy of a
        // version field whose 5 bytes hold no NUL; Rondi refuses such a
        // file and leaves it unchanged.
        if !head[4..9].contains(&0) {
            return Err(StoreError::RrdUnsupported(format!(
                "tune cannot change the structure of RRD version {}",
                String::from_utf8_lossy(&head[4..9])
            )));
        }
        let text = field_text(&head[4..9]);
        // Compatibility: the version the file holds now, read as C `atoi`,
        // must be 3, 4 or 5, and only its text up to the first NUL is
        // written back (TM-75). Provenance: black-box;
        // docs/compatibility/tune-modify.md TM-75.
        if !(3..=5).contains(&crate::rrd_binary::version_number(text)) {
            return Err(StoreError::Rrd(
                "direct modification is only supported for version 3, 4 or 5 of RRD files. \
                 Consider to dump/restore before retrying a modification"
                    .into(),
            ));
        }
        let mut version = [0_u8; 4];
        version[..text.len()].copy_from_slice(text);
        if get_f64(head, 16) != FLOAT_COOKIE {
            return Err(invalid("float cookie mismatch"));
        }
        let count =
            |offset| usize::try_from(get_u64(head, offset)).map_err(|_| invalid("count too large"));
        let (source_count, archive_count) = (count(24)?, count(32)?);
        let step = get_u64(head, 40);
        if step == 0 || step > i64::MAX as u64 {
            return Err(invalid("step out of range"));
        }
        let source_defs = cursor.records::<DS_DEF_LEN>(source_count)?;
        let archive_defs = cursor.records::<RRA_DEF_LEN>(archive_count)?;
        // Compatibility: a version 0001 or 0002 live head, with no
        // microseconds, is written back as a version 0003 one holding 0
        // microseconds (TM-75). Provenance: black-box;
        // docs/compatibility/tune-modify.md TM-75.
        let mut live = [0_u8; LIVE_HEAD_LEN];
        let stored = cursor.take(live_head_len)?;
        let kept = stored.len().min(LIVE_HEAD_LEN);
        live[..kept].copy_from_slice(&stored[..kept]);
        let pdp = cursor.records::<PDP_PREP_LEN>(source_count)?;
        let cdp_count = source_count
            .checked_mul(archive_count)
            .ok_or_else(|| invalid("record count overflows"))?;
        let mut cdp = cursor.records::<CDP_PREP_LEN>(cdp_count)?.into_iter();
        let pointers = cursor.records::<RRA_PTR_LEN>(archive_count)?;

        let sources: Vec<Source> = source_defs
            .into_iter()
            .zip(pdp)
            .map(|(def, pdp)| Source { def, pdp })
            .collect();
        let mut archives = Vec::with_capacity(archive_count);
        for (def, pointer) in archive_defs.into_iter().zip(pointers) {
            let cf = Cf::from_field(&def[..CF_LEN]).ok_or_else(|| {
                StoreError::Rrd(format!(
                    "consolidation function {} is not supported by Rondi",
                    String::from_utf8_lossy(field_text(&def[..CF_LEN]))
                ))
            })?;
            let rows = get_u64(&def, RRA_ROWS_OFFSET);
            let pdp_per_row = get_u64(&def, RRA_PDP_OFFSET);
            let cur_row = u64::from_le_bytes(pointer);
            // Compatibility: RRDtool corrupts its heap when it restructures
            // a file holding an archive of 0 rows (a Holt-Winters period of
            // 0); Rondi refuses such a file and leaves it unchanged.
            // Provenance: black-box; docs/compatibility/holt-winters.md HW-28.
            if rows == 0 {
                return Err(StoreError::RrdUnsupported(
                    "structure changes to a file with an archive of 0 rows are not supported by Rondi"
                        .into(),
                ));
            }
            if pdp_per_row == 0
                || pdp_per_row
                    .checked_mul(step)
                    .is_none_or(|slot| slot > i64::MAX as u64)
            {
                return Err(invalid("archive slot length out of range"));
            }
            archives.push(Archive {
                def,
                cf,
                cdp: cdp.by_ref().take(source_count).collect(),
                cur_row,
                rows_at: 0,
                values: Vec::new(),
            });
        }
        // Row data follows all the pointers.
        for archive in &mut archives {
            let value_count = usize::try_from(archive.rows())
                .ok()
                .and_then(|rows| rows.checked_mul(source_count))
                .and_then(|count| count.checked_mul(VALUE_LEN))
                .ok_or_else(|| invalid("archive too large"))?;
            archive.rows_at = cursor.position;
            archive.values = cursor
                .take(value_count)?
                .as_chunks::<VALUE_LEN>()
                .0
                .iter()
                .map(|word| u64::from_le_bytes(*word))
                .collect();
        }
        // TM-30: anything after the last row is dropped.
        Ok(Self {
            version,
            step,
            live,
            sources,
            archives,
        })
    }

    fn last_update(&self) -> i64 {
        i64::from_le_bytes(self.live[..8].try_into().unwrap_or_default())
    }

    fn to_bytes(&self, max_bytes: usize) -> Result<Vec<u8>, StoreError> {
        let sources = self.sources.len();
        let values: usize = self
            .archives
            .iter()
            .map(|archive| archive.values.len())
            .sum();
        let size = [
            Some(STAT_HEAD_LEN),
            sources.checked_mul(DS_DEF_LEN + PDP_PREP_LEN),
            self.archives.len().checked_mul(RRA_DEF_LEN + RRA_PTR_LEN),
            Some(LIVE_HEAD_LEN),
            sources
                .checked_mul(self.archives.len())
                .and_then(|count| count.checked_mul(CDP_PREP_LEN)),
            values.checked_mul(VALUE_LEN),
        ]
        .into_iter()
        .try_fold(0_usize, |total, part| total.checked_add(part?))
        .filter(|size| *size <= max_bytes)
        .ok_or_else(out_of_memory)?;
        let mut bytes = Vec::new();
        reserve(&mut bytes, size)?;
        // TM-20: only the cookies, version, counts and step are set.
        let mut head = [0_u8; STAT_HEAD_LEN];
        head[..4].copy_from_slice(b"RRD\0");
        head[4..8].copy_from_slice(&self.version);
        set_f64(&mut head, 16, FLOAT_COOKIE);
        set_u64(&mut head, 24, sources as u64);
        set_u64(&mut head, 32, self.archives.len() as u64);
        set_u64(&mut head, 40, self.step);
        bytes.extend_from_slice(&head);
        for source in &self.sources {
            bytes.extend_from_slice(&source.def);
        }
        for archive in &self.archives {
            bytes.extend_from_slice(&archive.def);
        }
        bytes.extend_from_slice(&self.live);
        for source in &self.sources {
            bytes.extend_from_slice(&source.pdp);
        }
        for archive in &self.archives {
            for record in &archive.cdp {
                bytes.extend_from_slice(record);
            }
        }
        for archive in &self.archives {
            bytes.extend_from_slice(&archive.cur_row.to_le_bytes());
        }
        for archive in &self.archives {
            for value in &archive.values {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        Ok(bytes)
    }

    /// Every archive with its rows oldest first and `cur_row` on the last
    /// row (TM-27), as a rewrite with no operations leaves it.
    fn rotated(mut self) -> Result<Self, StoreError> {
        let sources = self.sources.len();
        for archive in &mut self.archives {
            archive.values = rotated_rows(archive, &archive.values, sources)?;
            archive.cur_row = archive.rows().wrapping_sub(1);
        }
        Ok(self)
    }

    /// TM-51: divides the step by `factor` and multiplies each archive's
    /// PDPs per row and unknown PDP counts by it, so slot lengths stay the
    /// same.
    fn stretched(mut self, factor: u64) -> Result<Self, StoreError> {
        self.step /= factor;
        for archive in &mut self.archives {
            let pdp_per_row = archive
                .pdp_per_row()
                .checked_mul(factor)
                .ok_or_else(|| invalid("archive slot length out of range"))?;
            set_u64(&mut archive.def, RRA_PDP_OFFSET, pdp_per_row);
            // Compatibility: a Holt-Winters archive's PDPs per row are
            // stretched, but its CDP records, which hold no PDP count (the
            // FAILURES history among them), are kept.
            // Provenance: black-box; docs/compatibility/tune-modify.md TM-74.
            if matches!(archive.cf, Cf::HoltWinters(_)) {
                continue;
            }
            for record in &mut archive.cdp {
                // Compatibility: the count is multiplied as the double its
                // 8 bytes spell, which for counts below 2^52 / factor is
                // the integer product, while a NaN, such as one
                // `--aberrant-reset` moved there, stays the same NaN.
                // Provenance: black-box; docs/compatibility/tune-modify.md TM-51.
                let pdps = get_f64(record, CDP_UNKNOWN_OFFSET) * factor as f64;
                set_f64(record, CDP_UNKNOWN_OFFSET, pdps);
            }
        }
        Ok(self)
    }

    fn slot(&self, archive: &Archive) -> i128 {
        i128::from(archive.pdp_per_row()) * i128::from(self.step)
    }

    /// TM-39: the archives back-fill may read for a target CF, in the order
    /// they are tried.
    fn candidates(&self, target: Cf) -> Vec<usize> {
        let mut list: Vec<usize> = (0..self.archives.len())
            .filter(|index| {
                let cf = self.archives[*index].cf;
                cf == Cf::AVERAGE || cf == target
            })
            .collect();
        let key = |index: usize| {
            let archive = &self.archives[index];
            (archive.pdp_per_row(), std::cmp::Reverse(archive.rows()))
        };
        order_candidates(&mut list, key);
        list
    }

    /// TM-41: the row of `archive` covering time `t`, if any.
    fn row_at(&self, archive: &Archive, t: i128) -> Option<u64> {
        let slot = self.slot(archive);
        let last = i128::from(self.last_update());
        let rounded = t.div_euclid(slot) * slot + if t.rem_euclid(slot) == 0 { 0 } else { slot };
        if rounded > last {
            return None;
        }
        let newest_end = last - last.rem_euclid(slot);
        let age = (newest_end - rounded) / slot;
        let rows = i128::from(archive.rows());
        if age >= rows {
            return None;
        }
        // Compatibility: the row is the pointer minus the age in 32-bit
        // signed arithmetic, wrapping, then taken modulo the row count.
        // Provenance: black-box; docs/compatibility/tune-modify.md TM-76.
        let row = archive.pointer().wrapping_sub(age as i32);
        u64::try_from(i128::from(row).rem_euclid(rows)).ok()
    }

    /// TM-41: the candidate rows read for the target interval ending at
    /// `end` with slot length `slot`.
    fn range_for(&self, archive: &Archive, end: i128, slot: i128) -> Option<RowRange> {
        let start = end - slot + 1;
        let rows = archive.rows();
        let range = match (self.row_at(archive, start), self.row_at(archive, end)) {
            (None, None) => return None,
            // Compatibility: with only the end covered, reading starts at
            // the newest row, which lies after the interval.
            // Provenance: reference-source-inspection; see
            // docs/compatibility/tune-modify.md (TM-41).
            //
            // Compatibility: that row is the 32-bit pointer itself, not
            // reduced modulo the row count, and the count of rows is
            // computed in 32-bit signed arithmetic, wrapping.
            // Provenance: black-box; docs/compatibility/tune-modify.md TM-76.
            (None, Some(last)) => {
                let pointer = archive.pointer();
                let span = (last as i32).wrapping_sub(pointer).wrapping_add(1);
                RowRange::with_span(i64::from(pointer), i128::from(span), rows)
            }
            // Compatibility: the row before the newest is taken as an
            // unsigned 64-bit decrement, so from row 0 it is
            // (2^64 - 1) mod rows rather than the last row.
            // Provenance: reference-source-inspection; see
            // docs/compatibility/tune-modify.md (TM-41).
            //
            // Compatibility: the decrement is of the 32-bit pointer, wrapping
            // in 32 bits, and the result is then widened with its sign.
            // Provenance: black-box; docs/compatibility/tune-modify.md TM-76.
            (Some(first), None) => {
                let before = i64::from(archive.pointer().wrapping_sub(1)) as u64;
                RowRange::new(first, before % rows, rows)
            }
            (Some(first), Some(last)) => RowRange::new(first, last, rows),
        };
        Some(range)
    }

    /// TM-42: one back-filled value for input source `source`, from the
    /// first candidate whose range holds a known value.
    fn fill_value(
        &self,
        target: Classic,
        ranges: &[(usize, RowRange)],
        source: usize,
        input: &Input,
    ) -> Result<Option<f64>, StoreError> {
        let sources = self.sources.len();
        for (index, range) in ranges {
            let archive = &self.archives[*index];
            let slot_length = self.slot(archive);
            let slot = slot_length as f64;
            // The known values folded so far and how many there are; a
            // range can hold close to 2^31 rows (TM-76), so they are not
            // collected.
            let mut folded: Option<(f64, i128)> = None;
            let range = input.charge(*range, archive.rows())?;
            for row in range.rows(archive.rows()) {
                let value = archive.read(row, source, sources, input.bytes)?;
                if value.is_nan() {
                    continue;
                }
                folded = Some(match folded {
                    None if target == Classic::Average => (value * slot, 1),
                    None => (value, 1),
                    Some((total, count)) => {
                        let next = match target {
                            Classic::Average => accumulate(value, slot, total),
                            Classic::Min if value < total => value,
                            Classic::Max if value > total => value,
                            Classic::Min | Classic::Max => total,
                            Classic::Last => value,
                        };
                        (next, count + 1)
                    }
                });
            }
            let Some((folded, count)) = folded else {
                continue;
            };
            return Ok(Some(match target {
                // Compatibility: the divisor, slot length times the count of
                // known values, is an integer kept to its low 32 bits as a
                // signed number, which only long ranges (TM-76) or very long
                // slots reach.
                // Provenance: black-box; docs/compatibility/tune-modify.md TM-42.
                Classic::Average => {
                    folded / f64::from(slot_length.wrapping_mul(count) as u32 as i32)
                }
                Classic::Min | Classic::Max | Classic::Last => folded,
            }));
        }
        Ok(None)
    }

    /// TM-38 to TM-42: `count` new rows, oldest first, for a target archive
    /// with `rows` rows, slot length `slot` and row pointer `pointer`.
    /// `columns` maps each output source to its input source, if any.
    #[allow(clippy::too_many_arguments)]
    fn backfill(
        &self,
        target: Cf,
        slot: i128,
        rows: u64,
        pointer: u64,
        count: u64,
        columns: &[Option<usize>],
        out: &mut Vec<u64>,
        input: &Input,
    ) -> Result<(), StoreError> {
        let nan = unknown();
        // TM-38, TM-69: Holt-Winters targets are not filled.
        let classic = match target {
            Cf::Classic(classic) => Some(classic),
            Cf::HoltWinters(_) => None,
        };
        let candidates = match classic {
            Some(_) if columns.iter().any(Option::is_some) => self.candidates(target),
            _ => Vec::new(),
        };
        let last = i128::from(self.last_update());
        let newest_end = last - last.rem_euclid(slot);
        for new_row in 0..count {
            // Compatibility: new row r ends (c - r) mod rows slots before
            // the newest, with the remainder taken in 0..rows, so a pointer
            // below r wraps to the oldest slots.
            // Provenance: black-box; docs/compatibility/tune-modify.md TM-40.
            let back = (i128::from(pointer) - i128::from(new_row)).rem_euclid(i128::from(rows));
            let end = newest_end - back * slot;
            let ranges: Vec<(usize, RowRange)> = candidates
                .iter()
                .filter_map(|index| {
                    self.range_for(&self.archives[*index], end, slot)
                        .map(|range| (*index, range))
                })
                .collect();
            for column in columns {
                let value = match column.zip(classic) {
                    Some((source, classic)) => self.fill_value(classic, &ranges, source, input)?,
                    None => None,
                };
                out.push(value.map_or(nan, f64::to_bits));
            }
        }
        Ok(())
    }

    /// TM-23, TM-25: kept sources in order, then the added ones, with the
    /// input source each output column reads.
    fn output_sources(&self, plan: &Plan) -> (Vec<Option<usize>>, Vec<Source>) {
        let last = self.last_update();
        let mut columns: Vec<Option<usize>> = Vec::new();
        let mut sources = Vec::new();
        for (index, source) in self.sources.iter().enumerate() {
            if !plan
                .deleted_sources
                .iter()
                .any(|name| name.as_bytes() == source.name())
            {
                columns.push(Some(index));
                sources.push(source.clone());
            }
        }
        for def in &plan.added_sources {
            let mut pdp = [0_u8; PDP_PREP_LEN];
            pdp[0] = b'U';
            set_u64(&mut pdp, PDP_UNKNOWN_SEC_OFFSET, (last as u64) % self.step);
            set_f64(&mut pdp, PDP_VALUE_OFFSET, 0.0);
            columns.push(None);
            sources.push(Source { def: *def, pdp });
        }
        (columns, sources)
    }

    /// Applies a validated plan, producing the rewritten file (TM-20 to
    /// TM-48). `input` holds the file the model was read from (TM-76).
    fn apply(&self, plan: &Plan, max_bytes: usize, input: &Input) -> Result<Self, StoreError> {
        let input_sources = self.sources.len();
        let (columns, sources) = self.output_sources(plan);
        let width = sources.len();

        let kept: Vec<(usize, u64)> = plan
            .archive_rows
            .iter()
            .enumerate()
            .filter_map(|(index, rows)| rows.map(|rows| (index, rows)))
            .collect();
        let output_rows: Vec<u64> = kept
            .iter()
            .map(|(_, rows)| *rows)
            .chain(
                plan.added_archives
                    .iter()
                    .map(|def| get_u64(def, RRA_ROWS_OFFSET)),
            )
            .collect();
        let row_budget = max_bytes / VALUE_LEN;
        let mut budget_used = 0_usize;
        let mut charge = |rows: u64| -> Result<usize, StoreError> {
            let values = usize::try_from(rows)
                .ok()
                .and_then(|rows| rows.checked_mul(width))
                .ok_or_else(out_of_memory)?;
            budget_used = budget_used
                .checked_add(values)
                .filter(|used| *used <= row_budget)
                .ok_or_else(out_of_memory)?;
            Ok(values)
        };

        // TM-35: the input's rows as one sequence, archive after archive.
        let stream: Vec<u64> = self
            .archives
            .iter()
            .flat_map(|archive| archive.values.iter().copied())
            .collect();
        let mut stream_position = 0_usize;
        let mut archives = Vec::with_capacity(output_rows.len());
        for (index, new_rows) in &kept {
            let archive = &self.archives[*index];
            let old_rows = archive.rows();
            let mut values = Vec::new();
            reserve(&mut values, charge(*new_rows)?)?;

            // Compatibility: a kept archive's rows are read at the offset
            // the kept archives before it would have, not its own offset,
            // so a deletion shifts every later archive's rows.
            // Provenance: reference-source-inspection; see
            // docs/compatibility/tune-modify.md (TM-35).
            let length = archive.values.len();
            let stored = stream
                .get(stream_position..stream_position + length)
                .unwrap_or(&archive.values);
            stream_position += length;
            let old = rotated_rows(archive, stored, input_sources)?;

            let keep_rows = old_rows.min(*new_rows);
            if *new_rows > old_rows && width > 0 {
                // Compatibility: new row times use the last row of whichever
                // kept archive ends up at this archive's input position in
                // the output, which is another archive after a deletion.
                // Where an added archive or none sits there, RRDtool's
                // result varies between runs, and this archive's own last
                // row is used.
                // Provenance: reference-source-inspection, confirmed
                // black-box; docs/compatibility/tune-modify.md TM-40.
                let pointer = kept.get(*index).map_or(*new_rows, |(_, rows)| *rows) - 1;
                self.backfill(
                    archive.cf,
                    self.slot(archive),
                    *new_rows,
                    pointer,
                    *new_rows - old_rows,
                    &columns,
                    &mut values,
                    input,
                )?;
            }
            if width > 0 {
                let skip = usize::try_from(old_rows - keep_rows).unwrap_or(0);
                let end = usize::try_from(old_rows).unwrap_or(0);
                copy_old_rows(&old, &columns, input_sources, skip..end, &mut values);
            }

            let mut def = archive.def;
            set_u64(&mut def, RRA_ROWS_OFFSET, *new_rows);
            // TM-28: kept sources keep their state; added ones start empty.
            let cdp = columns
                .iter()
                .zip(&sources)
                .map(|(column, source)| match column {
                    Some(source) => archive.cdp[*source],
                    None => self.added_source_cdp(archive, source),
                })
                .collect();
            archives.push(Archive {
                def,
                cf: archive.cf,
                cdp,
                cur_row: new_rows - 1,
                rows_at: 0,
                values,
            });
        }

        for def in &plan.added_archives {
            let cf = Cf::from_field(&def[..CF_LEN]).ok_or_else(|| invalid("bad CF"))?;
            let rows = get_u64(def, RRA_ROWS_OFFSET);
            let pdp_per_row = get_u64(def, RRA_PDP_OFFSET);
            let slot = i128::from(pdp_per_row) * i128::from(self.step);
            if slot == 0 || slot > i128::from(i64::MAX) {
                return Err(invalid("archive slot length out of range"));
            }
            let mut values = Vec::new();
            reserve(&mut values, charge(rows)?)?;
            if width > 0 && rows > 0 {
                self.backfill(cf, slot, rows, rows - 1, rows, &columns, &mut values, input)?;
            }
            archives.push(Archive {
                def: *def,
                cf,
                cdp: Vec::new(),
                // Compatibility: an added archive of 0 rows (a Holt-Winters
                // period of 0) gets the current row 0 - 1, that is 2^64 - 1.
                // Provenance: black-box; docs/compatibility/tune-modify.md TM-71.
                cur_row: rows.wrapping_sub(1),
                rows_at: 0,
                values,
            });
        }

        // TM-45 to TM-47: added archives' consolidation state reads the new
        // row data, so it is prepared once every row is in place.
        let new_stream: Vec<u64> = archives
            .iter()
            .flat_map(|archive| archive.values.iter().copied())
            .collect();
        let mut rows_before = kept
            .iter()
            .fold(0_u64, |total, (_, rows)| total.wrapping_add(*rows));
        for archive in archives.iter_mut().skip(kept.len()) {
            archive.cdp =
                self.added_cdp(archive, &columns, &sources, rows_before, &new_stream, input)?;
            rows_before = rows_before.wrapping_add(archive.rows());
        }

        Ok(Self {
            version: self.version,
            step: self.step,
            live: self.live,
            sources,
            archives,
        })
    }

    /// TM-28, TM-70 and TM-73: the state of a source with no consolidated
    /// data in `archive`.
    fn added_source_cdp(&self, archive: &Archive, source: &Source) -> [u8; CDP_PREP_LEN] {
        match archive.cf {
            // Compatibility: in a kept Holt-Winters archive an added
            // source gets the state `create` writes, not TM-28's.
            // Provenance: black-box; docs/compatibility/tune-modify.md TM-70.
            Cf::HoltWinters(role) => crate::holt_winters::initial_state(role),
            Cf::Classic(_) => self.empty_cdp(archive, source),
        }
    }

    /// TM-28 and TM-45: the state of a source with no consolidated data.
    fn empty_cdp(&self, archive: &Archive, source: &Source) -> [u8; CDP_PREP_LEN] {
        let slot = archive.pdp_per_row().wrapping_mul(self.step).max(1);
        let elapsed = (self.last_update() as u64).wrapping_sub(source.unknown_seconds());
        let mut record = [0_u8; CDP_PREP_LEN];
        set_u64(&mut record, CDP_VALUE_OFFSET, unknown());
        set_u64(
            &mut record,
            CDP_UNKNOWN_OFFSET,
            (elapsed % slot) / self.step,
        );
        record
    }

    /// TM-45 to TM-47: consolidation state for an added archive.
    fn added_cdp(
        &self,
        target: &Archive,
        columns: &[Option<usize>],
        sources: &[Source],
        rows_before: u64,
        new_stream: &[u64],
        input: &Input,
    ) -> Result<Vec<[u8; CDP_PREP_LEN]>, StoreError> {
        let chosen = self
            .candidates(target.cf)
            .into_iter()
            .find(|index| {
                let archive = &self.archives[*index];
                archive.pdp_per_row() == 1 || archive.cf == Cf::AVERAGE
            })
            .map(|index| &self.archives[index]);
        let width = columns.len() as u64;
        let input_sources = self.sources.len();
        let slot = self.slot(target);
        let last = i128::from(self.last_update());
        let end = if last.rem_euclid(slot) == 0 {
            last
        } else {
            last - last.rem_euclid(slot) + slot
        };
        columns
            .iter()
            .zip(sources)
            .enumerate()
            .map(|(output_index, (column, source))| {
                // Compatibility: without a chosen candidate, and for an
                // added source, an added Holt-Winters archive gets the
                // state `create` writes, as a kept one does.
                // Provenance: black-box; docs/compatibility/tune-modify.md TM-73.
                let (Some(candidate), Some(input_index)) = (chosen, column) else {
                    return Ok(self.added_source_cdp(target, source));
                };
                let mut record = [0_u8; CDP_PREP_LEN];
                // Compatibility: the primary value is read at a position
                // that counts earlier archives in rows rather than values,
                // so with several sources it usually comes from elsewhere.
                // Provenance: reference-source-inspection; see
                // docs/compatibility/tune-modify.md (TM-46).
                let primary = rows_before
                    .checked_add(width.wrapping_mul(target.rows().wrapping_sub(1)))
                    .and_then(|position| position.checked_add(output_index as u64))
                    .and_then(|position| usize::try_from(position).ok())
                    .and_then(|position| new_stream.get(position))
                    .copied()
                    .unwrap_or_else(unknown);
                set_u64(&mut record, CDP_PRIMARY_OFFSET, primary);
                let rows = candidate.rows();
                match self.row_at(candidate, end - slot + 1) {
                    None => {
                        let previous = get_u64(&candidate.cdp[*input_index], CDP_PRIMARY_OFFSET);
                        set_u64(&mut record, CDP_SECONDARY_OFFSET, previous);
                    }
                    Some(first) => {
                        let before = first.checked_sub(1).unwrap_or(rows - 1);
                        let secondary = candidate.value(before, *input_index, input_sources);
                        set_f64(&mut record, CDP_SECONDARY_OFFSET, secondary);
                        // Compatibility: the folded value starts at 0.0, not
                        // unknown, so MIN and MAX compare against zero.
                        // Provenance: reference-source-inspection; see
                        // docs/compatibility/tune-modify.md (TM-47).
                        let mut value = 0.0_f64;
                        let mut unknown_pdps = 0_u64;
                        // Compatibility: the rows run from the start row to
                        // the 32-bit pointer, not reduced modulo the row
                        // count, so a pointer past the row count folds more
                        // than one pass over the rows and a negative one
                        // usually folds none.
                        // Provenance: black-box;
                        // docs/compatibility/tune-modify.md TM-76.
                        //
                        // Compatibility: a start row just after the newest
                        // row (the oldest row) folds every row, unlike the
                        // ranges of TM-41, which read none there.
                        // Provenance: black-box;
                        // docs/compatibility/tune-modify.md TM-47.
                        let mut span = i128::from(candidate.pointer()) - i128::from(first) + 1;
                        if span == 0 {
                            span = i128::from(rows);
                        }
                        let fold =
                            RowRange::with_span(i64::try_from(first).unwrap_or(0), span, rows);
                        let fold = input.charge(fold, rows)?;
                        for row in fold.rows(rows) {
                            // Every row of the fold is inside the archive.
                            let row = u64::try_from(row).unwrap_or(0);
                            let sample = candidate.value(row, *input_index, input_sources);
                            if sample.is_nan() {
                                unknown_pdps += 1;
                                continue;
                            }
                            value = match target.cf {
                                Cf::Classic(Classic::Average) => value + sample,
                                Cf::Classic(Classic::Min) => {
                                    if sample < value {
                                        sample
                                    } else {
                                        value
                                    }
                                }
                                Cf::Classic(Classic::Max) => {
                                    if sample > value {
                                        sample
                                    } else {
                                        value
                                    }
                                }
                                // Compatibility: an added Holt-Winters
                                // archive is prepared as a classic one;
                                // its one-step slot folds a single row,
                                // whose value it keeps.
                                // Provenance: black-box;
                                // docs/compatibility/tune-modify.md TM-73.
                                Cf::Classic(Classic::Last) | Cf::HoltWinters(_) => sample,
                            };
                        }
                        set_f64(&mut record, CDP_VALUE_OFFSET, value);
                        set_u64(&mut record, CDP_UNKNOWN_OFFSET, unknown_pdps);
                    }
                }
                Ok(record)
            })
            .collect()
    }
}

/// A run of rows read forward from `first`, wrapping at the row count.
/// `first` lies outside the archive when a row pointer at or past the row
/// count starts the run (TM-76); every later row is inside it.
#[derive(Clone, Copy, Debug)]
struct RowRange {
    first: i64,
    length: u64,
}

impl RowRange {
    /// TM-41: `last - first + 1` rows, plus the row count when negative.
    fn new(first: u64, last: u64, rows: u64) -> Self {
        let span = i128::from(last) - i128::from(first) + 1;
        Self::with_span(i64::try_from(first).unwrap_or(i64::MAX), span, rows)
    }

    /// `span` rows from `first`, plus the row count when `span` is
    /// negative; none if that is still not positive.
    fn with_span(first: i64, span: i128, rows: u64) -> Self {
        let span = if span < 0 {
            span + i128::from(rows)
        } else {
            span
        };
        Self {
            first,
            length: u64::try_from(span).unwrap_or(0),
        }
    }

    fn rows(self, rows: u64) -> impl Iterator<Item = i64> {
        // Compatibility: the row after `first` is (first + 1) mod rows with
        // `first` taken as an unsigned 64-bit number, so after a negative
        // first row reading goes on at (2^64 + first + 1) mod rows.
        // Provenance: black-box; docs/compatibility/tune-modify.md TM-76.
        let rows = u128::from(rows.max(1));
        let second = u128::from((self.first as u64).wrapping_add(1)) % rows;
        (0..self.length).map(move |step| match step {
            0 => self.first,
            // Below the row count, so it fits.
            _ => ((second + u128::from(step - 1)) % rows) as i64,
        })
    }
}

/// The file a change reads, and the rows read so far by back-fill ranges
/// and folds longer than their archive (TM-77).
struct Input<'a> {
    bytes: &'a [u8],
    extra_reads: std::cell::Cell<u64>,
}

impl Input<'_> {
    /// `range` over an archive of `rows` rows, if the command may read it.
    fn charge(&self, range: RowRange, rows: u64) -> Result<RowRange, StoreError> {
        if range.length <= rows {
            return Ok(range);
        }
        // Compatibility: a pointer past the row count can make RRDtool read
        // up to 2^31 rows for one value, passing over the archive again and
        // again (14 seconds for one added archive of a 1.7 KB file). Rondi
        // policy: the rows that ranges and folds longer than their archive
        // read, together, may not exceed the 8-byte values the file holds;
        // past that the change is refused and the file left unchanged
        // (COMPATIBILITY_DEFECTS.md ID-009), so the extra work is linear in
        // the file's size. Ranges of a valid file are never longer.
        // Provenance: black-box; docs/compatibility/tune-modify.md TM-77.
        let budget = u64::try_from(self.bytes.len() / VALUE_LEN).unwrap_or(u64::MAX);
        let used = self
            .extra_reads
            .get()
            .checked_add(range.length)
            .filter(|used| *used <= budget)
            .ok_or_else(|| {
                StoreError::RrdUnsupported(
                    "tune cannot change the structure of a file whose archive row pointers \
                     would read more rows than the file holds"
                        .into(),
                )
            })?;
        self.extra_reads.set(used);
        Ok(range)
    }
}

/// `stored`, the rows of `archive` in storage order, `sources` values per
/// row, rewritten oldest first (TM-27, TM-76).
fn rotated_rows(archive: &Archive, stored: &[u64], sources: usize) -> Result<Vec<u64>, StoreError> {
    let mut values = Vec::new();
    if sources == 0 {
        return Ok(values);
    }
    reserve(&mut values, stored.len())?;
    for row in archive.rotation() {
        // `stored` holds every row, so each position is inside it.
        let start = usize::try_from(row).map_err(|_| out_of_memory())? * sources;
        let row = stored
            .get(start..start + sources)
            .ok_or_else(|| invalid("archive row out of range"))?;
        values.extend_from_slice(row);
    }
    Ok(values)
}

/// Appends the `rows` of `old` (laid out `input_sources` values per row) for
/// each output column; added columns are unknown.
fn copy_old_rows(
    old: &[u64],
    columns: &[Option<usize>],
    input_sources: usize,
    rows: std::ops::Range<usize>,
    values: &mut Vec<u64>,
) {
    let nan = unknown();
    for row in rows {
        for column in columns {
            values.push(match column {
                Some(source) => old[row * input_sources + source],
                None => nan,
            });
        }
    }
}

/// Adds `value * slot` to `total` the way the reference build on this
/// platform rounds it (TM-43).
#[inline]
fn accumulate(value: f64, slot: f64, total: f64) -> f64 {
    // Compatibility: the macOS arm64 build fuses the multiply and add;
    // the Linux builds round the product first.
    // Provenance: black-box compatibility test.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        value.mul_add(slot, total)
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    {
        value * slot + total
    }
}

/// Orders back-fill candidates by fewer PDPs per row, then more rows. Equal
/// keys have no defined order in the reference (TM-44).
fn order_candidates(list: &mut [usize], key: impl Fn(usize) -> (u64, std::cmp::Reverse<u64>)) {
    #[cfg(target_os = "macos")]
    {
        // Compatibility: ties fall where the platform C library's qsort
        // leaves them, so the same sort is asked for.
        // Provenance: black-box compatibility test.
        #[repr(C)]
        struct Entry {
            pdp_per_row: u64,
            rows: u64,
            index: usize,
        }
        extern "C" fn compare(a: *const libc::c_void, b: *const libc::c_void) -> libc::c_int {
            // SAFETY: qsort passes pointers to two elements of the Entry
            // slice below.
            let (a, b) = unsafe { (&*(a as *const Entry), &*(b as *const Entry)) };
            match a.pdp_per_row.cmp(&b.pdp_per_row).then(b.rows.cmp(&a.rows)) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            }
        }
        let mut entries: Vec<Entry> = list
            .iter()
            .map(|index| {
                let (pdp_per_row, std::cmp::Reverse(rows)) = key(*index);
                Entry {
                    pdp_per_row,
                    rows,
                    index: *index,
                }
            })
            .collect();
        // SAFETY: the pointer, count and element size describe `entries`,
        // and the comparator only reads the two elements it is given.
        unsafe {
            libc::qsort(
                entries.as_mut_ptr().cast(),
                entries.len(),
                std::mem::size_of::<Entry>(),
                Some(compare),
            );
        }
        for (slot, entry) in list.iter_mut().zip(entries) {
            *slot = entry.index;
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        list.sort_by_key(|index| key(*index));
    }
}

/// The checked form of the requested change.
#[derive(Debug)]
struct Plan {
    /// TM-51: the factor the step is divided by.
    stretch: Option<u64>,
    deleted_sources: Vec<String>,
    added_sources: Vec<[u8; DS_DEF_LEN]>,
    /// The new row count of each input archive, or None when it is deleted.
    archive_rows: Vec<Option<u64>>,
    added_archives: Vec<[u8; RRA_DEF_LEN]>,
}

impl Plan {
    /// Checks the change in the order of TM-17 and reports the first
    /// failure.
    fn new(model: &Model, ops: &[RrdStructureOp], new_step: i32) -> Result<Self, StoreError> {
        // 1. --step (TM-49, TM-50).
        let stretch = match u64::try_from(new_step) {
            Ok(new_step) if new_step > 0 => {
                if !model.step.is_multiple_of(new_step) || model.step / new_step <= 1 {
                    return Err(StoreError::Rrd(
                        "invalid 'newstep' parameter. The newsize must divide the old step parameter without a remainder.".into(),
                    ));
                }
                Some(model.step / new_step)
            }
            _ => None,
        };
        let step = stretch.map_or(model.step, |factor| model.step / factor);

        // 2. Data sources. A definition that fails to parse is reported only
        // if nothing later fails, and then only the last failing one.
        // Compatibility: a bad DS: word gives way to a later RRA: parse
        // error and to a later failing DS: word, and a definition whose
        // format or arguments fail takes no part in the duplicate check
        // (TM-19 asks for its own parse error instead). A computed source
        // takes part whatever its expression.
        // Provenance: black-box; docs/compatibility/tune-modify.md TM-17,
        // TM-65.
        let deleted_sources: Vec<String> = ops
            .iter()
            .filter_map(|op| match op {
                RrdStructureOp::DeleteSource(name) => Some(name.clone()),
                _ => None,
            })
            .collect();
        let mut names: Vec<Vec<u8>> = model
            .sources
            .iter()
            .map(|source| source.name().to_vec())
            .filter(|name| {
                !deleted_sources
                    .iter()
                    .any(|deleted| deleted.as_bytes() == name)
            })
            .collect();
        let mut source_error = None;
        let mut added_sources = Vec::new();
        for op in ops {
            let RrdStructureOp::AddSource(spec) = op else {
                continue;
            };
            let word = match SourceWord::split(spec) {
                Ok(word) => word,
                Err(error) => {
                    source_error = Some(error.to_string());
                    continue;
                }
            };
            let parsed = if word.is_computed() {
                check_new_name(&names, word.name())?;
                // Compatibility: an expression names the sources of the
                // result, the kept ones and then those added by earlier
                // words, by their position there.
                // Provenance: black-box; docs/compatibility/tune-modify.md
                // TM-63.
                let parsed =
                    word.parse(|name| names.iter().position(|known| known == name.as_bytes()));
                names.push(word.name().as_bytes().to_vec());
                parsed
            } else {
                let parsed = word.parse(|_| None);
                if parsed.is_ok() {
                    check_new_name(&names, word.name())?;
                    names.push(word.name().as_bytes().to_vec());
                }
                parsed
            };
            // tune keeps the file's version whatever the type (TM-21).
            match parsed {
                Ok(def) => added_sources.push(def.to_bytes()),
                Err(error) => source_error = Some(error.to_string()),
            }
        }

        // 3. Archive resizes and deletions (TM-14, TM-16, TM-31, TM-36, TM-37).
        let mut archive_rows = Vec::with_capacity(model.archives.len());
        for (position, archive) in model.archives.iter().enumerate() {
            let old_rows = archive.rows();
            let first = ops.iter().find_map(|op| match op {
                RrdStructureOp::DeleteArchive(index) if *index as usize == position => Some(None),
                RrdStructureOp::ResizeArchive { index, change }
                    if *index <= i32::MAX as u32 && *index as usize == position =>
                {
                    Some(Some(*change))
                }
                _ => None,
            });
            let rows = match first {
                None => Some(old_rows),
                Some(None) => None,
                Some(Some(change)) => new_row_count(position, old_rows, change)?,
            };
            archive_rows.push(rows);
        }

        // 4. Added archives, with durations read against the new step.
        // Compatibility: a Holt-Winters word follows `create`'s grammar; an
        // implicit group is linked from the prediction archive's position
        // in the result, and explicit links are stored unchecked.
        // Provenance: black-box; docs/compatibility/tune-modify.md TM-71.
        let kept_archives = archive_rows.iter().flatten().count() as u64;
        let mut added_archives = Vec::new();
        for op in ops {
            let RrdStructureOp::AddArchive(spec) = op else {
                continue;
            };
            let index = kept_archives + added_archives.len() as u64;
            for def in CreateArchive::parse(spec, step, index)? {
                added_archives.push(def.to_bytes());
            }
        }

        if let Some(message) = source_error {
            return Err(StoreError::Rrd(message));
        }

        let plan = Self {
            stretch,
            deleted_sources,
            added_sources,
            archive_rows,
            added_archives,
        };
        plan.check_platform(model)?;
        Ok(plan)
    }

    /// TM-57: on Linux the reference cannot drop every data source from a
    /// file in some layouts. The outcomes are reproduced as a rule.
    fn check_platform(&self, model: &Model) -> Result<(), StoreError> {
        if !cfg!(target_os = "linux") || model.sources.is_empty() {
            return Ok(());
        }
        let remaining = model
            .sources
            .iter()
            .filter(|source| {
                !self
                    .deleted_sources
                    .iter()
                    .any(|name| name.as_bytes() == source.name())
            })
            .count()
            + self.added_sources.len();
        if remaining > 0 {
            return Ok(());
        }
        // Compatibility: glibc returns no buffer for a zero-size resize,
        // which the reference reports as one of two allocation errors.
        // Provenance: black-box compatibility test.
        let kept = self.archive_rows.iter().flatten().count();
        let added = self.added_archives.len();
        match (kept, added) {
            (2.., _) => Err(StoreError::Rrd("Cannot allocate memory".into())),
            (_, 1..) => Err(out_of_memory()),
            _ => Ok(()),
        }
    }
}

/// TM-17: an added name must not be one the result already holds.
fn check_new_name(names: &[Vec<u8>], name: &str) -> Result<(), StoreError> {
    if names.iter().any(|known| known == name.as_bytes()) {
        return Err(StoreError::Rrd(format!("Duplicate DS name: {name}")));
    }
    Ok(())
}

/// TM-31, TM-36, TM-37: the row count after `RRA#position:<change>`, or
/// None when the archive is deleted.
fn new_row_count(
    position: usize,
    old_rows: u64,
    change: RrdRowChange,
) -> Result<Option<u64>, StoreError> {
    // Row counts are 32-bit signed quantities in the command's arithmetic.
    let old = old_rows as u32;
    let rows = match change {
        RrdRowChange::Set(rows) => rows as i32,
        RrdRowChange::Grow(added) => {
            // Compatibility: RRDtool crashes here; Rondi reports an error.
            // Provenance: black-box compatibility test.
            if old_rows.saturating_add(u64::from(added)) > MAX_GROWN_ROWS {
                return Err(out_of_memory());
            }
            old.wrapping_add(added) as i32
        }
        RrdRowChange::Shrink(removed) => {
            let rows = old.wrapping_sub(removed) as i32;
            if rows > 0 && rows as u64 > old_rows {
                return Err(StoreError::Rrd(format!(
                    "cannot shrink RRA#{position} by {removed} rows: the row count wraps"
                )));
            }
            rows
        }
    };
    Ok((rows > 0).then_some(rows as u64))
}

/// TM-52 to TM-54: writes `bytes` to a new file beside `path`, gives it the
/// original's permission bits and renames it over `path`.
fn replace_file(path: &Path, original: &std::fs::File, bytes: &[u8]) -> Result<(), StoreError> {
    let (temp_path, mut temp) = create_temporary(path)
        .map_err(|_| StoreError::Rrd("Cannot create temporary file".into()))?;
    let written = (|| -> Result<(), StoreError> {
        temp.write_all(bytes)?;
        temp.flush()?;
        let permissions = original.metadata()?.permissions();
        temp.set_permissions(permissions)?;
        temp.sync_all()?;
        drop(temp);
        std::fs::rename(&temp_path, path)?;
        Ok(())
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    written
}

/// Creates `<path>` plus a random six-character suffix, exclusively.
fn create_temporary(path: &Path) -> std::io::Result<(std::path::PathBuf, std::fs::File)> {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut state = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as u64)
        ^ (u64::from(std::process::id()) << 32);
    let mut error = std::io::Error::from(std::io::ErrorKind::AlreadyExists);
    for _ in 0..100 {
        let mut name = path.as_os_str().to_owned();
        for _ in 0..6 {
            // xorshift64
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            name.push(char::from(LETTERS[(state % LETTERS.len() as u64) as usize]).to_string());
        }
        let candidate = std::path::PathBuf::from(name);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(failure) if failure.kind() == std::io::ErrorKind::AlreadyExists => error = failure,
            Err(failure) => return Err(failure),
        }
    }
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &[u8] = include_bytes!("../../rondi-cli/tests/data/tune_modify/inputs/base.rrd");
    const TYPES: &[u8] = include_bytes!("../../rondi-cli/tests/data/tune_modify/inputs/types.rrd");
    const TIES: &[u8] = include_bytes!("../../rondi-cli/tests/data/tune_modify/inputs/ties.rrd");
    const V5: &[u8] = include_bytes!("../../rondi-cli/tests/data/tune_modify/inputs/v5.rrd");
    /// AVERAGE (0), then the implicit group HWPREDICT, SEASONAL,
    /// DEVSEASONAL, DEVPREDICT, FAILURES (1 to 5); sources `a` and `b`.
    const HW: &[u8] = include_bytes!("../../rondi-cli/tests/data/tune_modify/inputs/hw.rrd");
    /// Byte offset of the dependency link (parameter 3) in a definition.
    const LINK_OFFSET: usize = 40 + 8 * 3;

    /// A small file: step 60, last update 6000 (a multiple of every slot
    /// below), data sources `a` and `b`.
    fn model(archives: Vec<Archive>) -> Model {
        let mut live = [0_u8; LIVE_HEAD_LEN];
        live[..8].copy_from_slice(&6000_i64.to_le_bytes());
        let source = |name: &str| {
            let mut def = [0_u8; DS_DEF_LEN];
            def[..name.len()].copy_from_slice(name.as_bytes());
            def[20..25].copy_from_slice(b"GAUGE");
            set_u64(&mut def, 40, 120);
            let mut pdp = [0_u8; PDP_PREP_LEN];
            pdp[..2].copy_from_slice(b"7\0");
            set_u64(&mut pdp, PDP_UNKNOWN_SEC_OFFSET, 3);
            Source { def, pdp }
        };
        Model {
            version: *b"0003",
            step: 60,
            live,
            sources: vec![source("a"), source("b")],
            archives,
        }
    }

    /// An archive over two sources whose storage row r holds (r, 100 + r).
    fn archive(cf: &str, rows: u64, pdp_per_row: u64, cur_row: u64) -> Archive {
        let mut def = [0_u8; RRA_DEF_LEN];
        def[..cf.len()].copy_from_slice(cf.as_bytes());
        set_u64(&mut def, RRA_ROWS_OFFSET, rows);
        set_u64(&mut def, RRA_PDP_OFFSET, pdp_per_row);
        let mut record = [0_u8; CDP_PREP_LEN];
        set_u64(&mut record, CDP_UNKNOWN_OFFSET, 1);
        set_f64(&mut record, CDP_PRIMARY_OFFSET, 42.0);
        Archive {
            def,
            cf: Cf::from_field(&def[..CF_LEN]).unwrap(),
            cdp: vec![record; 2],
            cur_row,
            rows_at: 0,
            values: (0..rows)
                .flat_map(|row| [(row as f64).to_bits(), (100.0 + row as f64).to_bits()])
                .collect(),
        }
    }

    fn run(model: &Model, ops: &[RrdStructureOp], new_step: i32) -> Result<Model, StoreError> {
        let bytes = model.to_bytes(usize::MAX).unwrap();
        Model::parse(&restructure(&bytes, ops, new_step, 1 << 24, LIVE_HEAD_LEN)?)
    }

    fn column(archive: &Archive, source: usize, width: usize) -> Vec<f64> {
        archive
            .values
            .chunks(width)
            .map(|row| f64::from_bits(row[source]))
            .collect()
    }

    fn error(result: Result<Model, StoreError>) -> String {
        result.unwrap_err().to_string()
    }

    fn add_source(spec: &str) -> RrdStructureOp {
        RrdStructureOp::AddSource(spec.into())
    }

    fn add_archive(spec: &str) -> RrdStructureOp {
        RrdStructureOp::AddArchive(spec.into())
    }

    fn delete_source(name: &str) -> RrdStructureOp {
        RrdStructureOp::DeleteSource(name.into())
    }

    fn resize(index: u32, change: RrdRowChange) -> RrdStructureOp {
        RrdStructureOp::ResizeArchive { index, change }
    }

    #[test]
    fn frozen_inputs_round_trip_through_the_model() {
        for input in [BASE, TYPES, TIES, V5, HW] {
            let model = Model::parse(input).unwrap();
            assert_eq!(model.to_bytes(usize::MAX).unwrap(), input);
        }
    }

    #[test]
    fn trailing_bytes_are_dropped_and_short_files_rejected() {
        let mut longer = BASE.to_vec();
        longer.extend_from_slice(&[1, 2, 3]);
        let model = Model::parse(&longer).unwrap();
        assert_eq!(model.to_bytes(usize::MAX).unwrap(), BASE);
        for length in [0, 100, STAT_HEAD_LEN, BASE.len() - 1] {
            assert!(Model::parse(&BASE[..length]).is_err(), "length {length}");
        }
    }

    #[test]
    fn rewriting_rotates_rows_oldest_first() {
        let rrd = model(vec![archive("AVERAGE", 4, 1, 1)]);
        let out = run(&rrd, &[delete_source("zz")], -1).unwrap();
        let rotated = &out.archives[0];
        assert_eq!(rotated.cur_row, 3);
        assert_eq!(column(rotated, 0, 2), [2.0, 3.0, 0.0, 1.0]);
        assert_eq!(column(rotated, 1, 2), [102.0, 103.0, 100.0, 101.0]);
    }

    #[test]
    fn deleting_a_source_drops_its_definition_state_and_column() {
        let rrd = model(vec![archive("AVERAGE", 3, 1, 2)]);
        let out = run(&rrd, &[delete_source("a")], -1).unwrap();
        assert_eq!(out.sources.len(), 1);
        assert_eq!(out.sources[0].name(), b"b");
        assert_eq!(out.archives[0].cdp.len(), 1);
        assert_eq!(column(&out.archives[0], 0, 1), [100.0, 101.0, 102.0]);
    }

    #[test]
    fn an_added_source_starts_unknown() {
        let rrd = model(vec![archive("AVERAGE", 3, 5, 2)]);
        let out = run(&rrd, &[add_source("c:GAUGE:600:U:U")], -1).unwrap();
        let added = &out.sources[2];
        assert_eq!(added.name(), b"c");
        assert_eq!(&added.pdp[..2], b"U\0");
        assert_eq!(added.unknown_seconds(), 0);
        assert_eq!(get_f64(&added.pdp, PDP_VALUE_OFFSET), 0.0);
        let record = out.archives[0].cdp[2];
        assert_eq!(get_u64(&record, CDP_VALUE_OFFSET), unknown());
        assert_eq!(get_u64(&record, CDP_UNKNOWN_OFFSET), 0);
        assert!(column(&out.archives[0], 2, 3).iter().all(|v| v.is_nan()));
        assert_eq!(out.archives[0].cdp[0], rrd.archives[0].cdp[0]);
    }

    #[test]
    fn an_added_source_counts_elapsed_steps() {
        let mut rrd = model(vec![archive("AVERAGE", 3, 5, 2)]);
        // 6130: 10 s into a step, two whole steps into the 300 s row.
        rrd.live[..8].copy_from_slice(&6130_i64.to_le_bytes());
        let out = run(&rrd, &[add_source("c:GAUGE:600:U:U")], -1).unwrap();
        assert_eq!(out.sources[2].unknown_seconds(), 10);
        assert_eq!(get_u64(&out.archives[0].cdp[2], CDP_UNKNOWN_OFFSET), 2);
    }

    #[test]
    fn duplicate_names_and_freed_names() {
        let rrd = model(vec![archive("AVERAGE", 3, 1, 2)]);
        assert_eq!(
            error(run(&rrd, &[add_source("a:GAUGE:600:U:U")], -1)),
            "Duplicate DS name: a"
        );
        let twice = [add_source("n:GAUGE:600:U:U"), add_source("n:GAUGE:60:U:U")];
        assert_eq!(error(run(&rrd, &twice, -1)), "Duplicate DS name: n");
        let freed = [delete_source("a"), add_source("a:GAUGE:900:0:10")];
        let out = run(&rrd, &freed, -1).unwrap();
        assert_eq!(out.sources[1].name(), b"a");
        assert!(column(&out.archives[0], 1, 2).iter().all(|v| v.is_nan()));
    }

    #[test]
    fn errors_are_reported_in_stage_order() {
        let rrd = model(vec![archive("AVERAGE", 3, 1, 2)]);
        let bad_archive = add_archive("FOO:0.5:1:1");
        let ops = [bad_archive.clone(), add_source("a:GAUGE:600:U:U")];
        assert_eq!(error(run(&rrd, &ops, -1)), "Duplicate DS name: a");
        let ops = [add_source("bad"), bad_archive];
        assert_eq!(
            error(run(&rrd, &ops, -1)),
            "Unrecognized consolidation function FOO"
        );
        assert_eq!(
            error(run(&rrd, &[add_source("bad")], -1)),
            "invalid DS format"
        );
        let ops = [add_source("x:GAUGE:600:U:U"), add_source("bad")];
        assert_eq!(error(run(&rrd, &ops, -1)), "invalid DS format");
        let ops = [add_source("a:GAUGE:600:U:U")];
        assert!(error(run(&rrd, &ops, 7)).starts_with("invalid 'newstep'"));
    }

    #[test]
    fn computed_sources_resolve_against_the_result() {
        let rrd = model(vec![archive("AVERAGE", 3, 1, 2)]);
        // TM-63: b is at position 0 once a is deleted; f is added at 1.
        let ops = [delete_source("a"), add_source("f:COMPUTE:b,2,*")];
        let out = run(&rrd, &ops, -1).unwrap();
        assert_eq!(out.sources[1].name(), b"f");
        assert_eq!(&out.sources[1].def[20..28], b"COMPUTE\0");
        let nodes: [u8; 16] = [1, 0, 0, 0, 0, 0, 2, 0, 11, 0, 0, 0, 32, 0, 0, 0];
        assert_eq!(out.sources[1].def[40..56], nodes);
        assert!(out.sources[1].def[56..].iter().all(|byte| *byte == 0));
        // TM-61: its state is that of any added source.
        assert_eq!(&out.sources[1].pdp[..2], b"U\0");
        assert_eq!(get_f64(&out.sources[1].pdp, PDP_VALUE_OFFSET), 0.0);
        // TM-62: the kept file's computed source is copied byte for byte.
        let again = run(&out, &[delete_source("b")], -1).unwrap();
        assert_eq!(again.sources[0].def, out.sources[1].def);

        let parse = "failed to parse computed data source";
        for ops in [
            vec![add_source("f:COMPUTE:f,1,+")],
            vec![delete_source("a"), add_source("f:COMPUTE:a,1,+")],
            vec![add_source("f:COMPUTE:a,1,+"), delete_source("a")],
            vec![add_source("f:COMPUTE:g,1,+"), add_source("g:GAUGE:60:U:U")],
        ] {
            assert_eq!(error(run(&rrd, &ops, -1)), parse, "{ops:?}");
        }
        let ops = [add_source("g:GAUGE:60:U:U"), add_source("f:COMPUTE:g,a,+")];
        assert!(run(&rrd, &ops, -1).is_ok());
    }

    #[test]
    fn computed_source_errors_follow_tm_65() {
        let rrd = model(vec![archive("AVERAGE", 3, 1, 2)]);
        let range = "constants must be integers in the interval (-32768, 32767)";
        let parse = "failed to parse computed data source";
        let cases: [(&[RrdStructureOp], &str); 6] = [
            (&[add_source("a:COMPUTE:zz,1,+")], "Duplicate DS name: a"),
            (
                &[add_source("f:COMPUTE:zz,1,+"), add_source("a:GAUGE:60:U:U")],
                "Duplicate DS name: a",
            ),
            (
                &[add_source("f:COMPUTE:zz,1,+"), add_archive("FOO:0.5:1:3")],
                "Unrecognized consolidation function FOO",
            ),
            (
                &[
                    add_source("f:COMPUTE:zz,1,+"),
                    add_source("g:COMPUTE:a,1.5,+"),
                ],
                range,
            ),
            (
                &[
                    add_source("f:COMPUTE:a,1.5,+"),
                    add_source("g:COMPUTE:zz,1,+"),
                ],
                parse,
            ),
            (&[add_source("bad"), add_source("f:COMPUTE:a,1.5,+")], range),
        ];
        for (ops, message) in cases {
            assert_eq!(error(run(&rrd, ops, -1)), message, "{ops:?}");
        }
        let ops = [add_source("f:COMPUTE:zz,1,+")];
        assert!(error(run(&rrd, &ops, 7)).starts_with("invalid 'newstep'"));
    }

    #[test]
    fn row_count_arithmetic_is_32_bit() {
        use RrdRowChange::{Grow, Set, Shrink};
        assert_eq!(new_row_count(0, 10, Set(17)).unwrap(), Some(17));
        assert_eq!(new_row_count(0, 10, Grow(4)).unwrap(), Some(14));
        assert_eq!(new_row_count(0, 10, Shrink(2)).unwrap(), Some(8));
        for change in [Shrink(10), Shrink(11), Set(0), Set(u32::MAX), Set(1 << 31)] {
            assert_eq!(new_row_count(0, 10, change).unwrap(), None, "{change:?}");
        }
        assert!(new_row_count(0, 10, Grow(4_294_967_291)).is_err());
        assert!(new_row_count(0, 10, Grow(u32::MAX)).is_err());
        assert!(new_row_count(0, 10, Shrink(u32::MAX)).is_err());
    }

    #[test]
    fn resizing_keeps_the_newest_rows_and_backfills_older_slots() {
        let rrd = model(vec![
            archive("AVERAGE", 4, 1, 3),
            archive("AVERAGE", 3, 2, 2),
        ]);
        let shrunk = run(&rrd, &[resize(0, RrdRowChange::Shrink(1))], -1).unwrap();
        assert_eq!(column(&shrunk.archives[0], 0, 2), [1.0, 2.0, 3.0]);

        // Archive 1's rows end at 5760, 5880 and 6000. One more row ends at
        // 5640, older than anything either archive holds.
        let grown = run(&rrd, &[resize(1, RrdRowChange::Grow(1))], -1).unwrap();
        let rows = column(&grown.archives[1], 0, 2);
        assert!(rows[0].is_nan());
        assert_eq!(rows[1..], [0.0, 1.0, 2.0]);

        // Archive 0's rows end at 5820..6000. Its two new rows end at 5760
        // and 5700, which lie in archive 1's oldest row (5640, 5760].
        let grown = run(&rrd, &[resize(0, RrdRowChange::Set(6))], -1).unwrap();
        let a = column(&grown.archives[0], 0, 2);
        assert_eq!(a, [0.0, 0.0, 0.0, 1.0, 2.0, 3.0]);
        assert_eq!(column(&grown.archives[0], 1, 2)[..2], [100.0, 100.0]);
    }

    #[test]
    fn only_the_first_word_for_an_index_counts() {
        let rrd = model(vec![archive("AVERAGE", 4, 1, 3)]);
        let ops = [
            resize(0, RrdRowChange::Grow(2)),
            RrdStructureOp::DeleteArchive(0),
        ];
        assert_eq!(run(&rrd, &ops, -1).unwrap().archives[0].rows(), 6);
        let ops = [
            RrdStructureOp::DeleteArchive(0),
            resize(0, RrdRowChange::Grow(2)),
        ];
        assert!(run(&rrd, &ops, -1).unwrap().archives.is_empty());
        // Indices of 2^31 and above match nothing.
        let ops = [resize(u32::MAX, RrdRowChange::Grow(2))];
        assert_eq!(run(&rrd, &ops, -1).unwrap().archives[0].rows(), 4);
    }

    #[test]
    fn deleting_an_archive_shifts_later_rows() {
        let mut later = archive("MAX", 2, 1, 1);
        later.values = [7.0, 8.0, 9.0, 10.0].map(f64::to_bits).to_vec();
        let rrd = model(vec![archive("AVERAGE", 4, 1, 3), later]);
        let out = run(&rrd, &[RrdStructureOp::DeleteArchive(0)], -1).unwrap();
        assert_eq!(out.archives.len(), 1);
        // The kept archive reads the first rows of the deleted one.
        assert_eq!(column(&out.archives[0], 0, 2), [0.0, 1.0]);
    }

    #[test]
    fn grown_rows_after_a_deletion_wrap_at_the_kept_pointer() {
        // Archive 0's storage row r ends (9 - r) slots before 6000.
        let rrd = model(vec![
            archive("AVERAGE", 10, 1, 9),
            archive("AVERAGE", 2, 1, 1),
            archive("MAX", 2, 1, 1),
        ]);
        let grow = resize(1, RrdRowChange::Grow(4));
        // Archive 2 lands at position 1 with pointer 1: new rows 0 to 3
        // end 1, 0, 5 and 4 slots back, (1 - r) mod 6.
        let ops = [RrdStructureOp::DeleteArchive(0), grow.clone()];
        let out = run(&rrd, &ops, -1).unwrap();
        assert_eq!(
            column(&out.archives[0], 0, 2),
            [8.0, 9.0, 4.0, 5.0, 0.0, 1.0]
        );

        // With an added archive or none at position 1 the reference varies
        // between runs; the grown archive's own last row is used.
        let ops = [
            RrdStructureOp::DeleteArchive(0),
            RrdStructureOp::DeleteArchive(2),
            grow,
            add_archive("MAX:0.5:1:1"),
        ];
        let own = [4.0, 5.0, 6.0, 7.0, 0.0, 1.0];
        assert_eq!(column(&run(&rrd, &ops, -1).unwrap().archives[0], 0, 2), own);
        assert_eq!(
            column(&run(&rrd, &ops[..3], -1).unwrap().archives[0], 0, 2),
            own
        );
    }

    #[test]
    fn an_added_archive_is_backfilled_and_prepared() {
        let rrd = model(vec![archive("AVERAGE", 6, 1, 5)]);
        let out = run(&rrd, &[add_archive("AVERAGE:0.5:2:3")], -1).unwrap();
        let added = &out.archives[1];
        assert_eq!(added.cur_row, 2);
        // Rows end at 5760, 5880 and 6000 and average two one-step rows.
        assert_eq!(column(added, 0, 2), [0.5, 2.5, 4.5]);
        let record = added.cdp[0];
        // 6 rows before it and 2 sources: value 6 + 2*2 + 0 of the new row
        // data counts archive 0's rows as single values, landing on its
        // newest row's a (5.0) rather than this archive's newest (4.5).
        assert_eq!(get_f64(&record, CDP_PRIMARY_OFFSET), 5.0);
        // The current row ends at 6000 and spans one-step rows 4 and 5;
        // the secondary value is row 3.
        assert_eq!(get_f64(&record, CDP_SECONDARY_OFFSET), 3.0);
        assert_eq!(get_f64(&record, CDP_VALUE_OFFSET), 9.0);
        assert_eq!(get_u64(&record, CDP_UNKNOWN_OFFSET), 0);

        let max = run(&rrd, &[add_archive("MAX:0.5:2:3")], -1).unwrap();
        assert_eq!(column(&max.archives[1], 1, 2), [101.0, 103.0, 105.0]);
        let min = run(&rrd, &[add_archive("MIN:0.5:2:3")], -1).unwrap();
        // The folded MIN starts at 0.0, below every value here.
        assert_eq!(get_f64(&min.archives[1].cdp[1], CDP_VALUE_OFFSET), 0.0);
    }

    #[test]
    fn step_change_stretches_archives() {
        let rrd = model(vec![archive("AVERAGE", 3, 2, 0)]);
        let ops = [delete_source("zz")];
        let out = run(&rrd, &ops, 20).unwrap();
        assert_eq!(out.step, 20);
        assert_eq!(out.archives[0].pdp_per_row(), 6);
        assert_eq!(get_u64(&out.archives[0].cdp[0], CDP_UNKNOWN_OFFSET), 3);
        assert_eq!(out.sources[0].unknown_seconds(), 3);
        for bad in [7, 60, 120] {
            assert!(run(&rrd, &ops, bad).is_err(), "step {bad}");
        }
        assert_eq!(run(&rrd, &ops, 0).unwrap().step, 60);
        assert_eq!(run(&rrd, &ops, -60).unwrap().step, 60);
    }

    #[test]
    fn step_change_multiplies_unknown_counts_as_doubles() {
        let mut average = archive("AVERAGE", 3, 2, 0);
        set_u64(&mut average.cdp[0], CDP_UNKNOWN_OFFSET, unknown());
        set_f64(&mut average.cdp[1], CDP_UNKNOWN_OFFSET, 1.5);
        let out = run(&model(vec![average]), &[delete_source("zz")], 20).unwrap();
        let cdp = &out.archives[0].cdp;
        assert_eq!(get_u64(&cdp[0], CDP_UNKNOWN_OFFSET), unknown());
        assert_eq!(get_f64(&cdp[1], CDP_UNKNOWN_OFFSET), 4.5);
    }

    #[test]
    fn a_row_pointer_past_the_rows_rotates_modulo_2_to_the_64() {
        for (cur_row, a) in [
            (13, vec![4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 0.0, 1.0, 2.0, 3.0]),
            (
                u64::MAX - 4,
                vec![2.0, 3.0, 4.0, 5.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0],
            ),
            (u64::MAX, (0..10).map(f64::from).collect()),
        ] {
            let rrd = model(vec![archive("AVERAGE", 10, 1, cur_row)]);
            let out = run(&rrd, &[delete_source("zz")], -1).unwrap();
            assert_eq!(out.archives[0].cur_row, 9);
            assert_eq!(column(&out.archives[0], 0, 2), a, "cur_row {cur_row}");
        }
        // --step rewrites the file first, with the same rotation.
        let rrd = model(vec![archive("AVERAGE", 4, 1, u64::MAX - 1)]);
        let out = run(&rrd, &[delete_source("zz")], 30).unwrap();
        assert_eq!(column(&out.archives[0], 1, 2), [103.0, 100.0, 101.0, 102.0]);
    }

    #[test]
    fn back_fill_reads_the_low_32_bits_of_the_row_pointer() {
        let added = |cur_row| {
            let rrd = model(vec![archive("AVERAGE", 10, 1, cur_row)]);
            let out = run(&rrd, &[add_archive("AVERAGE:0.5:1:10")], -1).unwrap();
            (
                column(&out.archives[0], 0, 2),
                column(&out.archives[1], 0, 2),
            )
        };
        let (kept, filled) = added((1 << 32) + 3);
        let (kept_3, filled_3) = added(3);
        // The lookups read 3; the rotation reads (2^32 + 4) mod 10 = 0.
        assert_eq!(filled, filled_3);
        assert_eq!(kept, (0..10).map(f64::from).collect::<Vec<_>>());
        assert_ne!(kept, kept_3);
        // 2^64 - 5 reads as -5: the newest row is 5.
        let (_, filled) = added(u64::MAX - 4);
        assert_eq!(filled[9], 5.0);
    }

    #[test]
    fn a_range_from_a_pointer_past_the_rows_reads_the_bytes_there() {
        // Archive 0 has 3 rows and pointer 4; the added row ending at 5880
        // starts before archive 0's oldest row, so its range starts at row
        // 4, which is stored where archive 1's row 1 is, then reads row 2.
        let rrd = model(vec![archive("AVERAGE", 3, 1, 4), archive("MAX", 3, 1, 0)]);
        let out = run(&rrd, &[add_archive("AVERAGE:0.5:2:3")], -1).unwrap();
        let a = column(&out.archives[2], 0, 2);
        assert!(a[0].is_nan());
        assert_eq!(a[1..], [1.5, 0.5]);
        assert_eq!(column(&out.archives[2], 1, 2)[1], 101.5);
        // With nothing stored after archive 0 the row lies past the end of
        // the file: refused.
        let rrd = model(vec![archive("MAX", 3, 1, 0), archive("AVERAGE", 3, 1, 4)]);
        let refused = error(run(&rrd, &[add_archive("AVERAGE:0.5:2:3")], -1));
        assert!(refused.contains("leads outside"), "{refused}");
    }

    #[test]
    fn the_consolidation_fold_runs_to_the_32_bit_pointer() {
        // Start row 0, pointer 13: rows 0 to 3 three times, then 0 and 1.
        let rrd = model(vec![archive("AVERAGE", 4, 1, 13)]);
        let out = run(&rrd, &[add_archive("AVERAGE:0.5:2:3")], -1).unwrap();
        let cdp = &out.archives[1].cdp;
        assert_eq!(get_f64(&cdp[0], CDP_VALUE_OFFSET), 19.0);
        assert_eq!(get_f64(&cdp[1], CDP_VALUE_OFFSET), 1419.0);
        // A negative pointer below the start row folds nothing.
        let rrd = model(vec![archive("AVERAGE", 4, 1, u64::MAX - 8)]);
        let out = run(&rrd, &[add_archive("AVERAGE:0.5:2:3")], -1).unwrap();
        assert_eq!(get_f64(&out.archives[1].cdp[0], CDP_VALUE_OFFSET), 0.0);
        // A start row just after the newest row folds every row.
        let rrd = model(vec![archive("AVERAGE", 4, 1, 1)]);
        let out = run(&rrd, &[add_archive("AVERAGE:0.5:4:2")], -1).unwrap();
        assert_eq!(get_f64(&out.archives[1].cdp[1], CDP_VALUE_OFFSET), 406.0);
    }

    #[test]
    fn reads_longer_than_the_file_are_refused_at_once() {
        // Pointer 2^31 - 1 (also as the low bits of 2^40 + 2^31 - 1): the
        // fold of the added archive would read about 2^31 rows. It is
        // refused before any row is read.
        let started = std::time::Instant::now();
        for cur_row in [i32::MAX as u64, (1 << 40) + i32::MAX as u64] {
            let rrd = model(vec![archive("AVERAGE", 4, 1, cur_row)]);
            let refused = error(run(&rrd, &[add_archive("AVERAGE:0.5:2:3")], -1));
            assert!(
                refused.contains("would read more rows than the file holds"),
                "{cur_row}: {refused}"
            );
        }
        // Pointer 13 folds 14 rows of a 4-row archive, within the file.
        let rrd = model(vec![archive("AVERAGE", 4, 1, 13)]);
        assert!(run(&rrd, &[add_archive("AVERAGE:0.5:2:3")], -1).is_ok());
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn long_reads_share_one_budget_for_the_command() {
        // 2,000 sources and a 4-row archive whose pointer is just under the
        // file's value count: each source's fold alone would fit, together
        // they do not, so the change is refused at once.
        let mut rrd = model(vec![archive("AVERAGE", 4, 1, 0)]);
        let source = rrd.sources[0].clone();
        rrd.sources = vec![source; 2000];
        let rows = 4 * 2000;
        rrd.archives[0].cdp = vec![[0_u8; CDP_PREP_LEN]; 2000];
        rrd.archives[0].values = (0..rows).map(|v| f64::from(v).to_bits()).collect();
        let size = rrd.to_bytes(usize::MAX).unwrap().len() as u64;
        rrd.archives[0].cur_row = size / 8 - 10;
        let started = std::time::Instant::now();
        let refused = error(run(&rrd, &[add_archive("AVERAGE:0.5:2:2")], -1));
        assert!(
            refused.contains("more rows than the file holds"),
            "{refused}"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn the_average_divisor_keeps_32_bits() {
        // A slot of 2147483700 seconds: two known values divide by
        // 4294967400 mod 2^32 = 104.
        let rrd = model(vec![archive("AVERAGE", 2, 35_791_395, 1)]);
        let slot = 2_147_483_700.0;
        let input = Input {
            bytes: &[],
            extra_reads: std::cell::Cell::new(0),
        };
        let value = rrd
            .fill_value(Classic::Average, &[(0, RowRange::new(0, 1, 2))], 1, &input)
            .unwrap();
        assert_eq!(value, Some(accumulate(101.0, slot, 100.0 * slot) / 104.0));
    }

    fn link(archive: &Archive) -> u64 {
        get_u64(&archive.def, LINK_OFFSET)
    }

    fn word(record: &[u8; CDP_PREP_LEN], slot: usize) -> u64 {
        get_u64(record, 8 * slot)
    }

    #[test]
    fn deleting_an_archive_leaves_holt_winters_links_alone() {
        let input = Model::parse(HW).unwrap();
        let links: Vec<u64> = input.archives.iter().map(link).collect();
        assert_eq!(links, [0, 2, 1, 1, 3, 3]);
        // TM-68: DELRRA:0 copies the group's definitions byte for byte,
        // so every link now names the archive after its partner.
        let out = run(&input, &[RrdStructureOp::DeleteArchive(0)], -1).unwrap();
        let kept: Vec<u64> = out.archives.iter().map(link).collect();
        assert_eq!(kept, [2, 1, 1, 3, 3]);
        for (kept, original) in out.archives.iter().zip(&input.archives[1..]) {
            assert_eq!(kept.def, original.def);
            assert_eq!(kept.cdp, original.cdp);
        }
    }

    #[test]
    fn an_added_source_gets_fresh_holt_winters_state() {
        let input = Model::parse(HW).unwrap();
        let out = run(&input, &[add_source("n:GAUGE:120:U:U")], -1).unwrap();
        let nan = unknown();
        // TM-70: kept sources keep their learned state; the new one gets
        // what create writes (HW-1), not TM-28's state.
        for (kept, original) in out.archives.iter().zip(&input.archives) {
            assert_eq!(kept.cdp[..2], original.cdp[..]);
        }
        let added: Vec<[u8; CDP_PREP_LEN]> =
            out.archives.iter().map(|archive| archive.cdp[2]).collect();
        assert_eq!(word(&added[0], 0), nan, "AVERAGE keeps TM-28");
        let prediction: Vec<u64> = (0..10).map(|slot| word(&added[1], slot)).collect();
        assert_eq!(prediction, [0, 0, nan, nan, nan, nan, 1, 1, 0, 0]);
        for season in &added[2..4] {
            let slots: Vec<u64> = (0..10).map(|slot| word(season, slot)).collect();
            assert_eq!(slots, [0, 0, nan, nan, 0, 0, 1, 0, 0, 0]);
        }
        assert_eq!(word(&added[4], 0), nan);
        assert!(added[4][8..].iter().all(|byte| *byte == 0));
        assert!(added[5].iter().all(|byte| *byte == 0));
        // The new column is unknown in every row, FAILURES included.
        for archive in &out.archives {
            assert!(column(archive, 2, 3).iter().all(|value| value.is_nan()));
        }
    }

    #[test]
    fn added_holt_winters_archives_are_prepared_as_classic_ones() {
        let input = Model::parse(HW).unwrap();
        let ops = [add_archive("HWPREDICT:10:0.1:0.2:4")];
        let out = run(&input, &ops, -1).unwrap();
        assert_eq!(out.archives.len(), 11);
        // TM-71: the implicit group is linked from its position in the
        // result and keeps the file's version.
        let links: Vec<u64> = out.archives[6..].iter().map(link).collect();
        assert_eq!(links, [7, 6, 6, 8, 8]);
        assert_eq!(out.version, input.version);
        // TM-69: every row of an added Holt-Winters archive is unknown.
        for archive in &out.archives[6..] {
            assert!(
                archive
                    .values
                    .iter()
                    .all(|bits| f64::from_bits(*bits).is_nan())
            );
        }
        // TM-73: the chosen candidate is the kept HWPREDICT (same CF, one
        // PDP per row, more rows than the AVERAGE); its newest row is folded
        // once, and the prediction state and the season counter stay zero.
        let prediction = &input.archives[1];
        for source in 0..2 {
            let record = out.archives[6].cdp[source];
            let newest = prediction.value(prediction.cur_row, source, 2);
            if newest.is_nan() {
                assert_eq!(word(&record, 1), 1);
            } else {
                assert_eq!(get_f64(&record, CDP_VALUE_OFFSET), newest);
            }
            assert!((2..8).all(|slot| word(&record, slot) == 0));
            assert_eq!(word(&out.archives[7].cdp[source], 6), 0);
        }

        // Without a chosen candidate (only a two-PDP MAX archive), and for
        // a source added in the same command, the state is HW-1's.
        let rrd = model(vec![archive("MAX", 5, 2, 4)]);
        let ops = [add_source("n:GAUGE:120:U:U"), add_archive("DEVPREDICT:5:1")];
        let out = run(&rrd, &ops, -1).unwrap();
        for record in &out.archives[1].cdp {
            assert_eq!(word(record, 0), unknown());
            assert!(record[8..].iter().all(|byte| *byte == 0));
        }
        let ops = [
            add_source("n:GAUGE:120:U:U"),
            add_archive("SEASONAL:5:0.5:1"),
        ];
        let out = run(&Model::parse(HW).unwrap(), &ops, -1).unwrap();
        let added = out.archives[6].cdp[2];
        assert_eq!(word(&added, 2), unknown());
        assert_eq!(word(&added, 6), 1);
        assert_ne!(word(&out.archives[6].cdp[0], 6), 1);
    }

    #[test]
    fn explicit_holt_winters_links_are_stored_unchecked() {
        let input = Model::parse(HW).unwrap();
        let ops = [
            add_archive("DEVPREDICT:12:40"),
            add_archive("FAILURES:5:2:3:0"),
        ];
        let out = run(&input, &ops, -1).unwrap();
        assert_eq!(link(&out.archives[6]), 39);
        assert_eq!(link(&out.archives[7]), u64::MAX);
    }

    #[test]
    fn step_change_keeps_holt_winters_cdp_records() {
        let input = Model::parse(HW).unwrap();
        let out = run(&input, &[delete_source("zz")], 30).unwrap();
        assert_eq!(out.step, 30);
        for (stretched, original) in out.archives.iter().zip(&input.archives) {
            assert_eq!(stretched.pdp_per_row(), 2 * original.pdp_per_row());
            if matches!(original.cf, Cf::HoltWinters(_)) {
                // TM-74: the FAILURES history and every other slot stay.
                assert_eq!(stretched.cdp, original.cdp);
            } else {
                for (record, before) in stretched.cdp.iter().zip(&original.cdp) {
                    assert_eq!(word(record, 1), 2 * word(before, 1));
                }
            }
        }
    }

    #[test]
    fn row_ranges_wrap() {
        let rows = |range: RowRange, count| range.rows(count).collect::<Vec<_>>();
        assert_eq!(rows(RowRange::new(1, 3, 5), 5), [1, 2, 3]);
        assert_eq!(rows(RowRange::new(3, 1, 5), 5), [3, 4, 0, 1]);
        assert!(rows(RowRange::new(2, 1, 5), 5).is_empty());
    }

    /// xorshift64, so a failing round replays.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, bound: usize) -> usize {
            (self.next() % bound as u64) as usize
        }
    }

    const SOURCE_SPECS: &[&str] = &[
        "n:GAUGE:600:U:U",
        "m:DERIVE:60:0:U",
        "bad",
        "x:GAUGE:1:5:1",
        "c:COMPUTE:a,2,*",
        "q:COUNTER:9999999999999999999999:U:U",
        "g=h[1]:GAUGE:600:U:U",
    ];

    const ARCHIVE_SPECS: &[&str] = &[
        "AVERAGE:0.5:1:20",
        "MIN:0.5:3:7",
        "MAX:0.5:2:9",
        "LAST:0.5:5:4",
        "AVERAGE:0.5:1h:1d",
        "HWPREDICT:10:0.1:0.2:5",
        "MHWPREDICT:10:0.1:0.2:5:2",
        "SEASONAL:5:0.1:2:smoothing-window=0.2",
        "DEVSEASONAL:5:0.1:9",
        "DEVPREDICT:7:0",
        "FAILURES:5:2:3:4",
        "AVERAGE:0.5:0:1",
        "LAST:0.5:1:99999999999999",
        "MAX::::",
    ];

    fn random_op(random: &mut Random) -> RrdStructureOp {
        let number = |random: &mut Random| match random.below(4) {
            0 => random.next() as u32,
            1 => u32::MAX - random.below(8) as u32,
            _ => random.below(40) as u32,
        };
        match random.below(8) {
            0 => delete_source(["a", "b", "c", "g", "zz"][random.below(5)]),
            1 => add_source(SOURCE_SPECS[random.below(SOURCE_SPECS.len())]),
            2 => RrdStructureOp::DeleteArchive(number(random)),
            3..=5 => {
                let index = number(random) % 12;
                let rows = number(random) % 64;
                let change = match random.below(3) {
                    0 => RrdRowChange::Set(rows),
                    1 => RrdRowChange::Grow(rows),
                    _ => RrdRowChange::Shrink(rows),
                };
                resize(index, change)
            }
            _ => add_archive(ARCHIVE_SPECS[random.below(ARCHIVE_SPECS.len())]),
        }
    }

    /// Mutated files and random operation lists fail cleanly or produce a
    /// file that reads back; nothing panics.
    #[test]
    fn malformed_input_never_panics() {
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        for round in 0..3000 {
            let mut bytes = [BASE, TYPES, TIES, V5, HW][random.below(5)].to_vec();
            match random.below(4) {
                // The header and definitions, where counts and sizes live.
                0 => {
                    for _ in 0..1 + random.below(4) {
                        let at = random.below(bytes.len().min(1200));
                        bytes[at] = random.next() as u8;
                    }
                }
                1 => {
                    for _ in 0..1 + random.below(16) {
                        let at = random.below(bytes.len());
                        bytes[at] = random.next() as u8;
                    }
                }
                2 => bytes.truncate(random.below(bytes.len() + 1)),
                _ => {
                    // A plausible but wrong count, step or archive field.
                    let at = [24, 32, 40, 128 + 120 + 24, 128 + 120 + 32][random.below(5)];
                    let value = [0, 1, 2, u64::MAX, 1 << 40, random.next()][random.below(6)];
                    set_u64(&mut bytes, at, value);
                }
            }
            let ops: Vec<RrdStructureOp> = (0..1 + random.below(5))
                .map(|_| random_op(&mut random))
                .collect();
            let new_step = [-1, 0, 1, 7, 10, 20, 30, 60, i32::MAX][random.below(9)];
            if let Ok(output) = restructure(&bytes, &ops, new_step, 1 << 22, LIVE_HEAD_LEN) {
                assert!(Model::parse(&output).is_ok(), "round {round}: {ops:?}");
            }
        }
    }
}
