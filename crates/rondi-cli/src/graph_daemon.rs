//! The rrdcached reads of `graph`, `graphv` and `xport`: one `FETCH` per
//! DEF, written from docs/compatibility/graph.md GR-37 and GR-115.

use std::error::Error;
use std::io::BufRead;

use rondi::graph::DaemonRead;

use super::frontend::RawMessage;
use super::read_bounded_bytes;

/// The longest line of a reply that is read.
const MAX_LINE_BYTES: usize = 1024 * 1024;

/// The header lines before the rows of a FETCH reply.
const HEADER_LINES: i128 = 6;

/// The bytes that separate the names and the values of a reply.
// Compatibility: names and values are split at spaces, tabs and carriage
// returns only; other white space is part of the word.
// Provenance: black-box; docs/compatibility/graph.md GR-115.
const SEPARATORS: &[u8] = b" \t\r";

/// The daemon's refusal of a `FETCH`: its message after the daemon's
/// address, as the daemon sent it (cli.md CLI-84).
#[derive(Debug)]
pub(crate) struct Refusal(pub(crate) Vec<u8>);

impl std::fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&String::from_utf8_lossy(&self.0))
    }
}

impl Error for Refusal {}

/// A FETCH reply that the client refuses, printed after `rrdc_fetch: `.
fn refused(message: impl std::fmt::Display) -> Box<dyn Error> {
    format!("rrdc_fetch: {message}").into()
}

/// The words of `bytes` between separators.
fn words(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes
        .split(|byte| SEPARATORS.contains(byte))
        .filter(|word| !word.is_empty())
}

/// The leading decimal integer of `bytes` after C white space, with any
/// trailing text ignored, and where the number ends; `None` without digits.
fn leading_integer(bytes: &[u8]) -> Option<(i64, usize)> {
    // The number is ASCII, so the text before the first other byte holds it.
    let ascii = bytes
        .iter()
        .position(|byte| !byte.is_ascii())
        .unwrap_or(bytes.len());
    let text = std::str::from_utf8(&bytes[..ascii]).ok()?;
    let (value, end) = rondi::c_strtol(text, 10);
    (end > 0).then_some((value, end))
}

/// The lines a reply announced and has not yet sent.
struct Reply<'r, R> {
    reader: &'r mut R,
    left: i64,
    line: Vec<u8>,
}

/// `line` without its line end, up to its first NUL byte.
// Compatibility: each line of a reply is read as a C string, so a NUL byte
// ends it.
// Provenance: black-box; docs/compatibility/graph.md GR-115.
fn line_text(line: &[u8]) -> &[u8] {
    let line = &line[..line
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(line.len())];
    let end = line
        .iter()
        .rposition(|byte| !matches!(byte, b'\n' | b'\r'))
        .map_or(0, |last| last + 1);
    &line[..end]
}

impl<R: BufRead> Reply<'_, R> {
    /// The next announced line, without its line end.
    // Compatibility: a reply that announces or sends fewer lines than it
    // needs fails with this text.
    // Provenance: black-box; docs/compatibility/graph.md GR-115.
    fn next(&mut self) -> Result<&[u8], Box<dyn Error>> {
        if self.left <= 0 {
            return Err(refused("Premature end of response packet"));
        }
        self.left -= 1;
        if read_bounded_bytes(self.reader, &mut self.line, MAX_LINE_BYTES)? == 0 {
            return Err(refused("Premature end of response packet"));
        }
        Ok(line_text(&self.line))
    }

    /// The value bytes of the header line `key`.
    // Compatibility: header names are compared without regard to case, the
    // space after the colon is optional, and another name is printed as
    // the daemon sent it.
    // Provenance: black-box; docs/compatibility/graph.md GR-115.
    fn header(&mut self, key: &str) -> Result<&[u8], Box<dyn Error>> {
        let line = self.next()?;
        let Some(colon) = line.iter().position(|byte| *byte == b':') else {
            return Err(refused(format!("Unable to parse header `{key}'")));
        };
        let name = &line[..colon];
        if !name.eq_ignore_ascii_case(key.as_bytes()) {
            let message = [
                format!("rrdc_fetch: Unexpected header line: Expected `{key}', got `").as_bytes(),
                name,
                b"'",
            ]
            .concat();
            return Err(Box::new(RawMessage(message)));
        }
        Ok(&line[colon + 1..])
    }

    /// The leading decimal number of the header line `key`.
    fn number(&mut self, key: &str) -> Result<i64, Box<dyn Error>> {
        let value = self.header(key)?;
        leading_integer(value)
            .map(|(number, _)| number)
            .ok_or_else(|| refused(format!("Unable to parse header `{key}'")))
    }
}

