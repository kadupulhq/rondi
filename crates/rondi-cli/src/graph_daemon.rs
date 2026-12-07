//! The rrdcached reads of `graph`, `graphv` and `xport`: one `FETCH` per
//! DEF, written from docs/compatibility/graph.md GR-37 and GR-115.

use std::error::Error;
use std::io::BufRead;

use rondi::graph::DaemonRead;

use super::{RrdcachedReplyError, read_bounded_line, rrdcached_status};

/// The longest line of a reply that is read.
const MAX_LINE_BYTES: usize = 1024 * 1024;

/// The header lines before the rows of a FETCH reply.
const HEADER_LINES: i128 = 6;

/// A FETCH reply that the client refuses, printed after `rrdc_fetch: `.
fn refused(message: impl std::fmt::Display) -> Box<dyn Error> {
    format!("rrdc_fetch: {message}").into()
}

/// The lines a reply announced and has not yet sent.
struct Reply<'r, R> {
    reader: &'r mut R,
    left: i64,
    line: String,
}

impl<R: BufRead> Reply<'_, R> {
    /// The next announced line, without its line end.
    // Compatibility: a reply that announces or sends fewer lines than it
    // needs fails with this text.
    // Provenance: black-box; docs/compatibility/graph.md GR-115.
    fn next(&mut self) -> Result<&str, Box<dyn Error>> {
        if self.left <= 0 {
            return Err(refused("Premature end of response packet"));
        }
        self.left -= 1;
        if read_bounded_line(self.reader, &mut self.line, MAX_LINE_BYTES)? == 0 {
            return Err(refused("Premature end of response packet"));
        }
        Ok(self.line.trim_end_matches(['\n', '\r']))
    }

    /// The value text of the header line `key`.
    // Compatibility: header names are compared without regard to case, and
    // the space after the colon is optional.
    // Provenance: black-box; docs/compatibility/graph.md GR-115.
    fn header(&mut self, key: &str) -> Result<String, Box<dyn Error>> {
        let line = self.next()?;
        let Some((name, value)) = line.split_once(':') else {
            return Err(refused(format!("Unable to parse header `{key}'")));
        };
        if !name.eq_ignore_ascii_case(key) {
            return Err(refused(format!(
                "Unexpected header line: Expected `{key}', got `{name}'"
            )));
        }
        Ok(value.to_owned())
    }

    /// The leading decimal number of the header line `key`.
    fn number(&mut self, key: &str) -> Result<i64, Box<dyn Error>> {
        let value = self.header(key)?;
        leading_integer(&value).ok_or_else(|| refused(format!("Unable to parse header `{key}'")))
    }
}

/// The leading decimal integer of `text` after white space, with any
/// trailing text ignored; `None` without digits.
fn leading_integer(text: &str) -> Option<i64> {
    let trimmed = text.trim_start();
    let digits = trimmed.strip_prefix(['-', '+']).unwrap_or(trimmed);
    digits
        .starts_with(|c: char| c.is_ascii_digit())
        .then(|| rondi::c_strtol(trimmed, 10).0)
}

/// Reads the reply to `FETCH` and keeps the columns of the data sources
/// `ds`. Only those columns are stored, one value per row the daemon
/// actually sent, whatever the headers announce.
pub(crate) fn read_fetch_reply<R: BufRead>(
    reader: &mut R,
    address: &str,
    ds: &[&str],
) -> Result<DaemonRead, Box<dyn Error>> {
    let mut status = String::new();
    if read_bounded_line(reader, &mut status, MAX_LINE_BYTES)? == 0 {
        return Err(refused("Premature end of response packet"));
    }
    let status = status.trim_end_matches(['\n', '\r']);
    let left = match rrdcached_status(status) {
        Some((count, _)) if count >= 0 => count,
        Some((_, message)) => {
            return Err(Box::new(RrdcachedReplyError {
                address: address.to_owned(),
                message: message.to_owned(),
            }));
        }
        None => return Err(status.to_owned().into()),
    };
    let mut reply = Reply {
        reader,
        left,
        line: String::new(),
    };
    // Compatibility: the headers come in this order and are checked as
    // they are read; the step and the data source count must be positive.
    // Provenance: black-box; docs/compatibility/graph.md GR-115.
    let version = reply.number("FlushVersion")?;
    if version != 1 {
        return Err(refused(format!(
            "Don't know how to handle flush format version {version}."
        )));
    }
    let start = reply.number("Start")?;
    let end = reply.number("End")?;
    if start > end {
        return Err(refused(format!(
            "Malformed start and end times: start = {start}; end = {end};"
        )));
    }
    let step = reply.number("Step")?;
    if step == 0 {
        return Err(refused("Invalid number for Step: 0"));
    }
    if step < 0 {
        return Err(refused("No data returned or headers invalid."));
    }
    let count = reply.number("DSCount")?;
    if count <= 0 {
        return Err(refused(format!("Invalid number for DSCount: {count}")));
    }
    let names = reply.header("DSName")?;
    let names: Vec<&str> = names.split_whitespace().collect();
    let count = usize::try_from(count).unwrap_or(usize::MAX);
    if names.len() < count {
        return Err(refused("Unable to parse header `DSName'"));
    }
    // Compatibility: only the first DSCount names count, and of two equal
    // names the later one is read.
    // Provenance: black-box; docs/compatibility/graph.md GR-115.
    let wanted: Vec<Option<usize>> = ds
        .iter()
        .map(|ds| names[..count].iter().rposition(|name| name == ds))
        .collect();
    let rows = (i128::from(end) - i128::from(start)) / i128::from(step);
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
fn row_values(line: &str, count: usize, row: &mut Vec<f64>) -> Result<(), Box<dyn Error>> {
    let bad = || refused("Cannot parse value line");
    let (time, values) = line.split_once(':').ok_or_else(bad)?;
    if leading_integer(time).is_none() {
        return Err(bad());
    }
    row.clear();
    let mut words = values.split_whitespace();
    // The line is at most MAX_LINE_BYTES long, so a row holds fewer
    // values than that whatever the count says.
    while row.len() < count {
        let value = words
            .next()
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
