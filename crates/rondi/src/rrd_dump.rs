//! `rrdtool dump` of an `.rrd` file.
//!
//! Provenance: specification (docs/compatibility/dump.md DU-1 to DU-5,
//! DU-7 and DU-13 to DU-17; open.md OP-9 and OP-10; holt-winters.md HW-4
//! and HW-5; compute.md CP-8 and CP-9; format-strings.md FS-52). Written
//! from those documents, black-box runs of RRDtool 1.11.0 and the callers'
//! use of the public items, without reading the dump it replaces.
//!
//! The file is opened and checked by `rrd_open`, and everything that can
//! make the dump fail is checked before the first byte is written. The
//! document is then streamed: only the header sections are held in memory,
//! and the rows are read and written a batch at a time.

use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::format_value::{data_value, push_data_value};
use crate::holt_winters;
use crate::rrd_binary::{
    DS_DEF_LEN, PDP_PREP_LEN, RRA_DEF_LEN, RrdArchiveInfo, RrdFileLock, RrdInfo, STAT_HEAD_LEN,
    VALUE_LEN, divides_by_zero, open_rrd_read, read_info_and_header, require_rows_in_file,
    version_number,
};
use crate::storage::StoreError;

/// Which header the document starts with (DU-1, CLI-32).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RrdDumpHeader {
    None,
    Dtd,
    Xsd,
}

impl RrdDumpHeader {
    /// The header text, ending with the open `<rrd>` tag (DU-1).
    pub(crate) fn text(self) -> &'static str {
        match self {
            RrdDumpHeader::Dtd => {
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
                 <!DOCTYPE rrd SYSTEM \"https://oss.oetiker.ch/rrdtool/rrdtool.dtd\">\n\
                 <!-- Round Robin Database Dump -->\n\
                 <rrd>\n"
            }
            RrdDumpHeader::Xsd => {
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
                 <!-- Round Robin Database Dump -->\n\
                 <rrd xmlns=\"https://oss.oetiker.ch/rrdtool/rrdtool-dump.xml\" \
                 xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"\n\
                 \txsi:schemaLocation=\"https://oss.oetiker.ch/rrdtool/rrdtool-dump.xml \
                 https://oss.oetiker.ch/rrdtool/rrdtool-dump.xsd\">\n"
            }
            RrdDumpHeader::None => "<!-- Round Robin Database Dump -->\n<rrd>\n",
        }
    }
}

/// The DS types RRDtool knows.
// Provenance: specification; create.md section 5, tune-header.md TH-7.
const DS_TYPES: [&[u8]; 7] = [
    b"GAUGE",
    b"COUNTER",
    b"DERIVE",
    b"ABSOLUTE",
    b"DCOUNTER",
    b"DDERIVE",
    b"COMPUTE",
];

/// The consolidation functions RRDtool knows.
// Provenance: specification; cli.md CLI-29, holt-winters.md HW-4.
const CONSOLIDATIONS: [&[u8]; 10] = [
    b"AVERAGE",
    b"MIN",
    b"MAX",
    b"LAST",
    b"HWPREDICT",
    b"MHWPREDICT",
    b"SEASONAL",
    b"DEVSEASONAL",
    b"DEVPREDICT",
    b"FAILURES",
];

/// The error for a DS type RRDtool does not know, or `None` for a known one.
// Provenance: specification; dump.md DU-13.
pub fn dst_conv_error(kind: &[u8]) -> Option<Vec<u8>> {
    (!DS_TYPES.contains(&kind)).then(|| quoted("unknown data acquisition function", kind))
}

/// The error for a consolidation function RRDtool does not know, or `None`
/// for a known one.
// Provenance: specification; dump.md DU-13, fetch.md.
pub fn cf_conv_error(cf: &[u8]) -> Option<Vec<u8>> {
    (!CONSOLIDATIONS.contains(&cf)).then(|| quoted("unknown consolidation function", cf))
}

fn quoted(what: &str, name: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(what.len() + name.len() + 3);
    message.extend_from_slice(what.as_bytes());
    message.extend_from_slice(b" '");
    message.extend_from_slice(name);
    message.push(b'\'');
    message
}

/// The error `info` and `dump` report after their output for a file with an
/// unknown DS type or consolidation function: the last unknown function if
/// there is one, otherwise the last unknown DS type. The names are the
/// fields' text up to their first NUL; [`RrdDump::name_error`] also follows
/// a name past the end of its field.
// Compatibility: an unknown function wins over an unknown type, and the
// last of each kind is reported.
// Provenance: black-box; dump.md DU-13.
pub fn rrd_name_error(info: &RrdInfo) -> Option<Vec<u8>> {
    last_unknown(
        info.data_sources.iter().map(|s| s.raw_kind.as_slice()),
        info.archives.iter().map(|a| a.raw_consolidation.as_slice()),
    )
}