/// The count of lines a status line announces, or the daemon's refusal.
// Compatibility: the status is read like the start of a C `int`: leading
// white space and a sign are allowed, trailing text is ignored, and the
// value keeps its low 32 bits. The message starts after the spaces and
// tabs that follow the number. A line without a number fails with the
// client's internal error.
// Provenance: black-box; docs/compatibility/graph.md GR-115.
fn status_count(line: &[u8], address: &str) -> Result<i64, Box<dyn Error>> {
    let Some((status, end)) = leading_integer(line) else {
        return Err("request: internal error while talking to rrdcached".into());
    };
    #[allow(clippy::cast_possible_truncation)]
    let status = i64::from(status as i32);
    if status < 0 {
        let message = &line[end..];
        let message = &message[message
            .iter()
            .position(|byte| !matches!(byte, b' ' | b'\t'))
            .unwrap_or(message.len())..];
        return Err(Box::new(Refusal(
            [format!("rrdcached@{address}: ").as_bytes(), message].concat(),
        )));
    }
    Ok(status)
}

/// Reads the reply to `FETCH` and keeps the columns of the data sources
/// `ds`. Only those columns are stored, one value per row the daemon
/// actually sent, whatever the headers announce.
pub(crate) fn read_fetch_reply<R: BufRead>(
    reader: &mut R,
    address: &str,
    ds: &[&str],
) -> Result<DaemonRead, Box<dyn Error>> {
    let mut status = Vec::new();
    if read_bounded_bytes(reader, &mut status, MAX_LINE_BYTES)? == 0 {
        return Err(refused("Premature end of response packet"));
    }
    let left = status_count(line_text(&status), address)?;
    let mut reply = Reply {
        reader,
        left,
        line: Vec::new(),
    };
    // Compatibility: the headers come in this order and are checked as
    // they are read.
    // Provenance: black-box; docs/compatibility/graph.md GR-115.
    let version = reply.number("FlushVersion")?;
    if version != 1 {
        return Err(refused(format!(
            "Don't know how to handle flush format version {version}."
        )));
    }
    let start = reply.number("Start")?;
    let end = reply.number("End")?;
    if start >= end {
        return Err(refused(format!(
            "Malformed start and end times: start = {start}; end = {end};"
        )));
    }
    let step = reply.number("Step")?;
    if step == 0 {
        return Err(refused("Invalid number for Step: 0"));
    }
    let count = reply.number("DSCount")?;
    if count <= 0 {
        return Err(refused(format!("Invalid number for DSCount: {count}")));
    }
    let names: Vec<&[u8]> = words(reply.header("DSName")?).collect();
    let count = usize::try_from(count).unwrap_or(usize::MAX);
    if names.len() < count {
        return Err(refused("Unable to parse header `DSName'"));
    }
    // Compatibility: only the first DSCount names count, and of two equal
    // names the later one is read.
    // Provenance: black-box; docs/compatibility/graph.md GR-115.
    let wanted: Vec<Option<usize>> = ds
        .iter()
        .map(|ds| {
            names[..count]
                .iter()
                .rposition(|name| *name == ds.as_bytes())
        })
        .collect();
    // Compatibility: a step that is negative or wider than the window
    // gives no rows, which is refused after the names are read and before
    // the line count is checked.
    // Provenance: black-box; docs/compatibility/graph.md GR-115.
    let rows = (i128::from(end) - i128::from(start)) / i128::from(step);
    if rows <= 0 {
        return Err(refused("No data returned or headers invalid."));
    }
    let expected = HEADER_LINES + rows;
    if i128::from(left) != expected {
        return Err(refused(format!("Got {left} lines, expected {expected}")));
    }
    let mut columns: Vec<Option<Vec<f64>>> = wanted
        .iter()
        .map(|column| column.map(|_| Vec::new()))
        .collect();
    let mut row = Vec::new();
    for _ in 0..rows {
        let line = reply.next()?;
        row_values(line, count, &mut row)?;
        for (column, values) in wanted.iter().zip(&mut columns) {
            if let (Some(column), Some(values)) = (column, values) {
                values
                    .try_reserve(1)
                    .map_err(|_| "malloc fetch data area")?;
                values.push(row[*column]);
            }
        }
    }
    Ok(DaemonRead::Fetched {
        start,
        step: step.unsigned_abs(),
        columns,
    })
}

