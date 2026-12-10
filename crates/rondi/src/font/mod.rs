//! Fonts for graph text: loading a face, measuring text and drawing glyph
//! outlines.
//!
//! Written from docs/plans/graph-rendering.md (phase 4, "Text"), the
//! conditions docs/DEPENDENCIES.md sets for `skrifa` and `harfrust`, and
//! the behaviour in docs/compatibility/graph-svg.md (SV-132, SV-134) and
//! graph.md (GR-60). Font files are data Rondi did not create, so every
//! step is bounded: files are read whole under a size cap (never mapped),
//! only TrueType, OpenType and collection files are parsed, collections
//! are capped in faces, text is capped in length before shaping, glyph
//! working memory is capped and supplied by Rondi, and loading, shaping
//! and drawing run inside `catch_unwind`. Any failure falls back to the
//! built-in face, so a bad font degrades a graph rather than failing it.
//! The first guarded call installs a process-wide panic hook that keeps
//! the panics it catches off stderr and passes every other panic to the
//! hook installed before it; a program embedding the library that sets
//! its own hook afterwards replaces it, and those panics print again.
//!
//! The built-in face measures text with DejaVu Sans Mono's published
//! metrics (GR-60); its glyphs are drawn by the caller from a bitmap, so
//! [`Face::outline`] has none for it.
//!
//! Faces are found by name ([`face_for`], [`select`]) through a list of the
//! host's faces built once per process by one walk of its font directories
//! (SV-128 to SV-132); the default face (SV-132) is looked up on its own,
//! so a graph that names no font never walks the whole tree.

#[cfg(unix)]
mod discover;
mod fallback;
mod file;
mod itemize;
#[cfg(unix)]
mod select;
mod spec;

pub use fallback::{
    BoxDrawing, HexBox, Layout, Lean, Reach, box_is_early, draw_box, follows_feed, hex_box,
    italic_extra, paragraph_edges, split_lines,
};
pub use spec::{Description, MAX_FAMILIES, Slant};

use crate::ArgText;
use std::cell::Cell;
use std::collections::HashMap;
use std::fmt;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock, PoisonError};

use harfrust::{Buffer, Direction, ShapeOptions, ShaperFont};
use skrifa::{DrawMemory, Font, GlyphSource, GlyphSourceOrder, PathSink, ScalerFont, ScalerSource};

/// Largest font file Rondi reads, in bytes. The largest stock face in the
/// default search paths (a CJK collection) is well below this.
pub const MAX_FILE_BYTES: u64 = 64 << 20;
/// Most faces of one collection file Rondi looks at. Faces after these are
/// treated as absent.
pub const MAX_COLLECTION_FACES: u32 = 64;
/// Longest text, in characters, that is shaped. Longer text is measured
/// with the built-in face's metrics.
pub const MAX_SHAPED_CHARS: usize = 4096;

/// Most characters of one span whose faces are worked out together, so
/// that its tab-separated parts of up to [`MAX_SHAPED_CHARS`] each are
/// faced as the one text they are.
const MAX_PLANNED_CHARS: usize = 16 * MAX_SHAPED_CHARS;

/// The faces a span's characters are shaped from, worked out once by
/// [`Face::plan_span`].
pub enum SpanPlan {
    /// The faces of every character of the span, planned together.
    Whole(Option<Vec<fallback::Class>>),
    /// Each part is planned alone, by the earlier rule for spaces.
    PerPart,
}

/// Most working memory, in bytes, one glyph may ask for to be drawn.
pub const MAX_DRAW_MEMORY: usize = 2 << 20;
/// Most path segments of one glyph outline.
pub const MAX_OUTLINE_SEGMENTS: usize = 1 << 16;

/// Text sizes are points at 100 pixels per inch (GR-60, SV-134).
pub const PIXELS_PER_POINT: f64 = 100.0 / 72.0;
/// How far an emboldened outline grows up and to the right, as a fraction
/// of the size in pixels (SV-131).
const EMBOLDEN: f64 = 1.0 / 25.0;
/// Most bytes of font files the load cache keeps for faces no text uses
/// any more.
const MAX_LOADED_BYTES: u64 = 256 << 20;
/// Most entries no text uses (faces and files that failed to load) the
/// load cache keeps. Small, because a face also keeps memory its file size
/// does not show: the shaper's tables, up to about 128 MiB for a hostile
/// face (docs/DEPENDENCIES.md).
const MAX_LOADED_ENTRIES: usize = 8;
/// Most bytes of font files all loaded faces keep together, those texts use
/// included: room for the five texts of a graph at the 64 MiB file cap
/// three times over.
const MAX_ALL_LOADED_BYTES: u64 = 1 << 30;
/// Most entries the load cache keeps together, those texts use included: a
/// graph's five texts and the default face, with room to spare.
const MAX_ALL_LOADED_ENTRIES: usize = 32;

/// Why a font could not be used.
#[derive(Debug)]
pub enum FontError {
    /// The file could not be opened or read.
    Io(std::io::Error),
    /// The file is not a regular file Rondi may read: a link, a directory,
    /// or a file another account can change.
    Untrusted,
    /// The file is larger than [`MAX_FILE_BYTES`].
    TooLarge,
    /// The data does not start with a TrueType, OpenType or collection tag.
    UnknownFormat,
    /// The collection has no face at the index asked for.
    NoSuchFace,
    /// The face could not be parsed, has no outlines, or failed in the
    /// font library.
    Unusable,
}

impl fmt::Display for FontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "cannot read font: {error}"),
            Self::Untrusted => f.write_str("font file is not a trusted regular file"),
            Self::TooLarge => f.write_str("font file is too large"),
            Self::UnknownFormat => f.write_str("not a TrueType or OpenType font"),
            Self::NoSuchFace => f.write_str("no such face in font collection"),
            Self::Unusable => f.write_str("font cannot be used"),
        }
    }
}

impl std::error::Error for FontError {}

impl From<std::io::Error> for FontError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// One segment of a glyph outline, in pixels relative to the glyph's
/// origin on the baseline, y growing downwards.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    MoveTo(f64, f64),
    LineTo(f64, f64),
    QuadTo(f64, f64, f64, f64),
    CurveTo(f64, f64, f64, f64, f64, f64),
    Close,
}

/// One character of shaped text.
#[derive(Clone, Debug, PartialEq)]
pub struct Shaped {
    /// How far the character moves the pen, in whole pixels.
    pub advance: f64,
    /// Whether the character is drawn as a glyph of its own. A character
    /// the shaper merged into an earlier one's glyph (a combining mark) or
    /// replaced by nothing visible (a zero-width or other default-ignorable
    /// character) is not.
    pub drawn: bool,
    /// The face's glyphs the character became, each placed relative to
    /// the character's origin: a composed sequence such as `e` with U+0301
    /// is one composed glyph (SV-40), a base with marks the face cannot
    /// compose is the base and its marks, and a mark with no base gets the
    /// shaper's dotted circle. Empty for the built-in face, whose glyph is
    /// the character itself.
    pub glyphs: Vec<PlacedGlyph>,
    /// Where the glyphs come from.
    pub source: Source,
}

