//! The native `.rondi` database file.
//!
//! Version 1 files are a bare JSON snapshot. Version 2 files are an
//! append-only log, so an update costs one write and one data sync instead
//! of a rewritten snapshot, a rename, and a directory sync:
//!
//! ```text
//! file    = magic version frame*
//! magic   = "RONDILOG"                  8 bytes
//! version = u32 little-endian            2
//! frame   = length crc kind payload
//! length  = u32 little-endian            payload bytes
//! crc     = u32 little-endian            CRC-32C of kind and payload
//! kind    = 1 (checkpoint) | 2 (update)
//! ```
//!
//! The first frame is a checkpoint holding the database state; every later
//! frame is one accepted update, applied to the checkpoint in order on read.
//! Integers are little-endian; a *value* is a flag byte, 1 when known, and
//! the f64 bits, 0 when unknown:
//!
//! ```text
//! checkpoint = snapshot_version u32  step u64  start i64  last_update i64
//!              source_count u32  source{source_count}
//!              archive_count u32  archive{archive_count}
//! source     = name_len u8  name
//!              kind u8 (1 GAUGE, 2 COUNTER, 3 DERIVE, 4 ABSOLUTE)
//!              heartbeat u64  min value  max value
//!              unknown_seconds u64  step_value value  last_reading value
//! archive    = consolidation u8 (1 AVERAGE, 2 MIN, 3 MAX, 4 LAST)
//!              steps_per_row u64  rows u64
//!              xff f64  accumulator{source_count}
//!              row_count u64  row{row_count}  (oldest first)
//! accumulator = unknown_pdps u64  value
//! row        = timestamp i64  value{source_count}
//! update     = timestamp i64  value{source_count}
//! value      = known u8  f64                              9 bytes
//! ```
//!
//! So every update frame of a file has the same length. The checkpoint
//! holds the same fields as the version 2 JSON snapshot and is checked
//! against the same invariants when read
//! (`docs/compatibility/native-store.md`).
//!
//! The checkpoint is only published whole, by renaming a synced file, so a
//! damaged checkpoint is always reported. Update frames are appended one at
//! a time and acknowledged only after the data sync, so a crash can leave
//! at most one unacknowledged update frame at the end. Readers ignore a
//! failing last update frame followed only by zeros, a shorter remainder,
//! or a tail of zeros, and the next append overwrites it. Any other frame that fails to parse,
//! including one whose length was damaged, is damage to acknowledged data
//! and is reported, never skipped.
#![forbid(unsafe_code)]

use crate::data_source::{Scratch, apply_update_with};
use crate::format::{
    Accumulator, ArchiveDefinition, ArchiveState, Consolidation, DataSourceDefinition,
    DataSourceKind, DatabaseDefinition, DatabaseFile, StepState,
};
use crate::import_export::{decode_snapshot, validate_snapshot};
use crate::storage::StoreError;

pub(crate) const MAGIC: &[u8; 8] = b"RONDILOG";
pub(crate) const LOG_VERSION: u32 = 2;
const HEADER_LEN: usize = 12;
const FRAME_HEADER_LEN: usize = 9;
const VALUE_LEN: usize = 9;
const CHECKPOINT: u8 = 1;
const UPDATE: u8 = 2;
const GAUGE: u8 = 1;
const COUNTER: u8 = 2;
const DERIVE: u8 = 3;
const ABSOLUTE: u8 = 4;
const AVERAGE: u8 = 1;
const MIN: u8 = 2;
const MAX: u8 = 3;
const LAST: u8 = 4;

/// Updates appended after a checkpoint before the file is rewritten as a
/// new checkpoint. This bounds the replay work of every read.
pub(crate) const CHECKPOINT_EVERY: usize = 64;

/// A database file as read.
#[derive(Debug)]
pub(crate) struct Loaded {
    pub db: DatabaseFile,
    pub layout: Layout,
}

/// Where the next update frame of a loaded file goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layout {
    /// A version 1 JSON file, which is rewritten in version 2 on its next
    /// write.
    Snapshot,
    Log {
        /// Update frames after the checkpoint.
        updates: usize,
        /// Length of the complete frames; the next frame starts here.
        end: u64,
    },
}

/// The zeros written after a checkpoint for the update frames that follow
/// it before the next rewrite. Appends then overwrite file data in place
/// instead of growing the file, so syncing one does not also commit a new
/// file size; readers already treat a tail of zeros as the end of the log.
pub(crate) fn reserved_tail(db: &DatabaseFile) -> usize {
    CHECKPOINT_EVERY * (FRAME_HEADER_LEN + update_len(db.definition.data_sources.len()))
}

