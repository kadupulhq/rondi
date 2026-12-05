//! The data export documents of `xport` and of `graph --imgformat XML`,
//! `XMLENUM`, `JSON`, `JSONTIME`, `CSV`, `TSV` and `SSV`.
//!
//! An [`ExportDocument`] holds what a document shows: the exported rows,
//! the column names, and for XML and JSON the PRINT texts, the legend
//! entries and the rules of the graph. [`ExportStyle`] says how it is
//! written. [`render_export`] puts the two together for the commands.
// Provenance: specification; docs/compatibility/graph.md GR-86, GR-89,
// GR-94, GR-99 and GR-102 to GR-107, checked against the exportdoc, xport,
// data, ruleexport, jsontime and xgridtime groups of
// crates/rondi-cli/tests/data/graph_spec_vectors.json.

use std::fmt::Write as _;

use rondi::format_value::{PrintFormat, UnitScale, push_data_value};
use rondi::graph::{Export, Graph, Kind, TextAlign};

use super::graph_args::DataFormat;
use super::print_format::{
    STRFTIME_CAPACITY, local_tm, strftime_bytes, strftime_text, xport_print_text,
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
}

/// The limit of the platform Rondi runs on.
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
    Delimited(char),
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
    pub(crate) time_format: Option<&'a str>,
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
    pub(crate) fn graph(format: DataFormat, time_format: Option<&'a str>) -> Self {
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
            DataFormat::Csv => (ExportFormat::Delimited(','), true),
            DataFormat::Tsv => (ExportFormat::Delimited('\t'), true),
            DataFormat::Ssv => (ExportFormat::Delimited(';'), true),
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
    pub(crate) text: String,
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
    pub(crate) columns: Vec<&'a str>,
    pub(crate) prints: Vec<String>,
    pub(crate) entries: Vec<LegendEntry>,
    pub(crate) rules: Vec<Rule>,
}

