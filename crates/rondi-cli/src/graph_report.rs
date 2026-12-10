//! What `graph` and `graphv` print on standard output once a graph is done.
//!
//! A [`GraphReport`] collects the `graphv` keys in the order they are
//! produced. `graphv` prints every key (GR-82, GR-86, GR-87); `graph`
//! prints the image or data it kept in memory, then the size line, the
//! `--imginfo` line and the PRINT lines (GR-80, GR-82, GR-83, GR-86).
// Provenance: specification; docs/compatibility/graph.md GR-80 to GR-87 and
// GR-107, checked against the layout, out, print, imginfo, lazy, jsontime,
// data and exportdoc groups of
// crates/rondi-cli/tests/data/graph_spec_vectors.json.

use rondi::ArgText;
use std::io::{self, Write};

use super::print_format::printf_double;

/// Writes `text` as the bytes it carries.
// Compatibility: legends, PRINT texts and the image info keep bytes that
// are not UTF-8.
// Provenance: black-box; docs/compatibility/graph.md GR-127.
fn write_text(out: &mut impl Write, text: &ArgText) -> io::Result<()> {
    out.write_all(&text.to_bytes())
}

/// The value of one key.
#[derive(Debug, Clone, PartialEq)]
enum KeyValue {
    /// Printed unquoted, as an unsigned 64-bit number.
    Integer(i64),
    /// Printed as `%.10e`.
    Number(f64),
    /// Printed between double quotes, unescaped (GR-107). Argument text
    /// (`rondi::arg_bytes`).
    Text(ArgText),
    /// A PRINT line: a quoted text under the next `print[n]` key.
    Print(ArgText),
    /// `BLOB_SIZE:<length>`, a line feed and the bytes themselves.
    Blob(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq)]
struct Key {
    name: String,
    value: KeyValue,
}

/// The keys of one `graph` or `graphv` run, in the order they were added.
#[derive(Debug, Default)]
pub(crate) struct GraphReport {
    keys: Vec<Key>,
    prints: usize,
}

impl GraphReport {
    fn add(&mut self, name: impl Into<String>, value: KeyValue) {
        self.keys.push(Key {
            name: name.into(),
            value,
        });
    }

    pub(crate) fn integer(&mut self, name: impl Into<String>, value: i64) {
        self.add(name, KeyValue::Integer(value));
    }

    pub(crate) fn number(&mut self, name: impl Into<String>, value: f64) {
        self.add(name, KeyValue::Number(value));
    }

    pub(crate) fn text(&mut self, name: impl Into<String>, value: ArgText) {
        self.add(name, KeyValue::Text(value));
    }

    /// Adds the next `print[n]` key.
    pub(crate) fn print(&mut self, text: ArgText) {
        let name = format!("print[{}]", self.prints);
        self.prints += 1;
        self.add(name, KeyValue::Print(text));
    }

    /// Adds `texts` as `print[n]` keys numbered from 0 again, after the
    /// ones already there (GR-87).
    pub(crate) fn repeat_prints(&mut self, texts: Vec<ArgText>) {
        self.prints = 0;
        for text in texts {
            self.print(text);
        }
    }

    pub(crate) fn blob(&mut self, name: impl Into<String>, bytes: Vec<u8>) {
        self.add(name, KeyValue::Blob(bytes));
    }

    fn find(&self, name: &str) -> Option<&KeyValue> {
        self.keys
            .iter()
            .find(|key| key.name == name)
            .map(|key| &key.value)
    }

    /// The `graphv` output: every key as `name = value`, a blob followed
    /// directly by its bytes.
    pub(crate) fn write_keys(&self, out: &mut impl Write) -> io::Result<()> {
        for key in &self.keys {
            write!(out, "{} = ", key.name)?;
            match &key.value {
                // Compatibility: a negative value prints as its unsigned
                // 64-bit two's complement (`graph_left` under `-L -5`).
                // Provenance: black-box compatibility test (layout-038).
                KeyValue::Integer(value) => writeln!(out, "{}", *value as u64)?,
                KeyValue::Number(value) => writeln!(out, "{}", printf_double("%.10e", *value))?,
                KeyValue::Text(text) | KeyValue::Print(text) => {
                    out.write_all(b"\"")?;
                    write_text(out, text)?;
                    out.write_all(b"\"\n")?;
                }
                KeyValue::Blob(bytes) => {
                    writeln!(out, "BLOB_SIZE:{}", bytes.len())?;
                    out.write_all(bytes)?;
                }
            }
        }
        Ok(())
    }

