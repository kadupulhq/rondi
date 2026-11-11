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
//! Integers are little-endian:
//!
//! ```text
//! checkpoint = snapshot_version u32  step u64  heartbeat u64  rows u64
//!              start i64  last_update i64  bucket_start i64
//!              known_seconds u64  weighted_sum f64  point_count u64
//!              sample{point_count}   (the retained points, oldest first)
//! update     = sample
//! sample     = timestamp i64  known u8  value f64       17 bytes
//!              known is 0 for an unknown value, whose value bits are 0
//! ```
//!
//! The checkpoint holds the same fields as the JSON snapshot that
//! [`crate::Store::export_snapshot`] returns, and both are checked against
//! the same invariants when read.
//!
//! The checkpoint is only published whole, by renaming a synced file, so a
//! damaged checkpoint is always reported. Update frames are appended one at
//! a time and acknowledged only after the data sync, so a crash can leave
//! at most one unacknowledged update frame at the end. Readers ignore a
//! failing last update frame, a shorter remainder, or a tail of zeros, and
//! the next append overwrites it. Any other frame that fails to parse,
//! including one whose length was damaged, is damage to acknowledged data
//! and is reported, never skipped.
#![forbid(unsafe_code)]

use crate::data_source::apply_gauge_update;
use crate::format::{ArchivePoint, DatabaseConfig, DatabaseFile, Update};
use crate::import_export::{decode_snapshot, validate_snapshot};
use crate::storage::StoreError;

pub(crate) const MAGIC: &[u8; 8] = b"RONDILOG";
pub(crate) const LOG_VERSION: u32 = 2;
const HEADER_LEN: usize = 12;
const FRAME_HEADER_LEN: usize = 9;
const UPDATE_LEN: usize = SAMPLE_LEN;
const SAMPLE_LEN: usize = 17;
const CHECKPOINT_FIXED_LEN: usize = 4 + 9 * 8;
const UPDATE_FRAME_LEN: usize = FRAME_HEADER_LEN + UPDATE_LEN;
const CHECKPOINT: u8 = 1;
const UPDATE: u8 = 2;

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

/// A version 2 file holding `db` as its only frame.
pub(crate) fn encode_checkpoint(db: &DatabaseFile) -> Result<Vec<u8>, StoreError> {
    let words = |value: usize| {
        u64::try_from(value).map_err(|_| corrupt("database size exceeds the format"))
    };
    let mut payload = Vec::with_capacity(CHECKPOINT_FIXED_LEN + db.points.len() * SAMPLE_LEN);
    payload.extend_from_slice(&db.version.to_le_bytes());
    for word in [
        db.config.step,
        db.config.heartbeat,
        words(db.config.rows)?,
        db.config.start as u64,
        db.last_update as u64,
        db.bucket_start as u64,
        db.known_seconds,
        db.weighted_sum.to_bits(),
        words(db.points.len())?,
    ] {
        payload.extend_from_slice(&word.to_le_bytes());
    }
    for point in &db.points {
        payload.extend_from_slice(&encode_sample(point.timestamp, point.value));
    }
    let mut bytes = Vec::with_capacity(HEADER_LEN + FRAME_HEADER_LEN + payload.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&LOG_VERSION.to_le_bytes());
    push_frame(&mut bytes, CHECKPOINT, &payload)?;
    Ok(bytes)
}

