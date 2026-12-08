//! The data source header options of `rrdtool tune` (TH-1 to TH-11).
//!
//! Provenance: specification (docs/compatibility/tune-header.md).
//! Each option is read, checked and written in argument order, each against
//! the file as the earlier ones left it (TH-1), and the first failure stops
//! the rest with the earlier writes kept (TH-2). Both the CLI and rrdcached's
//! `TUNE` call [`tune_header_file`].

use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use crate::rrd_binary::{
    DS_DEF_LEN, PDP_PREP_LEN, RRA_DEF_LEN, RrdFileLock, RrdInfo, STAT_HEAD_LEN, TuneLayout,
    open_rrd_write, read_info_pinned, rrd_nan,
};
use crate::storage::StoreError;

/// One data source header option. Values are the option's raw text,
/// `<name>:<value>`, read when the option runs.
#[derive(Debug, Clone, PartialEq)]
pub enum HeaderOption {
    Heartbeat(String),
    Minimum(String),
    Maximum(String),
    DataSourceType(String),
    Rename(String),
}

/// The longest name a data source can have.
const NAME_MAX: usize = 19;
/// The most characters of a bound that are read (TH-6).
const BOUND_MAX: usize = 40;
/// The data source types, TH-7.
const TYPES: [&str; 7] = [
    "GAUGE", "COUNTER", "DERIVE", "ABSOLUTE", "DCOUNTER", "DDERIVE", "COMPUTE",
];

// Definition field offsets (TH-5 to TH-9).
const NAME_AT: usize = 0;
const TYPE_AT: usize = 20;
const HEARTBEAT_AT: usize = 40;
const MINIMUM_AT: usize = 48;
const MAXIMUM_AT: usize = 56;
/// Bytes of `last_ds` a type change resets (TH-8).
const UNKNOWN_TEXT: &[u8; 5] = b"UNKN\0";

fn failed(message: impl Into<String>) -> StoreError {
    StoreError::Rrd(message.into())
}

fn is_name_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '_' | '-')
}

/// The leading run of characters that satisfy `keep`, and the rest.
fn split_run(text: &str, keep: impl Fn(char) -> bool) -> (&str, &str) {
    let end = text.find(|c| !keep(c)).unwrap_or(text.len());
    text.split_at(end)
}

/// TH-3: the source name, then the text after the `:`.
fn name_and_value(text: &str) -> Option<(&str, &str)> {
    let (name, rest) = split_run(text, is_name_char);
    let value = rest.strip_prefix(':')?;
    (1..=NAME_MAX)
        .contains(&name.len())
        .then_some((name, value))
}

/// The leading run of `keep` characters, cut to `limit` characters.
fn leading_run(text: &str, limit: usize, keep: impl Fn(char) -> bool) -> &str {
    let (run, _) = split_run(text, keep);
    &run[..run.len().min(limit)]
}

/// TH-5: optional white space, an optional sign and decimal digits, as a
/// signed value that saturates. `None` when there are no digits.
fn heartbeat_value(text: &str) -> Option<i64> {
    let text = text.trim_start_matches([' ', '\t', '\n', '\u{b}', '\u{c}', '\r']);
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let digits = digits.bytes().take_while(u8::is_ascii_digit);
    let mut magnitude = 0_u128;
    let mut seen = false;
    for digit in digits {
        seen = true;
        // 2^64 is past both limits, so the cap loses nothing.
        magnitude = (magnitude * 10 + u128::from(digit - b'0')).min(1 << 64);
    }
    if !seen {
        return None;
    }
    Some(if negative {
        i64::try_from(-i128::try_from(magnitude).ok()?).unwrap_or(i64::MIN)
    } else {
        i64::try_from(magnitude).unwrap_or(i64::MAX)
    })
}

/// TH-6 with NM-6: the bound's characters, then its value.
fn bound_value(text: &str) -> Option<f64> {
    let prefix = leading_run(text, BOUND_MAX, |c| {
        c.is_ascii_digit() || matches!(c, '.' | 'e' | '+' | '-' | 'U')
    });
    if prefix.is_empty() {
        return None;
    }
    if prefix == "U" {
        return Some(rrd_nan());
    }
    let value = crate::rrd_number::parse_rrd_number(prefix)?;
    Some(if value.is_nan() { rrd_nan() } else { value })
}

/// What an option changes in one data source, once its text is read.
enum Edit {
    Heartbeat(i64),
    Minimum(f64),
    Maximum(f64),
    /// The type token, which is checked against the types after the
    /// source is found (TH-4).
    Type(String),
    Rename(String),
}

/// A header option read but not yet applied: the source it names and the
/// change.
struct Parsed<'a> {
    name: &'a str,
    edit: Edit,
}

