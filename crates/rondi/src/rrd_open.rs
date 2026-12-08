//! Opening an existing `.rrd` file: the checks made before any command
//! uses it, in their order and with their error texts, and the decoded
//! header that every reader and writer of the file starts from.
//!
//! Provenance: specification (docs/compatibility/open.md OP-1 to OP-10;
//! the layout of docs/compatibility/create.md CR-38 to CR-46). Written from
//! those documents, their vectors and the callers' use of [`RrdInfo`],
//! without reading the reader it replaces.
//!
//! The file is read with ordinary reads, and only the header sections are
//! held in memory; the rows are left on disk for the commands that walk
//! them.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

use crate::rpn::ComputeProgram;
use crate::rrd_binary::{
    CDP_PREP_LEN, DS_DEF_LEN, FLOAT_COOKIE, PDP_PREP_LEN, RRA_DEF_LEN, RRA_PTR_LEN, RrdArchiveInfo,
    RrdCdpPrepInfo, RrdDataSourceInfo, RrdInfo, STAT_HEAD_LEN, VALUE_LEN,
};
use crate::storage::StoreError;

/// Field offsets inside the 128-byte header (CR-38).
const COOKIE: &[u8; 4] = b"RRD\0";
const VERSION_FIELD: Range<usize> = 4..9;
const FLOAT_COOKIE_AT: usize = 16;
const DS_COUNT_AT: usize = 24;
const RRA_COUNT_AT: usize = 32;
const STEP_AT: usize = 40;

/// Fixed-width names in DS and archive definitions and in the PDP state.
const NAME_LEN: usize = 20;
const LAST_DS_LEN: usize = 30;
/// Where the ten parameter words start in a DS or archive definition.
const PARAMS_AT: usize = 40;

/// Live head lengths (CR-41, OP-6).
const LIVE_HEAD_LEN: usize = 16;
const OLD_LIVE_HEAD_LEN: usize = 8;

/// The highest layout version this reader understands (OP-6).
const NEWEST_VERSION: i64 = 5;
/// Versions below this one have no microseconds in the live head (OP-6).
const FIRST_USEC_VERSION: i64 = 3;

/// The header sections in file order, named as the error for a file that
/// ends inside one names them (OP-3, OP-7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    StatHead,
    DsDef,
    RraDef,
    LiveHead,
    PdpPrep,
    CdpPrep,
    RraPtr,
}

impl Section {
    fn name(self) -> &'static str {
        match self {
            Section::StatHead => "stat_head",
            Section::DsDef => "ds_def",
            Section::RraDef => "rra_def",
            Section::LiveHead => "live_head",
            Section::PdpPrep => "pdp_prep",
            Section::CdpPrep => "cdp_prep",
            Section::RraPtr => "rra_ptr",
        }
    }

    fn past_end(self) -> StoreError {
        StoreError::RrdFile(format!(
            "reached EOF while loading header rrd->{}",
            self.name()
        ))
    }
}

/// Where each section after the 128-byte header lies, all inside the file.
#[derive(Debug, PartialEq, Eq)]
struct Layout {
    ds_defs: Range<usize>,
    rra_defs: Range<usize>,
    live_head: Range<usize>,
    pdp_preps: Range<usize>,
    cdp_preps: Range<usize>,
    rra_ptrs: Range<usize>,
}

impl Layout {
    /// Places the sections one after another and fails at the first that
    /// does not end inside a file of `file_len` bytes. A length that does
    /// not fit in a `usize` cannot end inside the file either.
    // Provenance: black-box; docs/compatibility/open.md OP-7 (and OP-9 for
    // counts whose sizes do not fit in 64 bits).
    fn new(
        ds_count: u64,
        rra_count: u64,
        live_head_len: usize,
        file_len: usize,
    ) -> Result<Self, Section> {
        let ds = usize::try_from(ds_count).ok();
        let rra = usize::try_from(rra_count).ok();
        let lengths = [
            (Section::DsDef, ds.and_then(|n| n.checked_mul(DS_DEF_LEN))),
            (
                Section::RraDef,
                rra.and_then(|n| n.checked_mul(RRA_DEF_LEN)),
            ),
            (Section::LiveHead, Some(live_head_len)),
            (
                Section::PdpPrep,
                ds.and_then(|n| n.checked_mul(PDP_PREP_LEN)),
            ),
            (
                Section::CdpPrep,
                ds.zip(rra)
                    .and_then(|(ds, rra)| ds.checked_mul(rra))
                    .and_then(|n| n.checked_mul(CDP_PREP_LEN)),
            ),
            (
                Section::RraPtr,
                rra.and_then(|n| n.checked_mul(RRA_PTR_LEN)),
            ),
        ];
        let mut start = STAT_HEAD_LEN;
        let ranges = lengths.map(|(section, length)| {
            let end = length
                .and_then(|length| start.checked_add(length))
                .filter(|&end| end <= file_len)
                .ok_or(section)?;
            let range = start..end;
            start = end;
            Ok(range)
        });
        let [ds_defs, rra_defs, live_head, pdp_preps, cdp_preps, rra_ptrs] = ranges;
        Ok(Layout {
            ds_defs: ds_defs?,
            rra_defs: rra_defs?,
            live_head: live_head?,
            pdp_preps: pdp_preps?,
            cdp_preps: cdp_preps?,
            rra_ptrs: rra_ptrs?,
        })
    }

