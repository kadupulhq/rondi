//! The data export documents of `xport` and of `graph --imgformat XML`,
//! `XMLENUM`, `JSON`, `JSONTIME`, `CSV`, `TSV` and `SSV`.
//!
//! An [`ExportDocument`] holds what a document shows: the exported rows,
//! the column names, and for XML and JSON the PRINT texts, the legend
//! entries and the rules of the graph. [`ExportStyle`] says how it is
//! written. [`prepare_export`] puts the two together for the commands,
//! and [`PreparedExport::write`] streams the document to its output.
// Provenance: specification; docs/compatibility/graph.md GR-86, GR-89,
// GR-94, GR-99 and GR-102 to GR-107, checked against the exportdoc, xport,
// data, ruleexport, jsontime and xgridtime groups of
// crates/rondi-cli/tests/data/graph_spec_vectors.json.

use std::io::Write;

use rondi::ArgText;

use rondi::format_value::{UnitScale, push_data_value};
use rondi::graph::{Export, Graph, Kind, TextAlign};

use super::graph_args::DataFormat;
use super::print_format::{
    STRFTIME_CAPACITY, checked_print_format, local_tm, strftime_bytes, strftime_text,
    xport_print_text,
};

/// How a long `--x-grid` time label is cut (GR-109).
// Compatibility: macOS keeps the first 254 bytes of the label, also in the
// middle of a conversion's text; Linux adds the label's pieces (each
// literal byte, each whole conversion) while it stays within 253 bytes.
// Provenance: specification; docs/compatibility/graph.md GR-109
// (exportdoc-063 to -068 and their Linux expectations).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LabelLimit {
    /// Cut the whole label after this many bytes.
    Bytes(usize),
    /// Stop before the first piece that would go past this many bytes.
    Pieces(usize),
    /// Keep the whole label: JSONTIME rows are not cut (exportdoc-110,
    /// -111).
    Whole,
}

/// The limit of the platform Rondi runs on. Only macOS and Linux were
/// observed; every other system gets the macOS cut.
const HOST_LABEL_LIMIT: LabelLimit = if cfg!(target_os = "linux") {
    LabelLimit::Pieces(253)
} else {
    LabelLimit::Bytes(254)
};

/// Room for the text of one conversion of a label.
const CONVERSION_CAPACITY: usize = 1024;

/// The layout of a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportFormat {
    /// XML; with `numbered_values` the value tags are `<v0>`, `<v1>`, …
    Xml {
        numbered_values: bool,
    },
    Json,
    /// CSV, TSV or SSV, with this field separator.
    Delimited(u8),
}

/// How a document is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExportStyle<'a> {
    pub(crate) format: ExportFormat,
    /// Whether XML and JSON rows begin with their time; delimited rows
    /// always do.
    pub(crate) row_times: bool,
    /// The `--x-grid` label format that replaces the seconds of every time
    /// (GR-86).
    pub(crate) time_format: Option<&'a ArgText>,
}

impl<'a> ExportStyle<'a> {
    /// `xport`, `xport --json`, `--showtime` and `--enumds` (GR-89).
    pub(crate) fn xport(json: bool, show_time: bool, enum_ds: bool) -> Self {
        Self {
            format: if json {
                ExportFormat::Json
            } else {
                ExportFormat::Xml {
                    numbered_values: enum_ds,
                }
            },
            row_times: show_time,
            time_format: None,
        }
    }

    /// A `graph --imgformat` data format (GR-86).
    pub(crate) fn graph(format: DataFormat, time_format: Option<&'a ArgText>) -> Self {
        let (format, row_times) = match format {
            DataFormat::Xml => (
                ExportFormat::Xml {
                    numbered_values: false,
                },
                true,
            ),
            DataFormat::XmlEnum => (
                ExportFormat::Xml {
                    numbered_values: true,
                },
                true,
            ),
            DataFormat::Json => (ExportFormat::Json, false),
            DataFormat::JsonTime => (ExportFormat::Json, true),
            DataFormat::Csv => (ExportFormat::Delimited(b','), true),
            DataFormat::Tsv => (ExportFormat::Delimited(b'\t'), true),
            DataFormat::Ssv => (ExportFormat::Delimited(b';'), true),
        };
        Self {
            format,
            row_times,
            time_format,
        }
    }
}

/// The kind of a legend entry in the `gprints` section (GR-105).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryKind {
    Line,
    Area,
    Gprint,
    Comment,
    Align,
}

impl EntryKind {
    fn tag(self) -> &'static str {
        match self {
            Self::Line => "line",
            Self::Area => "area",
            Self::Gprint => "gprint",
            Self::Comment => "comment",
            Self::Align => "align",
        }
    }
}

/// One entry of the `gprints` section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LegendEntry {
    pub(crate) kind: EntryKind,
    pub(crate) text: ArgText,
}

/// One entry of the `rules` section (GR-99).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rule {
    Horizontal,
    Vertical,
}

impl Rule {
    fn tag(self) -> &'static str {
        match self {
            Self::Horizontal => "hrule",
            Self::Vertical => "vrule",
        }
    }

    /// Every rule shows the same text, whatever its position (GR-99).
    fn text(self) -> &'static str {
        match self {
            Self::Horizontal => "0.0000000000e+00",
            Self::Vertical => "0",
        }
    }
}

/// What one export document shows.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ExportDocument<'a> {
    pub(crate) data: &'a Export,
    /// One name per column of `data`.
    pub(crate) columns: Vec<ArgText>,
    pub(crate) prints: Vec<ArgText>,
    pub(crate) entries: Vec<LegendEntry>,
    pub(crate) rules: Vec<Rule>,
}