impl HeaderOption {
    fn invalid(&self) -> StoreError {
        failed(match self {
            Self::Heartbeat(_) => "invalid arguments for heartbeat",
            Self::Minimum(_) => "invalid arguments for minimum ds value",
            Self::Maximum(_) => "invalid arguments for maximum ds value",
            Self::DataSourceType(_) | Self::Rename(_) => "invalid arguments for data source type",
        })
    }

    /// TH-3, TH-5 to TH-7 and TH-9: the value's syntax.
    fn parse(&self) -> Result<Parsed<'_>, StoreError> {
        let text = match self {
            Self::Heartbeat(text)
            | Self::Minimum(text)
            | Self::Maximum(text)
            | Self::DataSourceType(text)
            | Self::Rename(text) => text,
        };
        let (name, value) = name_and_value(text).ok_or_else(|| self.invalid())?;
        let edit = match self {
            Self::Heartbeat(_) => heartbeat_value(value).map(Edit::Heartbeat),
            Self::Minimum(_) => bound_value(value).map(Edit::Minimum),
            Self::Maximum(_) => bound_value(value).map(Edit::Maximum),
            Self::DataSourceType(_) => {
                let token = leading_run(value, NAME_MAX, |c| c.is_ascii_uppercase());
                (!token.is_empty()).then(|| Edit::Type(token.to_owned()))
            }
            Self::Rename(_) => {
                let new_name = leading_run(value, NAME_MAX, is_name_char);
                (!new_name.is_empty()).then(|| Edit::Rename(new_name.to_owned()))
            }
        };
        let edit = edit.ok_or_else(|| self.invalid())?;
        Ok(Parsed { name, edit })
    }
}

/// HW-35's name for `--aberrant-reset`: the leading run of name characters,
/// cut to 19, looked up like the header options' names (TH-4). Returns the
/// source's index.
pub fn find_data_source(info: &RrdInfo, text: &str) -> Result<usize, StoreError> {
    let name = leading_run(text, NAME_MAX, is_name_char);
    if name.is_empty() {
        return Err(failed("invalid argument for aberrant-reset"));
    }
    lookup(info, name)
}

/// TH-4: the first source whose name equals `name`, byte for byte.
fn lookup(info: &RrdInfo, name: &str) -> Result<usize, StoreError> {
    info.data_sources
        .iter()
        .position(|source| source.raw_name == name.as_bytes())
        .ok_or_else(|| failed(format!("unknown data source name '{name}'")))
}

/// The file being tuned: its layout, and writes at definition offsets.
struct Tuned<'a> {
    file: &'a mut File,
    info: RrdInfo,
}

impl Tuned<'_> {
    fn write(&mut self, offset: usize, bytes: &[u8]) -> Result<(), StoreError> {
        self.file.seek(SeekFrom::Start(offset as u64))?;
        self.file.write_all(bytes)?;
        Ok(())
    }

    fn definition(&self, source: usize) -> usize {
        STAT_HEAD_LEN + source * DS_DEF_LEN
    }

    fn last_ds(&self, source: usize) -> usize {
        STAT_HEAD_LEN
            + self.info.data_sources.len() * DS_DEF_LEN
            + self.info.archives.len() * RRA_DEF_LEN
            + self.info.live_head_len
            + source * PDP_PREP_LEN
    }

    /// Writes `text` into a field of `width` bytes, zero-filled.
    fn write_text(&mut self, offset: usize, width: usize, text: &str) -> Result<(), StoreError> {
        let mut field = vec![0_u8; width];
        field[..text.len()].copy_from_slice(text.as_bytes());
        self.write(offset, &field)
    }

    fn apply(&mut self, option: &HeaderOption) -> Result<(), StoreError> {
        let Parsed { name, edit } = option.parse()?;
        let source = lookup(&self.info, name)?;
        let definition = self.definition(source);
        let computed = self.info.data_sources[source].is_computed();
        match edit {
            Edit::Heartbeat(_) | Edit::Minimum(_) | Edit::Maximum(_) if computed => {
                // Rondi policy (TH-11): the parameter area of a COMPUTE
                // source holds its formula, so it is not overwritten.
                Err(failed(format!(
                    "cannot change the heartbeat, minimum or maximum of COMPUTE data source '{name}'"
                )))
            }
            Edit::Heartbeat(value) => {
                self.write(definition + HEARTBEAT_AT, &(value as u64).to_le_bytes())
            }
            Edit::Minimum(value) => self.write(definition + MINIMUM_AT, &value.to_le_bytes()),
            Edit::Maximum(value) => self.write(definition + MAXIMUM_AT, &value.to_le_bytes()),
            Edit::Type(token) => self.change_type(source, name, &token),
            Edit::Rename(new_name) => {
                self.write_text(definition + NAME_AT, NAME_MAX + 1, &new_name)?;
                let entry = &mut self.info.data_sources[source];
                entry.raw_name = new_name.as_bytes().to_vec();
                entry.name = new_name;
                Ok(())
            }
        }
    }

    /// TH-7 to TH-8, with TH-11's refusal of `COMPUTE` changes.
    fn change_type(&mut self, source: usize, name: &str, token: &str) -> Result<(), StoreError> {
        if !TYPES.contains(&token) {
            return Err(failed(format!(
                "unknown data acquisition function '{token}'"
            )));
        }
        let current = self.info.data_sources[source].raw_kind.clone();
        if current == token.as_bytes() {
            return Ok(());
        }
        // Rondi policy (TH-11): the heartbeat and bounds and a formula
        // share bytes, so a change to or from COMPUTE would misread them.
        if token == "COMPUTE" || current == b"COMPUTE" {
            return Err(failed(format!(
                "cannot change data source '{name}' to or from COMPUTE"
            )));
        }
        self.write_text(self.definition(source) + TYPE_AT, 20, token)?;
        self.write(self.last_ds(source), UNKNOWN_TEXT)?;
        let entry = &mut self.info.data_sources[source];
        entry.kind = token.to_owned();
        entry.raw_kind = token.as_bytes().to_vec();
        Ok(())
    }
}

