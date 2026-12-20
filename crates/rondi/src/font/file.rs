//! Reading font files and checking their format before any parser sees
//! them (docs/DEPENDENCIES.md, the `skrifa` conditions).

use super::{FontError, MAX_COLLECTION_FACES, MAX_FILE_BYTES};

/// The tags a single TrueType or OpenType face starts with: version 1.0
/// TrueType, Apple's `true`, and CFF-flavoured `OTTO`. Type 1 and bare CFF
/// data, which the parser would otherwise accept, are refused.
const FACE_TAGS: [u32; 3] = [
    0x0001_0000,
    u32::from_be_bytes(*b"true"),
    u32::from_be_bytes(*b"OTTO"),
];
/// The tag of a TrueType or OpenType collection.
const COLLECTION_TAG: u32 = u32::from_be_bytes(*b"ttcf");
/// Bytes of a collection header before its face offsets.
const COLLECTION_HEADER: usize = 12;

pub(super) fn be_u32(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?))
}

pub(super) fn be_u16(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes(bytes.try_into().ok()?))
}

/// Whether the four bytes at `offset` start a single face.
pub(super) fn is_face_tag(data: &[u8], offset: usize) -> bool {
    be_u32(data, offset).is_some_and(|tag| FACE_TAGS.contains(&tag))
}

/// The number of faces a file of `len` bytes starting with `header` (at
/// least its first 12 bytes) holds, as Rondi counts them: 1 for a single
/// face, and for a collection its stated count limited by the room its
/// offset table has in the file and by [`MAX_COLLECTION_FACES`].
pub(super) fn face_count(header: &[u8], len: u64) -> Result<u32, FontError> {
    let tag = be_u32(header, 0).ok_or(FontError::UnknownFormat)?;
    if FACE_TAGS.contains(&tag) {
        return Ok(1);
    }
    if tag != COLLECTION_TAG {
        return Err(FontError::UnknownFormat);
    }
    let stated = be_u32(header, 8).ok_or(FontError::UnknownFormat)?;
    // Each face needs a four-byte offset after the header, so a short file
    // cannot claim billions of faces.
    let room = len.saturating_sub(COLLECTION_HEADER as u64) / 4;
    let room = u32::try_from(room).unwrap_or(u32::MAX);
    Ok(stated.min(room).min(MAX_COLLECTION_FACES))
}

/// Where face `index` of `data` starts.
pub(super) fn face_offset(data: &[u8], index: u32) -> Result<usize, FontError> {
    if index >= face_count(data, data.len() as u64)? {
        return Err(FontError::NoSuchFace);
    }
    if is_face_tag(data, 0) {
        return Ok(0);
    }
    let entry = COLLECTION_HEADER + 4 * index as usize;
    let offset = be_u32(data, entry).ok_or(FontError::UnknownFormat)?;
    usize::try_from(offset).map_err(|_| FontError::UnknownFormat)
}

/// Whether a font file or a directory holding fonts may be read: owned by
/// root or the current user, and writable by no other account.
#[cfg(unix)]
pub(super) fn trusted(mode: u32, owner: u32) -> bool {
    let ours = rustix::process::geteuid().as_raw();
    (owner == 0 || owner == ours) && mode & 0o022 == 0
}

/// Reads the font file at `path` whole, under [`MAX_FILE_BYTES`]. No
/// component of the path may be a symbolic link.
#[cfg(unix)]
pub(super) fn read(path: &std::path::Path) -> Result<Vec<u8>, FontError> {
    use rustix::fs::{Mode, OFlags};
    use std::io::Read as _;
    use std::os::unix::fs::MetadataExt as _;

    let file = crate::safe_fs::open_file(path, OFlags::RDONLY, Mode::empty())?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || !trusted(metadata.mode(), metadata.uid()) {
        return Err(FontError::Untrusted);
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(FontError::TooLarge);
    }
    // The file can grow after the check, so the read is capped too.
    let mut data = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_FILE_BYTES {
        return Err(FontError::TooLarge);
    }
    Ok(data)
}

#[cfg(not(unix))]
pub(super) fn read(_path: &std::path::Path) -> Result<Vec<u8>, FontError> {
    Err(FontError::Untrusted)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn face_count_and_offset_validate_tags_and_collection_bounds() {
        assert!(matches!(
            face_count(b"short", 5),
            Err(FontError::UnknownFormat)
        ));
        assert!(matches!(
            face_count(b"%!PS-Adobe-3.0", 14),
            Err(FontError::UnknownFormat)
        ));
        for tag in [*b"\x00\x01\x00\x00", *b"true", *b"OTTO"] {
            let mut head = [0u8; 16];
            head[..4].copy_from_slice(&tag);
            assert_eq!(face_count(&head, 16).unwrap(), 1);
            assert_eq!(face_offset(&head, 0).unwrap(), 0);
            assert!(matches!(face_offset(&head, 1), Err(FontError::NoSuchFace)));
        }

        // Collection claiming u32::MAX faces in a 20-byte file is clamped to 2.
        let mut ttcf = vec![0u8; 20];
        ttcf[..4].copy_from_slice(b"ttcf");
        ttcf[8..12].copy_from_slice(&u32::MAX.to_be_bytes());
        ttcf[12..16].copy_from_slice(&64u32.to_be_bytes());
        ttcf[16..20].copy_from_slice(&128u32.to_be_bytes());
        assert_eq!(face_count(&ttcf, 20).unwrap(), 2);
        assert_eq!(face_offset(&ttcf, 0).unwrap(), 64);
        assert_eq!(face_offset(&ttcf, 1).unwrap(), 128);
        assert!(matches!(face_offset(&ttcf, 2), Err(FontError::NoSuchFace)));
    }

    #[test]
    fn read_rejects_symlinks_and_group_or_world_writable_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let font = root.join("face.ttf");
        std::fs::write(&font, b"\x00\x01\x00\x00fontbytes").unwrap();
        std::fs::set_permissions(&font, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(read(&font).unwrap(), b"\x00\x01\x00\x00fontbytes");

        // Group-writable or world-writable font file is refused as Untrusted.
        std::fs::set_permissions(&font, std::fs::Permissions::from_mode(0o664)).unwrap();
        assert!(matches!(read(&font), Err(FontError::Untrusted)));
        std::fs::set_permissions(&font, std::fs::Permissions::from_mode(0o646)).unwrap();
        assert!(matches!(read(&font), Err(FontError::Untrusted)));
        std::fs::set_permissions(&font, std::fs::Permissions::from_mode(0o644)).unwrap();

        // Symlink to a valid font file is refused.
        let link = root.join("link.ttf");
        std::os::unix::fs::symlink(&font, &link).unwrap();
        assert!(read(&link).is_err());

        // Directory passed to read is refused.
        assert!(read(&root).is_err());
    }
}