/// The first `count` values of the row `line`, `<time>: <value> ...`, into
/// `row`. The time is not used.
// Compatibility: the row's time is ignored, values past the count are
// ignored, and each value is read with RRDtool's number parser.
// Provenance: black-box; docs/compatibility/graph.md GR-115.
fn row_values(line: &[u8], count: usize, row: &mut Vec<f64>) -> Result<(), Box<dyn Error>> {
    let bad = || refused("Cannot parse value line");
    let colon = line.iter().position(|byte| *byte == b':').ok_or_else(bad)?;
    if leading_integer(&line[..colon]).is_none() {
        return Err(bad());
    }
    row.clear();
    let mut values = words(&line[colon + 1..]);
    // The line is at most MAX_LINE_BYTES long, so a row holds fewer
    // values than that whatever the count says.
    while row.len() < count {
        let value = values
            .next()
            .and_then(|word| std::str::from_utf8(word).ok())
            .and_then(rondi::parse_rrd_number)
            .ok_or_else(bad)?;
        row.push(value);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(reply: &str, ds: &str) -> Result<DaemonRead, String> {
        read_fetch_reply(&mut reply.as_bytes(), "unix:s", &[ds]).map_err(|error| error.to_string())
    }

    fn column(reply: &str, ds: &str) -> Vec<f64> {
        match read(reply, ds) {
            Ok(DaemonRead::Fetched { mut columns, .. }) => columns.remove(0).expect("a column"),
            other => panic!("{other:?}"),
        }
    }

    const HEAD: &str = "FlushVersion: 1\nStart: 100\nEnd: 280\nStep: 60\nDSCount: 2\nDSName: x y\n";

    #[test]
    fn the_column_of_the_data_source_is_kept() {
        let reply = format!("9 Success\n{HEAD}1: 1 10\n2:2 nan 7\n3: 3   -inf\n");
        let values = column(&reply, "y");
        assert_eq!(values[0], 10.0);
        assert!(values[1].is_nan());
        assert_eq!(values[2], f64::NEG_INFINITY);
        let both = read_fetch_reply(&mut reply.as_bytes(), "unix:s", &["z", "x", "y"]);
        let Ok(DaemonRead::Fetched {
            start,
            step,
            columns,
        }) = both
        else {
            panic!("no reply");
        };
        assert_eq!((start, step), (100, 60));
        assert_eq!(columns[0], None);
        assert_eq!(columns[1], Some(vec![1.0, 2.0, 3.0]));
    }

    /// The bytes of the error that the reply `reply` gives.
    fn error_bytes(reply: &[u8]) -> Vec<u8> {
        let error = read_fetch_reply(&mut &reply[..], "unix:s", &["y"]).unwrap_err();
        if let Some(refusal) = error.downcast_ref::<Refusal>() {
            refusal.0.clone()
        } else if let Some(raw) = error.downcast_ref::<RawMessage>() {
            raw.0.clone()
        } else {
            error.to_string().into_bytes()
        }
    }

    #[test]
    fn replies_are_read_as_bytes() {
        assert_eq!(
            error_bytes(b"-1 bad \xff name\r\n"),
            b"rrdcached@unix:s: bad \xff name"
        );
        // The status is a C int: spaces and tabs before the message are
        // skipped, the value keeps its low 32 bits, and a NUL ends a line.
        assert_eq!(
            error_bytes(b"-1x\t bad\0tail\n"),
            b"rrdcached@unix:s: x\t bad".to_vec()
        );
        assert_eq!(
            error_bytes(b"2147483648 big\n"),
            b"rrdcached@unix:s: big".to_vec()
        );
        assert_eq!(
            error_bytes(b"x Success\n"),
            b"request: internal error while talking to rrdcached".to_vec()
        );
        assert_eq!(
            error_bytes(b"9 Success\nFlush\xffVersion: 1\n"),
            b"rrdc_fetch: Unexpected header line: Expected `FlushVersion', got `Flush\xffVersion'"
                .to_vec()
        );
        // Names and values are split at spaces, tabs and carriage returns
        // only.
        let reply = |names: &str| {
            format!(
                "9 Success\n{}1: 1 2\n2: 1 2\n3: 1 2\n",
                HEAD.replace("DSName: x y", names)
            )
        };
        assert_eq!(column(&reply("DSName:\tx\r y"), "y"), vec![2.0; 3]);
        assert_eq!(
            read(&reply("DSName: x\u{b}y"), "y").unwrap_err(),
            "rrdc_fetch: Unable to parse header `DSName'"
        );
    }

    #[test]
    fn replies_are_checked() {
        let rows = "1: 1 10\n2: 2 20\n3: 3 30\n";
        for (reply, message) in [
            (
                "-1 No such file: /a.rrd\n".to_owned(),
                "rrdcached@unix:s: No such file: /a.rrd",
            ),
            (
                "0 Success\n".to_owned(),
                "rrdc_fetch: Premature end of response packet",
            ),
            (
                format!("7 Success\n{HEAD}{rows}"),
                "rrdc_fetch: Got 7 lines, expected 9",
            ),
            (
                format!(
                    "9 Success\n{}{rows}",
                    HEAD.replace("Version: 1", "Version: 2")
                ),
                "rrdc_fetch: Don't know how to handle flush format version 2.",
            ),
            (
                format!("9 Success\n{}{rows}", HEAD.replace("Step: 60", "Step: 0")),
                "rrdc_fetch: Invalid number for Step: 0",
            ),
            (
                format!(
                    "9 Success\n{}{rows}",
                    HEAD.replace("Start: 100", "Start: abc")
                ),
                "rrdc_fetch: Unable to parse header `Start'",
            ),
            (
                format!("9 Success\n{}{rows}", HEAD.replace("End: 280", "End: 99")),
                "rrdc_fetch: Malformed start and end times: start = 100; end = 99;",
            ),
            (
                format!(
                    "9 Success\n{}{rows}",
                    HEAD.replace("DSCount: 2", "DSCount: 3")
                ),
                "rrdc_fetch: Unable to parse header `DSName'",
            ),
            (
                format!(
                    "9 Success\n{}{rows}",
                    HEAD.replace("End: 280\nStep: 60", "Step: 60\nEnd: 280")
                ),
                "rrdc_fetch: Unexpected header line: Expected `End', got `Step'",
            ),
            (
                format!("9 Success\n{}{rows}", HEAD.replace("End: 280", "End: 100")),
                "rrdc_fetch: Malformed start and end times: start = 100; end = 100;",
            ),
            (
                format!(
                    "9 Success\n{}{rows}",
                    HEAD.replace("Step: 60\nDSCount: 2", "Step: -60\nDSCount: 3")
                ),
                "rrdc_fetch: Unable to parse header `DSName'",
            ),
            (
                format!("9 Success\n{}{rows}", HEAD.replace("Step: 60", "Step: -60")),
                "rrdc_fetch: No data returned or headers invalid.",
            ),
            (
                format!(
                    "7 Success\n{}{rows}",
                    HEAD.replace("Step: 60", "Step: 1000")
                ),
                "rrdc_fetch: No data returned or headers invalid.",
            ),
            (
                format!(
                    "6 Success\n{}",
                    HEAD.replace("Step: 60", "Step: 4294967296")
                ),
                "rrdc_fetch: No data returned or headers invalid.",
            ),
            (
                format!(
                    "6 Success\n{}",
                    HEAD.replace("Step: 60", "Step: 9223372036854775807")
                ),
                "rrdc_fetch: No data returned or headers invalid.",
            ),
            (
                format!("9 Success\n{HEAD}1: 1 U\n2: 2 20\n3: 3 30\n"),
                "rrdc_fetch: Cannot parse value line",
            ),
            (
                format!("9 Success\n{HEAD}1: 1\n"),
                "rrdc_fetch: Cannot parse value line",
            ),
            (
                format!("9 Success\n{HEAD}1 1 10\n"),
                "rrdc_fetch: Cannot parse value line",
            ),
            (
                format!("9 Success\n{HEAD}1: 1 10\n"),
                "rrdc_fetch: Premature end of response packet",
            ),
        ] {
            assert_eq!(read(&reply, "y").unwrap_err(), message, "{reply:?}");
        }
    }

    #[test]
    fn headers_are_read_leniently() {
        let reply = "9 Success\nflushversion:1\nStart: 100x\nEnd: 280\nStep: 60\nDSCount: 1\n\
                     DSName:  y  x\n1: 7 8\n2: 7\n3: 7 8 9\n";
        assert_eq!(column(reply, "y"), [7.0; 3]);
        // Of two equal names, the later one is read.
        let reply = format!(
            "9 Success\n{}1: 1 10\n2: 2 20\n3: 3 30\n",
            HEAD.replace("x y", "y y")
        );
        assert_eq!(column(&reply, "y"), [10.0, 20.0, 30.0]);
    }
}