/// Where a shaped character gets its glyph from (graph-svg.md SV-141).
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// The face the text was shaped with, or nothing at all for a
    /// character that has no width.
    Own,
    /// Another installed face, which the character's glyph numbers are
    /// those of.
    Fallback(Face),
    /// A box of the character's code point in hexadecimal digits, which
    /// is measured and not drawn.
    Box(char),
}

/// A glyph of a loaded face, placed relative to the origin of the
/// character it belongs to, in pixels (y grows downwards).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedGlyph {
    /// The face's glyph number; 0 is its glyph for missing characters.
    pub id: u32,
    pub x: f64,
    pub y: f64,
}

/// A face text is measured and drawn in: a loaded font file, or the
/// built-in face. Cloning is cheap.
///
/// A loaded face that fails to shape text, including by running out of the
/// shaper's work budget, or that panics while shaping or drawing, is marked
/// failed and behaves as the built-in face for the rest of the process
/// (docs/DEPENDENCIES.md). Text measured before the failure keeps its
/// measurements, so one graph can mix the two faces' metrics; this happens
/// only with a broken font file.
///
/// Two faces are equal when they draw the same outlines: the same loaded
/// face (or both built-in) with the same synthetic slant and emboldening.
#[derive(Clone, Default)]
pub struct Face {
    loaded: Option<Arc<Loaded>>,
    synthetic: Synthetic,
}

/// Changes drawn on a face that lacks the style asked for (SV-131). Neither
/// changes advances or vertical metrics.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Synthetic {
    /// Pixels a point moves right per pixel of height above the baseline.
    slant: f64,
    embolden: bool,
}

impl fmt::Debug for Face {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Face")
            .field("builtin", &self.is_builtin())
            .field("slant", &self.synthetic.slant)
            .field("embolden", &self.synthetic.embolden)
            .finish()
    }
}

impl PartialEq for Face {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for Face {}

impl std::hash::Hash for Face {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.key().hash(state);
    }
}

/// The host's default face (SV-132): DejaVu Sans Mono on Linux and Menlo
/// on macOS when installed, otherwise the built-in face. Looked up once per
/// process.
pub fn default_face() -> &'static Face {
    static DEFAULT: OnceLock<Face> = OnceLock::new();
    DEFAULT.get_or_init(|| {
        // The search parses the name tables of untrusted files, so it is
        // guarded like loading.
        #[cfg(unix)]
        if let Some((path, index)) = guarded(discover::default_face_file)
            && let Some(face) = shared_face(&path, index)
        {
            return face;
        }
        Face::builtin()
    })
}

/// What selects the default face: the `monospace` family and nothing
/// else. Markup changes parts of it (SV-133).
pub fn default_description() -> Description {
    Description {
        families: vec!["monospace".to_owned()],
        ..Description::default()
    }
}

/// The face a font specification selects on this host (SV-128 to SV-132),
/// for `--font` names, `RRD_DEFAULT_FONT` and markup. A specification
/// whose family and fallback are not installed, or whose face cannot be
/// loaded, gives the default face.
pub fn face_for(spec: &str) -> Face {
    select(&Description::parse(spec))
}

/// The face `description` selects on this host; see [`face_for`].
pub fn select(description: &Description) -> Face {
    // The default face is looked up first, so that it is never the face the
    // load cache has no room for.
    let fallback = default_face();
    #[cfg(unix)]
    {
        let index = host_index();
        if let Some(choice) = guarded(|| index.choose(description))
            && let Some(face) = shared_face(&choice.file, choice.index)
        {
            return face.with_synthetic(Synthetic {
                slant: choice.slant,
                embolden: choice.embolden,
            });
        }
    }
    #[cfg(not(unix))]
    let _ = description;
    fallback.clone()
}

/// The host's faces, listed once per process.
#[cfg(unix)]
fn host_index() -> &'static select::Index {
    static INDEX: OnceLock<select::Index> = OnceLock::new();
    INDEX.get_or_init(|| {
        guarded(|| {
            Some(select::Index::scan(
                select::Platform::HOST,
                &select::host_roots(),
            ))
        })
        .unwrap_or_default()
    })
}

/// Face `index` of the file at `path`, loaded once per process and shared
/// by every text that selects it, so that one face is one font (SV-41).
/// `None` when it cannot be loaded.
fn shared_face(path: &Path, index: u32) -> Option<Face> {
    static CACHE: OnceLock<Mutex<LoadCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| {
        Mutex::new(LoadCache::new(
            Limits {
                bytes: MAX_LOADED_BYTES,
                entries: MAX_LOADED_ENTRIES,
            },
            Limits {
                bytes: MAX_ALL_LOADED_BYTES,
                entries: MAX_ALL_LOADED_ENTRIES,
            },
        ))
    });
    // The file's size decides whether there is room before it is read; the
    // read itself refuses a file that grew past the size cap.
    let size = std::fs::symlink_metadata(path).map_or(0, |metadata| metadata.len());
    let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
    // Loading under the lock keeps at most one file being read at a time,
    // so memory beyond the cache is one file however many threads ask.
    cache.get_or_load((path.to_path_buf(), index), size, || {
        Face::load_file(path, index).ok()
    })
}

/// Loaded faces by file and index.
///
/// Each loaded face keeps its whole file. Faces no text holds any more
/// (those of earlier graphs in pipe mode) are kept up to a budget of file
/// bytes and entries and dropped, before a file is read, when a new face
/// would exceed it. Faces texts still hold are never dropped, so that one
/// face is one font within a graph, and do not count against that budget.
/// A second, hard limit counts every entry: a face that would exceed it is
/// not kept (and, when its file's size already says so, not read), and its
/// text gets the default face. A file that fails to load is remembered as
/// failed until the next drop.
struct LoadCache {
    entries: HashMap<(PathBuf, u32), Option<Face>>,
    /// For faces no text uses.
    unheld: Limits,
    /// For all entries.
    all: Limits,
}

#[derive(Clone, Copy)]
struct Limits {
    bytes: u64,
    entries: usize,
}

/// File bytes of a cached entry.
fn entry_bytes(face: &Option<Face>) -> u64 {
    face.as_ref()
        .and_then(|face| face.loaded.as_ref())
        .map_or(0, |loaded| loaded.bytes)
}

/// Whether a cached entry is a face some text still holds.
fn held(face: &Option<Face>) -> bool {
    face.as_ref()
        .and_then(|face| face.loaded.as_ref())
        .is_some_and(|loaded| Arc::strong_count(loaded) > 1)
}

impl LoadCache {
    fn new(unheld: Limits, all: Limits) -> Self {
        Self {
            entries: HashMap::new(),
            unheld,
            all,
        }
    }

    /// File bytes of the faces only the cache holds.
    fn unheld_bytes(&self) -> u64 {
        self.entries
            .values()
            .filter(|face| !held(face))
            .map(entry_bytes)
            .sum()
    }

    /// File bytes of every cached face.
    fn all_bytes(&self) -> u64 {
        self.entries.values().map(entry_bytes).sum()
    }

    /// Whether a face of `size` bytes fits within the hard limit.
    fn fits(&self, size: u64) -> bool {
        self.entries.len() < self.all.entries
            && self.all_bytes().saturating_add(size) <= self.all.bytes
    }