/// A new file in the temporary directory, readable by this account only,
/// whose name is already removed.
fn unnamed_file() -> std::io::Result<File> {
    use std::hash::{BuildHasher, Hasher};
    let mut options = File::options();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut tries = 0;
    loop {
        let random = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish();
        let path = std::env::temp_dir().join(format!("rondi-dump.{random:016x}"));
        match options.open(&path) {
            Ok(file) => {
                std::fs::remove_file(&path)?;
                return Ok(file);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && tries < 16 => {
                tries += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

fn last_unknown<'a>(
    kinds: impl DoubleEndedIterator<Item = &'a [u8]>,
    functions: impl DoubleEndedIterator<Item = &'a [u8]>,
) -> Option<Vec<u8>> {
    functions
        .rev()
        .find_map(cf_conv_error)
        .or_else(|| kinds.rev().find_map(dst_conv_error))
}

/// A value as dump prints it in `<cdp_prep>`, rows and bounds: `NaN` for
/// any NaN, otherwise `%0.10e` in RRDtool's own printf (DU-2, FS-52).
// Provenance: specification; dump.md DU-15.
pub(crate) fn format_rrd_value(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_owned()
    } else {
        data_value(value)
    }
}

/// A value as dump prints it in `<params>`: as [`format_rrd_value`], but a
/// NaN prints `nan` (HW-4 value forms).
// Provenance: specification; dump.md DU-15, holt-winters.md HW-4.
pub(crate) fn format_rrd_float(value: f64) -> String {
    data_value(value)
}

fn push_value(out: &mut String, value: f64) {
    if value.is_nan() {
        out.push_str("NaN");
    } else {
        push_data_value(out, value);
    }
}

/// The stamp of the row `back` rows before the newest of an archive whose
/// rows are `row_seconds` long, on unsigned 64-bit words (DU-16).
// Compatibility: the last update is taken as an unsigned word, rounded
// down to the row length, and the result wraps modulo 2^64.
// Provenance: specification; dump.md DU-16.
fn row_stamp(last_update: i64, row_seconds: u64, back: u64) -> i64 {
    let last = last_update as u64;
    let newest = last - last % row_seconds;
    newest.wrapping_sub(back.wrapping_mul(row_seconds)) as i64
}

/// Where a text item lies: an absolute file offset.
type TextAt = usize;

/// The most bytes of a name kept for the error message of DU-13 or for a
/// `COMPUTE` expression, and of all names kept for the expressions.
// Rondi policy: a name with no NUL is followed for at most 1 MiB, and the
// names a file's expressions copy for at most 16 MiB together; past that a
// name is its field (dump.md DU-15).
// Provenance: specification; dump.md DU-15.
const HELD_TEXT_LIMIT: usize = 1 << 20;
const HELD_TEXT_BUDGET: usize = 16 << 20;

/// The width of a DS name field (create.md CR-39).
const NAME_FIELD_LEN: usize = 20;

/// The longest line that shows a text item (DU-15).
const TEXT_LINE_LIMIT: usize = 255;

/// A file of at most this many bytes is copied to memory by
/// [`RrdDump::release_lock`], a larger one to a temporary file.
const COPY_IN_MEMORY: u64 = 16 << 20;

/// Where a dump reads the rows.
trait DumpSource: Read + Seek + Send {}

impl<T: Read + Seek + Send> DumpSource for T {}

impl Read for RrdFileLock {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        File::read(self, out)
    }
}

impl Seek for RrdFileLock {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        File::seek(self, to)
    }
}

/// An `.rrd` file opened and checked for `dump`: its header is read, every
/// condition that would fail the dump has been checked, and the shared
/// lock is held until it is dropped or [`RrdDump::release_lock`] is called.
pub struct RrdDump {
    file: Box<dyn DumpSource>,
    info: RrdInfo,
    header: Vec<u8>,
    file_len: u64,
    /// Offsets of the PDP state and of the archive definitions.
    pdp_at: usize,
    rra_defs_at: usize,
    /// Each archive's row length *D* and the `<params>` lines of a
    /// Holt-Winters archive.
    archives: Vec<(u64, Option<String>)>,
    /// Each `COMPUTE` source's expression, rendered with the names as
    /// `dump` reads them.
    expressions: Vec<Option<Vec<u8>>>,
    name_error: Option<Vec<u8>>,
}

impl RrdDump {
    /// Opens the `.rrd` file at `path` for dumping.
    pub fn open_path(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref();
        Self::open(open_rrd_read(path)?, path)
    }

    /// Takes a shared RRD lock on a file the caller opened, reads and checks
    /// it (open.md), and checks everything the dump needs. `path` names the
    /// file in errors.
    pub fn open(file: File, path: &Path) -> Result<Self, StoreError> {
        let mut file = RrdFileLock::shared(file)?;
        file.seek(SeekFrom::Start(0))?;
        let (info, header, file_len) = read_info_and_header(&file, path)?;
        let ds = info.data_sources.len();
        let rra = info.archives.len();
        let rra_defs_at = STAT_HEAD_LEN + ds * DS_DEF_LEN;
        let pdp_at = rra_defs_at + rra * RRA_DEF_LEN + info.live_head_len;

        // Rondi policy: a dump that would divide by zero or list rows the
        // file does not hold fails before anything is written (open.md
        // OP-9, DU-16 for D = 0). An archive of 0 rows, which `create`
        // makes for a Holt-Winters period of 0, prints an empty
        // `<database>` as RRDtool does on every build (holt-winters.md
        // HW-28). Rows of no data source take no space, so
        // without data sources a row count above the file length is
        // refused instead of printing up to 2^64 empty rows.
        // Provenance: specification; open.md OP-9, dump.md DU-16.
        let total_rows = info
            .archives
            .iter()
            .try_fold(0_u64, |sum, archive| sum.checked_add(archive.rows));
        if ds == 0 && total_rows.is_none_or(|rows| rows > file_len) {
            return Err(StoreError::RrdUnsupported(
                "RRD has more rows than bytes but no data sources".into(),
            ));
        }
        let mut archives = Vec::with_capacity(rra);
        for archive in &info.archives {
            let row_seconds = archive.pdp_per_row.wrapping_mul(info.step);
            if row_seconds == 0 {
                return Err(divides_by_zero());
            }
            require_rows_in_file(&info, archive, file_len)?;
            // HW-5: a FAILURES window above 28 fails before any output.
            let params =
                holt_winters::dump_params(archive, &info.version).map_err(StoreError::RrdFormat)?;
            archives.push((row_seconds, params));
        }

        let mut dump = RrdDump {
            file: Box::new(file),
            info,
            header,
            file_len,
            pdp_at,
            rra_defs_at,
            archives,
            expressions: Vec::new(),
            name_error: None,
        };
        // Compatibility: a COMPUTE expression names its sources as `dump`
        // reads the names, past the end of a field with no NUL (CP-8).
        // Provenance: black-box; dump.md DU-15.
        if dump
            .info
            .data_sources
            .iter()
            .any(|source| source.is_computed())
        {
            let mut budget = HELD_TEXT_BUDGET;
            let mut names = Vec::with_capacity(ds);
            for index in 0..ds {
                let field = dump.info.data_sources[index].raw_name.clone();
                // A name shorter than its field ended at a NUL inside it.
                let name = if field.len() < NAME_FIELD_LEN {
                    field
                } else {
                    let limit = HELD_TEXT_LIMIT.min(budget).max(NAME_FIELD_LEN);
                    let name = dump.text(STAT_HEAD_LEN + index * DS_DEF_LEN, limit)?;
                    budget = budget.saturating_sub(name.len());
                    name
                };
                names.push(name);
            }
            // Compatibility: an index past the last source names the text
            // where its definition would start, read on into the file,
            // and nothing at or past its end.
            // Provenance: black-box; docs/compatibility/tune-modify.md TM-66.
            let referenced: std::collections::BTreeSet<usize> = dump
                .info
                .data_sources
                .iter()
                .filter_map(|source| source.program.as_ref())
                .flat_map(|program| program.variables())
                .filter(|index| *index >= ds)
                .collect();
            let mut past_end = std::collections::BTreeMap::new();
            for index in referenced {
                let limit = HELD_TEXT_LIMIT.min(budget);
                let name = dump.text(STAT_HEAD_LEN + index * DS_DEF_LEN, limit)?;
                budget = budget.saturating_sub(name.len());
                past_end.insert(index, name);
            }
            let name_of = |index: usize| names.get(index).or_else(|| past_end.get(&index));
            // Every copy of a name into an expression is charged to the
            // budget as it is made, so no expression is built past it; once
            // it is spent, a name appears as the text of its field.
            let left = std::cell::Cell::new(HELD_TEXT_BUDGET);
            let copied = |name: &[u8]| -> usize {
                if name.len() <= left.get() {
                    left.set(left.get() - name.len());
                    name.len()
                } else {
                    name.len().min(NAME_FIELD_LEN)
                }
            };
            dump.expressions = dump
                .info
                .data_sources
                .iter()
                .map(|source| {
                    source.is_computed().then(|| {
                        source
                            .program
                            .as_ref()
                            .map(|program| {
                                program.render(|i| name_of(i).map(|name| &name[..copied(name)]))
                            })
                            .unwrap_or_default()
                    })
                })
                .collect();
        } else {
            dump.expressions = vec![None; ds];
        }
        // DU-13: the last unknown function, else the last unknown type. A
        // known name always ends at a NUL inside its field, so the field
        // text decides which names are unknown; the message then shows the
        // name read past its field.
        let unknown_function = dump
            .info
            .archives
            .iter()
            .rposition(|archive| cf_conv_error(&archive.raw_consolidation).is_some());
        let unknown_type = dump
            .info
            .data_sources
            .iter()
            .rposition(|source| dst_conv_error(&source.raw_kind).is_some());
        dump.name_error = match (unknown_function, unknown_type) {
            (Some(index), _) => Some(quoted(
                "unknown consolidation function",
                &dump.text(rra_defs_at + index * RRA_DEF_LEN, HELD_TEXT_LIMIT)?,
            )),
            (None, Some(index)) => Some(quoted(
                "unknown data acquisition function",
                &dump.text(
                    STAT_HEAD_LEN + index * DS_DEF_LEN + NAME_FIELD_LEN,
                    HELD_TEXT_LIMIT,
                )?,
            )),
            (None, None) => None,
        };
        Ok(dump)
    }

    /// The error to report after the document for an unknown DS type or
    /// consolidation function (DU-13), or `None`.
    pub fn name_error(&self) -> Option<&[u8]> {
        self.name_error.as_deref()
    }

    /// Copies the file and releases its lock, so that writing the document
    /// to a slow reader does not keep others from the file.
    pub fn release_lock(&mut self) -> Result<(), StoreError> {
        self.release_lock_within(COPY_IN_MEMORY)
    }

    fn release_lock_within(&mut self, in_memory: u64) -> Result<(), StoreError> {
        // Bytes past the last archive are not printed, except where a text
        // with no NUL runs on into them, and a sparse file can have many.
        let row_len = (self.info.data_sources.len() * VALUE_LEN) as u64;
        let archives = self.info.archives.iter();
        let used = archives
            .map(|archive| archive.data_offset + archive.rows * row_len)
            .fold(self.header.len() as u64, u64::max);
        self.file_len = self.file_len.min(used + HELD_TEXT_LIMIT as u64);
        self.file.seek(SeekFrom::Start(0))?;
        let mut rows = (&mut self.file).take(self.file_len);
        self.file = if self.file_len > in_memory {
            let mut copy = unnamed_file().map_err(|error| {
                let directory = std::env::temp_dir();
                std::io::Error::new(
                    error.kind(),
                    format!("cannot make a file in {}: {error}", directory.display()),
                )
            })?;
            std::io::copy(&mut rows, &mut copy)?;
            Box::new(copy)
        } else {
            let mut copy = Vec::new();
            rows.read_to_end(&mut copy)?;
            Box::new(Cursor::new(copy))
        };
        Ok(())
    }

    /// Writes the whole document to `out`.
    pub fn write_to(
        &mut self,
        header: RrdDumpHeader,
        out: &mut dyn Write,
    ) -> Result<(), StoreError> {
        out.write_all(header.text().as_bytes())?;
        // DU-14: versions up to 3 print as 0003, later ones as stored.
        if version_number(self.info.version.as_bytes()) <= 3 {
            out.write_all(b"\t<version>0003</version>\n")?;
        } else {
            self.write_text_line(b"\t<version>", 4, b"</version>\n", out)?;
        }
        let info = &self.info;
        let text = format!(
            "\t<step>{}</step> <!-- Seconds -->\n\
             \t<lastupdate>{}</lastupdate> <!-- {} -->\n\n",
            info.step,
            info.last_update,
            local_time_text(info.last_update)
        );
        out.write_all(text.as_bytes())?;

        for index in 0..self.info.data_sources.len() {
            self.write_data_source(index, out)?;
        }
        out.write_all(b"\t<!-- Round Robin Archives -->\n")?;
        for index in 0..self.info.archives.len() {
            self.write_archive(index, out)?;
        }
        out.write_all(b"</rrd>\n")?;
        out.flush()?;
        Ok(())
    }

    fn write_data_source(&mut self, index: usize, out: &mut dyn Write) -> Result<(), StoreError> {
        let def_at = STAT_HEAD_LEN + index * DS_DEF_LEN;
        out.write_all(b"\t<ds>\n")?;
        self.write_text_line(b"\t\t<name> ", def_at, b" </name>\n", out)?;
        self.write_text_line(b"\t\t<type> ", def_at + 20, b" </type>\n", out)?;
        let source = &self.info.data_sources[index];
        // CP-9: a computed source shows its expression instead of the
        // heartbeat and bounds.
        if let Some(expression) = &self.expressions[index] {
            out.write_all(b"\t\t<cdef> ")?;
            out.write_all(expression)?;
            out.write_all(b" </cdef>\n")?;
        } else {
            let bound = |value: Option<f64>| format_rrd_value(value.unwrap_or(f64::NAN));
            write!(
                out,
                "\t\t<minimal_heartbeat>{}</minimal_heartbeat>\n\
                 \t\t<min>{}</min>\n\
                 \t\t<max>{}</max>\n",
                source.heartbeat,
                bound(source.minimum),
                bound(source.maximum)
            )?;
        }
        let (value, unknown) = (source.pdp_value, source.unknown_seconds);
        out.write_all(b"\n\t\t<!-- PDP Status -->\n")?;
        let last_ds_at = self.pdp_at + index * PDP_PREP_LEN;
        self.write_text_line(b"\t\t<last_ds>", last_ds_at, b"</last_ds>\n", out)?;
        write!(
            out,
            "\t\t<value>{}</value>\n\
             \t\t<unknown_sec> {unknown} </unknown_sec>\n\
             \t</ds>\n\n",
            format_rrd_value(value)
        )?;
        Ok(())
    }

    fn write_archive(&mut self, index: usize, out: &mut dyn Write) -> Result<(), StoreError> {
        out.write_all(b"\t<rra>\n")?;
        let cf_at = self.rra_defs_at + index * RRA_DEF_LEN;
        self.write_text_line(b"\t\t<cf>", cf_at, b"</cf>\n", out)?;
        let archive = &self.info.archives[index];
        let (row_seconds, params) = &self.archives[index];
        let mut text = format!(
            "\t\t<pdp_per_row>{}</pdp_per_row> <!-- {row_seconds} seconds -->\n\n\
             \t\t<params>\n",
            archive.pdp_per_row
        );
        match params {
            Some(lines) => text.push_str(lines),
            None => {
                text.push_str("\t\t<xff>");
                text.push_str(&format_rrd_float(archive.xff));
                text.push_str("</xff>\n");
            }
        }
        text.push_str("\t\t</params>\n\t\t<cdp_prep>\n");
        for prep in &archive.cdp_prep {
            text.push_str("\t\t\t<ds>\n\t\t\t<primary_value>");
            push_value(&mut text, prep.primary_value);
            text.push_str("</primary_value>\n\t\t\t<secondary_value>");
            push_value(&mut text, prep.secondary_value);
            text.push_str("</secondary_value>\n");
            match holt_winters::dump_cdp(archive, prep) {
                Some(lines) => text.push_str(&lines),
                None => {
                    text.push_str("\t\t\t<value>");
                    push_value(&mut text, prep.value);
                    text.push_str(&format!(
                        "</value>\n\
                         \t\t\t<unknown_datapoints>{}</unknown_datapoints>\n",
                        prep.unknown_datapoints
                    ));
                }
            }
            text.push_str("\t\t\t</ds>\n");
        }
        text.push_str("\t\t</cdp_prep>\n\t\t<database>\n");
        out.write_all(text.as_bytes())?;
        self.write_rows(index, out)?;
        out.write_all(b"\t\t</database>\n\t</rra>\n")?;
        Ok(())
    }

    /// The rows of archive `index`, oldest first, read a batch at a time.
    fn write_rows(&mut self, index: usize, out: &mut dyn Write) -> Result<(), StoreError> {
        let archive: &RrdArchiveInfo = &self.info.archives[index];
        let (row_seconds, _) = self.archives[index];
        let rows = archive.rows;
        let width = self.info.data_sources.len();
        let row_len = (width * VALUE_LEN) as u64;
        let start = first_dump_row(archive.current_row, rows, row_len);
        let (data_offset, last_update) = (archive.data_offset, self.info.last_update);
        // A file with no data sources has rows of no bytes (DU-16).
        let batch_rows = (BATCH_BYTES as u64 / row_len.max(VALUE_LEN as u64)).max(1);
        let mut bytes = Vec::new();
        let mut text = String::new();
        // Rows `start..rows`, then `0..start`; `emitted` counts rows written.
        let mut emitted: u64 = 0;
        for (from, to) in [(start, rows), (0, start)] {
            let mut row = from;
            while row < to {
                let count = batch_rows.min(to - row);
                // Both fit: require_rows_in_file checked the whole archive.
                bytes.resize((count * row_len) as usize, 0);
                self.file
                    .seek(SeekFrom::Start(data_offset + row * row_len))?;
                self.file.read_exact(&mut bytes)?;
                text.clear();
                for row_index in 0..count as usize {
                    let values = &bytes[row_index * width * VALUE_LEN..][..width * VALUE_LEN];
                    let back = rows - 1 - emitted;
                    let stamp = row_stamp(last_update, row_seconds, back);
                    text.push_str("\t\t\t<!-- ");
                    text.push_str(&local_time_text(stamp));
                    text.push_str(&format!(" / {stamp} --> <row>"));
                    for &value in values.as_chunks::<VALUE_LEN>().0 {
                        let value = f64::from_le_bytes(value);
                        text.push_str("<v>");
                        push_value(&mut text, value);
                        text.push_str("</v>");
                    }
                    text.push_str("</row>\n");
                    emitted += 1;
                }
                out.write_all(text.as_bytes())?;
                row += count;
            }
        }
        Ok(())
    }

    /// Calls `sink` with the pieces of the first `limit` bytes of the text
    /// that starts at `at`: the bytes up to the first NUL, read on past the
    /// field's end, the header and into the rest of the file, but never
    /// past its end.
    // Compatibility: a text field with no NUL continues into the bytes
    // after it. Rondi policy: a text with no NUL before the end of the
    // file ends there.
    // Provenance: black-box; dump.md DU-15.
    fn visit_text(
        &mut self,
        at: TextAt,
        limit: usize,
        mut sink: impl FnMut(&[u8]),
    ) -> Result<(), StoreError> {
        let in_header = self.header.get(at..).unwrap_or_default();
        let window = &in_header[..in_header.len().min(limit)];
        if let Some(end) = window.iter().position(|&b| b == 0) {
            sink(&window[..end]);
            return Ok(());
        }
        sink(window);
        let mut remaining = limit - window.len();
        let mut offset = self.header.len().max(at) as u64;
        let mut chunk = [0_u8; 8192];
        while remaining > 0 && offset < self.file_len {
            self.file.seek(SeekFrom::Start(offset))?;
            let wanted = chunk
                .len()
                .min(remaining)
                .min((self.file_len - offset) as usize);
            let read = self.file.read(&mut chunk[..wanted])?;
            if read == 0 {
                break;
            }
            let piece = &chunk[..read];
            if let Some(end) = piece.iter().position(|&b| b == 0) {
                sink(&piece[..end]);
                break;
            }
            sink(piece);
            remaining -= read;
            offset += read as u64;
        }
        Ok(())
    }

    /// Writes `prefix`, the text at `at` and `suffix` as one line, cut to
    /// its first 255 bytes.
    // Compatibility: a line that shows a name, type or `last_ds` text is
    // cut after 255 bytes, newline included, so a longer one runs into the
    // next line (dump.md DU-15). Provenance: black-box; dump.md DU-15.
    fn write_text_line(
        &mut self,
        prefix: &[u8],
        at: TextAt,
        suffix: &[u8],
        out: &mut dyn Write,
    ) -> Result<(), StoreError> {
        let mut line = prefix.to_vec();
        line.extend(self.text(at, TEXT_LINE_LIMIT)?);
        line.extend_from_slice(suffix);
        line.truncate(TEXT_LINE_LIMIT);
        out.write_all(&line)?;
        Ok(())
    }

    /// The text at `at`, cut to its first `limit` bytes.
    fn text(&mut self, at: TextAt, limit: usize) -> Result<Vec<u8>, StoreError> {
        let mut text = Vec::new();
        self.visit_text(at, limit, |piece| text.extend_from_slice(piece))?;
        Ok(text)
    }
}

/// About how many bytes of rows are read at once.
const BATCH_BYTES: usize = 64 * 1024;

/// The row `dump` lists first for the current-row word `current` of an
/// archive of `rows` rows of `row_len` bytes (OP-10).
// Compatibility: the row after the current-row word is counted in its low
// 32 bits, while its byte offset wraps at 2^64. When the count is past the
// archive, the listing starts at row 0; when the offset lands on the counted
// row, it starts there. Otherwise RRDtool reads far outside the file and
// prints stale values, which is undefined; Rondi starts at row 0.
// Provenance: black-box; docs/compatibility/open.md OP-10.
fn first_dump_row(current: u64, rows: u64, row_len: u64) -> u64 {
    let next = current.wrapping_add(1);
    let counted = next & u64::from(u32::MAX);
    if counted < rows && next.wrapping_mul(row_len) == counted.wrapping_mul(row_len) {
        counted
    } else {
        0
    }
}

/// Dumps the `.rrd` file at `path` with the DTD header.
pub fn dump_rrd_file(path: impl AsRef<Path>) -> Result<String, StoreError> {
    dump_rrd_file_with_header(path, RrdDumpHeader::Dtd)
}

/// Dumps the `.rrd` file at `path`; bytes that are not UTF-8 are replaced.
pub fn dump_rrd_file_with_header(
    path: impl AsRef<Path>,
    header: RrdDumpHeader,
) -> Result<String, StoreError> {
    dump_rrd_file_with_header_bytes(path, header).map(lossy)
}

/// Dumps the `.rrd` file at `path` as the exact bytes RRDtool writes, in
/// memory. The CLI streams with [`RrdDump`] instead.
pub fn dump_rrd_file_with_header_bytes(
    path: impl AsRef<Path>,
    header: RrdDumpHeader,
) -> Result<Vec<u8>, StoreError> {
    let mut out = Vec::new();
    RrdDump::open_path(path)?.write_to(header, &mut out)?;
    Ok(out)
}

/// Dumps a file the caller opened, under a shared RRD lock; bytes that are
/// not UTF-8 are replaced.
pub fn dump_rrd_open_file(
    file: File,
    path: &Path,
    header: RrdDumpHeader,
) -> Result<String, StoreError> {
    dump_rrd_open_file_bytes(file, path, header).map(lossy)
}

/// [`dump_rrd_open_file`] as the exact bytes RRDtool writes.
pub fn dump_rrd_open_file_bytes(
    file: File,
    path: &Path,
    header: RrdDumpHeader,
) -> Result<Vec<u8>, StoreError> {
    let mut out = Vec::new();
    RrdDump::open(file, path)?.write_to(header, &mut out)?;
    Ok(out)
}

fn lossy(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    }
}