impl<'a> ExportDocument<'a> {
    /// The columns of `data`, named after their legends; the meta
    /// sections start empty.
    pub(crate) fn new(data: &'a Export) -> Self {
        let columns = data.legends.iter().map(without_leading_space).collect();
        Self {
            data,
            columns,
            prints: Vec::new(),
            entries: Vec::new(),
            rules: Vec::new(),
        }
    }

    /// Fills the `prints`, `gprints` and `rules` sections from `graph` in
    /// element order (GR-99, GR-105). PRINT and GPRINT values use
    /// RRDtool's own printf (format-strings.md FS-52) with one `%s` scale
    /// for all items; an item that cannot be formatted is an error.
    pub(crate) fn annotate(&mut self, graph: &mut Graph, si_base: u32) -> Result<(), String> {
        let mut texts = ItemTexts::new(si_base);
        for index in 0..graph.elements.len() {
            let element = &graph.elements[index];
            match element.kind {
                Kind::Print => {
                    let text = texts.format(graph, index)?;
                    self.prints.push(text);
                }
                Kind::Gprint => {
                    let text = texts.format(graph, index)?;
                    self.entries.push(LegendEntry {
                        kind: EntryKind::Gprint,
                        text,
                    });
                }
                Kind::Line => self.entries.push(LegendEntry {
                    kind: EntryKind::Line,
                    text: without_leading_space(&element.legend),
                }),
                // An AREA entry keeps the two spaces of its colour box.
                Kind::Area => self.entries.push(LegendEntry {
                    kind: EntryKind::Area,
                    text: element.legend.clone(),
                }),
                Kind::Comment => self.entries.push(LegendEntry {
                    kind: EntryKind::Comment,
                    text: element.legend.clone(),
                }),
                Kind::TextAlign => self.entries.push(LegendEntry {
                    kind: EntryKind::Align,
                    text: ArgText::from(alignment_word(element.align)),
                }),
                Kind::Hrule => self.rules.push(Rule::Horizontal),
                Kind::Vrule => self.rules.push(Rule::Vertical),
                _ => {}
            }
        }
        Ok(())
    }

    /// Writes the whole document to `sink`. It is bytes, not text: a cut
    /// time label may end inside a UTF-8 sequence (GR-109). The rows are
    /// formatted a block at a time, so a document of many millions of rows
    /// is never held whole (RD-017).
    pub(crate) fn render(
        &self,
        style: &ExportStyle,
        rows: Rows<'_>,
        sink: &mut dyn Write,
    ) -> std::io::Result<()> {
        let mut out = Spool {
            bytes: Vec::with_capacity(Spool::BLOCK + 4096),
            sink,
        };
        match style.format {
            ExportFormat::Xml { numbered_values } => {
                self.write_xml_head(&mut out.bytes, style);
                self.write_xml_sections(&mut out.bytes);
                self.write_xml_rows(&mut out, rows, style, numbered_values)?;
            }
            ExportFormat::Json => {
                self.write_json_head(&mut out.bytes, style);
                self.write_json_sections(&mut out.bytes);
                self.write_json_rows(&mut out, rows, style)?;
            }
            ExportFormat::Delimited(separator) => {
                self.write_delimited(&mut out, rows, style, separator)?;
            }
        }
        out.sink.write_all(&out.bytes)
    }

    /// The part of an XML or JSON document before its meta sections: what
    /// is written when a PRINT or GPRINT cannot be formatted.
    pub(crate) fn render_head(&self, style: &ExportStyle) -> Vec<u8> {
        let mut out = Vec::new();
        match style.format {
            ExportFormat::Xml { .. } => self.write_xml_head(&mut out, style),
            ExportFormat::Json => self.write_json_head(&mut out, style),
            ExportFormat::Delimited(_) => {}
        }
        out
    }

    /// The time of row `row` (GR-48).
    fn row_time(&self, row: usize) -> i64 {
        let step = i64::try_from(self.data.step).unwrap_or(i64::MAX);
        let row = i64::try_from(row).unwrap_or(i64::MAX);
        self.data
            .start
            .saturating_add(row.saturating_add(1).saturating_mul(step))
    }

    fn first_time(&self) -> i64 {
        self.row_time(0)
    }

    fn write_xml_head(&self, out: &mut Vec<u8>, style: &ExportStyle) {
        out.extend_from_slice(
            b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>\n\n<xport>\n  <meta>\n",
        );
        push_limited(out, |line| {
            line.extend_from_slice(b"    <start>");
            push_time(line, self.first_time(), style.time_format);
            line.extend_from_slice(b"</start>\n");
        });
        push_limited(out, |line| {
            line.extend_from_slice(b"    <end>");
            push_time(line, self.data.end, style.time_format);
            line.extend_from_slice(b"</end>\n");
        });
        let _ = write!(
            out,
            "    <step>{}</step>\n    <rows>{}</rows>\n    <columns>{}</columns>\n",
            self.data.step,
            self.data.rows,
            self.columns.len()
        );
        out.extend_from_slice(b"    <legend>\n");
        for name in &self.columns {
            out.extend_from_slice(b"      <entry>");
            out.extend_from_slice(&name.to_bytes());
            out.extend_from_slice(b"</entry>\n");
        }
        out.extend_from_slice(b"    </legend>\n");
    }