    /// Makes room for a file of `size` bytes by dropping every entry no
    /// text holds, when keeping them would exceed the budget.
    fn make_room(&mut self, size: u64) {
        let unheld = self.entries.values().filter(|face| !held(face)).count();
        if unheld >= self.unheld.entries
            || self.unheld_bytes().saturating_add(size) > self.unheld.bytes
            || !self.fits(size)
        {
            self.entries.retain(|_, face| held(face));
        }
    }

    /// Drops every entry no text holds when they are over the budget, as
    /// the faces of a finished graph can be.
    fn trim(&mut self) {
        let unheld = self.entries.values().filter(|face| !held(face)).count();
        if unheld > self.unheld.entries || self.unheld_bytes() > self.unheld.bytes {
            self.entries.retain(|_, face| held(face));
        }
    }

    /// The cached face for `key`, or the face `load` gives for a file of
    /// `size` bytes when there is room for it.
    fn get_or_load(
        &mut self,
        key: (PathBuf, u32),
        size: u64,
        load: impl FnOnce() -> Option<Face>,
    ) -> Option<Face> {
        if let Some(face) = self.entries.get(&key) {
            // The caller's copy holds the face, so trimming keeps it.
            let face = face.clone();
            self.trim();
            return face;
        }
        self.make_room(size);
        if !self.fits(size) {
            return None;
        }
        let face = load();
        // A file that grew since its size was read may need more room.
        let actual = entry_bytes(&face);
        if actual > size {
            self.make_room(actual);
            if !self.fits(actual) {
                return None;
            }
        }
        self.entries.insert(key, face.clone());
        face
    }
}

/// The faces the font search finds in font data, as (index, family names,
/// weight, slanted), with the search's limits. For the fuzz target; not a
/// stable interface.
#[doc(hidden)]
#[cfg(unix)]
pub fn search_faces(data: &[u8]) -> Vec<(u32, Vec<String>, u16, bool)> {
    discover::Search::default()
        .faces_in(data)
        .into_iter()
        .map(|face| (face.index, face.families, face.weight, face.slant.slanted()))
        .collect()
}

/// Runs `step` and returns `None` if it panics.
//
// Neither font crate promises not to panic on malformed input
// (docs/DEPENDENCIES.md), so their calls stop here.
fn guarded<T>(step: impl FnOnce() -> Option<T>) -> Option<T> {
    quietly(step).ok().flatten()
}

thread_local! {
    /// Whether this thread is inside a font guard, whose panics are caught
    /// and must not be reported.
    static GUARDED: Cell<bool> = const { Cell::new(false) };
}

/// Set by [`report_caught_panics`].
static REPORT_CAUGHT: AtomicBool = AtomicBool::new(false);

/// Makes panics the font guard catches go to the panic hook as other
/// panics do. For the fuzz target, whose hook turns every panic into a
/// crash; not a stable interface.
#[doc(hidden)]
pub fn report_caught_panics() {
    REPORT_CAUGHT.store(true, Ordering::Relaxed);
}

/// Runs `step`, catching a panic without printing it.
//
// RRDtool never prints a panic message, and a bad font only degrades the
// graph, so the default hook's report is suppressed for panics caught here.
// The process-wide hook is installed once and hands every other panic to
// the hook that was installed before it.
fn quietly<T>(step: impl FnOnce() -> T) -> std::thread::Result<T> {
    static HOOK: Once = Once::new();
    // Replacing the hook while this thread unwinds would abort, so in that
    // case the guard runs without it until a later call installs it.
    if !std::thread::panicking() {
        HOOK.call_once(install_quiet_hook);
    }
    let outer = GUARDED.with(|guarded| guarded.replace(true));
    let result = catch_unwind(AssertUnwindSafe(step));
    GUARDED.with(|guarded| guarded.set(outer));
    result
}

/// Installs the hook [`quietly`] relies on, chained to the current one.
fn install_quiet_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if !GUARDED.with(Cell::get) || REPORT_CAUGHT.load(Ordering::Relaxed) {
            previous(info);
        }
    }));
}

/// Runs `step` on `loaded`; if it panics, the face is marked failed and
/// `None` returned.
fn guarded_by<T>(loaded: &Loaded, step: impl FnOnce() -> Option<T>) -> Option<T> {
    match quietly(step) {
        Ok(result) => result,
        Err(_) => {
            loaded.fail();
            None
        }
    }
}

/// Rounds a glyph advance to whole pixels, half a pixel up (GR-60, SV-134).
fn whole_pixels(advance: f64) -> f64 {
    (advance + 0.5).floor()
}

/// Whether the host's fallback model applies (SV-141): Linux, where the
/// reference is known to take a missing character from another installed
/// face or draw a box. macOS takes it from the system's font cascade, which
/// is not modelled.
const FALLBACK_MODELLED: bool = cfg!(all(unix, not(target_os = "macos")));

thread_local! {
    /// Whether a character no face has is measured as a hex box, on this
    /// thread: a graph is laid out and drawn on one.
    static BOXES_MODELLED: Cell<bool> = const { Cell::new(true) };
}

// Compatibility: under `--zoom` RRDtool's boxes keep their unzoomed size
// while the layout here is measured unzoomed and scaled afterwards, so a
// zoomed graph measures such a character as the face's missing glyph, as
// before boxes were modelled: 49 of 153 zoomed probes then agree with
// RRDtool, against 8 with boxes scaled.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
/// Chooses whether characters no face has are measured and drawn as hex
/// boxes (the default) or as the face's missing glyph. A process that
/// zooms a graph turns boxes off, for its thread, before laying it out.
pub fn model_boxes(on: bool) {
    BOXES_MODELLED.set(on);
}

/// Runs `work` with boxes modelled or not, as [`model_boxes`] says, and
/// restores the choice that was made before.
pub fn with_boxes<T>(on: bool, work: impl FnOnce() -> T) -> T {
    let before = BOXES_MODELLED.replace(on);
    let result = work();
    BOXES_MODELLED.set(before);
    result
}

/// Most installed faces tried, in order, for a character the text's face
/// lacks. Bounds the font files read for it on a host with many fonts.
const MAX_FALLBACK_FACES: usize = 16;

/// The weight of a regular face, which fallback faces are ordered around.
#[cfg(unix)]
const REGULAR_WEIGHT: u16 = 400;

/// A box standing for `ch`.
fn boxed(ch: char, size: f64) -> Shaped {
    Shaped {
        advance: hex_box(ch, size).advance,
        drawn: false,
        glyphs: Vec::new(),
        source: Source::Box(ch),
    }
}

/// A character with no width and no glyph.
fn nothing() -> Shaped {
    Shaped {
        advance: 0.0,
        drawn: false,
        glyphs: Vec::new(),
        source: Source::Own,
    }
}

/// How far above and below its baseline `shaped` makes a line reach at
/// `size` points beyond the text's own face: boxes rise above it, and a
/// character from another face reaches as far as that face does.
// Compatibility: a line is as tall as the tallest face it has a glyph
// from, so the box of a missing character, or a character from a taller
// face, makes the line taller.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
pub fn reach(shaped: &[Shaped], size: f64) -> Reach {
    shaped.iter().fold(Reach::default(), |reach, one| {
        reach.union(match &one.source {
            Source::Own => Reach::default(),
            Source::Box(ch) => hex_box(*ch, size).reach,
            Source::Fallback(face) => Reach {
                ascent: face.ascent(size),
                descent: face.descent(size),
            },
        })
    })
}