/// A time as the comments show it, `YYYY-MM-DD HH:MM:SS ±hhmm` in the
/// process's zone, formatted by the C library as RRDtool's comments are
/// (DU-3).
// Compatibility: every local year from -2147481748 to 2147485547 prints.
// Rondi policy: a time the C library cannot convert, which DU-17 leaves
// undefined, prints in UTC.
// Provenance: specification; dump.md DU-3, DU-17.
fn local_time_text(time: i64) -> String {
    local_text(time).unwrap_or_else(|| utc_text(time))
}

#[cfg(unix)]
fn local_text(time: i64) -> Option<String> {
    // SAFETY: libc::tm is plain integers plus, on some targets, a nullable
    // zone pointer; all-zero is a valid value.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let clock = time as libc::time_t;
    // SAFETY: both pointers are valid for the call; localtime_r keeps
    // neither.
    if unsafe { libc::localtime_r(&clock, &mut tm) }.is_null() {
        return None;
    }
    let mut buffer = [0_u8; 64];
    // SAFETY: the buffer is writable for its length, the format is a
    // NUL-terminated string and `tm` was filled by localtime_r.
    let written = unsafe {
        libc::strftime(
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            c"%Y-%m-%d %H:%M:%S %z".as_ptr(),
            &tm,
        )
    };
    (written > 0).then(|| String::from_utf8_lossy(&buffer[..written]).into_owned())
}