fn decode_checkpoint(payload: &[u8]) -> Result<DatabaseFile, StoreError> {
    let (fixed, samples) = payload
        .split_at_checked(CHECKPOINT_FIXED_LEN)
        .ok_or_else(|| corrupt("checkpoint is too short"))?;
    let version = u32::from_le_bytes(fixed[..4].try_into().expect("four bytes"));
    let word = |index: usize| {
        let at = 4 + index * 8;
        u64::from_le_bytes(fixed[at..at + 8].try_into().expect("eight bytes"))
    };
    let size = |index: usize| {
        usize::try_from(word(index)).map_err(|_| corrupt("checkpoint size exceeds this host"))
    };
    let count = size(8)?;
    // The count must account for exactly the rest of the payload, so a
    // damaged count or length is reported rather than misread.
    if count.checked_mul(SAMPLE_LEN) != Some(samples.len()) {
        return Err(corrupt("checkpoint point count does not match its length"));
    }
    let points = samples
        .as_chunks::<SAMPLE_LEN>()
        .0
        .iter()
        .map(|sample| {
            let (timestamp, value) = decode_sample(sample)?;
            Ok(ArchivePoint { timestamp, value })
        })
        .collect::<Result<Vec<_>, StoreError>>()?;
    validate_snapshot(DatabaseFile {
        version,
        config: DatabaseConfig {
            step: word(0),
            heartbeat: word(1),
            rows: size(2)?,
            start: word(3) as i64,
        },
        last_update: word(4) as i64,
        bucket_start: word(5) as i64,
        known_seconds: word(6),
        weighted_sum: f64::from_bits(word(7)),
        points,
    })
}

/// The frame recording one accepted update.
pub(crate) fn encode_update(update: &Update) -> Result<Vec<u8>, StoreError> {
    let mut bytes = Vec::with_capacity(FRAME_HEADER_LEN + UPDATE_LEN);
    push_frame(
        &mut bytes,
        UPDATE,
        &encode_sample(update.timestamp, update.value),
    )?;
    Ok(bytes)
}

fn decode_update(payload: &[u8]) -> Result<Update, StoreError> {
    let payload: &[u8; UPDATE_LEN] = payload
        .try_into()
        .map_err(|_| corrupt("update frame has the wrong length"))?;
    let (timestamp, value) = decode_sample(payload)?;
    Ok(Update { timestamp, value })
}

fn encode_sample(timestamp: i64, value: Option<f64>) -> [u8; SAMPLE_LEN] {
    let mut sample = [0u8; SAMPLE_LEN];
    sample[..8].copy_from_slice(&timestamp.to_le_bytes());
    if let Some(value) = value {
        sample[8] = 1;
        sample[9..].copy_from_slice(&value.to_le_bytes());
    }
    sample
}