/// A version 2 file holding `db` as its only frame.
pub(crate) fn encode_checkpoint(db: &DatabaseFile) -> Result<Vec<u8>, StoreError> {
    let count = |value: usize| u64::try_from(value).map_err(|_| too_large());
    let definition = &db.definition;
    let mut out = Vec::new();
    out.extend_from_slice(&db.version.to_le_bytes());
    out.extend_from_slice(&definition.step.to_le_bytes());
    out.extend_from_slice(&definition.start.to_le_bytes());
    out.extend_from_slice(&db.last_update.to_le_bytes());
    let sources = u32::try_from(definition.data_sources.len()).map_err(|_| too_large())?;
    out.extend_from_slice(&sources.to_le_bytes());
    for ((source, state), &reading) in definition
        .data_sources
        .iter()
        .zip(&db.steps)
        .zip(&db.readings)
    {
        let name = u8::try_from(source.name.len()).map_err(|_| too_large())?;
        out.push(name);
        out.extend_from_slice(source.name.as_bytes());
        out.push(match source.kind {
            DataSourceKind::Gauge => GAUGE,
            DataSourceKind::Counter => COUNTER,
            DataSourceKind::Derive => DERIVE,
            DataSourceKind::Absolute => ABSOLUTE,
        });
        out.extend_from_slice(&source.heartbeat.to_le_bytes());
        push_value(&mut out, source.min);
        push_value(&mut out, source.max);
        out.extend_from_slice(&state.unknown_seconds.to_le_bytes());
        push_value(&mut out, state.value);
        push_value(&mut out, reading);
    }
    let archives = u32::try_from(definition.archives.len()).map_err(|_| too_large())?;
    out.extend_from_slice(&archives.to_le_bytes());
    for (archive, state) in definition.archives.iter().zip(&db.archives) {
        out.push(match archive.consolidation {
            Consolidation::Average => AVERAGE,
            Consolidation::Min => MIN,
            Consolidation::Max => MAX,
            Consolidation::Last => LAST,
        });
        out.extend_from_slice(&archive.steps_per_row.to_le_bytes());
        out.extend_from_slice(&count(archive.rows)?.to_le_bytes());
        out.extend_from_slice(&archive.xff.to_le_bytes());
        for accumulator in &state.accumulators {
            out.extend_from_slice(&accumulator.unknown_pdps.to_le_bytes());
            push_value(&mut out, accumulator.value);
        }
        out.extend_from_slice(&count(state.timestamps.len())?.to_le_bytes());
        for (timestamp, values) in state.rows() {
            out.extend_from_slice(&timestamp.to_le_bytes());
            for &value in values {
                push_value(&mut out, value);
            }
        }
    }
    let mut bytes = Vec::with_capacity(HEADER_LEN + FRAME_HEADER_LEN + out.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&LOG_VERSION.to_le_bytes());
    push_frame(&mut bytes, CHECKPOINT, &out)?;
    Ok(bytes)
}

fn too_large() -> StoreError {
    StoreError::InvalidConfig("database state exceeds the native format".into())
}

fn push_value(out: &mut Vec<u8>, value: Option<f64>) {
    out.push(u8::from(value.is_some()));
    out.extend_from_slice(&value.unwrap_or(0.0).to_le_bytes());
}

/// Reads a checkpoint payload front to back; every read past the end is
/// damage.
struct Cursor<'a> {
    rest: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], StoreError> {
        let (taken, rest) = self
            .rest
            .split_at_checked(len)
            .ok_or_else(|| corrupt("checkpoint is too short"))?;
        self.rest = rest;
        Ok(taken)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], StoreError> {
        Ok(self.take(N)?.try_into().expect("N bytes"))
    }

    fn u8(&mut self) -> Result<u8, StoreError> {
        Ok(self.array::<1>()?[0])
    }

    fn u32(&mut self) -> Result<u32, StoreError> {
        self.array().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Result<u64, StoreError> {
        self.array().map(u64::from_le_bytes)
    }

    fn i64(&mut self) -> Result<i64, StoreError> {
        self.array().map(i64::from_le_bytes)
    }

    fn f64(&mut self) -> Result<f64, StoreError> {
        self.array().map(f64::from_le_bytes)
    }

    fn size(&mut self) -> Result<usize, StoreError> {
        usize::try_from(self.u64()?).map_err(|_| corrupt("checkpoint size exceeds this host"))
    }

    fn value(&mut self) -> Result<Option<f64>, StoreError> {
        decode_value(&self.array::<VALUE_LEN>()?)
    }

    /// `count` items of at least `each` bytes must fit in what is left, so
    /// a damaged count is reported instead of reserving memory for it.
    fn fits(&self, count: usize, each: usize) -> Result<(), StoreError> {
        match count.checked_mul(each) {
            Some(bytes) if bytes <= self.rest.len() => Ok(()),
            _ => Err(corrupt("checkpoint count exceeds its length")),
        }
    }
}

fn decode_value(bytes: &[u8; VALUE_LEN]) -> Result<Option<f64>, StoreError> {
    let value = f64::from_le_bytes(bytes[1..].try_into().expect("eight bytes"));
    match bytes[0] {
        0 if value.to_bits() == 0 => Ok(None),
        1 => Ok(Some(value)),
        _ => Err(corrupt("invalid value")),
    }
}