    /// The header size: where the rows start (OP-8).
    fn end(&self) -> usize {
        self.rra_ptrs.end
    }
}

/// The largest header Rondi reads into memory (OP-11).
const MAX_HEADER_LEN: usize = 64 * 1024 * 1024;

/// Refuses a header larger than [`MAX_HEADER_LEN`] before it is read.
// Provenance: specification (docs/compatibility/open.md OP-11, a Rondi
// resource limit).
fn check_header_size(size: usize) -> Result<(), StoreError> {
    if size > MAX_HEADER_LEN {
        return Err(StoreError::RrdFile(format!(
            "RRD header of {size} bytes exceeds Rondi's 64 MiB limit"
        )));
    }
    Ok(())
}

/// A bounds-checked view of a byte span, read by offset. Every read past
/// its end is an error rather than a panic.
#[derive(Clone, Copy)]
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn span(self, range: Range<usize>) -> Result<Bytes<'a>, StoreError> {
        self.0.get(range).map(Bytes).ok_or_else(truncated)
    }

    fn array<const N: usize>(self, at: usize) -> Result<[u8; N], StoreError> {
        let end = at.checked_add(N).ok_or_else(truncated)?;
        let bytes = self.0.get(at..end).ok_or_else(truncated)?;
        bytes.try_into().map_err(|_| truncated())
    }

    fn u64(self, at: usize) -> Result<u64, StoreError> {
        self.array(at).map(u64::from_le_bytes)
    }

    fn i64(self, at: usize) -> Result<i64, StoreError> {
        self.array(at).map(i64::from_le_bytes)
    }

    fn f64(self, at: usize) -> Result<f64, StoreError> {
        self.u64(at).map(f64::from_bits)
    }

    /// Ten consecutive words, the parameter or CDP slots of a record.
    fn words(self, at: usize) -> Result<[u64; 10], StoreError> {
        let mut words = [0; 10];
        for (index, word) in words.iter_mut().enumerate() {
            *word = self.u64(at + index * 8)?;
        }
        Ok(words)
    }

    /// The `index`-th record of `len` bytes.
    fn record(self, index: usize, len: usize) -> Result<Bytes<'a>, StoreError> {
        let start = index.checked_mul(len).ok_or_else(truncated)?;
        self.span(start..start.checked_add(len).ok_or_else(truncated)?)
    }
}

/// A read inside a section the layout has already sized; reaching it means
/// the layout and the decoder disagree.
fn truncated() -> StoreError {
    StoreError::RrdFormat("header record is shorter than its layout".into())
}

/// Reads the definition and PDP texts of a header (OP-12): each runs from
/// its field to the first NUL, past the field's end if the field has none.
// Compatibility: RRDtool reads a text field with no NUL on into the bytes
// after it, so a 20-byte name continues into the type field.
// Provenance: black-box; docs/compatibility/open.md OP-12.
// Rondi policy (OP-12): a text runs at most TEXT_OVERRUN_LIMIT bytes past
// its field and stops at the end of the header, and once a file's texts
// have together run TEXT_OVERRUN_BUDGET bytes past their fields, later
// texts are cut at their fields, so a header with no NUL bytes cannot make
// the scan quadratic.
struct HeaderTexts<'a> {
    header: &'a [u8],
    budget: usize,
}

const TEXT_OVERRUN_LIMIT: usize = 1 << 20;
const TEXT_OVERRUN_BUDGET: usize = 16 << 20;

impl<'a> HeaderTexts<'a> {
    fn new(header: &'a [u8]) -> Self {
        Self {
            header,
            budget: TEXT_OVERRUN_BUDGET,
        }
    }

    /// The text of the `width`-byte field at header offset `at`.
    fn text(&mut self, at: usize, width: usize) -> Result<&'a [u8], StoreError> {
        let end = at.checked_add(width).ok_or_else(truncated)?;
        let field = self.header.get(at..end).ok_or_else(truncated)?;
        if field.contains(&0) || self.budget == 0 {
            return Ok(until_nul(field));
        }
        let reach = TEXT_OVERRUN_LIMIT
            .min(self.budget)
            .min(self.header.len() - end);
        let past = &self.header[end..end + reach];
        let extra = past.iter().position(|&b| b == 0).unwrap_or(past.len());
        self.budget -= extra;
        Ok(&self.header[at..end + extra])
    }
}

