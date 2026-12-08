//! Finding the host's default face on disk (graph-svg.md SV-132).
//!
//! The walk follows Rondi's file-system rules (docs/plans/graph-rendering.md,
//! "Font discovery"): directories and files are opened relative to their
//! parent without following symbolic links, must belong to root or the
//! current user and be writable by no one else, and the walk is capped in
//! depth, entries and bytes read. Only each candidate's header, table
//! directory and `name` and `OS/2` tables are read, at their offsets; the
//! chosen file is then read whole by [`super::file::read`].

use std::ffi::{CStr, OsStr};
use std::fs::File;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::FileExt as _;
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use skrifa::raw::tables::name::{Name, NameId};
use skrifa::raw::tables::os2::{Os2, SelectionFlags};
use skrifa::raw::{FontData, FontRead as _};

use super::MAX_FILE_BYTES;
use super::file::{be_u16, be_u32, face_count, is_face_tag, trusted};

/// Deepest directory below a root that is searched.
const MAX_DEPTH: usize = 8;
/// Most directory entries looked at in one search.
const MAX_ENTRIES: usize = 20_000;
/// Most tables a face's directory may list.
const MAX_TABLES: usize = 512;
/// Largest `name` table read.
const MAX_NAME_BYTES: u32 = 1 << 20;
/// Largest `OS/2` table read; the table is at most 100 bytes today.
const MAX_OS2_BYTES: u32 = 4096;
/// Most bytes one search reads from font files.
const MAX_READ_BYTES: u64 = 64 << 20;
/// Longest family name kept, in characters.
const MAX_NAME_CHARS: usize = 256;
/// The usual weight of a regular face.
const REGULAR_WEIGHT: u16 = 400;

#[cfg(target_os = "macos")]
const DEFAULT_FAMILY: &str = "Menlo";
#[cfg(target_os = "macos")]
const ROOTS: &[&str] = &["/System/Library/Fonts"];

#[cfg(not(target_os = "macos"))]
const DEFAULT_FAMILY: &str = "DejaVu Sans Mono";
#[cfg(not(target_os = "macos"))]
const ROOTS: &[&str] = &["/usr/share/fonts", "/usr/local/share/fonts"];

/// The file and face index of the host's default face, if installed.
pub(super) fn default_face_file() -> Option<(PathBuf, u32)> {
    let roots: Vec<&Path> = ROOTS.iter().map(Path::new).collect();
    find(DEFAULT_FAMILY, &roots)
}

/// A family name reduced for comparison. Linux matches names without
/// regard to case or spaces, macOS without regard to case only (SV-129).
fn family_key(name: &str) -> String {
    let lower = name.to_lowercase();
    if cfg!(target_os = "macos") {
        lower
    } else {
        lower.chars().filter(|ch| !ch.is_whitespace()).collect()
    }
}

/// The regular face of `family` under `roots`: upright, with the weight
/// nearest the regular weight. Ties go to the first face found, files
/// named after the family being read first and then in path order.
pub(super) fn find(family: &str, roots: &[&Path]) -> Option<(PathBuf, u32)> {
    let mut search = Search::default();
    let mut files = Vec::new();
    for root in roots {
        search.walk(root, &mut files);
    }
    files.sort();
    // Stock files are named after their family (`DejaVuSansMono.ttf`,
    // `Menlo.ttc`), so those are read first and usually end the search.
    let key: String = family_key(family)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    let named = |path: &PathBuf| {
        path.file_name()
            .map(|name| family_key(&name.to_string_lossy()).replace(char::is_whitespace, ""))
            .is_some_and(|name| name.starts_with(&key))
    };
    let (first, rest): (Vec<_>, Vec<_>) = files.into_iter().partition(named);
    let wanted = family_key(family);
    let mut best: Option<((bool, u16), PathBuf, u32)> = None;
    for path in first.into_iter().chain(rest) {
        for face in search.faces(&path) {
            if !face.families.iter().any(|name| family_key(name) == wanted) {
                continue;
            }
            let score = (face.slanted, face.weight.abs_diff(REGULAR_WEIGHT));
            if best.as_ref().is_none_or(|(known, _, _)| score < *known) {
                best = Some((score, path.clone(), face.index));
            }
            if score == (false, 0) {
                return best.map(|(_, path, index)| (path, index));
            }
        }
        // The entry cap only ends the walk; reading stops at the byte cap.
        if search.bytes >= MAX_READ_BYTES {
            break;
        }
    }
    best.map(|(_, path, index)| (path, index))
}