fn decode_sample(sample: &[u8; SAMPLE_LEN]) -> Result<(i64, Option<f64>), StoreError> {
    let timestamp = i64::from_le_bytes(sample[..8].try_into().expect("eight bytes"));
    let value = f64::from_le_bytes(sample[9..].try_into().expect("eight bytes"));
    let value = match sample[8] {
        0 if value.to_bits() == 0 => None,
        1 => Some(value),
        _ => return Err(corrupt("invalid sample")),
    };
    Ok((timestamp, value))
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
    let mut updates = 0;
    while let Some(payload) = update_frame(&bytes[at..])? {
        apply_gauge_update(&mut db, &decode_update(payload)?)?;
        at += UPDATE_FRAME_LEN;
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
/// Only update frames, which all have the same length, are appended, and
/// only one is unacknowledged at a time. So the log ends at the end of the
/// file, at a torn tail no longer than one update frame, or at a tail of
/// zeros that some filesystems leave for an append whose data never reached
/// the disk. Anything else that fails to parse, including a damaged length
/// that would run past the end of the file, is damage to acknowledged
/// frames and is reported rather than treated as the end of the log.
fn update_frame(rest: &[u8]) -> Result<Option<&[u8]>, StoreError> {
    if rest.is_empty() {
        return Ok(None);
    }
    let complete = rest.get(..UPDATE_FRAME_LEN).filter(|frame| {
        let length = u32::from_le_bytes(frame[..4].try_into().expect("four bytes"));
        let crc = u32::from_le_bytes(frame[4..8].try_into().expect("four bytes"));
        length as usize == UPDATE_LEN
            && frame[8] == UPDATE
            && frame_crc(UPDATE, &frame[FRAME_HEADER_LEN..]) == crc
    });
    if let Some(frame) = complete {
        return Ok(Some(&frame[FRAME_HEADER_LEN..]));
    }
    if rest.len() <= UPDATE_FRAME_LEN || rest.iter().all(|&byte| byte == 0) {
        return Ok(None);
    }
    Err(corrupt("damaged frame before the end of the log"))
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
    use crate::format::FORMAT_VERSION;
    use crate::import_export::encode_snapshot;

    fn crc32c(bytes: &[u8]) -> u32 {
        !crc32c_extend(!0, bytes)
    }

    fn database() -> DatabaseFile {
        DatabaseFile {
            version: FORMAT_VERSION,
            config: DatabaseConfig {
                step: 10,
                heartbeat: 25,
                rows: 6,
                start: 1_700_000_000,
            },
            last_update: 1_700_000_000,
            points: Vec::new(),
            bucket_start: 1_700_000_000,
            known_seconds: 0,
            weighted_sum: 0.0,
        }
    }

    fn update(offset: i64, value: f64) -> Update {
        Update {
            timestamp: 1_700_000_000 + offset,
            value: Some(value),
        }
    }

    fn log_with(updates: &[Update]) -> Vec<u8> {
        let mut bytes = encode_checkpoint(&database()).unwrap();
        for update in updates {
            bytes.extend(encode_update(update).unwrap());
        }
        bytes
    }

    fn applied(updates: &[Update]) -> DatabaseFile {
        let mut db = database();
        for update in updates {
            apply_gauge_update(&mut db, update).unwrap();
        }
        db
    }

    fn same_state(left: &DatabaseFile, right: &DatabaseFile) {
        assert_eq!(
            encode_snapshot(left).unwrap(),
            encode_snapshot(right).unwrap()
        );
    }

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
        assert_eq!(payload.len(), CHECKPOINT_FIXED_LEN);
        assert_eq!(&payload[..4], &FORMAT_VERSION.to_le_bytes());
        assert_eq!(&payload[4..12], &10u64.to_le_bytes());
        assert_eq!(&payload[68..76], &0u64.to_le_bytes());
        assert_eq!(
            u32::from_le_bytes(bytes[16..20].try_into().unwrap()),
            frame_crc(CHECKPOINT, payload)
        );
    }

    #[test]
    fn replay_matches_applying_each_update() {
        let updates = [update(5, 1.0), update(12, 4.0), update(31, 2.5)];
        let loaded = decode(&log_with(&updates)).unwrap();
        same_state(&loaded.db, &applied(&updates));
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
    fn version_one_snapshots_still_read() {
        let mut db = database();
        apply_gauge_update(&mut db, &update(12, 3.0)).unwrap();
        let loaded = decode(&encode_snapshot(&db).unwrap()).unwrap();
        assert_eq!(loaded.layout, Layout::Snapshot);
        same_state(&loaded.db, &db);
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
        let frame = encode_update(&update(31, 2.5)).unwrap();
        // Cut the unacknowledged frame at every length short of complete.
        for cut in 0..frame.len() {
            let mut bytes = complete.clone();
            bytes.extend_from_slice(&frame[..cut]);
            let loaded = decode(&bytes).unwrap();
            same_state(&loaded.db, &applied(&acknowledged));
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
        let frame = encode_update(&update(12, 4.0)).unwrap();
        for position in 0..frame.len() {
            let mut damaged = frame.clone();
            damaged[position] ^= 0x40;
            let mut bytes = complete.clone();
            bytes.extend_from_slice(&damaged);
            let loaded = decode(&bytes).unwrap();
            same_state(&loaded.db, &applied(&acknowledged));
        }
        let mut bytes = complete.clone();
        bytes.extend(std::iter::repeat_n(0, 4096));
        let loaded = decode(&bytes).unwrap();
        assert_eq!(
            loaded.layout,
            Layout::Log {
                updates: 1,
                end: complete.len() as u64
            }
        );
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
    fn update_frames_round_trip_every_value_kind() {
        let values = [
            None,
            Some(0.0),
            Some(-0.0),
            Some(f64::MIN_POSITIVE),
            Some(-1.5e300),
            Some(f64::INFINITY),
            Some(f64::NAN),
        ];
        for value in values {
            let original = Update {
                timestamp: -1_234_567_890_123,
                value,
            };
            let frame = encode_update(&original).unwrap();
            assert_eq!(frame.len(), FRAME_HEADER_LEN + UPDATE_LEN);
            let decoded = decode_update(&frame[FRAME_HEADER_LEN..]).unwrap();
            assert_eq!(decoded.timestamp, original.timestamp);
            assert_eq!(
                decoded.value.map(f64::to_bits),
                original.value.map(f64::to_bits)
            );
        }
        let mut payload = [0u8; UPDATE_LEN];
        payload[8] = 2;
        assert!(decode_update(&payload).is_err());
        payload[8] = 0;
        payload[16] = 1;
        assert!(decode_update(&payload).is_err());
        assert!(decode_update(&payload[1..]).is_err());
    }

    #[test]
    fn a_damaged_length_never_hides_later_frames() {
        let updates = [update(5, 1.0), update(12, 4.0), update(31, 2.5)];
        let checkpoint = encode_checkpoint(&database()).unwrap().len();
        let clean = log_with(&updates);
        // Each byte of the first update's length, made larger or smaller,
        // with the acknowledged frames after it still in place.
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
        // A wrong kind or length on a frame that is not last is damage too.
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

    #[test]
    fn checkpoints_round_trip_every_field() {
        let mut db = database();
        for (offset, value) in [(12, 3.0), (25, -1.25), (40, 1.5e300), (90, 0.5)] {
            apply_gauge_update(&mut db, &update(offset, value)).unwrap();
        }
        apply_gauge_update(
            &mut db,
            &Update {
                timestamp: 1_700_000_093,
                value: None,
            },
        )
        .unwrap();
        assert!(db.points.iter().any(|point| point.value.is_none()));
        assert!(db.points.iter().any(|point| point.value.is_some()));
        let bytes = encode_checkpoint(&db).unwrap();
        let loaded = decode(&bytes).unwrap();
        same_state(&loaded.db, &db);
        assert_eq!(
            bytes.len(),
            HEADER_LEN + FRAME_HEADER_LEN + CHECKPOINT_FIXED_LEN + db.points.len() * SAMPLE_LEN
        );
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
        let mut db = database();
        apply_gauge_update(&mut db, &update(40, 2.0)).unwrap();
        let bytes = encode_checkpoint(&db).unwrap();
        let payload = &bytes[HEADER_LEN + FRAME_HEADER_LEN..];
        assert!(decode(&reframed(payload)).is_ok());
        // A point count that does not match the payload, larger or smaller,
        // including one too large to allocate.
        for count in [db.points.len() as u64 + 1, 0, u64::MAX] {
            let mut damaged = payload.to_vec();
            damaged[68..76].copy_from_slice(&count.to_le_bytes());
            assert!(decode(&reframed(&damaged)).is_err(), "count {count}");
        }
        assert!(decode(&reframed(&payload[..CHECKPOINT_FIXED_LEN - 1])).is_err());
        // The same invariants as a JSON snapshot: zero step, more points
        // than rows, a different snapshot version, an invalid sample.
        let mut zero_step = payload.to_vec();
        zero_step[4..12].copy_from_slice(&0u64.to_le_bytes());
        assert!(decode(&reframed(&zero_step)).is_err());
        let mut one_row = payload.to_vec();
        one_row[20..28].copy_from_slice(&0u64.to_le_bytes());
        assert!(decode(&reframed(&one_row)).is_err());
        let mut version = payload.to_vec();
        version[..4].copy_from_slice(&2u32.to_le_bytes());
        assert!(matches!(
            decode(&reframed(&version)),
            Err(StoreError::FormatVersion(2))
        ));
        let mut sample = payload.to_vec();
        sample[CHECKPOINT_FIXED_LEN + 8] = 7;
        assert!(decode(&reframed(&sample)).is_err());
    }

    #[test]
    fn a_checkpoint_is_required_first() {
        let mut bytes = Vec::from(MAGIC.as_slice());
        bytes.extend_from_slice(&LOG_VERSION.to_le_bytes());
        assert!(decode(&bytes).is_err());
        bytes.extend(encode_update(&update(5, 1.0)).unwrap());
        assert!(decode(&bytes).is_err());
    }
}