fn decode_checkpoint(payload: &[u8]) -> Result<DatabaseFile, StoreError> {
    let mut cursor = Cursor { rest: payload };
    let version = cursor.u32()?;
    let step = cursor.u64()?;
    let start = cursor.i64()?;
    let last_update = cursor.i64()?;
    let source_count = cursor.u32()? as usize;
    // A name byte, a kind byte, the heartbeat, two bounds, the unknown
    // seconds, the step value and the last reading.
    cursor.fits(source_count, 1 + 1 + 8 + 2 * VALUE_LEN + 8 + 2 * VALUE_LEN)?;
    let mut data_sources = Vec::with_capacity(source_count);
    let mut steps = Vec::with_capacity(source_count);
    let mut readings = Vec::with_capacity(source_count);
    for _ in 0..source_count {
        let name_len = cursor.u8()? as usize;
        let name = std::str::from_utf8(cursor.take(name_len)?)
            .map_err(|_| corrupt("data source name is not UTF-8"))?
            .to_owned();
        let kind = match cursor.u8()? {
            GAUGE => DataSourceKind::Gauge,
            COUNTER => DataSourceKind::Counter,
            DERIVE => DataSourceKind::Derive,
            ABSOLUTE => DataSourceKind::Absolute,
            _ => return Err(corrupt("unknown data source kind")),
        };
        data_sources.push(DataSourceDefinition {
            name,
            kind,
            heartbeat: cursor.u64()?,
            min: cursor.value()?,
            max: cursor.value()?,
        });
        steps.push(StepState {
            unknown_seconds: cursor.u64()?,
            value: cursor.value()?,
        });
        readings.push(cursor.value()?);
    }
    let archive_count = cursor.u32()? as usize;
    // The archive fields, an accumulator per source, and the row count.
    let accumulators_len = source_count
        .checked_mul(8 + VALUE_LEN)
        .ok_or_else(|| corrupt("checkpoint count exceeds its length"))?;
    cursor.fits(archive_count, 1 + 8 + 8 + 8 + accumulators_len + 8)?;
    let mut archives = Vec::with_capacity(archive_count);
    let mut states = Vec::with_capacity(archive_count);
    for _ in 0..archive_count {
        let consolidation = match cursor.u8()? {
            AVERAGE => Consolidation::Average,
            MIN => Consolidation::Min,
            MAX => Consolidation::Max,
            LAST => Consolidation::Last,
            _ => return Err(corrupt("unknown consolidation function")),
        };
        archives.push(ArchiveDefinition {
            consolidation,
            steps_per_row: cursor.u64()?,
            rows: cursor.size()?,
            xff: cursor.f64()?,
        });
        let accumulators = (0..source_count)
            .map(|_| {
                Ok(Accumulator {
                    unknown_pdps: cursor.u64()?,
                    value: cursor.value()?,
                })
            })
            .collect::<Result<_, StoreError>>()?;
        let row_count = cursor.size()?;
        let row_len = source_count
            .checked_mul(VALUE_LEN)
            .and_then(|len| len.checked_add(8))
            .ok_or_else(|| corrupt("checkpoint count exceeds its length"))?;
        cursor.fits(row_count, row_len)?;
        let mut timestamps = Vec::with_capacity(row_count);
        let mut values = Vec::with_capacity(row_count * source_count);
        for _ in 0..row_count {
            timestamps.push(cursor.i64()?);
            for _ in 0..source_count {
                values.push(cursor.value()?);
            }
        }
        states.push(ArchiveState {
            accumulators,
            timestamps,
            values,
        });
    }
    if !cursor.rest.is_empty() {
        return Err(corrupt("checkpoint has trailing bytes"));
    }
    validate_snapshot(DatabaseFile {
        version,
        definition: DatabaseDefinition {
            step,
            start,
            data_sources,
            archives,
        },
        last_update,
        steps,
        readings,
        archives: states,
    })
}

/// The frame recording one accepted update.
pub(crate) fn encode_update(
    timestamp: i64,
    readings: &[Option<f64>],
) -> Result<Vec<u8>, StoreError> {
    let mut payload = Vec::with_capacity(update_len(readings.len()));
    payload.extend_from_slice(&timestamp.to_le_bytes());
    for &reading in readings {
        push_value(&mut payload, reading);
    }
    let mut bytes = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
    push_frame(&mut bytes, UPDATE, &payload)?;
    Ok(bytes)
}

/// The payload length of an update frame for `sources` data sources.
fn update_len(sources: usize) -> usize {
    8 + sources * VALUE_LEN
}