    /// The `graph` output. The image or data kept in memory comes first.
    /// With the output name `-` that is all; otherwise the size line
    /// follows unless `size_line` is false (GR-83), then the
    /// `--imginfo` line and one line per PRINT.
    pub(crate) fn write_summary(
        &self,
        out: &mut impl Write,
        to_stdout: bool,
        size_line: bool,
    ) -> io::Result<()> {
        // Compatibility: a graph that produced no key at all (no image, no
        // PRINT, no `--imginfo` line, no data) prints nothing, not `0x0`.
        // Provenance: black-box; docs/compatibility/graph.md GR-3.
        if self.keys.is_empty() {
            return Ok(());
        }
        if let Some(KeyValue::Blob(image)) = self.find("image") {
            out.write_all(image)?;
        }
        if to_stdout {
            return Ok(());
        }
        if size_line {
            let side = |name| match self.find(name) {
                Some(KeyValue::Integer(value)) => *value,
                _ => 0,
            };
            writeln!(out, "{}x{}", side("image_width"), side("image_height"))?;
        }
        if let Some(KeyValue::Text(info)) = self.find("image_info") {
            write_text(out, info)?;
            out.write_all(b"\n")?;
        }
        for key in &self.keys {
            if let KeyValue::Print(text) = &key.value {
                write_text(out, text)?;
                out.write_all(b"\n")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::GraphReport;
    use rondi::ArgText;

    fn keys(report: &GraphReport) -> String {
        let mut out = Vec::new();
        report.write_keys(&mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    fn summary(report: &GraphReport, to_stdout: bool, size_line: bool) -> String {
        let mut out = Vec::new();
        report
            .write_summary(&mut out, to_stdout, size_line)
            .unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn graphv_keys_keep_their_order_and_text() {
        let mut report = GraphReport::default();
        report.print(ArgText::from("q\"b  2"));
        report.integer("image_width", 481);
        report.integer("graph_left", -15);
        report.number("value_min", 1.2);
        report.text("legend[0]", ArgText::from("  L\"x"));
        report.text("legend[1]", ArgText::from("z\\ w\tt"));
        report.print(ArgText::from("again"));
        report.blob("image", b"PNG".to_vec());
        report.integer("graph_step", 60);
        assert_eq!(
            keys(&report),
            "print[0] = \"q\"b  2\"\nimage_width = 481\n\
             graph_left = 18446744073709551601\nvalue_min = 1.2000000000e+00\n\
             legend[0] = \"  L\"x\"\nlegend[1] = \"z\\ w\tt\"\nprint[1] = \"again\"\n\
             image = BLOB_SIZE:3\nPNGgraph_step = 60\n"
        );
    }

    #[test]
    fn graph_without_keys_prints_nothing() {
        let report = GraphReport::default();
        assert_eq!(summary(&report, false, true), "");
        assert_eq!(keys(&report), "");
    }

    #[test]
    fn graph_prints_size_imginfo_and_prints() {
        let mut report = GraphReport::default();
        report.print(ArgText::from("19.333333"));
        report.integer("image_width", 481);
        report.integer("image_height", 155);
        report.text("image_info", ArgText::from("out.png 481 155"));
        assert_eq!(
            summary(&report, false, true),
            "481x155\nout.png 481 155\n19.333333\n"
        );
        assert_eq!(
            summary(&report, false, false),
            "out.png 481 155\n19.333333\n"
        );
    }

    #[test]
    fn repeated_prints_are_numbered_again_and_printed_twice() {
        let mut report = GraphReport::default();
        report.print(ArgText::from("a"));
        report.print(ArgText::from("b"));
        report.integer("graph_step", 60);
        report.repeat_prints(vec![ArgText::from("a"), ArgText::from("b")]);
        assert_eq!(
            keys(&report),
            "print[0] = \"a\"\nprint[1] = \"b\"\ngraph_step = 60\n\
             print[0] = \"a\"\nprint[1] = \"b\"\n"
        );
        assert_eq!(summary(&report, false, true), "0x0\na\nb\na\nb\n");
    }

    #[test]
    fn graph_without_layout_reports_zero_size() {
        let mut report = GraphReport::default();
        report.integer("graph_start", 999_999_960);
        report.print(ArgText::from("p"));
        assert_eq!(summary(&report, false, true), "0x0\np\n");
    }

    #[test]
    fn data_kept_in_memory_comes_first() {
        let mut report = GraphReport::default();
        report.blob("image", b"\"time\"\r\n".to_vec());
        report.print(ArgText::from("p"));
        report.blob("datapoints", b"{}".to_vec());
        assert_eq!(summary(&report, false, true), "\"time\"\r\n0x0\np\n");
        assert_eq!(summary(&report, true, true), "\"time\"\r\n");
    }
}