/// How far a line of only boxes reaches (SV-141), or `None` when the
/// shaped text has any other character that takes room, in which case the
/// face's own line counts too.
pub fn alone_reach(shaped: &[Shaped], size: f64) -> Option<Reach> {
    let mut alone: Option<Reach> = None;
    for one in shaped {
        match &one.source {
            Source::Box(ch) if one.glyphs.is_empty() => {
                let next = hex_box(*ch, size).alone;
                alone = Some(alone.map_or(next, |reach| reach.union(next)));
            }
            _ if one.advance == 0.0 && one.glyphs.is_empty() => {}
            _ => return None,
        }
    }
    alone
}

/// How far the pen has moved after `shaped`, the characters of `text`. A
/// tab advances to the next multiple of `tab` pixels beyond `skip`.
fn pen_width(text: &str, shaped: &[Shaped], tab: f64, skip: f64) -> f64 {
    let mut pen = 0.0_f64;
    for (ch, one) in text.chars().zip(shaped) {
        if ch == '\t' && tab > 0.0 {
            pen = ((pen.max(skip) / tab).floor() + 1.0) * tab;
        } else {
            pen += one.advance;
        }
    }
    pen
}

impl fallback::Covers for Face {
    fn covers(&self, ch: char) -> bool {
        self.has_glyph(ch)
    }

    fn heavy(&self) -> bool {
        self.live()
            .is_some_and(|loaded| loaded.font.default_attributes().weight.value() >= HEAVY_WEIGHT)
    }
}

/// The weight from which a face is bold for the fallback model, as for a
/// synthetic bold (SV-131).
const HEAVY_WEIGHT: f32 = 550.0;

/// The installed faces, other than the text's own, a missing character is
/// taken from, in the order they are tried: upright before slanted, the
/// weight nearest regular first, then by file. Found and loaded once per
/// process, at most [`MAX_FALLBACK_FACES`] of them.
//
// Compatibility: the reference takes the character from the first
// installed face that has it, in any family and style; which face comes
// first when several have it is only known for the DejaVu faces, where
// regular weights come before bold.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
fn fallback_faces() -> &'static [Face] {
    static FACES: OnceLock<Vec<Face>> = OnceLock::new();
    FACES.get_or_init(|| {
        #[cfg(unix)]
        {
            guarded(|| Some(load_fallback_faces(host_index()))).unwrap_or_default()
        }
        #[cfg(not(unix))]
        Vec::new()
    })
}

#[cfg(unix)]
fn load_fallback_faces(index: &select::Index) -> Vec<Face> {
    fallback_order(index)
        .into_iter()
        .filter_map(|(path, face)| shared_face(&path, face))
        .take(MAX_FALLBACK_FACES)
        .collect()
}

/// The faces of `index` as the files and face numbers to try, in order.
#[cfg(unix)]
fn fallback_order(index: &select::Index) -> Vec<(PathBuf, u32)> {
    let mut order: Vec<&select::Entry> = index.faces.iter().collect();
    order.sort_by_key(|entry| {
        (
            entry.info.slant.slanted(),
            entry.info.weight.abs_diff(REGULAR_WEIGHT),
            entry.file,
            entry.info.index,
        )
    });
    order
        .into_iter()
        .filter_map(|entry| Some((index.files.get(entry.file)?.clone(), entry.info.index)))
        .collect()
}

/// What tells faces apart: the loaded face's address and the synthetic
/// changes.
type FaceKey = (usize, u64, bool);

impl Face {
    /// The built-in face.
    pub const fn builtin() -> Self {
        Self {
            loaded: None,
            synthetic: Synthetic {
                slant: 0.0,
                embolden: false,
            },
        }
    }

    fn key(&self) -> FaceKey {
        (
            self.loaded
                .as_ref()
                .map_or(0, |loaded| Arc::as_ptr(loaded) as usize),
            self.synthetic.slant.to_bits(),
            self.synthetic.embolden,
        )
    }

    fn with_synthetic(mut self, synthetic: Synthetic) -> Self {
        self.synthetic = synthetic;
        self
    }

    /// The synthetic slant the face is drawn with: pixels a point moves
    /// right per pixel above the baseline, 0 for none (SV-131).
    pub fn synthetic_slant(&self) -> f64 {
        self.synthetic.slant
    }

    /// Whether the face's outlines are emboldened (SV-131).
    pub fn emboldened(&self) -> bool {
        self.synthetic.embolden
    }

    /// Whether this is the built-in face, or a loaded face that has failed
    /// and now behaves as the built-in face.
    pub fn is_builtin(&self) -> bool {
        self.live().is_none()
    }

    /// The loaded face, unless there is none or it has failed.
    fn live(&self) -> Option<&Loaded> {
        self.loaded
            .as_deref()
            .filter(|loaded| !loaded.failed.load(Ordering::Relaxed))
    }

    /// Face `index` of the font file at `path`. The file is opened without
    /// following symbolic links, must be a regular file owned by root or
    /// the current user that no other account can write, and is read whole
    /// into memory under [`MAX_FILE_BYTES`].
    pub fn load_file(path: &Path, index: u32) -> Result<Self, FontError> {
        let data = file::read(path)?;
        Self::from_bytes(data, index)
    }

    /// Face `index` of font data: a TrueType or OpenType font (index 0) or
    /// a collection.
    pub fn from_bytes(data: Vec<u8>, index: u32) -> Result<Self, FontError> {
        if data.len() as u64 > MAX_FILE_BYTES {
            return Err(FontError::TooLarge);
        }
        let offset = file::face_offset(&data, index)?;
        if !file::is_face_tag(&data, offset) {
            return Err(FontError::UnknownFormat);
        }
        let loaded = guarded(|| Loaded::new(data, index)).ok_or(FontError::Unusable)?;
        Ok(Self {
            loaded: Some(Arc::new(loaded)),
            synthetic: Synthetic::default(),
        })
    }

    /// [`shape_text`](Self::shape_text) of the text an argument draws as:
    /// each byte that is not part of a valid character is one replacement
    /// character.
    pub fn shape(&self, text: &ArgText, size: f64) -> Vec<Shaped> {
        self.shape_text(&text.drawn(), size)
    }

    /// [`advances_text`](Self::advances_text) of the text an argument draws
    /// as.
    pub fn advances(&self, text: &ArgText, size: f64) -> Vec<f64> {
        self.advances_text(&text.drawn(), size)
    }

    /// [`width_text`](Self::width_text) of the text an argument draws as.
    pub fn width(&self, text: &ArgText, size: f64, tab: f64, skip: f64) -> f64 {
        self.width_text(&text.drawn(), size, tab, skip)
    }