/// An update frame's timestamp, with its readings decoded into `readings`.
fn decode_update(payload: &[u8], readings: &mut Vec<Option<f64>>) -> Result<i64, StoreError> {
    let timestamp = i64::from_le_bytes(payload[..8].try_into().expect("eight bytes"));
    readings.clear();
    for value in payload[8..].as_chunks::<VALUE_LEN>().0 {
        readings.push(decode_value(value)?);
    }
    Ok(timestamp)
}

fn push_frame(out: &mut Vec<u8>, kind: u8, payload: &[u8]) -> Result<(), StoreError> {
    let length = u32::try_from(payload.len())
        .map_err(|_| StoreError::InvalidConfig("database state exceeds the frame size".into()))?;
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(&frame_crc(kind, payload).to_le_bytes());
    out.push(kind);
    out.extend_from_slice(payload);
    Ok(())
}

fn frame_crc(kind: u8, payload: &[u8]) -> u32 {
    !crc32c_extend(crc32c_extend(!0, &[kind]), payload)
}

/// Read either version, replaying a log's updates onto its checkpoint.
pub(crate) fn decode(bytes: &[u8]) -> Result<Loaded, StoreError> {
    let Some(rest) = bytes.strip_prefix(MAGIC.as_slice()) else {
        return Ok(Loaded {
            db: decode_snapshot(bytes)?,
            layout: Layout::Snapshot,
        });
    };
    let version = rest.get(..4).ok_or_else(|| corrupt("truncated header"))?;
    let version = u32::from_le_bytes(version.try_into().expect("four bytes"));
    if version != LOG_VERSION {
        return Err(StoreError::FormatVersion(version));
    }
    let (kind, payload, mut at) =
        checkpoint_frame(bytes).ok_or_else(|| corrupt("missing or damaged checkpoint"))?;
    if kind != CHECKPOINT {
        return Err(corrupt("first frame is not a checkpoint"));
    }
    let mut db = decode_checkpoint(payload)?;
    let payload_len = update_len(db.definition.data_sources.len());
    let mut updates = 0;
    let mut readings = Vec::new();
    let mut scratch = Scratch::default();
    while let Some(payload) = update_frame(&bytes[at..], payload_len)? {
        let timestamp = decode_update(payload, &mut readings)?;
        apply_update_with(&mut db, timestamp, &readings, &mut scratch)?;
        at += FRAME_HEADER_LEN + payload_len;
        updates += 1;
    }
    Ok(Loaded {
        db,
        layout: Layout::Log {
            updates,
            end: at as u64,
        },
    })
}

/// The checkpoint frame after the header, and where the frame after it
/// starts. A checkpoint is only ever published complete, by rename, so an
/// incomplete or failing one is damage, never a torn append.
fn checkpoint_frame(bytes: &[u8]) -> Option<(u8, &[u8], usize)> {
    let header = bytes.get(HEADER_LEN..HEADER_LEN + FRAME_HEADER_LEN)?;
    let length = u32::from_le_bytes(header[..4].try_into().expect("four bytes")) as usize;
    let crc = u32::from_le_bytes(header[4..8].try_into().expect("four bytes"));
    let kind = header[8];
    let start = HEADER_LEN + FRAME_HEADER_LEN;
    let payload = bytes.get(start..start.checked_add(length)?)?;
    (frame_crc(kind, payload) == crc).then_some((kind, payload, start + length))
}

/// The payload of the update frame at the start of `rest`, or `None` at the
/// end of the log.
///
/// Only update frames, which in one file all have the same length, are
/// appended, and only one is unacknowledged at a time. So the log ends at
/// the end of the file, or at one failing frame followed by nothing but
/// zeros: the reserved tail ([`reserved_tail`]), or the zeros some
/// filesystems leave for an append whose data never reached the disk. Every
/// valid frame has a nonzero kind byte, so no acknowledged frame can hide in
/// those zeros. Anything else that fails to parse, including a damaged
/// length that would run past the end of the file, is damage to
/// acknowledged frames and is reported rather than treated as the end of
/// the log.
fn update_frame(rest: &[u8], payload_len: usize) -> Result<Option<&[u8]>, StoreError> {
    if rest.is_empty() {
        return Ok(None);
    }
    let frame_len = FRAME_HEADER_LEN + payload_len;
    let complete = rest.get(..frame_len).filter(|frame| {
        let length = u32::from_le_bytes(frame[..4].try_into().expect("four bytes"));
        let crc = u32::from_le_bytes(frame[4..8].try_into().expect("four bytes"));
        length as usize == payload_len
            && frame[8] == UPDATE
            && frame_crc(UPDATE, &frame[FRAME_HEADER_LEN..]) == crc
    });
    if let Some(frame) = complete {
        return Ok(Some(&frame[FRAME_HEADER_LEN..]));
    }
    if rest.get(frame_len..).is_none_or(all_zero) {
        return Ok(None);
    }
    Err(corrupt("damaged frame before the end of the log"))
}