/// Applies `options` to the RRD at `path`, in order, reading the file in
/// the `layout` the command first read it with.
pub fn tune_header(
    path: &Path,
    options: &[HeaderOption],
    layout: TuneLayout,
) -> Result<(), StoreError> {
    tune_header_file(open_rrd_write(path)?, path, options, layout)
}

/// [`tune_header`] on a file the caller opened read-write. `path` names it
/// in errors.
pub fn tune_header_file(
    file: File,
    path: &Path,
    options: &[HeaderOption],
    layout: TuneLayout,
) -> Result<(), StoreError> {
    let mut file = RrdFileLock::exclusive(file)?;
    file.seek(SeekFrom::Start(0))?;
    let info = read_info_pinned(&file, path, layout.live_head_len())?;
    let mut tuned = Tuned {
        file: &mut file,
        info,
    };
    for option in options {
        tuned.apply(option)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked_before_values() {
        assert_eq!(name_and_value("in:5"), Some(("in", "5")));
        assert_eq!(name_and_value("in-x:5"), Some(("in-x", "5")));
        for bad in ["in.x:5", ":5", "in", "abcdefghijklmnopqrst:5"] {
            assert_eq!(name_and_value(bad), None, "{bad}");
        }
        assert!(name_and_value("abcdefghijklmnopqrs:5").is_some());
    }

    #[test]
    fn heartbeat_reads_a_saturating_integer() {
        let cases = [
            ("5.9", Some(5)),
            ("1e3", Some(1)),
            ("010", Some(10)),
            ("0x10", Some(0)),
            (" -5", Some(-5)),
            ("-0", Some(0)),
            ("99999999999999999999", Some(i64::MAX)),
            ("-9223372036854775809", Some(i64::MIN)),
            ("+", None),
            ("-", None),
            ("  ", None),
        ];
        for (text, expected) in cases {
            assert_eq!(heartbeat_value(text), expected, "{text:?}");
        }
    }

    #[test]
    fn bounds_follow_the_prefix_rule() {
        assert_eq!(bound_value("5x"), Some(5.0));
        assert_eq!(bound_value("5E5"), Some(5.0));
        assert_eq!(bound_value("5e5x"), Some(500_000.0));
        assert!(bound_value("UNKN").is_some_and(f64::is_nan));
        for bad in ["U5", "u", "5U", "5+", " 5", "", "nan", "e5", "."] {
            assert_eq!(bound_value(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn type_and_new_name_are_cut() {
        let parse = |option: HeaderOption| match option.parse() {
            Ok(Parsed {
                edit: Edit::Type(text) | Edit::Rename(text),
                ..
            }) => Some(text),
            _ => None,
        };
        let kind = |text: &str| parse(HeaderOption::DataSourceType(text.to_owned()));
        assert_eq!(kind("in:COUNTER:x").as_deref(), Some("COUNTER"));
        assert_eq!(kind("in:Counter").as_deref(), Some("C"));
        assert_eq!(kind("in:gauge"), None);
        let rename = |text: &str| parse(HeaderOption::Rename(text.to_owned()));
        assert_eq!(rename("in:a b").as_deref(), Some("a"));
        assert_eq!(rename("in:new.x").as_deref(), Some("new"));
        assert_eq!(
            rename("in:abcdefghijklmnopqrstuvw").as_deref(),
            Some("abcdefghijklmnopqrs")
        );
    }
}