    /// Each character of `text` shaped at `size` points. Pair kerning
    /// applies, and each glyph's advance is rounded to whole pixels before
    /// they are summed per character (SV-134); a character merged into an
    /// earlier character's glyph advances 0. Text longer than
    /// [`MAX_SHAPED_CHARS`], and every text of the built-in face, is
    /// measured with the built-in face's advance for every character.
    ///
    /// On Linux a character the face lacks is taken from another installed
    /// face, or is a box (SV-141); on other hosts it is the face's glyph
    /// for missing characters.
    pub fn shape_text(&self, text: &str, size: f64) -> Vec<Shaped> {
        let chars: Vec<char> = text.chars().collect();
        let plan = if chars.len() > MAX_SHAPED_CHARS {
            SpanPlan::Whole(None)
        } else {
            self.plan_span(&chars, Layout::Whole)
        };
        self.shape_part(&plan, &chars, 0..chars.len(), size)
    }

    /// Where each character of `whole` gets its glyph from, worked out
    /// once for the text so that its parts can be shaped one at a time, as
    /// `layout` says they are.
    pub fn plan_span(&self, whole: &[char], layout: Layout) -> SpanPlan {
        // Compatibility: text split into several markup spans, and a span
        // too long to plan together, keep the earlier rule for spaces,
        // part by part; only a paragraph in one span has the new rule.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
        if layout == Layout::Spans || whole.len() > MAX_PLANNED_CHARS {
            SpanPlan::PerPart
        } else {
            SpanPlan::Whole(self.plan_fallback(whole, layout))
        }
    }

    /// [`shape_text`](Self::shape_text) of the characters `part` of `whole`,
    /// which are faced as `plan` has them in the whole text: the spaces of
    /// a part that follows a tab belong with the characters before the tab.
    /// A part of more than [`MAX_SHAPED_CHARS`] characters is shaped from
    /// the face alone.
    pub fn shape_part(
        &self,
        plan: &SpanPlan,
        whole: &[char],
        part: Range<usize>,
        size: f64,
    ) -> Vec<Shaped> {
        if part.len() > MAX_SHAPED_CHARS {
            return self.shape_own(&whole[part].iter().collect::<String>(), size);
        }
        let planned = match plan {
            SpanPlan::Whole(classes) => classes
                .as_ref()
                .map(|classes| classes[part.clone()].to_vec()),
            SpanPlan::PerPart => self.plan_fallback(&whole[part.clone()], Layout::Spans),
        };
        match planned {
            Some(classes) => self.shape_planned(&whole[part], &classes, fallback_faces(), size),
            None => self.shape_own(&whole[part].iter().collect::<String>(), size),
        }
    }

    /// [`shape_part`](Self::shape_part) of a part that starts the whole
    /// text being drawn (see [`shape_lead`](Self::shape_lead)).
    pub fn shape_lead_part(
        &self,
        plan: &SpanPlan,
        whole: &[char],
        part: Range<usize>,
        size: f64,
    ) -> Vec<Shaped> {
        let text: String = whole[part.clone()].iter().collect();
        let mut shaped = self.shape_part(plan, whole, part, size);
        self.seat_lone_mark(&text, &mut shaped, size);
        shaped
    }

    /// [`shape_text`](Self::shape_text) of text that starts the whole text
    /// being drawn, where a combining mark with no base has the room of a
    /// dotted circle.
    pub fn shape_lead(&self, text: &str, size: f64) -> Vec<Shaped> {
        let mut shaped = self.shape_text(text, size);
        self.seat_lone_mark(text, &mut shaped, size);
        shaped
    }

    // Compatibility: a combining mark that starts the whole text (not a
    // run after other text, a line after a break, or a part after a tab)
    // has no base to join, and takes the room of a dotted circle in the
    // face it comes from, a character cell in the monospaced default face;
    // the marks after it join it, and a mark after a box or a space joins
    // that. After Hangul and some other characters RRDtool gives a mark
    // room where Rondi does not (SV-141 unsettled 30).
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
    fn seat_lone_mark(&self, text: &str, shaped: &mut [Shaped], size: f64) {
        if !FALLBACK_MODELLED {
            return;
        }
        let Some(first) = shaped.first_mut() else {
            return;
        };
        if matches!(first.source, Source::Box(_)) {
            // A box for a mark no face has also gets the room of a dotted
            // circle of the text's own face, beside its own.
            if text.chars().next().is_some_and(fallback::is_combining) {
                first.advance += self.dotted_circle(size);
                // The circle is a character of the text's own face, which
                // gives the line the face's height again.
                first.glyphs.push(PlacedGlyph {
                    id: 0,
                    x: 0.0,
                    y: 0.0,
                });
            }
            return;
        }
        if first.advance != 0.0 || first.glyphs.is_empty() {
            return;
        }
        let face = match &first.source {
            Source::Own => self,
            Source::Fallback(face) => face,
            Source::Box(_) => return,
        };
        // The circle is drawn, and the mark after it, one circle on.
        if let Some(circle) = face.glyph_id('\u{25CC}') {
            let room = face.dotted_circle(size);
            for glyph in &mut first.glyphs {
                glyph.x += room;
            }
            first.glyphs.insert(
                0,
                PlacedGlyph {
                    id: circle,
                    x: 0.0,
                    y: 0.0,
                },
            );
            first.advance = room;
            first.drawn = true;
        }
    }

    /// The advance of a dotted circle in this face at `size` points.
    fn dotted_circle(&self, size: f64) -> f64 {
        self.shape_own("\u{25CC}", size)
            .first()
            .map_or(0.0, |one| one.advance)
    }

    /// Where each of `chars` gets its glyph from, with the characters the
    /// face lacks taken from other faces; `None` when there are none, on a
    /// host without the model, or for a text beyond [`MAX_PLANNED_CHARS`].
    fn plan_fallback(&self, chars: &[char], layout: Layout) -> Option<Vec<fallback::Class>> {
        if !FALLBACK_MODELLED || self.live().is_none() || chars.len() > MAX_PLANNED_CHARS {
            return None;
        }
        let own_only = |at: usize| {
            let next = chars.get(at + 1).copied();
            fallback::classify(chars[at], next, self, &[] as &[Face]) == fallback::Class::Own
        };
        if (0..chars.len()).all(own_only) {
            return None;
        }
        let mut classes = fallback::plan(chars, self, fallback_faces(), layout);
        if !BOXES_MODELLED.get() {
            for class in &mut classes {
                if *class == fallback::Class::Box {
                    *class = fallback::Class::Own;
                }
            }
        }
        Some(classes)
    }

    /// `chars` shaped from the sources `classes` give each: this face,
    /// the `others`, a box, or nothing.
    fn shape_planned(
        &self,
        chars: &[char],
        classes: &[fallback::Class],
        others: &[Face],
        size: f64,
    ) -> Vec<Shaped> {
        let mut shaped = Vec::with_capacity(chars.len());
        let unseen = fallback::unseen_spaces(chars, classes);
        for (class, span) in fallback::runs(classes) {
            let run = &chars[span];
            match class {
                fallback::Class::Own => {
                    shaped.extend(self.shape_own(&run.iter().collect::<String>(), size));
                }
                fallback::Class::Other(number) => {
                    shaped.extend(others[number].shape_other(run, size));
                }
                fallback::Class::Box => shaped.extend(run.iter().map(|&ch| boxed(ch, size))),
                fallback::Class::Zero => shaped.extend(run.iter().map(|_| nothing())),
            }
        }
        for (one, _) in shaped
            .iter_mut()
            .zip(&unseen)
            .filter(|&(_, &hidden)| hidden)
        {
            one.drawn = false;
        }
        shaped
    }