/// Without a C library the local zone is UTC.
#[cfg(not(unix))]
fn local_text(_time: i64) -> Option<String> {
    None
}

/// `time` in UTC as [`local_time_text`] shows it, for any 64-bit time.
fn utc_text(time: i64) -> String {
    let days = i128::from(time).div_euclid(86_400);
    let seconds = i128::from(time).rem_euclid(86_400);
    // Civil date from a day count, in 400-year cycles of 146097 days
    // starting on 1 March 0000.
    let shifted = days + 719_468;
    let cycle = shifted.div_euclid(146_097);
    let day_of_cycle = shifted.rem_euclid(146_097);
    let year_of_cycle = (day_of_cycle - day_of_cycle / 1_460 + day_of_cycle / 36_524
        - day_of_cycle / 146_096)
        / 365;
    let day_of_year =
        day_of_cycle - (365 * year_of_cycle + year_of_cycle / 4 - year_of_cycle / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let year = cycle * 400 + year_of_cycle + i128::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} +0000",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::rrd_binary::{CDP_PREP_LEN, FLOAT_COOKIE, RRA_PTR_LEN};

    #[test]
    fn stamps_use_unsigned_wrapping_arithmetic() {
        assert_eq!(row_stamp(-15, 10, 0), -16);
        assert_eq!(row_stamp(-15, 10, 4), -56);
        assert_eq!(row_stamp(1_000_000_095, 10, 1), 1_000_000_080);
        // 3 · 6148914691236517206 wraps to 2.
        let row_seconds = 3_u64.wrapping_mul(6_148_914_691_236_517_206);
        assert_eq!(row_seconds, 2);
        assert_eq!(row_stamp(1_000_000_001, row_seconds, 0), 1_000_000_000);
        // A row length above 2^63 rounds a small last update down to 0 and
        // wraps the older stamps.
        let huge = (1_u64 << 63) + 5;
        assert_eq!(row_stamp(100, huge, 0), 0);
        assert_eq!(row_stamp(100, huge, 1), i64::MAX - 4);
        // 2^63 mod 7 is 1, so the newest stamp wraps to 2^63 - 1.
        assert_eq!(row_stamp(i64::MIN, 7, 0), i64::MAX);
    }

    #[test]
    fn the_first_row_follows_the_current_row_word() {
        assert_eq!(first_dump_row(2, 5, 8), 3);
        assert_eq!(first_dump_row(4, 5, 8), 0);
        assert_eq!(first_dump_row(5, 5, 8), 0);
        assert_eq!(first_dump_row(99, 5, 8), 0);
        assert_eq!(first_dump_row(u64::MAX, 5, 8), 0);
        // The count keeps the low 32 bits, and the byte offset wraps back
        // onto that row.
        assert_eq!(first_dump_row((1 << 61) + 2, 7, 8), 3);
        assert_eq!(first_dump_row((1 << 60) + 2, 7, 16), 3);
        assert_eq!(first_dump_row((1 << 61) + 2, 7, 24), 3);
        assert_eq!(first_dump_row((1 << 62) + 5, 7, 8), 6);
        // A count past the archive starts at row 0 whatever the offset.
        assert_eq!(first_dump_row((1 << 32) + 8, 7, 8), 0);
        assert_eq!(first_dump_row((1 << 63) + (1 << 31) + 1, 7, 8), 0);
        // Undefined in RRDtool, whose offset misses the counted row: Rondi
        // starts at row 0.
        assert_eq!(first_dump_row((1 << 32) + 2, 7, 8), 0);
        assert_eq!(first_dump_row((1 << 60) + 2, 7, 8), 0);
        assert_eq!(first_dump_row((1 << 60) + 2, 7, 24), 0);
        // Rows without data sources take no bytes.
        assert_eq!(first_dump_row((1 << 32) + 2, 7, 0), 3);
    }

    #[test]
    fn values_print_as_dump_prints_them() {
        assert_eq!(format_rrd_value(5.0), "5.0000000000e+00");
        assert_eq!(format_rrd_value(-0.0), "0.0000000000e+00");
        assert_eq!(format_rrd_value(f64::NAN), "NaN");
        assert_eq!(format_rrd_value(-f64::NAN), "NaN");
        assert_eq!(
            format_rrd_value(f64::from_bits(0x7ff0_0000_0000_0001)),
            "NaN"
        );
        assert_eq!(format_rrd_value(f64::INFINITY), "inf");
        assert_eq!(format_rrd_value(f64::NEG_INFINITY), "-inf");
        assert_eq!(format_rrd_value(1.5e-310), "0.0150000000e-308");
        assert_eq!(format_rrd_float(f64::NAN), "nan");
        assert_eq!(format_rrd_float(-f64::NAN), "nan");
        assert_eq!(format_rrd_float(0.5), "5.0000000000e-01");
        let mut text = String::new();
        push_value(&mut text, f64::NAN);
        push_value(&mut text, 1e300);
        assert_eq!(text, "NaN1.0000000000e+300");
    }

    #[test]
    fn unknown_names_report_the_last_function_then_the_last_type() {
        assert_eq!(dst_conv_error(b"GAUGE"), None);
        assert_eq!(dst_conv_error(b"COMPUTE"), None);
        assert_eq!(
            dst_conv_error(b"gauge").unwrap(),
            b"unknown data acquisition function 'gauge'"
        );
        assert_eq!(cf_conv_error(b"FAILURES"), None);
        assert_eq!(
            cf_conv_error(b"<&\xe9").unwrap(),
            b"unknown consolidation function '<&\xe9'"
        );
        let kinds = [&b"X1"[..], b"GAUGE", b"X2"];
        let functions = [&b"MAX"[..], b"F1", b"F2", b"MIN"];
        assert_eq!(
            last_unknown(kinds.into_iter(), functions.into_iter()).unwrap(),
            b"unknown consolidation function 'F2'"
        );
        assert_eq!(
            last_unknown(kinds.into_iter(), [&b"MAX"[..]].into_iter()).unwrap(),
            b"unknown data acquisition function 'X2'"
        );
        assert_eq!(
            last_unknown([&b"GAUGE"[..]].into_iter(), [&b"LAST"[..]].into_iter()),
            None
        );
    }

    #[test]
    fn utc_text_covers_every_64_bit_time() {
        assert_eq!(utc_text(0), "1970-01-01 00:00:00 +0000");
        assert_eq!(utc_text(-15), "1969-12-31 23:59:45 +0000");
        assert_eq!(utc_text(-62_193_654_000), "-001-03-01 01:00:00 +0000");
        assert_eq!(
            utc_text(-67_768_040_608_876_800),
            "-2147481748-01-11 00:00:00 +0000"
        );
        assert_eq!(
            utc_text(67_768_036_190_812_799),
            "2147485547-12-21 23:59:59 +0000"
        );
        // Outside the C library's range the text is still produced.
        assert!(utc_text(i64::MIN).ends_with(" +0000"));
        assert!(utc_text(i64::MAX).ends_with(" +0000"));
    }

    /// One GAUGE source and one 3-row AVERAGE archive, step 10, last update
    /// 1000000095, current row 0.
    fn file_bytes() -> Vec<u8> {
        let mut bytes = vec![0_u8; STAT_HEAD_LEN];
        bytes[..4].copy_from_slice(b"RRD\0");
        bytes[4..8].copy_from_slice(b"0003");
        bytes[16..24].copy_from_slice(&FLOAT_COOKIE.to_le_bytes());
        bytes[24..32].copy_from_slice(&1_u64.to_le_bytes());
        bytes[32..40].copy_from_slice(&1_u64.to_le_bytes());
        bytes[40..48].copy_from_slice(&10_u64.to_le_bytes());
        let mut ds = vec![0_u8; DS_DEF_LEN];
        ds[..1].copy_from_slice(b"a");
        ds[20..25].copy_from_slice(b"GAUGE");
        ds[40..48].copy_from_slice(&(-5_i64).to_le_bytes());
        ds[48..56].copy_from_slice(&f64::NAN.to_le_bytes());
        ds[56..64].copy_from_slice(&f64::NAN.to_le_bytes());
        bytes.extend(ds);
        let mut rra = vec![0_u8; RRA_DEF_LEN];
        rra[..7].copy_from_slice(b"AVERAGE");
        rra[24..32].copy_from_slice(&3_u64.to_le_bytes());
        rra[32..40].copy_from_slice(&1_u64.to_le_bytes());
        rra[40..48].copy_from_slice(&f64::NAN.to_le_bytes());
        bytes.extend(rra);
        bytes.extend(1_000_000_095_i64.to_le_bytes());
        bytes.extend(0_u64.to_le_bytes());
        let mut pdp = vec![0_u8; PDP_PREP_LEN];
        pdp[0] = b'U';
        pdp[40..48].copy_from_slice(&f64::NAN.to_le_bytes());
        bytes.extend(pdp);
        bytes.extend(vec![0_u8; CDP_PREP_LEN]);
        bytes.extend(vec![0_u8; RRA_PTR_LEN]);
        for value in [1.0_f64, 2.0, f64::NAN] {
            bytes.extend(value.to_le_bytes());
        }
        bytes
    }

    const PDP_AT: usize = STAT_HEAD_LEN + DS_DEF_LEN + RRA_DEF_LEN + 16;

    fn dump(bytes: &[u8]) -> Result<(Vec<u8>, Option<Vec<u8>>), StoreError> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.rrd");
        std::fs::write(&path, bytes).unwrap();
        let mut dump = RrdDump::open_path(&path)?;
        let mut out = Vec::new();
        dump.write_to(RrdDumpHeader::None, &mut out)?;
        Ok((out, dump.name_error().map(<[u8]>::to_vec)))
    }

    fn line_with(out: &[u8], needle: &str) -> String {
        String::from_utf8_lossy(out)
            .lines()
            .find(|line| line.contains(needle))
            .unwrap_or_default()
            .to_owned()
    }

    #[test]
    fn a_small_file_dumps_with_unsigned_integers_and_raw_texts() {
        let (out, error) = dump(&file_bytes()).unwrap();
        assert_eq!(error, None);
        let text = String::from_utf8(out.clone()).unwrap();
        assert!(
            text.starts_with(
                "<!-- Round Robin Database Dump -->\n<rrd>\n\t<version>0003</version>\n"
            )
        );
        assert!(text.contains("\t\t<minimal_heartbeat>18446744073709551611</minimal_heartbeat>\n"));
        assert!(text.contains("\t\t<xff>nan</xff>\n"));
        assert!(text.contains("\t\t<last_ds>U</last_ds>\n\t\t<value>NaN</value>\n"));
        // Current row 0: rows 1, 2, 0, newest at 1000000090.
        assert!(text.contains("/ 1000000070 --> <row><v>2.0000000000e+00</v></row>\n"));
        assert!(text.contains("/ 1000000080 --> <row><v>NaN</v></row>\n"));
        assert!(text.contains("/ 1000000090 --> <row><v>1.0000000000e+00</v></row>\n"));
        assert!(text.ends_with("\t\t</database>\n\t</rra>\n</rrd>\n"));
    }

    #[test]
    fn texts_run_past_their_fields() {
        let mut bytes = file_bytes();
        bytes[STAT_HEAD_LEN..STAT_HEAD_LEN + 20].copy_from_slice(&[b'n'; 20]);
        bytes[PDP_AT..PDP_AT + 32].copy_from_slice(&[b'x'; 32]);
        bytes[PDP_AT + 32..PDP_AT + 40].copy_from_slice(&0x4142_4344_4546_4748_u64.to_le_bytes());
        let (out, _) = dump(&bytes).unwrap();
        assert_eq!(
            line_with(&out, "<name>"),
            format!("\t\t<name> {}GAUGE </name>", "n".repeat(20))
        );
        assert_eq!(
            line_with(&out, "<last_ds>"),
            format!("\t\t<last_ds>{}HGFEDCBA</last_ds>", "x".repeat(32))
        );
        let mut raw = file_bytes();
        raw[STAT_HEAD_LEN..STAT_HEAD_LEN + 4].copy_from_slice(b"<&\xe9\0");
        let (out, _) = dump(&raw).unwrap();
        let needle = b"\t\t<name> <&\xe9 </name>\n";
        assert!(out.windows(needle.len()).any(|w| w == needle));
    }

    #[test]
    fn a_text_with_no_nul_ends_at_the_end_of_the_file() {
        // The last DS's PDP state and everything after it hold no NUL: the
        // text runs through the CDP state, the current-row word (which then
        // starts the dump at row 0) and the rows, and ends with the file.
        let mut bytes = file_bytes();
        let len = bytes.len();
        bytes[PDP_AT..].fill(b'A');
        let (out, _) = dump(&bytes).unwrap();
        let expected = format!("\t\t<last_ds>{}</last_ds>", "A".repeat(len - PDP_AT));
        assert_eq!(line_with(&out, "<last_ds>"), expected);
    }

    /// `ds` GAUGE sources named `d`, one 2-row archive, current row 0.
    fn wide_file(ds: usize) -> Vec<u8> {
        let mut bytes = file_bytes()[..STAT_HEAD_LEN].to_vec();
        bytes[24..32].copy_from_slice(&(ds as u64).to_le_bytes());
        for _ in 0..ds {
            let mut def = vec![0_u8; DS_DEF_LEN];
            def[0] = b'd';
            def[20..25].copy_from_slice(b"GAUGE");
            bytes.extend(def);
        }
        let mut rra = vec![0_u8; RRA_DEF_LEN];
        rra[..3].copy_from_slice(b"MAX");
        rra[24..32].copy_from_slice(&2_u64.to_le_bytes());
        rra[32..40].copy_from_slice(&1_u64.to_le_bytes());
        bytes.extend(rra);
        bytes.extend(1_000_000_095_i64.to_le_bytes());
        bytes.extend(0_u64.to_le_bytes());
        for _ in 0..ds {
            let mut pdp = vec![0_u8; PDP_PREP_LEN];
            pdp[0] = b'U';
            bytes.extend(pdp);
        }
        bytes.extend(vec![0_u8; CDP_PREP_LEN * ds]);
        bytes.extend(vec![0_u8; RRA_PTR_LEN]);
        bytes.extend(vec![0_u8; 2 * ds * VALUE_LEN]);
        bytes
    }

    #[test]
    fn rows_wider_than_a_batch_and_rows_of_no_sources_print() {
        let (out, _) = dump(&wide_file(9000)).unwrap();
        let text = String::from_utf8(out).unwrap();
        let rows: Vec<&str> = text.lines().filter(|line| line.contains("<row>")).collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].matches("<v>").count(), 9000);
        let (out, _) = dump(&wide_file(0)).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("/ 1000000080 --> <row></row>\n"));
        assert!(text.contains("/ 1000000090 --> <row></row>\n"));
        // No sources and more rows than the file has bytes: refused.
        let mut huge = wide_file(0);
        let rows_at = STAT_HEAD_LEN + 24;
        huge[rows_at..rows_at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(dump(&huge).is_err());
    }

    #[test]
    fn a_text_line_is_cut_after_255_bytes() {
        // Bytes after the rows are ignored by open (OP-8) but still read by
        // a text that runs into them.
        let mut bytes = file_bytes();
        bytes[PDP_AT..].fill(b'A');
        bytes.extend([b'A'; 100]);
        let (out, _) = dump(&bytes).unwrap();
        let line = line_with(&out, "<last_ds>");
        assert_eq!(
            line,
            format!("\t\t<last_ds>{}\t\t<value>NaN</value>", "A".repeat(244))
                .replace("NaN", &format_rrd_value(f64::from_le_bytes([b'A'; 8])))
        );
    }

    #[test]
    fn unknown_names_are_dumped_then_reported() {
        let mut bytes = file_bytes();
        bytes[STAT_HEAD_LEN + 20..STAT_HEAD_LEN + 40].copy_from_slice(&[b'T'; 20]);
        let (out, error) = dump(&bytes).unwrap();
        assert!(out.ends_with(b"</rrd>\n"));
        // The type runs on into the heartbeat's first byte (0xfb for -5).
        assert_eq!(
            error.unwrap(),
            [
                &b"unknown data acquisition function '"[..],
                &[b'T'; 20],
                b"\xfb\xff\xff\xff\xff\xff\xff\xff'"
            ]
            .concat()
        );
    }

    #[test]
    fn versions_above_three_print_as_stored() {
        let mut bytes = file_bytes();
        bytes[4..9].copy_from_slice(b"0004\0");
        assert_eq!(
            line_with(&dump(&bytes).unwrap().0, "<version>"),
            "\t<version>0004</version>"
        );
        bytes[4..9].copy_from_slice(b"0001\0");
        // Relabelling also moves the later sections (OP-6); only the
        // version line matters here.
        if let Ok((out, _)) = dump(&bytes) {
            assert_eq!(line_with(&out, "<version>"), "\t<version>0003</version>");
        }
    }

    #[test]
    fn checks_fail_before_any_output() {
        // HW-28: an archive of 0 rows has an empty database, whatever its
        // current-row word.
        let mut zero_rows = file_bytes();
        zero_rows[STAT_HEAD_LEN + DS_DEF_LEN + 24..STAT_HEAD_LEN + DS_DEF_LEN + 32]
            .copy_from_slice(&0_u64.to_le_bytes());
        let text = String::from_utf8(dump(&zero_rows).unwrap().0).unwrap();
        assert!(text.contains("\t\t<database>\n\t\t</database>\n"), "{text}");
        assert!(!text.contains("<row>"));
        let mut wrapped = file_bytes();
        // 2^63 PDPs of 10 seconds wrap to a row length of 0.
        wrapped[STAT_HEAD_LEN + DS_DEF_LEN + 32..STAT_HEAD_LEN + DS_DEF_LEN + 40]
            .copy_from_slice(&(1_u64 << 63).to_le_bytes());
        assert!(dump(&wrapped).is_err());
    }

    // Rondi policy: a sparse tail is not copied.
    #[test]
    fn a_released_dump_copies_only_what_it_prints() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.rrd");
        crate::create_rrd_file(
            &path,
            1_000_000_000,
            1,
            &["DS:x:GAUGE:600:U:U".to_owned()],
            &["RRA:AVERAGE:0.5:1:10".to_owned()],
            false,
        )
        .unwrap();
        let file = File::options().write(true).open(&path).unwrap();
        file.set_len(1 << 32).unwrap();
        drop(file);
        let mut dump = RrdDump::open_path(&path).unwrap();
        dump.release_lock().unwrap();
        assert!(dump.file_len < 2 << 20);
        let mut text = Vec::new();
        dump.write_to(RrdDumpHeader::Dtd, &mut text).unwrap();
        assert!(text.ends_with(b"</rrd>\n"));
    }

    // Rondi policy: a dump whose lock was released prints the file as it
    // was, from memory or from a temporary file, and others can write it.
    #[cfg(unix)]
    #[test]
    fn a_released_dump_prints_the_file_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.rrd");
        crate::create_rrd_file(
            &path,
            1_000_000_000,
            1,
            &["DS:x:GAUGE:600:U:U".to_owned()],
            &["RRA:AVERAGE:0.5:1:5000".to_owned()],
            false,
        )
        .unwrap();
        for in_memory in [u64::MAX, 0] {
            let before = crate::dump_rrd_file(&path).unwrap();
            let mut dump = RrdDump::open_path(&path).unwrap();
            dump.release_lock_within(in_memory).unwrap();
            // Taking the lock again would wait for ever if it were held.
            let file = File::options().read(true).write(true).open(&path).unwrap();
            let mut locked = RrdFileLock::exclusive(file).unwrap();
            locked.seek(SeekFrom::Start(0)).unwrap();
            let mut bytes = Vec::new();
            locked.read_to_end(&mut bytes).unwrap();
            let at = bytes.len() - 8;
            locked.seek(SeekFrom::Start(at as u64)).unwrap();
            locked
                .write_all(&(in_memory as f64 + 1.0).to_le_bytes())
                .unwrap();
            drop(locked);
            let mut text = Vec::new();
            dump.write_to(RrdDumpHeader::Dtd, &mut text).unwrap();
            assert_eq!(text, before.as_bytes());
            assert_ne!(crate::dump_rrd_file(&path).unwrap(), before);
        }
    }
}