fn until_nul(field: &[u8]) -> &[u8] {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    &field[..end]
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Opens `path` for reading, reporting a failure as RRDtool does.
// Provenance: black-box; docs/compatibility/open.md OP-1.
pub(crate) fn open_rrd_read(path: &Path) -> Result<File, StoreError> {
    File::open(path).map_err(|error| {
        StoreError::RrdFile(format!(
            "opening '{}': {}",
            path.display(),
            rrd_strerror(&error)
        ))
    })
}

/// The text of a system error without the `(os error N)` that Rust appends,
/// as the C library's message for it reads.
pub(crate) fn rrd_strerror(error: &io::Error) -> String {
    let text = error.to_string();
    match error.raw_os_error() {
        Some(code) => match text.strip_suffix(&format!(" (os error {code})")) {
            Some(message) => message.to_owned(),
            None => text,
        },
        None => text,
    }
}

/// The value of a version field read like C `atoi`: leading white space,
/// an optional sign, then decimal digits up to the first other byte. No
/// digits read as 0; values beyond `i64` saturate.
// Provenance: black-box; docs/compatibility/open.md OP-6.
pub(crate) fn version_number(field: &[u8]) -> i64 {
    let is_space = |b: &u8| matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r');
    let start = field
        .iter()
        .position(|b| !is_space(b))
        .unwrap_or(field.len());
    let rest = &field[start..];
    let (negative, digits) = match rest.split_first() {
        Some((b'-', digits)) => (true, digits),
        Some((b'+', digits)) => (false, digits),
        _ => (false, rest),
    };
    let magnitude = digits
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .fold(0_i64, |total, digit| {
            total
                .saturating_mul(10)
                .saturating_add(i64::from(digit - b'0'))
        });
    if negative { -magnitude } else { magnitude }
}

/// Reads and checks the header of an open `.rrd` file.
pub(crate) fn read_info(file: &mut File, path: &Path) -> Result<RrdInfo, StoreError> {
    read_info_and_header(file, path).map(|(info, _, _)| info)
}

/// [`read_info`] with the live head length a `tune` command pinned when it
/// first read the file (`TuneLayout`), whatever version the file now holds.
pub(crate) fn read_info_pinned(
    file: &File,
    path: &Path,
    live_head_len: usize,
) -> Result<RrdInfo, StoreError> {
    read_info_with(file, path, Some(live_head_len)).map(|(info, _, _)| info)
}

/// [`read_info`], also returning the header bytes (`0..header_size`) and the
/// file length, for callers that rewrite the header in place.
pub(crate) fn read_info_and_header(
    file: &File,
    path: &Path,
) -> Result<(RrdInfo, Vec<u8>, u64), StoreError> {
    read_info_with(file, path, None)
}

/// The reader behind [`read_info_and_header`]; `pinned` replaces the live
/// head length the stored version selects.
fn read_info_with(
    file: &File,
    path: &Path,
    pinned: Option<usize>,
) -> Result<(RrdInfo, Vec<u8>, u64), StoreError> {
    if !cfg!(all(target_pointer_width = "64", target_endian = "little")) {
        return Err(StoreError::RrdUnsupported(
            "RRD files can only be read on 64-bit little-endian hosts".into(),
        ));
    }
    let metadata = file.metadata()?;
    let file_len = metadata.len();
    // Provenance: black-box; docs/compatibility/open.md OP-1 (an empty
    // file or a directory fails as the system's mapping call does). A
    // non-empty regular file always maps, so only the others are probed.
    if file_len == 0 || !metadata.is_file() {
        probe_mapping(file, file_len).map_err(|error| {
            StoreError::RrdFile(format!(
                "mmaping file '{}': {}",
                path.display(),
                rrd_strerror(&error)
            ))
        })?;
    }
    // A length beyond `usize` cannot be reached here (64-bit hosts only),
    // and would only make every section fit.
    let file_size = usize::try_from(file_len).unwrap_or(usize::MAX);

    // Provenance: black-box; docs/compatibility/open.md OP-2 (the order of
    // the checks below) and OP-3.
    if file_size < STAT_HEAD_LEN {
        return Err(Section::StatHead.past_end());
    }
    let mut reader = file;
    reader.seek(SeekFrom::Start(0))?;
    let mut header = vec![0_u8; STAT_HEAD_LEN];
    reader.read_exact(&mut header)?;
    let head = Bytes(&header);

    // Provenance: black-box; docs/compatibility/open.md OP-4.
    if head.array::<4>(0)? != *COOKIE {
        return Err(StoreError::RrdFile(format!(
            "'{}' is not an RRD file",
            path.display()
        )));
    }
    // Provenance: black-box; docs/compatibility/open.md OP-5 (bit-exact).
    if head.u64(FLOAT_COOKIE_AT)? != FLOAT_COOKIE.to_bits() {
        return Err(StoreError::RrdFile(
            "This RRD was created on another architecture".into(),
        ));
    }
    // Provenance: black-box; docs/compatibility/open.md OP-6.
    let version_text = until_nul(&header[VERSION_FIELD]).to_vec();
    let version = version_number(&version_text);
    if version > NEWEST_VERSION {
        return Err(StoreError::RrdFile(format!(
            "can't handle RRD file version {}",
            lossy(&version_text)
        )));
    }
    let live_head_len = pinned.unwrap_or(if version < FIRST_USEC_VERSION {
        OLD_LIVE_HEAD_LEN
    } else {
        LIVE_HEAD_LEN
    });

    let ds_count = head.u64(DS_COUNT_AT)?;
    let rra_count = head.u64(RRA_COUNT_AT)?;
    let step = head.u64(STEP_AT)?;
    let layout =
        Layout::new(ds_count, rra_count, live_head_len, file_size).map_err(Section::past_end)?;
    check_header_size(layout.end())?;

    header.resize(layout.end(), 0);
    reader.read_exact(&mut header[STAT_HEAD_LEN..])?;
    let bytes = Bytes(&header);

    let rra_defs = bytes.span(layout.rra_defs.clone())?;
    let ds = layout.ds_defs.len() / DS_DEF_LEN;
    let rra = layout.rra_defs.len() / RRA_DEF_LEN;
    let rows = (0..rra)
        .map(|index| rra_defs.record(index, RRA_DEF_LEN)?.u64(24))
        .collect::<Result<Vec<_>, _>>()?;

    // Compatibility: the row length is summed with wrapping 64-bit
    // arithmetic and only that total is checked, so a damaged row count
    // can still open (docs/COMPATIBILITY_DEFECTS.md ID-001); commands that
    // walk the rows check each archive against the file themselves.
    // Provenance: black-box; docs/compatibility/open.md OP-8 and OP-9.
    let row_len = (ds * VALUE_LEN) as u64;
    let mut data_offsets = Vec::with_capacity(rra);
    let mut data_end = layout.end() as u64;
    for &count in &rows {
        data_offsets.push(data_end);
        data_end = data_end.wrapping_add(count.wrapping_mul(row_len));
    }
    if file_len < data_end {
        // Compatibility: the required size is printed as a signed number,
        // so a size of 2^63 or more shows as negative.
        // Provenance: black-box; docs/compatibility/open.md OP-8.
        return Err(StoreError::RrdFile(format!(
            "'{}' is too small (should be {} bytes)",
            path.display(),
            data_end as i64
        )));
    }

    let mut texts = HeaderTexts::new(bytes.span(0..layout.end())?.0);
    let data_sources = decode_data_sources(bytes, &layout, ds, &mut texts, file)?;
    let archives = decode_archives(bytes, &layout, ds, rra, &data_offsets, &mut texts)?;
    let live_head = bytes.span(layout.live_head.clone())?;
    let info = RrdInfo {
        version: lossy(&version_text),
        step,
        last_update: live_head.i64(0)?,
        last_update_usec: if live_head_len == LIVE_HEAD_LEN {
            live_head.u64(8)?
        } else {
            0
        },
        header_size: layout.end(),
        live_head_len,
        data_sources,
        archives,
    };
    Ok((info, header, file_len))
}

/// DS definitions (CR-39, CP-5) with their PDP state (CR-42). `file` is
/// read only for the names of TM-66.
fn decode_data_sources(
    bytes: Bytes<'_>,
    layout: &Layout,
    ds: usize,
    texts: &mut HeaderTexts<'_>,
    file: &File,
) -> Result<Vec<RrdDataSourceInfo>, StoreError> {
    let defs = bytes.span(layout.ds_defs.clone())?;
    let preps = bytes.span(layout.pdp_preps.clone())?;
    let def_at = |index: usize| layout.ds_defs.start + index * DS_DEF_LEN;
    // A computed source keeps its expression where the other types keep
    // heartbeat and bounds (CP-5); an undecodable one has no program and
    // shows as empty (update.md keeps it unknown). `COMPUTE` ends inside
    // its field, so the field alone tells.
    let computed = (0..ds)
        .map(|index| {
            let def = defs.record(index, DS_DEF_LEN)?;
            Ok(until_nul(&def.0[NAME_LEN..2 * NAME_LEN]) == b"COMPUTE")
        })
        .collect::<Result<Vec<bool>, StoreError>>()?;
    let programs = (0..ds)
        .map(|index| {
            let params = defs
                .record(index, DS_DEF_LEN)?
                .span(PARAMS_AT..DS_DEF_LEN)?;
            Ok(computed[index]
                .then(|| ComputeProgram::from_bytes(params.0))
                .flatten())
        })
        .collect::<Result<Vec<_>, StoreError>>()?;
    let past_end = names_past_end(file, &programs, ds, def_at)?;
    // Rondi policy (OP-12): an expression names a source by its whole text
    // while the file's expressions have together copied at most
    // TEXT_OVERRUN_BUDGET bytes of names, and by its 20-byte field after
    // that, so overrun names repeated in expressions stay bounded.
    // Provenance: specification; docs/compatibility/open.md OP-12.
    let rendered = std::cell::Cell::new(TEXT_OVERRUN_BUDGET);
    let name_for_expression = |name: &'_ [u8]| -> usize {
        let left = rendered.get();
        if name.len() <= left {
            rendered.set(left - name.len());
            name.len()
        } else {
            name.len().min(NAME_LEN)
        }
    };
    let names = (0..ds)
        .map(|index| texts.text(def_at(index), NAME_LEN))
        .collect::<Result<Vec<_>, _>>()?;
    let name_of = |index: usize| {
        names
            .get(index)
            .copied()
            .or_else(|| past_end.get(&index).map(Vec::as_slice))
            .map(|name| &name[..name_for_expression(name)])
    };
    (0..ds)
        .zip(programs)
        .map(|(index, program)| {
            let def = defs.record(index, DS_DEF_LEN)?;
            let prep = preps.record(index, PDP_PREP_LEN)?;
            let kind = texts.text(def_at(index) + NAME_LEN, NAME_LEN)?;
            let last_value =
                texts.text(layout.pdp_preps.start + index * PDP_PREP_LEN, LAST_DS_LEN)?;
            let bound = |at| def.f64(at).map(|value| (!value.is_nan()).then_some(value));
            let cdef = computed[index].then(|| {
                program
                    .as_ref()
                    .map(|program| program.render(name_of))
                    .unwrap_or_default()
            });
            Ok(RrdDataSourceInfo {
                name: lossy(names[index]),
                kind: lossy(kind),
                heartbeat: def.u64(PARAMS_AT)?,
                minimum: bound(PARAMS_AT + 8)?,
                maximum: bound(PARAMS_AT + 16)?,
                last_value: lossy(last_value),
                raw_name: names[index].to_vec(),
                raw_kind: kind.to_vec(),
                raw_last_value: last_value.to_vec(),
                pdp_value: prep.f64(40)?,
                unknown_seconds: prep.u64(32)?,
                cdef,
                program,
            })
        })
        .collect()
}