    fn write_xml_sections(&self, out: &mut Vec<u8>) {
        // Compatibility: texts are written as the bytes they carry, which
        // need not be UTF-8.
        // Provenance: black-box; docs/compatibility/graph.md GR-127.
        let element = |out: &mut Vec<u8>, tag: &str, text: &[u8]| {
            let _ = write!(out, "        <{tag}>");
            out.extend_from_slice(text);
            let _ = writeln!(out, "</{tag}>");
        };
        if !self.prints.is_empty() {
            out.extend_from_slice(b"    <prints>\n");
            for text in &self.prints {
                element(out, "print", &text.to_bytes());
            }
            out.extend_from_slice(b"    </prints>\n");
        }
        if !self.entries.is_empty() {
            out.extend_from_slice(b"    <gprints>\n");
            for entry in &self.entries {
                element(out, entry.kind.tag(), &entry.text.to_bytes());
            }
            out.extend_from_slice(b"    </gprints>\n");
        }
        if !self.rules.is_empty() {
            out.extend_from_slice(b"    <rules>\n");
            for rule in &self.rules {
                element(out, rule.tag(), rule.text().as_bytes());
            }
            out.extend_from_slice(b"    </rules>\n");
        }
        out.extend_from_slice(b"  </meta>\n");
    }

    fn write_xml_rows(
        &self,
        spool: &mut Spool<'_>,
        rows: Rows<'_>,
        style: &ExportStyle,
        numbered_values: bool,
    ) -> std::io::Result<()> {
        let mut digits = String::new();
        let mut values = Vec::new();
        spool.bytes.extend_from_slice(b"  <data>\n");
        for row in 0..self.data.rows {
            spool.spill()?;
            let out = &mut spool.bytes;
            rows.read(self.data, row, &mut values);
            if style.row_times {
                // Compatibility: the row's opening text up to its `</t>`
                // shares the 255-byte limit of the meta lines.
                // Provenance: black-box compatibility test (exportdoc-108;
                // a 250-byte label in `graph -a XML` and `-a JSONTIME`,
                // where JSON rows are not cut).
                push_limited(out, |line| {
                    line.extend_from_slice(b"    <row><t>");
                    push_time(line, self.row_time(row), style.time_format);
                    line.extend_from_slice(b"</t>");
                });
            } else {
                out.extend_from_slice(b"    <row>");
            }
            for (column, &value) in values.iter().enumerate() {
                if numbered_values {
                    let _ = write!(out, "<v{column}>");
                } else {
                    out.extend_from_slice(b"<v>");
                }
                push_value(out, &mut digits, value, Notation::Text);
                if numbered_values {
                    let _ = write!(out, "</v{column}>");
                } else {
                    out.extend_from_slice(b"</v>");
                }
            }
            out.extend_from_slice(b"</row>\n");
        }
        spool.bytes.extend_from_slice(b"  </data>\n</xport>\n");
        Ok(())
    }

    fn write_json_head(&self, out: &mut Vec<u8>, style: &ExportStyle) {
        out.extend_from_slice(b"{ \"about\": \"RRDtool graph JSON output\",\n  \"meta\": {\n");
        push_limited(out, |line| {
            line.extend_from_slice(b"    \"start\": ");
            push_json_time(line, self.first_time(), style.time_format);
            line.extend_from_slice(b",\n");
        });
        push_limited(out, |line| {
            line.extend_from_slice(b"    \"end\": ");
            push_json_time(line, self.data.end, style.time_format);
            line.extend_from_slice(b",\n");
        });
        let _ = write!(
            out,
            "    \"step\": {},\n    \"legend\": [\n",
            self.data.step
        );
        for (index, name) in self.columns.iter().enumerate() {
            if index > 0 {
                out.extend_from_slice(b",\n");
            }
            out.extend_from_slice(b"      \"");
            push_json_string(out, &name.to_bytes());
            out.push(b'"');
        }
        out.extend_from_slice(b"\n          ]\n");
    }

    /// The meta sections follow the legend list without a comma, `prints`
    /// ends in `],`, and `gprints` and `rules` each begin with a comma
    /// (GR-103).
    fn write_json_sections(&self, out: &mut Vec<u8>) {
        if !self.prints.is_empty() {
            out.extend_from_slice(b"    \"prints\": [\n");
            let items = self.prints.iter().map(|text| ("print", text.to_bytes()));
            push_json_objects(out, items);
            out.extend_from_slice(b"\n        ],\n");
        }
        if !self.entries.is_empty() {
            out.extend_from_slice(b"    ,\"gprints\": [\n");
            let items = self
                .entries
                .iter()
                .map(|entry| (entry.kind.tag(), entry.text.to_bytes()));
            push_json_objects(out, items);
            out.extend_from_slice(b"\n        ]\n");
        }
        if !self.rules.is_empty() {
            out.extend_from_slice(b"    ,\"rules\": [\n");
            let items = self.rules.iter().map(|rule| {
                (
                    rule.tag(),
                    std::borrow::Cow::Borrowed(rule.text().as_bytes()),
                )
            });
            push_json_objects(out, items);
            out.extend_from_slice(b"\n        ]\n");
        }
        out.extend_from_slice(b"     },\n");
    }

    fn write_json_rows(
        &self,
        spool: &mut Spool<'_>,
        rows: Rows<'_>,
        style: &ExportStyle,
    ) -> std::io::Result<()> {
        let mut digits = String::new();
        let mut values = Vec::new();
        spool.bytes.extend_from_slice(b"  \"data\": [\n");
        for row in 0..self.data.rows {
            spool.spill()?;
            let out = &mut spool.bytes;
            rows.read(self.data, row, &mut values);
            if row > 0 {
                out.extend_from_slice(b",\n");
            }
            out.extend_from_slice(b"    [ ");
            if style.row_times {
                out.push(b'"');
                // GR-109: unlike the meta entries, a row keeps its whole label.
                push_time_within(
                    out,
                    self.row_time(row),
                    style.time_format,
                    LabelLimit::Whole,
                );
                out.extend_from_slice(b"\",");
            }
            for (column, &value) in values.iter().enumerate() {
                if column > 0 {
                    out.extend_from_slice(b", ");
                }
                push_value(out, &mut digits, value, Notation::Json);
            }
            out.extend_from_slice(b" ]");
        }
        if self.data.rows > 0 {
            spool.bytes.push(b'\n');
        }
        spool.bytes.extend_from_slice(b"  ]\n}\n");
        Ok(())
    }