    /// `run` shaped in this face as the fallback for characters of another.
    fn shape_other(&self, run: &[char], size: f64) -> Vec<Shaped> {
        self.shape_own(&run.iter().collect::<String>(), size)
            .into_iter()
            .map(|shaped| Shaped {
                source: Source::Fallback(self.clone()),
                ..shaped
            })
            .collect()
    }

    /// `text` shaped with this face alone.
    fn shape_own(&self, text: &str, size: f64) -> Vec<Shaped> {
        let scale = self
            .live()
            .map(|loaded| size * PIXELS_PER_POINT / loaded.units_per_em);
        if let (Some(loaded), Some(scale)) = (self.live(), scale)
            && scale.is_finite()
            && text.chars().nth(MAX_SHAPED_CHARS).is_none()
        {
            let Some(units) = guarded_by(loaded, || loaded.shape(text)) else {
                loaded.fail();
                return self.shape_text(text, size);
            };
            let pixels = |units: i32| whole_pixels(f64::from(units) * scale);
            return units
                .into_iter()
                .map(|glyphs| {
                    let mut pen = 0.0;
                    let placed = glyphs
                        .iter()
                        .map(|glyph| {
                            let placed = PlacedGlyph {
                                id: glyph.id,
                                x: pen + pixels(glyph.x_offset),
                                y: -pixels(glyph.y_offset),
                            };
                            pen += pixels(glyph.advance);
                            placed
                        })
                        .collect();
                    Shaped {
                        advance: pen,
                        drawn: glyphs.iter().any(|glyph| glyph.advance != 0),
                        glyphs: placed,
                        source: Source::Own,
                    }
                })
                .collect();
        }
        let advance = builtin::advance(size);
        text.chars()
            .map(|_| Shaped {
                advance,
                drawn: true,
                glyphs: Vec::new(),
                source: Source::Own,
            })
            .collect()
    }

    /// The advance of each character of `text` at `size` points, in whole
    /// pixels, as [`shape`](Self::shape) measures them.
    pub fn advances_text(&self, text: &str, size: f64) -> Vec<f64> {
        self.shape_lead(text, size)
            .into_iter()
            .map(|shaped| shaped.advance)
            .collect()
    }

    /// The advance of one character cell at `size` points, in whole pixels:
    /// the advance of `0`. In the monospaced default faces every character
    /// has it (GR-60); a proportional face gives the cell RRDtool
    /// measures with (GR-61).
    pub fn advance(&self, size: f64) -> f64 {
        self.advances_text("0", size)
            .first()
            .copied()
            .unwrap_or(0.0)
    }

    /// Width of `text` at `size` points. A tab advances to the next
    /// multiple of `tab` pixels from the start of the text that lies beyond
    /// `skip` (GR-64).
    pub fn width_text(&self, text: &str, size: f64, tab: f64, skip: f64) -> f64 {
        pen_width(text, &self.shape_lead(text, size), tab, skip)
    }

    /// [`width_text`](Self::width_text) of a line after the first of a
    /// text, where a mark with no base has no room.
    pub fn width_later_line(&self, text: &str, size: f64, tab: f64, skip: f64) -> f64 {
        pen_width(text, &self.shape_text(text, size), tab, skip)
    }

    /// Width and height of `text` at `size` points as a block of lines
    /// (SV-141): as wide as its widest line and as tall as all of them,
    /// each at least a line of the face and taller when it holds a box.
    /// Tabs are stopped as [`width`](Self::width) does for each line.
    pub fn block(&self, text: &str, size: f64, tab: f64, skip: f64) -> (f64, f64) {
        let (mut width, mut height) = (0.0_f64, 0.0);
        for (index, range) in split_lines(text).into_iter().enumerate() {
            let line = &text[range];
            let shaped = if index == 0 {
                self.shape_lead(line, size)
            } else {
                self.shape_text(line, size)
            };
            width = width.max(pen_width(line, &shaped, tab, skip));
            height += self.line_extent(&shaped, size);
        }
        (width, height)
    }

    /// The height of a line of `shaped` text at `size` points: the face's
    /// line, taller when it holds a box or a glyph of a taller face, and
    /// as tall as its boxes when it holds nothing else (SV-141).
    pub fn line_extent(&self, shaped: &[Shaped], size: f64) -> f64 {
        let reach = self.line_reach(shaped, size);
        reach.ascent + reach.descent
    }

    /// How far a line of `shaped` text reaches above and below its
    /// baseline, as [`line_extent`](Self::line_extent) has it.
    pub fn line_reach(&self, shaped: &[Shaped], size: f64) -> Reach {
        if let Some(alone) = alone_reach(shaped, size) {
            return alone;
        }
        let beyond = reach(shaped, size);
        Reach {
            ascent: self.ascent(size).max(beyond.ascent),
            descent: self.descent(size).max(beyond.descent),
        }
    }

    /// Pixels from the top of a line of text to its baseline at `size`
    /// points, rounded up (GR-60).
    pub fn ascent(&self, size: f64) -> f64 {
        match self.live() {
            Some(loaded) => (size * PIXELS_PER_POINT * loaded.ascent / loaded.units_per_em).ceil(),
            None => builtin::ascent(size),
        }
    }

    /// Pixels from the baseline to the bottom of a line of text at `size`
    /// points, rounded up (GR-60).
    pub fn descent(&self, size: f64) -> f64 {
        match self.live() {
            Some(loaded) => (size * PIXELS_PER_POINT * loaded.descent / loaded.units_per_em).ceil(),
            None => builtin::descent(size),
        }
    }

    /// The size and placement the face gives subscripts, when it has them.
    pub fn subscript(&self) -> Option<Script> {
        match self.live() {
            Some(loaded) => loaded.subscript,
            None => Some(builtin::SUBSCRIPT),
        }
    }

    /// The size and placement the face gives superscripts, when it has
    /// them.
    pub fn superscript(&self) -> Option<Script> {
        match self.live() {
            Some(loaded) => loaded.superscript,
            None => Some(builtin::SUPERSCRIPT),
        }
    }

    /// Where the face puts the lines under and through its text.
    pub fn rules(&self) -> Rules {
        match self.live() {
            Some(loaded) => loaded.rules,
            None => builtin::RULES,
        }
    }

    /// Height of one line of text at `size` points.
    pub fn line_height(&self, size: f64) -> f64 {
        self.ascent(size) + self.descent(size)
    }

    /// Height of a line without any text at `size` points.
    // Compatibility: on macOS the ascent and the descent of such a line
    // are added before the sum is rounded up, so it can be a pixel lower
    // than a line of text; on Linux the two heights are the same.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-138.
    pub fn empty_line_height(&self, size: f64) -> f64 {
        match self.live() {
            Some(loaded) if cfg!(target_os = "macos") => {
                (size * PIXELS_PER_POINT * (loaded.ascent + loaded.descent) / loaded.units_per_em)
                    .ceil()
            }
            _ => self.line_height(size),
        }
    }