/// The names expressions show for indices past the last source.
// Compatibility: such an index names the text where its definition would
// start, read to its first NUL into the rest of the file, and nothing at
// or past the end of the file. Rondi policy: as for OP-12, a text stops
// after 1 MiB, and after 16 MiB for all of them together.
// Provenance: black-box; docs/compatibility/tune-modify.md TM-66.
fn names_past_end(
    file: &File,
    programs: &[Option<ComputeProgram>],
    ds: usize,
    def_at: impl Fn(usize) -> usize,
) -> Result<std::collections::BTreeMap<usize, Vec<u8>>, StoreError> {
    let mut names = std::collections::BTreeMap::new();
    let mut budget = TEXT_OVERRUN_BUDGET;
    for index in programs
        .iter()
        .flatten()
        .flat_map(ComputeProgram::variables)
    {
        if index < ds || names.contains_key(&index) {
            continue;
        }
        let name = read_text_at(file, def_at(index) as u64, TEXT_OVERRUN_LIMIT.min(budget))?;
        budget -= name.len();
        names.insert(index, name);
    }
    Ok(names)
}

/// The bytes of `file` from `at` up to the first NUL, at most `limit` of
/// them, stopping at the end of the file. The file position is kept.
fn read_text_at(mut file: &File, at: u64, limit: usize) -> io::Result<Vec<u8>> {
    let resume = file.stream_position()?;
    file.seek(SeekFrom::Start(at))?;
    let mut reader = file.take(limit as u64);
    let mut text = Vec::new();
    let mut chunk = [0_u8; 256];
    loop {
        let read = match reader.read(&mut chunk) {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let piece = &chunk[..read];
        match piece.iter().position(|&byte| byte == 0) {
            Some(end) => {
                text.extend_from_slice(&piece[..end]);
                break;
            }
            None if read == 0 => break,
            None => text.extend_from_slice(piece),
        }
    }
    file.seek(SeekFrom::Start(resume))?;
    Ok(text)
}

/// Archive definitions (CR-40, CR-36) with their CDP state (CR-43, CR-45)
/// and current-row words (CR-44, OP-10: kept as stored).
fn decode_archives(
    bytes: Bytes<'_>,
    layout: &Layout,
    ds: usize,
    rra: usize,
    data_offsets: &[u64],
    texts: &mut HeaderTexts<'_>,
) -> Result<Vec<RrdArchiveInfo>, StoreError> {
    let defs = bytes.span(layout.rra_defs.clone())?;
    let preps = bytes.span(layout.cdp_preps.clone())?;
    let pointers = bytes.span(layout.rra_ptrs.clone())?;
    (0..rra)
        .map(|index| {
            let def = defs.record(index, RRA_DEF_LEN)?;
            let consolidation =
                texts.text(layout.rra_defs.start + index * RRA_DEF_LEN, NAME_LEN)?;
            let param_words = def.words(PARAMS_AT)?;
            let cdp_prep = (0..ds)
                .map(|source| {
                    let prep = preps.record(index * ds + source, CDP_PREP_LEN)?;
                    let words = prep.words(0)?;
                    Ok(RrdCdpPrepInfo {
                        value: f64::from_bits(words[0]),
                        unknown_datapoints: words[1],
                        primary_value: f64::from_bits(words[8]),
                        secondary_value: f64::from_bits(words[9]),
                        words,
                    })
                })
                .collect::<Result<Vec<_>, StoreError>>()?;
            Ok(RrdArchiveInfo {
                consolidation: lossy(consolidation),
                raw_consolidation: consolidation.to_vec(),
                rows: def.u64(24)?,
                pdp_per_row: def.u64(32)?,
                xff: f64::from_bits(param_words[0]),
                param_words,
                current_row: pointers.u64(index * RRA_PTR_LEN)?,
                cdp_prep,
                data_offset: data_offsets[index],
            })
        })
        .collect()
}

/// Asks the system to map the whole file and unmaps it at once, so a file
/// it cannot map fails with the system's own error. Called only for an
/// empty file or one that is not a regular file (a directory, a device),
/// so an ordinary `.rrd` file is never mapped (docs/DEPENDENCIES.md rule
/// 8). The mapping is never read; the contents come from ordinary reads.
#[cfg(unix)]
fn probe_mapping(file: &File, len: u64) -> io::Result<()> {
    use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
    let len = usize::try_from(len).map_err(|_| io::Error::from_raw_os_error(libc::ENOMEM))?;
    // SAFETY: the kernel picks the address (null hint), so no existing
    // memory is replaced, and nothing dereferences the mapping before it
    // is removed below.
    let address = unsafe {
        mmap(
            std::ptr::null_mut(),
            len,
            ProtFlags::READ,
            MapFlags::SHARED,
            file,
            0,
        )
    }?;
    // SAFETY: `address` and `len` are exactly the mapping created above,
    // and no reference into it exists.
    unsafe { munmap(address, len) }?;
    Ok(())
}

/// Without a mapping call, the one failure every covered system reports:
/// an empty file cannot be mapped.
#[cfg(not(unix))]
fn probe_mapping(_file: &File, len: u64) -> io::Result<()> {
    if len == 0 {
        Err(io::Error::from(io::ErrorKind::InvalidInput))
    } else {
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const ROWS: u64 = 3;

    #[test]
    fn texts_past_the_end_stop_at_a_nul_the_limit_or_the_file_end() {
        let mut file = tempfile::tempfile().unwrap();
        std::io::Write::write_all(&mut file, b"AVERAGE\0MAX\0tail").unwrap();
        file.seek(SeekFrom::Start(3)).unwrap();
        let read = |at, limit| read_text_at(&file, at, limit).unwrap();
        assert_eq!(read(0, 100), b"AVERAGE");
        assert_eq!(read(8, 100), b"MAX");
        assert_eq!(read(1, 3), b"VER");
        // No NUL before the end of the file: the text ends there.
        assert_eq!(read(12, 100), b"tail");
        assert_eq!(read(16, 100), b"");
        assert_eq!(read(1000, 100), b"");
        assert_eq!(file.stream_position().unwrap(), 3);
    }

    /// A valid version-3 file: one GAUGE source, one 3-row AVERAGE archive.
    fn valid_file() -> Vec<u8> {
        let mut bytes = vec![0_u8; STAT_HEAD_LEN];
        bytes[..4].copy_from_slice(COOKIE);
        bytes[4..8].copy_from_slice(b"0003");
        bytes[16..24].copy_from_slice(&FLOAT_COOKIE.to_le_bytes());
        bytes[24..32].copy_from_slice(&1_u64.to_le_bytes());
        bytes[32..40].copy_from_slice(&1_u64.to_le_bytes());
        bytes[40..48].copy_from_slice(&300_u64.to_le_bytes());
        let mut ds = vec![0_u8; DS_DEF_LEN];
        ds[..5].copy_from_slice(b"speed");
        ds[20..25].copy_from_slice(b"GAUGE");
        ds[40..48].copy_from_slice(&600_u64.to_le_bytes());
        ds[48..56].copy_from_slice(&f64::NAN.to_le_bytes());
        ds[56..64].copy_from_slice(&100_f64.to_le_bytes());
        bytes.extend(ds);
        let mut rra = vec![0_u8; RRA_DEF_LEN];
        rra[..7].copy_from_slice(b"AVERAGE");
        rra[24..32].copy_from_slice(&ROWS.to_le_bytes());
        rra[32..40].copy_from_slice(&1_u64.to_le_bytes());
        rra[40..48].copy_from_slice(&0.5_f64.to_le_bytes());
        bytes.extend(rra);
        bytes.extend(1_000_000_000_i64.to_le_bytes());
        bytes.extend(7_u64.to_le_bytes());
        let mut pdp = vec![0_u8; PDP_PREP_LEN];
        pdp[0] = b'U';
        pdp[32..40].copy_from_slice(&100_u64.to_le_bytes());
        pdp[40..48].copy_from_slice(&f64::NAN.to_le_bytes());
        bytes.extend(pdp);
        let mut cdp = vec![0_u8; CDP_PREP_LEN];
        cdp[8..16].copy_from_slice(&2_u64.to_le_bytes());
        bytes.extend(cdp);
        bytes.extend(1_u64.to_le_bytes());
        bytes.extend(vec![0_u8; ROWS as usize * VALUE_LEN]);
        bytes
    }

    fn header_len() -> usize {
        STAT_HEAD_LEN
            + DS_DEF_LEN
            + RRA_DEF_LEN
            + LIVE_HEAD_LEN
            + PDP_PREP_LEN
            + CDP_PREP_LEN
            + RRA_PTR_LEN
    }

    fn open(bytes: &[u8]) -> Result<RrdInfo, String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.rrd");
        std::fs::write(&path, bytes).unwrap();
        let mut file = File::open(&path).unwrap();
        read_info(&mut file, Path::new("t.rrd")).map_err(|error| error.to_string())
    }

    fn put(bytes: &mut [u8], at: usize, value: &[u8]) {
        bytes[at..at + value.len()].copy_from_slice(value);
    }

    #[test]
    fn decodes_a_valid_file() {
        let info = open(&valid_file()).unwrap();
        assert_eq!(info.version, "0003");
        assert_eq!(info.step, 300);
        assert_eq!(
            (info.last_update, info.last_update_usec),
            (1_000_000_000, 7)
        );
        assert_eq!(info.header_size, header_len());
        assert_eq!(info.live_head_len, LIVE_HEAD_LEN);
        let source = &info.data_sources[0];
        assert_eq!(
            (source.name.as_str(), source.kind.as_str()),
            ("speed", "GAUGE")
        );
        assert_eq!(source.heartbeat, 600);
        assert_eq!((source.minimum, source.maximum), (None, Some(100.0)));
        assert_eq!(source.raw_last_value, b"U");
        assert_eq!(source.unknown_seconds, 100);
        assert!(source.pdp_value.is_nan());
        assert_eq!(source.cdef, None);
        let archive = &info.archives[0];
        assert_eq!(archive.consolidation, "AVERAGE");
        assert_eq!((archive.rows, archive.pdp_per_row), (ROWS, 1));
        assert_eq!(archive.xff, 0.5);
        assert_eq!(archive.current_row, 1);
        assert_eq!(archive.cdp_prep[0].unknown_datapoints, 2);
        assert_eq!(archive.data_offset, header_len() as u64);
    }

    #[test]
    fn checks_run_in_the_specified_order() {
        let valid = valid_file();
        let mut short_bad_cookie = valid[..127].to_vec();
        short_bad_cookie[0] = b'X';
        assert_eq!(
            open(&short_bad_cookie).unwrap_err(),
            "reached EOF while loading header rrd->stat_head"
        );
        let mut bad_everything = valid.clone();
        put(&mut bad_everything, 0, b"XRD\0");
        put(&mut bad_everything, 16, &0_u64.to_le_bytes());
        put(&mut bad_everything, 4, b"0009");
        assert_eq!(
            open(&bad_everything[..200]).unwrap_err(),
            "'t.rrd' is not an RRD file"
        );
        put(&mut bad_everything, 0, COOKIE);
        assert_eq!(
            open(&bad_everything[..200]).unwrap_err(),
            "This RRD was created on another architecture"
        );
        put(&mut bad_everything, 16, &FLOAT_COOKIE.to_le_bytes());
        assert_eq!(
            open(&bad_everything[..200]).unwrap_err(),
            "can't handle RRD file version 0009"
        );
        assert_eq!(
            open(&valid[..valid.len() - 1]).unwrap_err(),
            format!("'t.rrd' is too small (should be {} bytes)", valid.len())
        );
    }

    #[test]
    fn empty_file_fails_to_map() {
        assert_eq!(
            open(&[]).unwrap_err(),
            "mmaping file 't.rrd': Invalid argument"
        );
    }

    #[test]
    fn version_reads_like_atoi() {
        for (field, value) in [
            (&b"0003"[..], 3),
            (b"0005", 5),
            (b" 6", 6),
            (b"\x0b\t-6", -6),
            (b"+3", 3),
            (b"5abc", 5),
            (b"0003x", 3),
            (b"", 0),
            (b"abcd", 0),
            (b"-", 0),
            (b"99999999999999999999999", i64::MAX),
        ] {
            assert_eq!(version_number(field), value, "{field:?}");
        }
    }

    #[test]
    fn old_versions_have_an_eight_byte_live_head() {
        let mut bytes = valid_file();
        put(&mut bytes, 4, b"0002");
        let live = STAT_HEAD_LEN + DS_DEF_LEN + RRA_DEF_LEN;
        bytes.drain(live + 8..live + 16);
        let info = open(&bytes).unwrap();
        assert_eq!(info.live_head_len, OLD_LIVE_HEAD_LEN);
        assert_eq!(
            (info.last_update, info.last_update_usec),
            (1_000_000_000, 0)
        );
        assert_eq!(info.header_size, header_len() - 8);
        assert_eq!(info.archives[0].current_row, 1);
    }

    #[test]
    fn a_file_ending_inside_a_section_names_it() {
        let valid = valid_file();
        let mut end = STAT_HEAD_LEN;
        for (name, len) in [
            ("ds_def", DS_DEF_LEN),
            ("rra_def", RRA_DEF_LEN),
            ("live_head", LIVE_HEAD_LEN),
            ("pdp_prep", PDP_PREP_LEN),
            ("cdp_prep", CDP_PREP_LEN),
            ("rra_ptr", RRA_PTR_LEN),
        ] {
            end += len;
            assert_eq!(
                open(&valid[..end - 1]).unwrap_err(),
                format!("reached EOF while loading header rrd->{name}")
            );
        }
    }

    #[test]
    fn overflowing_counts_fail_without_panicking() {
        for (at, count, section) in [
            (DS_COUNT_AT, u64::MAX, "ds_def"),
            (DS_COUNT_AT, 1 << 61, "ds_def"),
            (RRA_COUNT_AT, u64::MAX, "rra_def"),
            (RRA_COUNT_AT, 1 << 61, "rra_def"),
            (DS_COUNT_AT, 2, "pdp_prep"),
        ] {
            let mut bytes = valid_file();
            put(&mut bytes, at, &count.to_le_bytes());
            assert_eq!(
                open(&bytes).unwrap_err(),
                format!("reached EOF while loading header rrd->{section}"),
                "{count}"
            );
        }
        for rows in [1 << 60, 1 << 61, u64::MAX] {
            let mut bytes = valid_file();
            put(
                &mut bytes,
                STAT_HEAD_LEN + DS_DEF_LEN + 24,
                &rows.to_le_bytes(),
            );
            // Only the wrapped total is checked (ID-001): 2^61 rows of 8
            // bytes wrap to nothing and 2^64 - 1 rows to 8 bytes short, so
            // both open; 2^60 rows need 2^63 bytes.
            match open(&bytes) {
                Ok(info) => {
                    assert_ne!(rows, 1 << 60);
                    assert_eq!(info.archives[0].rows, rows);
                }
                Err(error) => {
                    assert_eq!(rows, 1 << 60);
                    assert!(error.contains("is too small"), "{error}");
                }
            }
        }
    }

    #[test]
    fn header_size_is_capped_at_64_mib() {
        assert!(check_header_size(MAX_HEADER_LEN).is_ok());
        assert_eq!(
            check_header_size(MAX_HEADER_LEN + 1)
                .unwrap_err()
                .to_string(),
            "RRD header of 67108865 bytes exceeds Rondi's 64 MiB limit"
        );
    }

    #[test]
    fn a_large_header_is_refused_before_it_is_read() {
        // 4194304 sources and one archive, in a sparse file that holds
        // every section (the header alone is 1308623120 bytes).
        let mut bytes = valid_file()[..STAT_HEAD_LEN].to_vec();
        put(&mut bytes, DS_COUNT_AT, &4_194_304_u64.to_le_bytes());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.rrd");
        std::fs::write(&path, &bytes).unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(1_308_623_120)
            .unwrap();
        let mut file = File::open(&path).unwrap();
        assert_eq!(
            read_info(&mut file, Path::new("t.rrd"))
                .unwrap_err()
                .to_string(),
            "RRD header of 1308623120 bytes exceeds Rondi's 64 MiB limit"
        );
    }

    #[test]
    fn a_directory_fails_to_map() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = File::open(dir.path()).unwrap();
        let error = read_info(&mut file, Path::new("d")).unwrap_err();
        assert!(
            error.to_string().starts_with("mmaping file 'd': "),
            "{error}"
        );
    }

    #[test]
    fn layout_rejects_sections_past_the_end() {
        assert_eq!(Layout::new(0, 0, 16, 144).unwrap().end(), 144);
        assert_eq!(Layout::new(0, 0, 16, 143), Err(Section::LiveHead));
        assert_eq!(
            Layout::new(u64::MAX, 0, 16, usize::MAX),
            Err(Section::DsDef)
        );
        assert_eq!(
            Layout::new(1 << 40, 1 << 40, 16, usize::MAX),
            Err(Section::CdpPrep)
        );
    }

    #[test]
    fn a_text_without_nul_runs_to_the_next_nul() {
        let header = b"abcdefghijklmnopqrstGAUGE\0\0\0zz";
        let mut texts = HeaderTexts::new(header);
        assert_eq!(texts.text(0, 20).unwrap(), b"abcdefghijklmnopqrstGAUGE");
        assert_eq!(texts.text(20, 5).unwrap(), b"GAUGE");
        assert_eq!(texts.text(25, 3).unwrap(), b"");
    }

    #[test]
    fn a_text_stops_at_the_end_of_the_header() {
        let mut texts = HeaderTexts::new(b"abcdefgh");
        assert_eq!(texts.text(0, 4).unwrap(), b"abcdefgh");
        assert!(texts.text(6, 4).is_err());
    }

    #[test]
    fn overruns_are_limited_per_text_and_per_file() {
        let header = vec![b'a'; 3 * TEXT_OVERRUN_LIMIT];
        let mut texts = HeaderTexts::new(&header);
        assert_eq!(texts.text(0, 20).unwrap().len(), 20 + TEXT_OVERRUN_LIMIT);
        texts.budget = 5;
        assert_eq!(texts.text(0, 20).unwrap().len(), 25);
        assert_eq!(texts.text(0, 20).unwrap().len(), 20);
    }
}