/// What the search learned of one face.
pub(super) struct FaceInfo {
    pub(super) index: u32,
    pub(super) families: Vec<String>,
    pub(super) weight: u16,
    pub(super) slanted: bool,
}

/// The limits one search has used.
#[derive(Default)]
pub(super) struct Search {
    pub(super) entries: usize,
    pub(super) bytes: u64,
}

impl Search {
    /// Whether the walk has looked at as many entries as it may.
    fn exhausted(&self) -> bool {
        self.entries >= MAX_ENTRIES
    }

    /// Adds the regular files under `root` that may hold a face to `files`.
    pub(super) fn walk(&mut self, root: &Path, files: &mut Vec<PathBuf>) {
        let (Some(parent), Some(name)) = (root.parent(), root.file_name()) else {
            return;
        };
        let Ok(parent) = crate::safe_fs::open_directory(parent, false) else {
            return;
        };
        let Ok(name) = std::ffi::CString::new(name.as_bytes()) else {
            return;
        };
        if let Some(directory) = open_directory(&parent, &name)
            && let Ok(stat) = rustix::fs::fstat(&directory)
            && trusted(raw_mode(stat.st_mode), stat.st_uid)
        {
            self.walk_directory(&directory, root, 0, files);
        }
    }

    fn walk_directory(
        &mut self,
        directory: &File,
        path: &Path,
        depth: usize,
        files: &mut Vec<PathBuf>,
    ) {
        let Ok(entries) = rustix::fs::Dir::read_from(directory) else {
            return;
        };
        let mut names = Vec::new();
        for entry in entries {
            if self.exhausted() {
                break;
            }
            let Ok(entry) = entry else {
                break;
            };
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            self.entries += 1;
            names.push(name.to_owned());
        }
        names.sort();
        for name in names {
            let Ok(stat) =
                rustix::fs::statat(directory, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW)
            else {
                continue;
            };
            let child = path.join(OsStr::from_bytes(name.to_bytes()));
            let kind = FileType::from_raw_mode(stat.st_mode);
            let mode = raw_mode(stat.st_mode);
            let owner = stat.st_uid;
            if kind == FileType::Directory {
                // The directory is checked again on its open descriptor, in
                // case it was replaced after the first look.
                if depth < MAX_DEPTH
                    && trusted(mode, owner)
                    && let Some(subdirectory) = open_directory(directory, &name)
                    && let Ok(stat) = rustix::fs::fstat(&subdirectory)
                    && trusted(raw_mode(stat.st_mode), stat.st_uid)
                {
                    self.walk_directory(&subdirectory, &child, depth + 1, files);
                }
            } else if kind == FileType::RegularFile
                && trusted(mode, owner)
                && (stat.st_size as u64) <= MAX_FILE_BYTES
            {
                files.push(child);
            }
        }
    }

    /// The faces of the font file at `path`, read at their offsets.
    fn faces(&mut self, path: &Path) -> Vec<FaceInfo> {
        let Ok(file) = crate::safe_fs::open_file(path, OFlags::RDONLY, Mode::empty()) else {
            return Vec::new();
        };
        let Ok(metadata) = file.metadata() else {
            return Vec::new();
        };
        {
            use std::os::unix::fs::MetadataExt as _;
            if !metadata.is_file()
                || !trusted(metadata.mode(), metadata.uid())
                || metadata.len() > MAX_FILE_BYTES
            {
                return Vec::new();
            }
        }
        self.faces_in(&(file, metadata.len()))
    }

    /// The faces of font data, read at their offsets.
    pub(super) fn faces_in(&mut self, source: &(impl Source + ?Sized)) -> Vec<FaceInfo> {
        let len = source.len();
        let Some(header) = self.read(source, len, 0, 12) else {
            return Vec::new();
        };
        let Ok(count) = face_count(&header, len) else {
            return Vec::new();
        };
        let offsets: Vec<u64> = if is_face_tag(&header, 0) {
            vec![0]
        } else {
            let Some(table) = self.read(source, len, 12, 4 * u64::from(count)) else {
                return Vec::new();
            };
            (0..count as usize)
                .filter_map(|index| be_u32(&table, 4 * index).map(u64::from))
                .collect()
        };
        (0_u32..)
            .zip(offsets)
            .filter_map(|(index, offset)| self.face(source, len, index, offset))
            .collect()
    }