    fn write_delimited(
        &self,
        spool: &mut Spool<'_>,
        rows: Rows<'_>,
        style: &ExportStyle,
        separator: u8,
    ) -> std::io::Result<()> {
        let mut digits = String::new();
        let mut values = Vec::new();
        let out = &mut spool.bytes;
        out.extend_from_slice(b"\"time\"");
        for name in &self.columns {
            out.push(separator);
            out.push(b'"');
            out.extend_from_slice(&name.to_bytes());
            out.push(b'"');
        }
        out.extend_from_slice(b"\r\n");
        for row in 0..self.data.rows {
            spool.spill()?;
            let out = &mut spool.bytes;
            rows.read(self.data, row, &mut values);
            push_time(out, self.row_time(row), style.time_format);
            for &value in &values {
                out.push(separator);
                out.push(b'"');
                push_value(out, &mut digits, value, Notation::Text);
                out.push(b'"');
            }
            out.extend_from_slice(b"\r\n");
        }
        Ok(())
    }
}

/// Where the values of a document's rows come from.
#[derive(Clone, Copy)]
pub(crate) enum Rows<'a> {
    /// Read from the graph's series as each row is written.
    Graph(&'a Graph),
    /// Given values, one row each.
    #[cfg(test)]
    Fixed(&'a [Vec<f64>]),
}

impl Rows<'_> {
    /// Replaces `values` with those of row `row` of `data`.
    fn read(self, data: &Export, row: usize, values: &mut Vec<f64>) {
        values.clear();
        match self {
            Self::Graph(graph) => values.extend(data.row(graph, row)),
            #[cfg(test)]
            Self::Fixed(rows) => values.extend_from_slice(&rows[row]),
        }
    }
}

/// Text on its way to a writer, handed over in blocks.
struct Spool<'w> {
    bytes: Vec<u8>,
    sink: &'w mut dyn Write,
}

impl Spool<'_> {
    const BLOCK: usize = 1 << 16;

    /// Writes out the text gathered so far once it fills a block.
    fn spill(&mut self) -> std::io::Result<()> {
        if self.bytes.len() >= Self::BLOCK {
            self.sink.write_all(&self.bytes)?;
            self.bytes.clear();
        }
        Ok(())
    }
}

/// An export document with its PRINT texts formatted, ready to be
/// written.
pub(crate) struct PreparedExport<'a> {
    document: ExportDocument<'a>,
    /// The PRINT texts of the `prints` section, empty for the delimited
    /// formats.
    pub(crate) prints: Vec<ArgText>,
    /// Why a PRINT or GPRINT could not be formatted. The document is then
    /// written up to its meta sections.
    pub(crate) error: Option<String>,
}

impl PreparedExport<'_> {
    /// Writes the document, reading its rows from `graph`.
    pub(crate) fn write(
        &self,
        graph: &Graph,
        style: &ExportStyle,
        sink: &mut dyn Write,
    ) -> std::io::Result<()> {
        if self.error.is_some() {
            return sink.write_all(&self.document.render_head(style));
        }
        self.document.render(style, Rows::Graph(graph), sink)
    }
}

/// Builds the export of `graph` over `data`, which `graph.export(..)`
/// returned. When a PRINT or GPRINT cannot be formatted the document is
/// written up to its meta sections and the error comes with it.
// Compatibility: `xport` prints the head and a `graph` export writes it
// to its file before the formatting error is reported; `graph` to standard
// output prints nothing. Delimited formats show no print text and never
// fail here.
// Provenance: black-box compatibility test (`xport`, `graph -a XML` to a
// file, to `-` and to an unwritable path with `PRINT:v:%Y:valstrftime`,
// `graph -a CSV` with the same GPRINT).
pub(crate) fn prepare_export<'a>(
    graph: &mut Graph,
    data: &'a Export,
    style: &ExportStyle,
    si_base: u32,
) -> PreparedExport<'a> {
    let mut document = ExportDocument::new(data);
    if matches!(style.format, ExportFormat::Delimited(_)) {
        return PreparedExport {
            document,
            prints: Vec::new(),
            error: None,
        };
    }
    match document.annotate(graph, si_base) {
        Ok(()) => {
            let prints = document.prints.clone();
            PreparedExport {
                document,
                prints,
                error: None,
            }
        }
        Err(error) => PreparedExport {
            document,
            prints: Vec::new(),
            error: Some(error),
        },
    }
}

/// `legend` without its leading white space. Column names and LINE
/// entries are written this way, which also drops the two spaces a LINE or
/// AREA legend carries for its colour box (GR-94, GR-105).
// Compatibility: every leading space, tab, line feed, vertical tab, form
// feed and carriage return goes, also from an XPORT legend; COMMENT,
// GPRINT and AREA entries keep theirs.
// Provenance: black-box compatibility test (`xport` and `graph -a XML`,
// `-a CSV` and `--json` with legends starting with each of those bytes).
fn without_leading_space(legend: &ArgText) -> ArgText {
    ArgText::from_pieces(
        legend
            .parse_str()
            .trim_start_matches([' ', '\t', '\n', '\u{b}', '\u{c}', '\r'])
            .to_owned(),
    )
}

fn alignment_word(align: TextAlign) -> &'static str {
    match align {
        TextAlign::Left => "left",
        TextAlign::Right => "right",
        TextAlign::Center => "center",
        TextAlign::Justified => "justified",
    }
}