/// Whether every byte is zero. Every read checks the zeros reserved after
/// the last frame, so this folds without branching, which vectorizes,
/// instead of stopping at the first nonzero byte.
fn all_zero(bytes: &[u8]) -> bool {
    bytes.iter().fold(0, |any, &byte| any | byte) == 0
}

fn corrupt(detail: &str) -> StoreError {
    StoreError::InvalidConfig(format!("corrupt database log: {detail}"))
}

/// CRC-32C (Castagnoli, reflected polynomial 0x82F63B78) tables for
/// slicing by eight: `TABLES[0]` advances the register by one byte, and
/// `TABLES[k]` by a byte followed by `k` zero bytes, so eight lookups
/// advance it by eight bytes at once.
const TABLES: [[u32; 256]; 8] = {
    let mut tables = [[0u32; 256]; 8];
    let mut index = 0;
    while index < 256 {
        let mut crc = index as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0x82F6_3B78
            } else {
                crc >> 1
            };
            bit += 1;
        }
        tables[0][index] = crc;
        index += 1;
    }
    let mut slice = 1;
    while slice < 8 {
        let mut index = 0;
        while index < 256 {
            let previous = tables[slice - 1][index];
            tables[slice][index] = (previous >> 8) ^ tables[0][(previous & 0xFF) as usize];
            index += 1;
        }
        slice += 1;
    }
    tables
};