    /// Whether the face has a glyph for `ch`; never for the built-in face.
    pub fn has_glyph(&self, ch: char) -> bool {
        self.glyph_id(ch).is_some()
    }

    /// The face's glyph for `ch`, if it has one.
    fn glyph_id(&self, ch: char) -> Option<u32> {
        let loaded = self.live()?;
        guarded_by(loaded, || {
            loaded
                .font
                .charmap()
                .map_unicode(ch)
                .map(|glyph| glyph.to_u32())
                .filter(|&glyph| glyph != 0)
        })
    }

    /// The unhinted outline of `ch` at `size` points, or `None` when the
    /// face cannot draw it: the built-in face, a character the face lacks,
    /// or a glyph that fails or exceeds the limits. A blank glyph has an
    /// empty outline. A face whose drawing panics is marked failed.
    pub fn outline(&self, ch: char, size: f64) -> Option<Vec<Segment>> {
        let loaded = self.live()?;
        guarded_by(loaded, || {
            let glyph = loaded.font.charmap().map_unicode(ch)?;
            loaded.outline(glyph, size, self.synthetic)
        })
    }

    /// The unhinted outline of the face's glyph `glyph` (from
    /// [`Shaped::glyphs`]) at `size` points, with the limits of
    /// [`outline`](Self::outline).
    pub fn glyph_outline(&self, glyph: u32, size: f64) -> Option<Vec<Segment>> {
        let loaded = self.live()?;
        guarded_by(loaded, || {
            loaded.outline(skrifa::GlyphId::new(glyph), size, self.synthetic)
        })
    }
}

/// The built-in face's metrics: DejaVu Sans Mono's advance, ascent and
/// descent in its 2048-unit em.
//
// Compatibility: widths, heights and tab stops are fitted to `graphv`
// coordinates at legend sizes from 1 to 40 points in steps of 0.25.
// Provenance: black-box compatibility test; see GR-60 in
// docs/compatibility/graph.md.
mod builtin {
    use super::{PIXELS_PER_POINT, Rules, Script, whole_pixels};

    /// DejaVu Sans Mono's script figures; Menlo's are the same.
    pub(super) const SUBSCRIPT: Script = Script {
        scale: 1433.0 / EM_UNITS,
        offset: 286.0 / EM_UNITS,
    };
    pub(super) const SUPERSCRIPT: Script = Script {
        scale: 1433.0 / EM_UNITS,
        offset: 983.0 / EM_UNITS,
    };

    /// The underline and strike-out figures of the host's default face:
    /// Menlo on macOS, DejaVu Sans Mono elsewhere.
    pub(super) const RULES: Rules = Rules {
        underline: (UNDERLINE_UNITS / EM_UNITS, 90.0 / EM_UNITS),
        strike: (530.0 / EM_UNITS, 102.0 / EM_UNITS),
        ascent: ASCENT_UNITS / EM_UNITS,
    };

    const UNDERLINE_UNITS: f64 = if cfg!(target_os = "macos") {
        130.0
    } else {
        40.0
    };
    const EM_UNITS: f64 = 2048.0;
    const ADVANCE_UNITS: f64 = 1233.0;
    const ASCENT_UNITS: f64 = 1901.0;
    const DESCENT_UNITS: f64 = 483.0;

    pub(super) fn advance(size: f64) -> f64 {
        whole_pixels(size * PIXELS_PER_POINT * ADVANCE_UNITS / EM_UNITS).max(0.0)
    }

    pub(super) fn ascent(size: f64) -> f64 {
        (size * PIXELS_PER_POINT * ASCENT_UNITS / EM_UNITS).ceil()
    }

    pub(super) fn descent(size: f64) -> f64 {
        (size * PIXELS_PER_POINT * DESCENT_UNITS / EM_UNITS).ceil()
    }
}

/// The size and placement a face gives subscripts or superscripts, in ems.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Script {
    /// Height of the script's em.
    pub scale: f64,
    /// Distance of the script's baseline from the line's: below it for a
    /// subscript, above it for a superscript.
    pub offset: f64,
}

/// Where a face puts the lines under and through its text, in ems.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rules {
    /// From the baseline down to the top of the underline, and the
    /// underline's thickness.
    pub underline: (f64, f64),
    /// From the baseline up to the top of the strike-through line, and
    /// that line's thickness.
    pub strike: (f64, f64),
    /// From the baseline up to the top of a line of text.
    pub ascent: f64,
}

/// A parsed face, kept for the process.
struct Loaded {
    font: Font,
    /// Size of the font file the face keeps.
    bytes: u64,
    /// Draws unhinted outlines in font units; never the automatic hinter.
    scaler: ScalerFont,
    units_per_em: f64,
    /// Font units above and below the baseline, both positive.
    ascent: f64,
    descent: f64,
    subscript: Option<Script>,
    superscript: Option<Script>,
    rules: Rules,
    /// Set when shaping or drawing failed in a way that marks the whole
    /// face as bad; the face is then treated as the built-in one.
    failed: AtomicBool,
}

impl Loaded {
    fn new(data: Vec<u8>, index: u32) -> Option<Self> {
        let bytes = data.len() as u64;
        let font = Font::new(data, index)?;
        let metrics = font.metrics();
        // A font whose em is out of range would be measured with a
        // substitute value; refuse it instead.
        if metrics.raw_units_per_em != metrics.units_per_em {
            return None;
        }
        let units_per_em = f64::from(metrics.units_per_em);
        let line = metrics
            .hhea_line
            .filter(|line| line.ascender.to_f64() > 0.0 || line.descender.to_f64() < 0.0)
            .or(metrics.typo_line)?;
        let (ascent, descent) = (line.ascender.to_f64(), -line.descender.to_f64());
        // Lines are as tall as these say, so a face whose line is empty,
        // inverted or more than a few ems tall is refused rather than
        // allowed to stretch the image.
        let sensible = |value: f64| (0.0..=4.0 * units_per_em).contains(&value);
        if !(sensible(ascent) && sensible(descent) && ascent + descent > 0.0) {
            return None;
        }
        // Outline tables only: no bitmaps, colour glyphs, variable
        // composites or Type 1 charstrings.
        let order =
            GlyphSourceOrder::new(&[GlyphSource::Glyf, GlyphSource::Cff2, GlyphSource::Cff]);
        let scaler = ScalerFont::force_unhinted(ScalerSource::new(font.clone(), order), None);
        scaler.outline_source()?;
        // The shaper's tables are built on first use and kept inside the
        // font, so they are prepared here, once per face, rather than in
        // the middle of a graph.
        let _ = ShaperFont::new(&font);
        // A script em that is empty or many ems tall is taken as absent.
        let script = |(size, offset): (f64, f64)| {
            let (scale, offset) = (size / units_per_em, offset / units_per_em);
            (scale > 0.0 && scale <= 4.0 && offset.abs() <= 4.0).then_some(Script { scale, offset })
        };
        let style = font.style_metrics();
        let subscript = style
            .subscript
            .map(|em| (em.y_size.to_f64(), em.y_offset.to_f64()))
            .and_then(script);
        let superscript = style
            .superscript
            .map(|em| (em.y_size.to_f64(), em.y_offset.to_f64()))
            .and_then(script);
        // A line the face does not describe, or describes as empty, many
        // ems thick or many ems away, is drawn where the built-in face
        // has it.
        let rule = |(position, thickness): (f64, f64)| {
            let (position, thickness) = (position / units_per_em, thickness / units_per_em);
            (thickness > 0.0 && thickness <= 1.0 && position.abs() <= 4.0)
                .then_some((position, thickness))
        };
        let rules = Rules {
            underline: style
                .underline
                .map(|line| (-line.position.to_f64(), line.thickness.to_f64()))
                .and_then(rule)
                .unwrap_or(builtin::RULES.underline),
            strike: style
                .strike_through
                .map(|line| (line.position.to_f64(), line.thickness.to_f64()))
                .and_then(rule)
                .unwrap_or(builtin::RULES.strike),
            ascent: ascent / units_per_em,
        };
        Some(Self {
            font,
            bytes,
            scaler,
            units_per_em,
            ascent,
            descent,
            subscript,
            superscript,
            rules,
            failed: AtomicBool::new(false),
        })
    }