/// Formats PRINT and GPRINT items in element order, keeping the `%s`
/// scale and the time a `:strftime` item shows from one item to the next.
struct ItemTexts {
    scale: UnitScale,
    /// The time of the last VDEF an item read; `None` until one did.
    shown_time: Option<i64>,
    /// The text of the previous item.
    previous: ArgText,
}

impl ItemTexts {
    fn new(si_base: u32) -> Self {
        Self {
            scale: UnitScale::new(si_base),
            shown_time: None,
            previous: ArgText::default(),
        }
    }

    fn format(&mut self, graph: &mut Graph, index: usize) -> Result<ArgText, String> {
        let text = self.text(graph, index)?;
        self.previous.clone_from(&text);
        Ok(text)
    }

    fn text(&mut self, graph: &mut Graph, index: usize) -> Result<ArgText, String> {
        let value = graph.print_value(index);
        let element = &graph.elements[index];
        let vdef_time = element
            .source
            .map(|source| &graph.elements[source])
            .filter(|source| source.kind == Kind::Vdef)
            .map(|source| source.vdef.time);
        // Compatibility: `:strftime` shows the time of the most recent
        // item that read a VDEF, a VDEF without a time counting as 0, or
        // the current time before any did (format-strings.md FS-30). An
        // item whose own VDEF has no time repeats the previous item's
        // text, or shows nothing when it is the first item.
        // Provenance: black-box compatibility test (xport PRINT and GPRINT
        // `:strftime` items over MAXIMUM and AVERAGE VDEFs and CF forms,
        // before and after numeric items).
        if let Some(time) = vdef_time {
            self.shown_time = Some(time.unwrap_or(0));
        }
        if element.strftime {
            if vdef_time == Some(None) {
                return Ok(self.previous.clone());
            }
            let time = self.shown_time.unwrap_or_else(now);
            return Ok(strftime_text(
                &element.format,
                &local_tm(time),
                STRFTIME_CAPACITY,
            ));
        }
        // Compatibility: a format the numeric check refuses, such as a
        // `:valstrftime` or `:valstrfduration` one, fails the export with
        // this message, mismatched quotes included.
        // Provenance: black-box compatibility test (xport and graph -a XML
        // with PRINT and GPRINT `%Y:valstrftime`, `%H:valstrfduration`,
        // `%s%%`).
        if checked_print_format(&element.format).is_err() {
            return Err(format!(
                "bad format for PRINT in \"{}'",
                element.format.parse_str()
            ));
        }
        // The first `%S` of the format becomes `%s` for later passes.
        let mut format = std::mem::take(&mut graph.elements[index].format);
        let text = xport_print_text(value, &mut format, &mut self.scale);
        graph.elements[index].format = format;
        text.map_err(|error| error.to_string())
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

/// How a value that is not finite is spelled.
#[derive(Clone, Copy)]
enum Notation {
    /// XML and the delimited formats: `NaN`, `inf`, `-inf`.
    Text,
    /// JSON: `null`.
    Json,
}

/// A value as `%.10e` (GR-106); `digits` is room reused between values.
fn push_value(out: &mut Vec<u8>, digits: &mut String, value: f64, notation: Notation) {
    if value.is_finite() {
        digits.clear();
        push_data_value(digits, value);
        out.extend_from_slice(digits.as_bytes());
        return;
    }
    out.extend_from_slice(match notation {
        Notation::Json => b"null",
        Notation::Text if value.is_nan() => b"NaN",
        Notation::Text if value > 0.0 => b"inf",
        Notation::Text => b"-inf",
    });
}

/// Writes text cut after its first 255 bytes: a `start` or `end` meta line,
/// line feed included (GR-112), or the start of an XML row with a time.
// Compatibility: a cut line loses its closing text and line feed, and the
// next text continues it.
// Provenance: specification; docs/compatibility/graph.md GR-112
// (exportdoc-100 to -109, -089).
fn push_limited(out: &mut Vec<u8>, write: impl FnOnce(&mut Vec<u8>)) {
    const MOST_META_LINE_BYTES: usize = 255;
    let start = out.len();
    write(out);
    out.truncate(start + MOST_META_LINE_BYTES.min(out.len() - start));
}

/// A time as seconds, or as its label when `--x-grid` gave a format,
/// cut as the host cuts it; the label is not escaped (GR-86, GR-107).
fn push_time(out: &mut Vec<u8>, time: i64, format: Option<&ArgText>) {
    push_time_within(out, time, format, HOST_LABEL_LIMIT);
}

/// [`push_time`] with the label kept within `limit`.
fn push_time_within(out: &mut Vec<u8>, time: i64, format: Option<&ArgText>, limit: LabelLimit) {
    match format {
        Some(format) => {
            out.extend_from_slice(&time_label(&format.to_bytes(), &local_tm(time), limit));
        }
        None => {
            let _ = write!(out, "{time}");
        }
    }
}

/// `format` applied to `tm` by the C library's `strftime`, piece by
/// piece, within `limit` (GR-109). Both limits count bytes, so the label
/// may end inside a UTF-8 sequence.
fn time_label(format: &[u8], tm: &libc::tm, limit: LabelLimit) -> Vec<u8> {
    let mut label = Vec::new();
    let mut converted;
    for piece in label_pieces(format) {
        let text: &[u8] = match piece {
            LabelPiece::Literal(byte) => std::slice::from_ref(byte),
            LabelPiece::Conversion(conversion) => {
                converted = strftime_bytes(conversion, tm, CONVERSION_CAPACITY);
                &converted
            }
        };
        if let LabelLimit::Pieces(most) = limit
            && label.len() + text.len() > most
        {
            break;
        }
        label.extend_from_slice(text);
    }
    if let LabelLimit::Bytes(most) = limit {
        label.truncate(most);
    }
    label
}

/// One piece of a strftime format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LabelPiece<'a> {
    /// A byte copied as it is.
    Literal(&'a u8),
    /// `%`, optional flags, width and `E`/`O` modifier, then the
    /// conversion character; a `%` that ends the format is one too.
    Conversion(&'a [u8]),
}

/// Splits a strftime format into its literal bytes and whole conversions.
/// A byte that is not part of a valid character is a character of its own.
fn label_pieces(format: &[u8]) -> impl Iterator<Item = LabelPiece<'_>> {
    // The length of the character that starts `bytes`.
    fn character_len(bytes: &[u8]) -> usize {
        bytes
            .utf8_chunks()
            .next()
            .and_then(|chunk| chunk.valid().chars().next())
            .map_or(usize::from(!bytes.is_empty()), char::len_utf8)
    }
    let mut position = 0;
    std::iter::from_fn(move || {
        let byte = format.get(position)?;
        if *byte != b'%' {
            position += 1;
            return Some(LabelPiece::Literal(byte));
        }
        let rest = &format[position..];
        let after = &rest[1..];
        let prefix = after
            .iter()
            .position(|c| {
                !matches!(c, b'_' | b'-' | b'0' | b'^' | b'#' | b'+') && !c.is_ascii_digit()
            })
            .unwrap_or(after.len());
        let tail = &after[prefix..];
        let mut length = 1 + prefix;
        match tail.first() {
            Some(b'E' | b'O') => {
                length += 1;
                length += character_len(&tail[1..]);
            }
            Some(_) => length += character_len(tail),
            None => {}
        }
        position += length;
        Some(LabelPiece::Conversion(&rest[..length]))
    })
}

/// A `start` or `end` meta time in JSON: a number, or a quoted label
/// (GR-103).
fn push_json_time(out: &mut Vec<u8>, time: i64, format: Option<&ArgText>) {
    if format.is_some() {
        out.push(b'"');
        push_time(out, time, format);
        out.push(b'"');
    } else {
        push_time(out, time, None);
    }
}

/// `{ "<tag>": "<text>" }` objects joined by `,⏎`.
fn push_json_objects<'t>(
    out: &mut Vec<u8>,
    items: impl Iterator<Item = (&'t str, std::borrow::Cow<'t, [u8]>)>,
) {
    for (index, (tag, text)) in items.enumerate() {
        if index > 0 {
            out.extend_from_slice(b",\n");
        }
        let _ = write!(out, "        {{ \"{tag}\": \"");
        push_json_string(out, &text);
        out.extend_from_slice(b"\" }");
    }
}

/// `text` with the JSON escapes of GR-107; every other character is
/// copied.
fn push_json_string(out: &mut Vec<u8>, text: &[u8]) {
    for &byte in text {
        match byte {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            0x08 => out.extend_from_slice(b"\\b"),
            0x0c => out.extend_from_slice(b"\\f"),
            control if control < 0x20 => {
                let _ = write!(out, "\\u{control:04x}");
            }
            other => out.push(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::graph_args::DataFormat;
    use super::super::print_format::utc_tm;
    use super::{
        EntryKind, ExportDocument, ExportFormat, ExportStyle, LabelLimit, LabelPiece, LegendEntry,
        Rows, Rule, label_pieces, push_json_string, time_label,
    };
    use rondi::ArgText;
    use rondi::graph::{Export, Graph};

    fn text(bytes: Vec<u8>) -> String {
        String::from_utf8(bytes).unwrap()
    }

    fn export(rows: Vec<Vec<f64>>) -> (Export, Vec<Vec<f64>>) {
        let data = Export {
            start: 999_999_960,
            end: 1_000_000_080,
            step: 60,
            legends: Vec::new(),
            rows: rows.len(),
            sources: Vec::new(),
        };
        (data, rows)
    }

    impl ExportDocument<'_> {
        fn render_rows(&self, style: &ExportStyle, rows: &[Vec<f64>]) -> Vec<u8> {
            let mut out = Vec::new();
            self.render(style, Rows::Fixed(rows), &mut out).unwrap();
            out
        }
    }

    fn document<'a>(data: &'a Export, columns: &[&'a str]) -> ExportDocument<'a> {
        ExportDocument {
            data,
            columns: columns.iter().map(|name| ArgText::from(*name)).collect(),
            prints: Vec::new(),
            entries: Vec::new(),
            rules: Vec::new(),
        }
    }

    fn annotated<'a>(data: &'a Export, columns: &[&'a str]) -> ExportDocument<'a> {
        let mut document = document(data, columns);
        document.prints = vec![ArgText::from("p\"r\\ 2")];
        document.entries = vec![
            LegendEntry {
                kind: EntryKind::Line,
                text: ArgText::from("a<b>&c"),
            },
            LegendEntry {
                kind: EntryKind::Comment,
                text: ArgText::from("q\"b\tt"),
            },
        ];
        document.rules = vec![Rule::Horizontal, Rule::Vertical];
        document
    }

    #[test]
    fn xml_writes_every_section_and_numbered_values() {
        let (data, values) = export(vec![
            vec![f64::NAN, 1.0],
            vec![f64::INFINITY, -f64::INFINITY],
        ]);
        let style = ExportStyle::graph(DataFormat::XmlEnum, None);
        assert_eq!(
            text(annotated(&data, &["x", "q\"b<&>"]).render_rows(&style, &values)),
            "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>\n\n<xport>\n  <meta>\n\
             \x20   <start>1000000020</start>\n    <end>1000000080</end>\n\
             \x20   <step>60</step>\n    <rows>2</rows>\n    <columns>2</columns>\n\
             \x20   <legend>\n      <entry>x</entry>\n      <entry>q\"b<&></entry>\n\
             \x20   </legend>\n    <prints>\n        <print>p\"r\\ 2</print>\n    </prints>\n\
             \x20   <gprints>\n        <line>a<b>&c</line>\n        <comment>q\"b\tt</comment>\n\
             \x20   </gprints>\n    <rules>\n        <hrule>0.0000000000e+00</hrule>\n\
             \x20       <vrule>0</vrule>\n    </rules>\n  </meta>\n  <data>\n\
             \x20   <row><t>1000000020</t><v0>NaN</v0><v1>1.0000000000e+00</v1></row>\n\
             \x20   <row><t>1000000080</t><v0>inf</v0><v1>-inf</v1></row>\n\
             \x20 </data>\n</xport>\n"
        );
    }

    #[test]
    fn xport_xml_has_no_times_or_empty_sections() {
        let (data, values) = export(vec![vec![-3.33333333335]]);
        let style = ExportStyle::xport(false, false, false);
        assert_eq!(
            text(document(&data, &[""]).render_rows(&style, &values)),
            "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>\n\n<xport>\n  <meta>\n\
             \x20   <start>1000000020</start>\n    <end>1000000080</end>\n\
             \x20   <step>60</step>\n    <rows>1</rows>\n    <columns>1</columns>\n\
             \x20   <legend>\n      <entry></entry>\n    </legend>\n  </meta>\n  <data>\n\
             \x20   <row><v>-3.3333333334e+00</v></row>\n  </data>\n</xport>\n"
        );
    }

    #[test]
    fn json_keeps_the_reference_commas() {
        let (data, values) = export(vec![vec![f64::NAN, 2.0], vec![1.0, f64::INFINITY]]);
        let style = ExportStyle::graph(DataFormat::JsonTime, None);
        assert_eq!(
            text(annotated(&data, &["p", "a\"b\\c"]).render_rows(&style, &values)),
            "{ \"about\": \"RRDtool graph JSON output\",\n  \"meta\": {\n\
             \x20   \"start\": 1000000020,\n    \"end\": 1000000080,\n    \"step\": 60,\n\
             \x20   \"legend\": [\n      \"p\",\n      \"a\\\"b\\\\c\"\n          ]\n\
             \x20   \"prints\": [\n        { \"print\": \"p\\\"r\\\\ 2\" }\n        ],\n\
             \x20   ,\"gprints\": [\n        { \"line\": \"a<b>&c\" },\n\
             \x20       { \"comment\": \"q\\\"b\\tt\" }\n        ]\n\
             \x20   ,\"rules\": [\n        { \"hrule\": \"0.0000000000e+00\" },\n\
             \x20       { \"vrule\": \"0\" }\n        ]\n     },\n  \"data\": [\n\
             \x20   [ \"1000000020\",null, 2.0000000000e+00 ],\n\
             \x20   [ \"1000000080\",1.0000000000e+00, null ]\n  ]\n}\n"
        );
    }

    #[test]
    fn json_without_times_or_sections() {
        let (data, values) = export(vec![vec![1.0]]);
        let style = ExportStyle::xport(true, false, true);
        assert_eq!(style.format, ExportFormat::Json);
        assert_eq!(
            text(document(&data, &["xx"]).render_rows(&style, &values)),
            "{ \"about\": \"RRDtool graph JSON output\",\n  \"meta\": {\n\
             \x20   \"start\": 1000000020,\n    \"end\": 1000000080,\n    \"step\": 60,\n\
             \x20   \"legend\": [\n      \"xx\"\n          ]\n     },\n  \"data\": [\n\
             \x20   [ 1.0000000000e+00 ]\n  ]\n}\n"
        );
    }

    #[test]
    fn delimited_rows_end_in_crlf_and_copy_names() {
        let (data, values) = export(vec![vec![f64::NAN, -6.66666666667], vec![0.0, 1e10]]);
        let style = ExportStyle::graph(DataFormat::Ssv, None);
        assert_eq!(
            text(annotated(&data, &["x\ty\"z", ""]).render_rows(&style, &values)),
            "\"time\";\"x\ty\"z\";\"\"\r\n1000000020;\"NaN\";\"-6.6666666667e+00\"\r\n\
             1000000080;\"0.0000000000e+00\";\"1.0000000000e+10\"\r\n"
        );
    }

    #[test]
    fn head_stops_after_the_legend() {
        let (data, _) = export(vec![vec![1.0]]);
        let document = annotated(&data, &["L"]);
        assert_eq!(
            text(document.render_head(&ExportStyle::xport(false, true, false))),
            "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>\n\n<xport>\n  <meta>\n\
             \x20   <start>1000000020</start>\n    <end>1000000080</end>\n\
             \x20   <step>60</step>\n    <rows>1</rows>\n    <columns>1</columns>\n\
             \x20   <legend>\n      <entry>L</entry>\n    </legend>\n"
        );
        assert_eq!(
            text(document.render_head(&ExportStyle::xport(true, false, false))),
            "{ \"about\": \"RRDtool graph JSON output\",\n  \"meta\": {\n\
             \x20   \"start\": 1000000020,\n    \"end\": 1000000080,\n    \"step\": 60,\n\
             \x20   \"legend\": [\n      \"L\"\n          ]\n"
        );
    }

    #[test]
    fn labels_split_into_literal_bytes_and_whole_conversions() {
        let pieces: Vec<LabelPiece> = label_pieces("a%Y%-d%Ec%%é%5H%".as_bytes()).collect();
        let e = "é".as_bytes();
        assert_eq!(
            pieces,
            [
                LabelPiece::Literal(&b'a'),
                LabelPiece::Conversion(b"%Y"),
                LabelPiece::Conversion(b"%-d"),
                LabelPiece::Conversion(b"%Ec"),
                LabelPiece::Conversion(b"%%"),
                LabelPiece::Literal(&e[0]),
                LabelPiece::Literal(&e[1]),
                LabelPiece::Conversion(b"%5H"),
                LabelPiece::Conversion(b"%"),
            ]
        );
    }

    #[test]
    fn label_cuts_count_bytes_inside_characters() {
        let tm = utc_tm(1_000_000_000);
        let format = format!("{}é", "x".repeat(253));
        let mut expected = "x".repeat(253).into_bytes();
        expected.push("é".as_bytes()[0]);
        assert_eq!(
            time_label(format.as_bytes(), &tm, LabelLimit::Bytes(254)),
            expected
        );
        expected.pop();
        expected.pop();
        expected.push("é".as_bytes()[0]);
        let format = format!("{}é", "x".repeat(252));
        assert_eq!(
            time_label(format.as_bytes(), &tm, LabelLimit::Pieces(253)),
            expected
        );
    }

    #[test]
    fn meta_lines_stop_after_255_bytes() {
        let (data, values) = export(vec![vec![1.0]]);
        let format = "L".repeat(260);
        let time_format = ArgText::from(format.as_str());
        let style = ExportStyle {
            format: ExportFormat::Json,
            row_times: false,
            time_format: Some(&time_format),
        };
        let bytes = document(&data, &["x"]).render_rows(&style, &values);
        let start = b"    \"start\": \"";
        let at = bytes.windows(start.len()).position(|w| w == start).unwrap();
        let mut line = start.to_vec();
        line.extend(std::iter::repeat_n(b'L', 255 - start.len()));
        assert_eq!(&bytes[at..at + 255], &line[..]);
        assert_eq!(&bytes[at + 255..at + 266], b"    \"end\": ");
    }

    #[test]
    fn macos_cuts_long_labels_inside_a_conversion() {
        let tm = utc_tm(1_000_000_000);
        let format = format!("{}%M", "x".repeat(252));
        let label = time_label(format.as_bytes(), &tm, LabelLimit::Bytes(254));
        assert_eq!(label, format!("{}46", "x".repeat(252)).as_bytes());
        let label = time_label(
            format!("{}%Y", "x".repeat(252)).as_bytes(),
            &tm,
            LabelLimit::Bytes(254),
        );
        assert_eq!(label, format!("{}20", "x".repeat(252)).as_bytes());
        assert_eq!(
            time_label(b"%Y-%m", &tm, LabelLimit::Bytes(254)),
            b"2001-09"
        );
        let whole = time_label("L".repeat(300).as_bytes(), &tm, LabelLimit::Whole);
        assert_eq!(whole.len(), 300);
    }

    #[test]
    fn linux_stops_before_a_piece_that_does_not_fit() {
        let tm = utc_tm(1_000_000_000);
        let format = format!("{}%M", "x".repeat(252));
        let label = time_label(format.as_bytes(), &tm, LabelLimit::Pieces(253));
        assert_eq!(label, "x".repeat(252).as_bytes());
        let format = format!("{}%Mabc", "x".repeat(250));
        let label = time_label(format.as_bytes(), &tm, LabelLimit::Pieces(253));
        assert_eq!(label, format!("{}46a", "x".repeat(250)).as_bytes());
        assert_eq!(
            time_label(b"%Y-%m", &tm, LabelLimit::Pieces(253)),
            b"2001-09"
        );
    }

    #[test]
    fn json_strings_escape_only_quotes_backslashes_and_controls() {
        let mut out = Vec::new();
        push_json_string(
            &mut out,
            "\"\\\n\r\t\u{8}\u{c}\u{1}\u{1f} /\u{7f}é<&>'".as_bytes(),
        );
        assert_eq!(
            text(out),
            "\\\"\\\\\\n\\r\\t\\b\\f\\u0001\\u001f /\u{7f}é<&>'"
        );
    }

    #[test]
    fn graph_elements_give_columns_entries_and_rules() {
        let mut graph = Graph::new(1_000_000_000, 1_000_000_180, 60);
        let elements = [
            "DEF:x=f.rrd:x:AVERAGE",
            "XPORT:x:  xp",
            "LINE1:x#ff0000:\tL1",
            "AREA:x#ff0000: AR",
            "STACK:x#00ff00:ST",
            "LINE1:x#ff0000",
            "TICK:x#000000:1:TK",
            "COMMENT: c",
            "TEXTALIGN:left",
            "HRULE:5#00ff00:HR",
            "VRULE:1000000060#00ff00:VR",
            "LINE1:5#ff0000:constant",
        ]
        .map(ArgText::from);
        graph
            .parse_elements(&elements, &|_, _, start, end| Ok((start, end)))
            .unwrap();
        let data = Export {
            legends: vec![
                ArgText::from("  xp"),
                ArgText::from("  \tL1"),
                ArgText::from("   AR"),
                ArgText::from("  ST"),
                ArgText::default(),
            ],
            ..Export::default()
        };
        let mut document = ExportDocument::new(&data);
        assert_eq!(
            document.columns,
            ["xp", "L1", "AR", "ST", ""].map(ArgText::from)
        );
        document.annotate(&mut graph, 1000).unwrap();
        let entries: Vec<(EntryKind, &str)> = document
            .entries
            .iter()
            .map(|entry| (entry.kind, entry.text.parse_str()))
            .collect();
        assert_eq!(
            entries,
            [
                (EntryKind::Line, "L1"),
                (EntryKind::Area, "   AR"),
                (EntryKind::Area, "  ST"),
                (EntryKind::Line, ""),
                (EntryKind::Comment, " c"),
                (EntryKind::Align, "left"),
                (EntryKind::Line, "constant"),
            ]
        );
        assert_eq!(document.rules, [Rule::Horizontal, Rule::Vertical]);
        assert!(document.prints.is_empty());
    }
}