/// Continue a CRC-32C over `bytes` from an uninverted register value.
fn crc32c_extend(mut crc: u32, bytes: &[u8]) -> u32 {
    let (chunks, rest) = bytes.as_chunks::<8>();
    for chunk in chunks {
        let low = crc ^ u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let high = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        crc = TABLES[7][(low & 0xFF) as usize]
            ^ TABLES[6][((low >> 8) & 0xFF) as usize]
            ^ TABLES[5][((low >> 16) & 0xFF) as usize]
            ^ TABLES[4][(low >> 24) as usize]
            ^ TABLES[3][(high & 0xFF) as usize]
            ^ TABLES[2][((high >> 8) & 0xFF) as usize]
            ^ TABLES[1][((high >> 16) & 0xFF) as usize]
            ^ TABLES[0][(high >> 24) as usize];
    }
    for &byte in rest {
        crc = TABLES[0][((crc ^ u32::from(byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_source::apply_update;
    use crate::definition::new_database;
    use crate::import_export::encode_snapshot;

    fn crc32c(bytes: &[u8]) -> u32 {
        !crc32c_extend(!0, bytes)
    }

    const START: i64 = 1_700_000_000;

    /// Two bounded data sources and two archives, so every field of the
    /// layout is exercised.
    fn database() -> DatabaseFile {
        new_database(DatabaseDefinition {
            step: 10,
            start: START,
            data_sources: vec![
                DataSourceDefinition {
                    name: "in".into(),
                    kind: DataSourceKind::Gauge,
                    heartbeat: 25,
                    min: Some(-5.0),
                    max: None,
                },
                DataSourceDefinition {
                    name: "out_2".into(),
                    kind: DataSourceKind::Gauge,
                    heartbeat: 25,
                    min: None,
                    max: Some(1e6),
                },
            ],
            archives: vec![
                ArchiveDefinition {
                    consolidation: Consolidation::Average,
                    steps_per_row: 1,
                    rows: 6,
                    xff: 0.5,
                },
                ArchiveDefinition {
                    consolidation: Consolidation::Average,
                    steps_per_row: 3,
                    rows: 4,
                    xff: 0.25,
                },
            ],
        })
    }

    type Reading = (i64, [Option<f64>; 2]);

    fn update(offset: i64, value: f64) -> Reading {
        (START + offset, [Some(value), None])
    }

    fn log_with(updates: &[Reading]) -> Vec<u8> {
        let mut bytes = encode_checkpoint(&database()).unwrap();
        for (timestamp, readings) in updates {
            bytes.extend(encode_update(*timestamp, readings).unwrap());
        }
        bytes
    }

    fn applied(updates: &[Reading]) -> DatabaseFile {
        let mut db = database();
        for (timestamp, readings) in updates {
            apply_update(&mut db, *timestamp, readings).unwrap();
        }
        db
    }

    const UPDATE_FRAME: usize = FRAME_HEADER_LEN + 8 + 2 * VALUE_LEN;

    #[test]
    fn sliced_crc32c_matches_one_byte_at_a_time() {
        fn bytewise(bytes: &[u8]) -> u32 {
            let mut crc = !0u32;
            for &byte in bytes {
                crc = TABLES[0][((crc ^ u32::from(byte)) & 0xFF) as usize] ^ (crc >> 8);
            }
            !crc
        }
        let data: Vec<u8> = (0u32..300)
            .map(|index| (index.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        for start in 0..9 {
            for end in start..data.len() {
                assert_eq!(crc32c(&data[start..end]), bytewise(&data[start..end]));
            }
        }
    }

    #[test]
    fn crc32c_known_answers() {
        // Check values from RFC 3720 appendix B.4 and the common
        // "123456789" check string.
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
        assert_eq!(crc32c(&[0; 32]), 0x8A91_36AA);
        assert_eq!(crc32c(&[0xFF; 32]), 0x62A8_AB43);
        let ascending: Vec<u8> = (0..32).collect();
        assert_eq!(crc32c(&ascending), 0x46DD_794E);
        assert_eq!(crc32c(b""), 0);
    }

    #[test]
    fn header_layout_is_stable() {
        let bytes = encode_checkpoint(&database()).unwrap();
        assert_eq!(&bytes[..8], b"RONDILOG");
        assert_eq!(&bytes[8..12], &2u32.to_le_bytes());
        let length = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        assert_eq!(bytes[20], CHECKPOINT);
        assert_eq!(bytes.len(), HEADER_LEN + FRAME_HEADER_LEN + length);
        let payload = &bytes[21..];
        assert_eq!(
            u32::from_le_bytes(bytes[16..20].try_into().unwrap()),
            frame_crc(CHECKPOINT, payload)
        );
        assert_eq!(&payload[..4], &2u32.to_le_bytes());
        assert_eq!(&payload[4..12], &10u64.to_le_bytes());
        assert_eq!(&payload[28..32], &2u32.to_le_bytes());
        assert_eq!(payload[32], 2);
        assert_eq!(&payload[33..35], b"in");
        assert_eq!(payload[35], GAUGE);
        let frame = encode_update(START + 5, &[Some(1.5), None]).unwrap();
        assert_eq!(frame.len(), UPDATE_FRAME);
        assert_eq!(&frame[9..17], &(START + 5).to_le_bytes());
        assert_eq!(
            &frame[17..26],
            &[&[1u8][..], &1.5f64.to_le_bytes()].concat()[..]
        );
        assert_eq!(&frame[26..35], &[0u8; 9]);
    }

    #[test]
    fn replay_matches_applying_each_update() {
        let updates = [
            update(5, 1.0),
            update(12, 4.0),
            (START + 31, [None, Some(2.5)]),
        ];
        let loaded = decode(&log_with(&updates)).unwrap();
        assert_eq!(loaded.db, applied(&updates));
        let length = log_with(&updates).len() as u64;
        assert_eq!(
            loaded.layout,
            Layout::Log {
                updates: 3,
                end: length
            }
        );
    }

    #[test]
    fn checkpoints_round_trip_every_field() {
        let updates = [
            update(12, 3.0),
            (START + 25, [Some(-1.25), Some(7.0)]),
            (START + 40, [None, Some(1.5e300)]),
            (START + 93, [Some(0.5), None]),
            (START + 95, [Some(1.0), Some(2.0)]),
        ];
        let db = applied(&updates);
        assert!(db.archives[0].values.contains(&None));
        assert!(!db.archives[1].timestamps.is_empty());
        assert!(
            db.archives[1]
                .accumulators
                .iter()
                .any(|a| a.value.is_some())
        );
        assert!(db.steps.iter().any(|state| state.value.is_some()));
        let loaded = decode(&encode_checkpoint(&db).unwrap()).unwrap();
        assert_eq!(loaded.db, db);
        assert_eq!(
            loaded.layout,
            Layout::Log {
                updates: 0,
                end: encode_checkpoint(&db).unwrap().len() as u64
            }
        );
    }

    #[test]
    fn every_consolidation_function_round_trips() {
        let mut db = database();
        let functions = [
            Consolidation::Average,
            Consolidation::Min,
            Consolidation::Max,
            Consolidation::Last,
        ];
        db.definition.archives = functions
            .iter()
            .map(|&consolidation| ArchiveDefinition {
                consolidation,
                steps_per_row: 3,
                rows: 4,
                xff: 0.5,
            })
            .collect();
        db = new_database(db.definition);
        // The last update ends a row (rows end at START + 10 + 30k), so the
        // MIN and MAX accumulators hold their reset infinities.
        for (offset, readings) in [(12, [Some(3.0), None]), (40, [Some(-1.0), Some(4.0)])] {
            apply_update(&mut db, START + offset, &readings).unwrap();
        }
        let values: Vec<_> = db
            .archives
            .iter()
            .map(|state| state.accumulators[1].value)
            .collect();
        assert!(values.contains(&Some(f64::INFINITY)) && values.contains(&Some(f64::NEG_INFINITY)));
        let bytes = encode_checkpoint(&db).unwrap();
        assert_eq!(decode(&bytes).unwrap().db, db);
        let codes: Vec<_> = functions
            .iter()
            .map(|&consolidation| {
                let mut one = db.clone();
                one.definition.archives.truncate(1);
                one.archives.truncate(1);
                one.definition.archives[0].consolidation = consolidation;
                encode_checkpoint(&one).unwrap()
            })
            .collect();
        for (index, code) in codes.iter().enumerate() {
            assert!(codes[index + 1..].iter().all(|other| other != code));
        }
    }

    #[test]
    fn version_one_snapshots_still_read() {
        let mut db = new_database(
            crate::format::DatabaseConfig {
                step: 10,
                heartbeat: 25,
                rows: 6,
                start: START,
            }
            .into(),
        );
        apply_update(&mut db, START + 12, &[Some(3.0)]).unwrap();
        let loaded = decode(&encode_snapshot(&db).unwrap()).unwrap();
        assert_eq!(loaded.layout, Layout::Snapshot);
        // Version 1 holds no kept reading (NS-17).
        db.readings = vec![None];
        assert_eq!(loaded.db, db);
    }

    #[test]
    fn unknown_log_versions_are_rejected() {
        let mut bytes = log_with(&[]);
        bytes[8..12].copy_from_slice(&3u32.to_le_bytes());
        assert!(matches!(decode(&bytes), Err(StoreError::FormatVersion(3))));
    }

    #[test]
    fn every_torn_tail_reads_as_the_acknowledged_prefix() {
        let acknowledged = [update(5, 1.0), update(12, 4.0)];
        let complete = log_with(&acknowledged);
        let frame = encode_update(START + 31, &[Some(2.5), Some(1.0)]).unwrap();
        for cut in 0..frame.len() {
            let mut bytes = complete.clone();
            bytes.extend_from_slice(&frame[..cut]);
            let loaded = decode(&bytes).unwrap();
            assert_eq!(loaded.db, applied(&acknowledged));
            assert_eq!(
                loaded.layout,
                Layout::Log {
                    updates: 2,
                    end: complete.len() as u64
                },
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn a_damaged_or_zeroed_last_frame_is_a_torn_tail() {
        let acknowledged = [update(5, 1.0)];
        let complete = log_with(&acknowledged);
        let frame = encode_update(START + 12, &[Some(4.0), None]).unwrap();
        for position in 0..frame.len() {
            let mut damaged = frame.clone();
            damaged[position] ^= 0x40;
            let mut bytes = complete.clone();
            bytes.extend_from_slice(&damaged);
            assert_eq!(
                decode(&bytes).unwrap().db,
                applied(&acknowledged),
                "{position}"
            );
        }
        let mut bytes = complete.clone();
        bytes.extend(std::iter::repeat_n(0, 4096));
        assert_eq!(
            decode(&bytes).unwrap().layout,
            Layout::Log {
                updates: 1,
                end: complete.len() as u64
            }
        );
    }

    #[test]
    fn a_torn_frame_over_reserved_zeros_is_a_torn_tail() {
        let acknowledged = [update(5, 1.0)];
        let complete = log_with(&acknowledged);
        let frame = encode_update(START + 12, &[Some(4.0), None]).unwrap();
        let reserved = complete.len() + 3 * frame.len();
        for cut in 0..frame.len() {
            let mut bytes = complete.clone();
            bytes.extend_from_slice(&frame[..cut]);
            bytes.resize(reserved, 0);
            // The frame ends with an unknown value, which is all zeros, so
            // once only zeros are missing the zeros complete it.
            let whole = frame[cut..].iter().all(|&byte| byte == 0);
            let (updates, end) = if whole {
                (2, complete.len() + frame.len())
            } else {
                (1, complete.len())
            };
            assert_eq!(
                decode(&bytes).unwrap().layout,
                Layout::Log {
                    updates,
                    end: end as u64
                },
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn a_failing_frame_followed_by_anything_but_zeros_is_reported() {
        let complete = log_with(&[update(5, 1.0)]);
        let frame = encode_update(START + 12, &[Some(4.0), None]).unwrap();
        let later = encode_update(START + 31, &[Some(2.5), Some(1.0)]).unwrap();
        // A torn frame, zeros, and then a valid frame: only one frame is
        // ever unacknowledged, so the later frame means damage.
        let mut bytes = complete.clone();
        bytes.extend_from_slice(&frame[..frame.len() / 2]);
        bytes.resize(complete.len() + 2 * frame.len(), 0);
        bytes.extend_from_slice(&later);
        assert!(matches!(
            decode(&bytes),
            Err(StoreError::InvalidConfig(message)) if message.contains("damaged")
        ));
        // A single stray byte after the failing frame is enough.
        let mut bytes = complete.clone();
        bytes.extend_from_slice(&frame[..frame.len() - 1]);
        bytes.push(0);
        bytes.extend(std::iter::repeat_n(0, 64));
        bytes.push(1);
        assert!(decode(&bytes).is_err());
    }

    #[test]
    fn damage_before_the_last_frame_is_reported() {
        let mut bytes = log_with(&[update(5, 1.0), update(12, 4.0)]);
        let first_update = encode_checkpoint(&database()).unwrap().len();
        bytes[first_update + FRAME_HEADER_LEN + 2] ^= 0x01;
        assert!(matches!(
            decode(&bytes),
            Err(StoreError::InvalidConfig(message)) if message.contains("damaged")
        ));
    }

    #[test]
    fn a_damaged_length_never_hides_later_frames() {
        let updates = [update(5, 1.0), update(12, 4.0), update(31, 2.5)];
        let checkpoint = encode_checkpoint(&database()).unwrap().len();
        let clean = log_with(&updates);
        for byte in 0..4 {
            for flip in [0x01u8, 0x40, 0x80] {
                let mut bytes = clean.clone();
                bytes[checkpoint + byte] ^= flip;
                assert!(
                    matches!(
                        decode(&bytes),
                        Err(StoreError::InvalidConfig(message)) if message.contains("damaged")
                    ),
                    "length byte {byte} flipped by {flip:#x}"
                );
            }
        }
        let mut bytes = clean.clone();
        bytes[checkpoint + 8] = CHECKPOINT;
        assert!(decode(&bytes).is_err());
    }

    #[test]
    fn a_damaged_checkpoint_is_never_a_torn_tail() {
        let clean = log_with(&[update(5, 1.0)]);
        for position in [12, 13, 15, 16, 20, 21, 40] {
            let mut bytes = clean.clone();
            bytes[position] ^= 0x40;
            assert!(decode(&bytes).is_err(), "byte {position}");
        }
        let checkpoint = encode_checkpoint(&database()).unwrap();
        for cut in HEADER_LEN..checkpoint.len() {
            assert!(decode(&checkpoint[..cut]).is_err(), "cut at {cut}");
        }
    }

    /// Re-frame a checkpoint payload so only its contents are wrong.
    fn reframed(payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::from(MAGIC.as_slice());
        bytes.extend_from_slice(&LOG_VERSION.to_le_bytes());
        push_frame(&mut bytes, CHECKPOINT, payload).unwrap();
        bytes
    }

    #[test]
    fn checkpoint_contents_are_validated() {
        let db = applied(&[update(40, 2.0)]);
        let bytes = encode_checkpoint(&db).unwrap();
        let payload = &bytes[HEADER_LEN + FRAME_HEADER_LEN..];
        assert!(decode(&reframed(payload)).is_ok());
        let edit = |at: usize, with: &[u8]| {
            let mut damaged = payload.to_vec();
            damaged[at..at + with.len()].copy_from_slice(with);
            decode(&reframed(&damaged))
        };
        // Source count, larger and far too large to allocate.
        assert!(edit(28, &3u32.to_le_bytes()).is_err());
        assert!(edit(28, &u32::MAX.to_le_bytes()).is_err());
        // The row count of the archive, which ends the payload.
        let last = db.archives.last().unwrap();
        let rows = last.timestamps.len() as u64;
        assert!(rows > 0);
        let rows_at = payload.len() - rows as usize * (8 + 2 * VALUE_LEN) - 8;
        assert_eq!(&payload[rows_at..rows_at + 8], &rows.to_le_bytes());
        // The last archive's second accumulator, just before its row count:
        // an infinite value, and more unknown steps than its row has seen.
        let accumulator_at = rows_at - (8 + VALUE_LEN);
        let infinite = [&[1u8][..], &f64::INFINITY.to_le_bytes()].concat();
        assert!(edit(accumulator_at + 8, &infinite).is_err());
        assert!(edit(accumulator_at, &3u64.to_le_bytes()).is_err());
        for count in [rows + 1, rows - 1, 1 << 50, u64::MAX] {
            assert!(
                edit(rows_at, &count.to_le_bytes()).is_err(),
                "row count {count}"
            );
        }
        // Truncated, trailing bytes, and the same invariants as a snapshot:
        // zero step, a different snapshot version, an invalid kind, an
        // invalid value flag, a bad name.
        assert!(decode(&reframed(&payload[..payload.len() - 1])).is_err());
        assert!(decode(&reframed(&[payload, &[0]].concat())).is_err());
        assert!(edit(4, &0u64.to_le_bytes()).is_err());
        assert!(matches!(
            edit(0, &1u32.to_le_bytes()),
            Err(StoreError::FormatVersion(1))
        ));
        assert!(edit(35, &[9]).is_err());
        assert!(edit(36 + 8, &[2]).is_err());
        // The first source's absent maximum: flag 0 at 53, with nonzero bits.
        assert_eq!(payload[53], 0);
        assert!(edit(54, &[1]).is_err());
        assert!(edit(33, b"i-").is_err());
    }

    #[test]
    fn a_checkpoint_is_required_first() {
        let mut bytes = Vec::from(MAGIC.as_slice());
        bytes.extend_from_slice(&LOG_VERSION.to_le_bytes());
        assert!(decode(&bytes).is_err());
        bytes.extend(encode_update(START + 5, &[Some(1.0), None]).unwrap());
        assert!(decode(&bytes).is_err());
    }
}