impl<'a> ExportDocument<'a> {
    /// The columns of `data`, named after their legends; the meta
    /// sections start empty.
    pub(crate) fn new(data: &'a Export) -> Self {
        let columns = data
            .legends
            .iter()
            .map(|legend| without_leading_space(legend))
            .collect();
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
                    text: without_leading_space(&element.legend).to_owned(),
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
                    text: alignment_word(element.align).to_owned(),
                }),
                Kind::Hrule => self.rules.push(Rule::Horizontal),
                Kind::Vrule => self.rules.push(Rule::Vertical),
                _ => {}
            }
        }
        Ok(())
    }

    /// The whole document.
    pub(crate) fn render(&self, style: &ExportStyle) -> String {
        let mut out = String::with_capacity(self.size_hint());
        match style.format {
            ExportFormat::Xml { numbered_values } => {
                self.write_xml_head(&mut out, style);
                self.write_xml_sections(&mut out);
                self.write_xml_rows(&mut out, style, numbered_values);
            }
            ExportFormat::Json => {
                self.write_json_head(&mut out, style);
                self.write_json_sections(&mut out);
                self.write_json_rows(&mut out, style);
            }
            ExportFormat::Delimited(separator) => {
                self.write_delimited(&mut out, style, separator);
            }
        }
        out
    }

    /// The part of an XML or JSON document before its meta sections: what
    /// is written when a PRINT or GPRINT cannot be formatted.
    pub(crate) fn render_head(&self, style: &ExportStyle) -> String {
        let mut out = String::new();
        match style.format {
            ExportFormat::Xml { .. } => self.write_xml_head(&mut out, style),
            ExportFormat::Json => self.write_json_head(&mut out, style),
            ExportFormat::Delimited(_) => {}
        }
        out
    }

    /// A rough byte count, to allocate the text once.
    fn size_hint(&self) -> usize {
        let columns = self.columns.len().max(1);
        512 + self.data.rows.len() * (32 + columns * 24)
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

    fn write_xml_head(&self, out: &mut String, style: &ExportStyle) {
        out.push_str("<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>\n\n<xport>\n  <meta>\n");
        out.push_str("    <start>");
        push_time(out, self.first_time(), style.time_format);
        out.push_str("</start>\n    <end>");
        push_time(out, self.data.end, style.time_format);
        let _ = write!(
            out,
            "</end>\n    <step>{}</step>\n    <rows>{}</rows>\n    <columns>{}</columns>\n",
            self.data.step,
            self.data.rows.len(),
            self.columns.len()
        );
        out.push_str("    <legend>\n");
        for name in &self.columns {
            out.push_str("      <entry>");
            out.push_str(name);
            out.push_str("</entry>\n");
        }
        out.push_str("    </legend>\n");
    }

    fn write_xml_sections(&self, out: &mut String) {
        let element = |out: &mut String, tag: &str, text: &str| {
            let _ = writeln!(out, "        <{tag}>{text}</{tag}>");
        };
        if !self.prints.is_empty() {
            out.push_str("    <prints>\n");
            for text in &self.prints {
                element(out, "print", text);
            }
            out.push_str("    </prints>\n");
        }
        if !self.entries.is_empty() {
            out.push_str("    <gprints>\n");
            for entry in &self.entries {
                element(out, entry.kind.tag(), &entry.text);
            }
            out.push_str("    </gprints>\n");
        }
        if !self.rules.is_empty() {
            out.push_str("    <rules>\n");
            for rule in &self.rules {
                element(out, rule.tag(), rule.text());
            }
            out.push_str("    </rules>\n");
        }
        out.push_str("  </meta>\n");
    }

    fn write_xml_rows(&self, out: &mut String, style: &ExportStyle, numbered_values: bool) {
        out.push_str("  <data>\n");
        for (row, values) in self.data.rows.iter().enumerate() {
            out.push_str("    <row>");
            if style.row_times {
                out.push_str("<t>");
                push_time(out, self.row_time(row), style.time_format);
                out.push_str("</t>");
            }
            for (column, &value) in values.iter().enumerate() {
                if numbered_values {
                    let _ = write!(out, "<v{column}>");
                } else {
                    out.push_str("<v>");
                }
                push_value(out, value, Notation::Text);
                if numbered_values {
                    let _ = write!(out, "</v{column}>");
                } else {
                    out.push_str("</v>");
                }
            }
            out.push_str("</row>\n");
        }
        out.push_str("  </data>\n</xport>\n");
    }

    fn write_json_head(&self, out: &mut String, style: &ExportStyle) {
        out.push_str("{ \"about\": \"RRDtool graph JSON output\",\n  \"meta\": {\n");
        out.push_str("    \"start\": ");
        push_json_time(out, self.first_time(), style.time_format);
        out.push_str(",\n    \"end\": ");
        push_json_time(out, self.data.end, style.time_format);
        let _ = write!(
            out,
            ",\n    \"step\": {},\n    \"legend\": [\n",
            self.data.step
        );
        for (index, name) in self.columns.iter().enumerate() {
            if index > 0 {
                out.push_str(",\n");
            }
            out.push_str("      \"");
            push_json_string(out, name);
            out.push('"');
        }
        out.push_str("\n          ]\n");
    }

    /// The meta sections follow the legend list without a comma, `prints`
    /// ends in `],`, and `gprints` and `rules` each begin with a comma
    /// (GR-103).
    fn write_json_sections(&self, out: &mut String) {
        if !self.prints.is_empty() {
            out.push_str("    \"prints\": [\n");
            let items = self.prints.iter().map(|text| ("print", text.as_str()));
            push_json_objects(out, items);
            out.push_str("\n        ],\n");
        }
        if !self.entries.is_empty() {
            out.push_str("    ,\"gprints\": [\n");
            let items = self
                .entries
                .iter()
                .map(|entry| (entry.kind.tag(), entry.text.as_str()));
            push_json_objects(out, items);
            out.push_str("\n        ]\n");
        }
        if !self.rules.is_empty() {
            out.push_str("    ,\"rules\": [\n");
            let items = self.rules.iter().map(|rule| (rule.tag(), rule.text()));
            push_json_objects(out, items);
            out.push_str("\n        ]\n");
        }
        out.push_str("     },\n");
    }

    fn write_json_rows(&self, out: &mut String, style: &ExportStyle) {
        out.push_str("  \"data\": [\n");
        for (row, values) in self.data.rows.iter().enumerate() {
            if row > 0 {
                out.push_str(",\n");
            }
            out.push_str("    [ ");
            if style.row_times {
                out.push('"');
                push_time(out, self.row_time(row), style.time_format);
                out.push_str("\",");
            }
            for (column, &value) in values.iter().enumerate() {
                if column > 0 {
                    out.push_str(", ");
                }
                push_value(out, value, Notation::Json);
            }
            out.push_str(" ]");
        }
        if !self.data.rows.is_empty() {
            out.push('\n');
        }
        out.push_str("  ]\n}\n");
    }

    fn write_delimited(&self, out: &mut String, style: &ExportStyle, separator: char) {
        out.push_str("\"time\"");
        for name in &self.columns {
            out.push(separator);
            out.push('"');
            out.push_str(name);
            out.push('"');
        }
        out.push_str("\r\n");
        for (row, values) in self.data.rows.iter().enumerate() {
            push_time(out, self.row_time(row), style.time_format);
            for &value in values {
                out.push(separator);
                out.push('"');
                push_value(out, value, Notation::Text);
                out.push('"');
            }
            out.push_str("\r\n");
        }
    }
}