    fn fail(&self) {
        self.failed.store(true, Ordering::Relaxed);
    }

    /// The glyphs, in font units, that each character of `text` shapes
    /// into.
    fn shape(&self, text: &str) -> Option<Vec<Vec<UnitGlyph>>> {
        let starts: Vec<usize> = text.char_indices().map(|(start, _)| start).collect();
        if starts.len() > MAX_SHAPED_CHARS {
            return None;
        }
        let mut glyphs = vec![Vec::new(); starts.len()];
        if starts.is_empty() {
            return Some(glyphs);
        }
        let shaper = ShaperFont::new(&self.font);
        let mut buffer = Buffer::new();
        buffer.push_str(text);
        buffer.guess_segment_properties();
        if buffer.direction() == Direction::Invalid {
            buffer.set_direction(Direction::LeftToRight);
        }
        if !buffer.allocation_successful() {
            return None;
        }
        harfrust::shape(&shaper, &mut buffer, ShapeOptions::new()).ok()?;
        // Running out of the shaper's work budget is not an error; the
        // buffer reports it here, and the caller then treats the face as
        // failed (docs/DEPENDENCIES.md).
        if !buffer.allocation_successful() {
            return None;
        }
        for (info, position) in buffer.glyph_infos().iter().zip(buffer.glyph_positions()) {
            let cluster = usize::try_from(info.cluster).ok()?;
            // The character the cluster starts at.
            let character = starts
                .partition_point(|&start| start <= cluster)
                .checked_sub(1)?;
            glyphs[character].push(UnitGlyph {
                id: info.glyph_id,
                advance: position.x_advance,
                x_offset: position.x_offset,
                y_offset: position.y_offset,
            });
        }
        Some(glyphs)
    }

    fn outline(
        &self,
        glyph: skrifa::GlyphId,
        size: f64,
        synthetic: Synthetic,
    ) -> Option<Vec<Segment>> {
        let scale = size * PIXELS_PER_POINT / self.units_per_em;
        if !scale.is_finite() {
            return None;
        }
        // A glyph with no outline is blank, as a space is.
        let Some(outline) = self.scaler.outline(glyph) else {
            return Some(Vec::new());
        };
        // A composite glyph can ask for far more working memory than its
        // drawing needs; refuse it before allocating (docs/DEPENDENCIES.md).
        let needed = outline.required_memory_size();
        if needed > MAX_DRAW_MEMORY {
            return None;
        }
        let mut memory = vec![0_u8; needed];
        let mut sink = Sink {
            scale,
            slant: synthetic.slant,
            segments: Vec::new(),
            overflow: false,
        };
        outline
            .draw(DrawMemory::Buffer(&mut memory), &mut sink)
            .ok()?;
        if sink.overflow {
            return None;
        }
        if synthetic.embolden {
            embolden(&mut sink.segments, size * PIXELS_PER_POINT * EMBOLDEN)?;
        }
        Some(sink.segments)
    }
}

/// A shaped glyph in font units, y upwards.
#[derive(Clone, Copy)]
struct UnitGlyph {
    id: u32,
    advance: i32,
    x_offset: i32,
    y_offset: i32,
}

/// Thickens an outline by adding a copy of its contours moved `by` pixels
/// right and up; under the non-zero fill rule the two copies fill their
/// union. `None` when the result would exceed [`MAX_OUTLINE_SEGMENTS`].
//
// Compatibility: an approximation of the reference's emboldening, which
// grows the box of `H` up and to the right by about 1/25 of the size in
// pixels; its exact shape is not specified (unsettled 17). Outlines are
// not compared (SV-60), so no vector depends on it.
// Provenance: black-box compatibility test; graph-svg.md SV-131.
fn embolden(segments: &mut Vec<Segment>, by: f64) -> Option<()> {
    if segments.len().checked_mul(2)? > MAX_OUTLINE_SEGMENTS {
        return None;
    }
    let shifted: Vec<Segment> = segments
        .iter()
        .map(|segment| match *segment {
            Segment::MoveTo(x, y) => Segment::MoveTo(x + by, y - by),
            Segment::LineTo(x, y) => Segment::LineTo(x + by, y - by),
            Segment::QuadTo(cx, cy, x, y) => Segment::QuadTo(cx + by, cy - by, x + by, y - by),
            Segment::CurveTo(cx0, cy0, cx1, cy1, x, y) => {
                Segment::CurveTo(cx0 + by, cy0 - by, cx1 + by, cy1 - by, x + by, y - by)
            }
            Segment::Close => Segment::Close,
        })
        .collect();
    segments.extend(shifted);
    Some(())
}

/// Collects an outline in font units as pixel segments, y downwards,
/// slanted by `slant`.
struct Sink {
    scale: f64,
    slant: f64,
    segments: Vec<Segment>,
    overflow: bool,
}

impl Sink {
    fn point(&self, x: f32, y: f32) -> (f64, f64) {
        let (x, y) = (f64::from(x) * self.scale, f64::from(y) * self.scale);
        // A synthetic slant moves each point right by its height above
        // the baseline times the slant (SV-131).
        (x + self.slant * y, -y)
    }

    fn push(&mut self, segment: Segment) {
        if self.segments.len() >= MAX_OUTLINE_SEGMENTS {
            self.overflow = true;
        } else {
            self.segments.push(segment);
        }
    }
}

impl PathSink for Sink {
    fn move_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.point(x, y);
        self.push(Segment::MoveTo(x, y));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.point(x, y);
        self.push(Segment::LineTo(x, y));
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let (cx0, cy0) = self.point(cx0, cy0);
        let (x, y) = self.point(x, y);
        self.push(Segment::QuadTo(cx0, cy0, x, y));
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let (cx0, cy0) = self.point(cx0, cy0);
        let (cx1, cy1) = self.point(cx1, cy1);
        let (x, y) = self.point(x, y);
        self.push(Segment::CurveTo(cx0, cy0, cx1, cy1, x, y));
    }

    fn close(&mut self) {
        self.push(Segment::Close);
    }
}

#[cfg(test)]
mod tests;