    fn face(
        &mut self,
        file: &(impl Source + ?Sized),
        len: u64,
        index: u32,
        offset: u64,
    ) -> Option<FaceInfo> {
        let head = self.read(file, len, offset, 12)?;
        if !is_face_tag(&head, 0) {
            return None;
        }
        let tables = usize::from(be_u16(&head, 4)?);
        if tables > MAX_TABLES {
            return None;
        }
        let directory = self.read(file, len, offset + 12, 16 * tables as u64)?;
        let table = |tag: &[u8; 4]| {
            directory
                .as_chunks::<16>()
                .0
                .iter()
                .find(|record| &record[..4] == tag)
                .and_then(|record| Some((be_u32(record, 8)?, be_u32(record, 12)?)))
        };
        let (name_at, name_len) = table(b"name")?;
        if name_len > MAX_NAME_BYTES {
            return None;
        }
        let name_data = self.read(file, len, u64::from(name_at), u64::from(name_len))?;
        let name = Name::read(FontData::new(&name_data)).ok()?;
        let strings = name.string_data();
        let families = name
            .name_record()
            .iter()
            .filter(|record| {
                matches!(
                    record.name_id(),
                    NameId::FAMILY_NAME | NameId::TYPOGRAPHIC_FAMILY_NAME
                )
            })
            .filter_map(|record| record.string(strings).ok())
            .map(|string| string.chars().take(MAX_NAME_CHARS).collect())
            .collect();
        let (mut weight, mut slanted) = (REGULAR_WEIGHT, false);
        if let Some((os2_at, os2_len)) = table(b"OS/2")
            && os2_len <= MAX_OS2_BYTES
            && let Some(os2_data) = self.read(file, len, u64::from(os2_at), u64::from(os2_len))
            && let Ok(os2) = Os2::read(FontData::new(&os2_data))
        {
            weight = os2.us_weight_class();
            slanted = os2
                .fs_selection()
                .intersects(SelectionFlags::ITALIC | SelectionFlags::OBLIQUE);
        }
        Some(FaceInfo {
            index,
            families,
            weight,
            slanted,
        })
    }

    /// `count` bytes at `offset` of a file of `len` bytes, within the
    /// search's byte budget.
    fn read(
        &mut self,
        file: &(impl Source + ?Sized),
        len: u64,
        offset: u64,
        count: u64,
    ) -> Option<Vec<u8>> {
        let end = offset.checked_add(count)?;
        if end > len || self.bytes.saturating_add(count) > MAX_READ_BYTES {
            return None;
        }
        self.bytes += count;
        let mut buffer = vec![0_u8; usize::try_from(count).ok()?];
        file.read_at(&mut buffer, offset)?;
        Some(buffer)
    }
}

/// Font data the search reads at offsets: an open file or, for fuzzing,
/// bytes in memory.
pub(super) trait Source {
    fn len(&self) -> u64;
    /// Fills `buffer` from `offset`, or fails.
    fn read_at(&self, buffer: &mut [u8], offset: u64) -> Option<()>;
}

impl Source for (File, u64) {
    fn len(&self) -> u64 {
        self.1
    }

    fn read_at(&self, buffer: &mut [u8], offset: u64) -> Option<()> {
        self.0.read_exact_at(buffer, offset).ok()
    }
}

impl Source for [u8] {
    fn len(&self) -> u64 {
        <[u8]>::len(self) as u64
    }

    fn read_at(&self, buffer: &mut [u8], offset: u64) -> Option<()> {
        let start = usize::try_from(offset).ok()?;
        let bytes = self.get(start..start.checked_add(buffer.len())?)?;
        buffer.copy_from_slice(bytes);
        Some(())
    }
}

/// Opens directory `name` in `parent` for listing, without following a
/// symbolic link.
fn open_directory(parent: &File, name: &CStr) -> Option<File> {
    crate::safe_fs::open_at(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY,
        Mode::empty(),
    )
    .ok()
}

/// A file mode as `u32`; `st_mode` is narrower on some systems.
#[allow(clippy::unnecessary_cast)] // u16 on macOS, u32 on Linux.
fn raw_mode(mode: rustix::fs::RawMode) -> u32 {
    mode as u32
}