/// Builds and writes the export of `graph` over `data`, which
/// `graph.export(..)` returned. When a PRINT or GPRINT cannot be
/// formatted the text is the document up to its meta sections and the
/// error comes with it.
// Compatibility: `xport` prints the head and a `graph` export writes it
// to its file before the formatting error is reported; `graph` to standard
// output prints nothing. Delimited formats show no print text and never
// fail here.
// Provenance: black-box compatibility test (`xport`, `graph -a XML` to a
// file, to `-` and to an unwritable path with `PRINT:v:%Y:valstrftime`,
// `graph -a CSV` with the same GPRINT).
pub(crate) fn render_export(
    graph: &mut Graph,
    data: &Export,
    style: &ExportStyle,
    si_base: u32,
) -> (String, Option<String>) {
    let mut document = ExportDocument::new(data);
    if matches!(style.format, ExportFormat::Delimited(_)) {
        return (document.render(style), None);
    }
    match document.annotate(graph, si_base) {
        Ok(()) => (document.render(style), None),
        Err(error) => (document.render_head(style), Some(error)),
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
fn without_leading_space(legend: &str) -> &str {
    legend.trim_start_matches([' ', '\t', '\n', '\u{b}', '\u{c}', '\r'])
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
    previous: String,
}

impl ItemTexts {
    fn new(si_base: u32) -> Self {
        Self {
            scale: UnitScale::new(si_base),
            shown_time: None,
            previous: String::new(),
        }
    }

    fn format(&mut self, graph: &mut Graph, index: usize) -> Result<String, String> {
        let text = self.text(graph, index)?;
        self.previous.clone_from(&text);
        Ok(text)
    }

    fn text(&mut self, graph: &mut Graph, index: usize) -> Result<String, String> {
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
        if PrintFormat::parse(&element.format).is_err() {
            return Err(format!("bad format for PRINT in \"{}'", element.format));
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

/// A value as `%.10e` (GR-106).
fn push_value(out: &mut String, value: f64, notation: Notation) {
    if value.is_finite() {
        push_data_value(out, value);
        return;
    }
    out.push_str(match notation {
        Notation::Json => "null",
        Notation::Text if value.is_nan() => "NaN",
        Notation::Text if value > 0.0 => "inf",
        Notation::Text => "-inf",
    });
}

/// A time as seconds, or as its label when `--x-grid` gave a format; the
/// label is not escaped (GR-86, GR-107).
fn push_time(out: &mut String, time: i64, format: Option<&str>) {
    match format {
        Some(format) => {
            let label = time_label(format, &local_tm(time), HOST_LABEL_LIMIT);
            out.push_str(&String::from_utf8_lossy(&label));
        }
        None => {
            let _ = write!(out, "{time}");
        }
    }
}

/// `format` applied to `tm` by the C library's `strftime`, piece by
/// piece, within `limit` (GR-109).
fn time_label(format: &str, tm: &libc::tm, limit: LabelLimit) -> Vec<u8> {
    let mut label = Vec::new();
    for piece in label_pieces(format) {
        let text = if piece.starts_with('%') {
            strftime_bytes(piece, tm, CONVERSION_CAPACITY)
        } else {
            piece.as_bytes().to_vec()
        };
        if let LabelLimit::Pieces(most) = limit
            && label.len() + text.len() > most
        {
            break;
        }
        label.extend_from_slice(&text);
    }
    if let LabelLimit::Bytes(most) = limit {
        label.truncate(most);
    }
    label
}

/// Splits a strftime format into its pieces: each literal character and
/// each whole conversion (`%`, optional flags, width and `E`/`O`
/// modifier, then the conversion character). A `%` that ends the format
/// is a piece of its own.
fn label_pieces(format: &str) -> impl Iterator<Item = &str> {
    let mut rest = format;
    std::iter::from_fn(move || {
        let mut chars = rest.char_indices();
        let (_, first) = chars.next()?;
        let mut end = first.len_utf8();
        if first == '%' {
            let after = &rest[1..];
            let prefix = after
                .find(|c: char| {
                    !matches!(c, '_' | '-' | '0' | '^' | '#' | '+') && !c.is_ascii_digit()
                })
                .unwrap_or(after.len());
            let mut tail = after[prefix..].chars();
            let mut length = 1 + prefix;
            match tail.next() {
                Some(modifier @ ('E' | 'O')) => {
                    length += modifier.len_utf8();
                    if let Some(conversion) = tail.next() {
                        length += conversion.len_utf8();
                    }
                }
                Some(conversion) => length += conversion.len_utf8(),
                None => {}
            }
            end = length;
        }
        let (piece, remainder) = rest.split_at(end);
        rest = remainder;
        Some(piece)
    })
}

/// A `start` or `end` meta time in JSON: a number, or a quoted label
/// (GR-103).
fn push_json_time(out: &mut String, time: i64, format: Option<&str>) {
    if format.is_some() {
        out.push('"');
        push_time(out, time, format);
        out.push('"');
    } else {
        push_time(out, time, None);
    }
}

/// `{ "<tag>": "<text>" }` objects joined by `,⏎`.
fn push_json_objects<'t>(out: &mut String, items: impl Iterator<Item = (&'t str, &'t str)>) {
    for (index, (tag, text)) in items.enumerate() {
        if index > 0 {
            out.push_str(",\n");
        }
        let _ = write!(out, "        {{ \"{tag}\": \"");
        push_json_string(out, text);
        out.push_str("\" }");
    }
}

/// `text` with the JSON escapes of GR-107; every other character is
/// copied.
fn push_json_string(out: &mut String, text: &str) {
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            control if u32::from(control) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(control));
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
        EntryKind, ExportDocument, ExportFormat, ExportStyle, LabelLimit, LegendEntry, Rule,
        label_pieces, push_json_string, time_label,
    };
    use rondi::graph::{Export, Graph};

    fn export(rows: Vec<Vec<f64>>) -> Export {
        Export {
            start: 999_999_960,
            end: 1_000_000_080,
            step: 60,
            legends: Vec::new(),
            rows,
        }
    }

    fn document<'a>(data: &'a Export, columns: &[&'a str]) -> ExportDocument<'a> {
        ExportDocument {
            data,
            columns: columns.to_vec(),
            prints: Vec::new(),
            entries: Vec::new(),
            rules: Vec::new(),
        }
    }

    fn annotated<'a>(data: &'a Export, columns: &[&'a str]) -> ExportDocument<'a> {
        let mut document = document(data, columns);
        document.prints = vec![String::from("p\"r\\ 2")];
        document.entries = vec![
            LegendEntry {
                kind: EntryKind::Line,
                text: String::from("a<b>&c"),
            },
            LegendEntry {
                kind: EntryKind::Comment,
                text: String::from("q\"b\tt"),
            },
        ];
        document.rules = vec![Rule::Horizontal, Rule::Vertical];
        document
    }

    #[test]
    fn xml_writes_every_section_and_numbered_values() {
        let data = export(vec![
            vec![f64::NAN, 1.0],
            vec![f64::INFINITY, -f64::INFINITY],
        ]);
        let style = ExportStyle::graph(DataFormat::XmlEnum, None);
        assert_eq!(
            annotated(&data, &["x", "q\"b<&>"]).render(&style),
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
        let data = export(vec![vec![-3.33333333335]]);
        let style = ExportStyle::xport(false, false, false);
        assert_eq!(
            document(&data, &[""]).render(&style),
            "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>\n\n<xport>\n  <meta>\n\
             \x20   <start>1000000020</start>\n    <end>1000000080</end>\n\
             \x20   <step>60</step>\n    <rows>1</rows>\n    <columns>1</columns>\n\
             \x20   <legend>\n      <entry></entry>\n    </legend>\n  </meta>\n  <data>\n\
             \x20   <row><v>-3.3333333334e+00</v></row>\n  </data>\n</xport>\n"
        );
    }

    #[test]
    fn json_keeps_the_reference_commas() {
        let data = export(vec![vec![f64::NAN, 2.0], vec![1.0, f64::INFINITY]]);
        let style = ExportStyle::graph(DataFormat::JsonTime, None);
        assert_eq!(
            annotated(&data, &["p", "a\"b\\c"]).render(&style),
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
        let data = export(vec![vec![1.0]]);
        let style = ExportStyle::xport(true, false, true);
        assert_eq!(style.format, ExportFormat::Json);
        assert_eq!(
            document(&data, &["xx"]).render(&style),
            "{ \"about\": \"RRDtool graph JSON output\",\n  \"meta\": {\n\
             \x20   \"start\": 1000000020,\n    \"end\": 1000000080,\n    \"step\": 60,\n\
             \x20   \"legend\": [\n      \"xx\"\n          ]\n     },\n  \"data\": [\n\
             \x20   [ 1.0000000000e+00 ]\n  ]\n}\n"
        );
    }

    #[test]
    fn delimited_rows_end_in_crlf_and_copy_names() {
        let data = export(vec![vec![f64::NAN, -6.66666666667], vec![0.0, 1e10]]);
        let style = ExportStyle::graph(DataFormat::Ssv, None);
        assert_eq!(
            annotated(&data, &["x\ty\"z", ""]).render(&style),
            "\"time\";\"x\ty\"z\";\"\"\r\n1000000020;\"NaN\";\"-6.6666666667e+00\"\r\n\
             1000000080;\"0.0000000000e+00\";\"1.0000000000e+10\"\r\n"
        );
    }

    #[test]
    fn head_stops_after_the_legend() {
        let data = export(vec![vec![1.0]]);
        let document = annotated(&data, &["L"]);
        assert_eq!(
            document.render_head(&ExportStyle::xport(false, true, false)),
            "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>\n\n<xport>\n  <meta>\n\
             \x20   <start>1000000020</start>\n    <end>1000000080</end>\n\
             \x20   <step>60</step>\n    <rows>1</rows>\n    <columns>1</columns>\n\
             \x20   <legend>\n      <entry>L</entry>\n    </legend>\n"
        );
        assert_eq!(
            document.render_head(&ExportStyle::xport(true, false, false)),
            "{ \"about\": \"RRDtool graph JSON output\",\n  \"meta\": {\n\
             \x20   \"start\": 1000000020,\n    \"end\": 1000000080,\n    \"step\": 60,\n\
             \x20   \"legend\": [\n      \"L\"\n          ]\n"
        );
    }

    #[test]
    fn labels_split_into_literal_bytes_and_whole_conversions() {
        let pieces: Vec<&str> = label_pieces("a%Y%-d%Ec%%é%5H%").collect();
        assert_eq!(pieces, ["a", "%Y", "%-d", "%Ec", "%%", "é", "%5H", "%"]);
    }

    #[test]
    fn macos_cuts_long_labels_inside_a_conversion() {
        let tm = utc_tm(1_000_000_000);
        let format = format!("{}%M", "x".repeat(252));
        let label = time_label(&format, &tm, LabelLimit::Bytes(254));
        assert_eq!(label, format!("{}46", "x".repeat(252)).as_bytes());
        let label = time_label(
            &format!("{}%Y", "x".repeat(252)),
            &tm,
            LabelLimit::Bytes(254),
        );
        assert_eq!(label, format!("{}20", "x".repeat(252)).as_bytes());
        assert_eq!(time_label("%Y-%m", &tm, LabelLimit::Bytes(254)), b"2001-09");
    }

    #[test]
    fn linux_stops_before_a_piece_that_does_not_fit() {
        let tm = utc_tm(1_000_000_000);
        let format = format!("{}%M", "x".repeat(252));
        let label = time_label(&format, &tm, LabelLimit::Pieces(253));
        assert_eq!(label, "x".repeat(252).as_bytes());
        let format = format!("{}%Mabc", "x".repeat(250));
        let label = time_label(&format, &tm, LabelLimit::Pieces(253));
        assert_eq!(label, format!("{}46a", "x".repeat(250)).as_bytes());
        assert_eq!(
            time_label("%Y-%m", &tm, LabelLimit::Pieces(253)),
            b"2001-09"
        );
    }

    #[test]
    fn json_strings_escape_only_quotes_backslashes_and_controls() {
        let mut out = String::new();
        push_json_string(&mut out, "\"\\\n\r\t\u{8}\u{c}\u{1}\u{1f} /\u{7f}é<&>'");
        assert_eq!(out, "\\\"\\\\\\n\\r\\t\\b\\f\\u0001\\u001f /\u{7f}é<&>'");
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
        .map(String::from);
        graph
            .parse_elements(&elements, &|_, _, start, end| Ok((start, end)))
            .unwrap();
        let data = Export {
            legends: vec![
                String::from("  xp"),
                String::from("  \tL1"),
                String::from("   AR"),
                String::from("  ST"),
                String::new(),
            ],
            ..Export::default()
        };
        let mut document = ExportDocument::new(&data);
        assert_eq!(document.columns, ["xp", "L1", "AR", "ST", ""]);
        document.annotate(&mut graph, 1000).unwrap();
        let entries: Vec<(EntryKind, &str)> = document
            .entries
            .iter()
            .map(|entry| (entry.kind, entry.text.as_str()))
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
