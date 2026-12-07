//! Classifying and parsing the `rrdtool tune` operation words (`DEL:`,
//! `DS:`, `RRA#`, `RRA:` and `DELRRA:`), shared by the command line and the
//! rrdcached `TUNE` request (docs/compatibility/tune-modify.md, TM-8 to
//! TM-13).

use crate::storage::StoreError;
use crate::tune_modify::{RrdRowChange, RrdStructureOp};

fn failed(message: impl Into<String>) -> StoreError {
    StoreError::Rrd(message.into())
}

impl RrdStructureOp {
    /// Reads one operation word. The error carries RRDtool's text.
    pub fn parse(word: &str) -> Result<Self, StoreError> {
        let rest = |prefix: &str| word.strip_prefix(prefix).filter(|rest| !rest.is_empty());
        if let Some(name) = rest("DEL:") {
            Ok(Self::DeleteSource(name.to_owned()))
        } else if let Some(spec) = rest("DS:") {
            Ok(Self::AddSource(spec.to_owned()))
        } else if let Some(spec) = rest("RRA#") {
            resize_op(spec)
        } else if let Some(spec) = rest("RRA:") {
            Ok(Self::AddArchive(spec.to_owned()))
        } else if let Some(index) = rest("DELRRA:") {
            // C `atoi`: `strtol` narrowed to `int`.
            let index = crate::c_strtol(index, 10).0 as i32;
            let index = u32::try_from(index)
                .map_err(|_| failed("DELRRA requires a non-negative, integer argument"))?;
            Ok(Self::DeleteArchive(index))
        } else {
            Err(failed(format!("unparsable argument: {word}")))
        }
    }
}

fn resize_op(spec: &str) -> Result<RrdStructureOp, StoreError> {
    let Some((index, sign, row_count)) = scan_rra_op(spec) else {
        return Err(failed("Failed to parse RRA# command"));
    };
    let change = match sign {
        b'=' => RrdRowChange::Set(row_count),
        b'+' => RrdRowChange::Grow(row_count),
        b'-' => RrdRowChange::Shrink(row_count),
        other => {
            let sign = String::from_utf8_lossy(&[other]).into_owned();
            return Err(failed(format!(
                "Failed to parse RRA# command: invalid operation: {sign}"
            )));
        }
    };
    Ok(RrdStructureOp::ResizeArchive { index, change })
}

/// Reads the text after `RRA#`: an index, a colon, one operator byte and a
/// row count, as `(index, operator, rows)`. `None` means the parse failed.
///
/// Compatibility: each number takes leading white space, an optional sign and
/// at least one digit; other trailing text is ignored.
/// Provenance: black-box compatibility test; tune-modify.md TM-12 and TM-13.
fn scan_rra_op(spec: &str) -> Option<(u32, u8, u32)> {
    let (index, rest) = scan_wrapped_u32(spec.as_bytes())?;
    let rest = rest.strip_prefix(b":")?;
    let (&operator, rest) = rest.split_first()?;
    let (rows, _) = scan_wrapped_u32(rest)?;
    Some((index, operator, rows))
}

/// Reads one TM-12 number from the start of `input` and returns it with the
/// unread remainder. The magnitude saturates at 2^64 - 1, a minus sign negates
/// it modulo 2^64, and the result is reduced modulo 2^32.
fn scan_wrapped_u32(input: &[u8]) -> Option<(u32, &[u8])> {
    let start = input
        .iter()
        .position(|byte| !matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r'))
        .unwrap_or(input.len());
    let mut rest = &input[start..];
    let negative = match rest.first() {
        Some(b'-') => {
            rest = &rest[1..];
            true
        }
        Some(b'+') => {
            rest = &rest[1..];
            false
        }
        _ => false,
    };
    let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let mut magnitude: u64 = 0;
    let mut saturated = false;
    for &digit in &rest[..digits] {
        match magnitude
            .checked_mul(10)
            .and_then(|value| value.checked_add(u64::from(digit - b'0')))
        {
            Some(value) => magnitude = value,
            None => saturated = true,
        }
    }
    let wide = if saturated {
        u64::MAX
    } else if negative {
        magnitude.wrapping_neg()
    } else {
        magnitude
    };
    Some((wide as u32, &rest[digits..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(spec: &str) -> Option<(u32, u8, u32)> {
        scan_rra_op(spec)
    }

    fn text(word: &str) -> String {
        RrdStructureOp::parse(word).unwrap_err().to_string()
    }

    #[test]
    fn classifies_operation_words() {
        let parse = |word| RrdStructureOp::parse(word).unwrap();
        assert_eq!(parse("DEL:x"), RrdStructureOp::DeleteSource("x".into()));
        assert_eq!(
            parse("DS:n:GAUGE"),
            RrdStructureOp::AddSource("n:GAUGE".into())
        );
        assert_eq!(
            parse("RRA:AVERAGE"),
            RrdStructureOp::AddArchive("AVERAGE".into())
        );
        assert_eq!(parse("DELRRA:2x"), RrdStructureOp::DeleteArchive(2));
        assert_eq!(parse("DELRRA:x"), RrdStructureOp::DeleteArchive(0));
        assert_eq!(
            parse("RRA#1:-3"),
            RrdStructureOp::ResizeArchive {
                index: 1,
                change: RrdRowChange::Shrink(3)
            }
        );
        for word in ["junk", "DS:", "DEL:", "RRA:", "RRA#", "DELRRA:", "ds:x"] {
            assert_eq!(text(word), format!("unparsable argument: {word}"));
        }
        assert_eq!(
            text("DELRRA:-1"),
            "DELRRA requires a non-negative, integer argument"
        );
        // atoi narrows strtol's saturated LONG_MAX to -1.
        assert_eq!(
            text("DELRRA:99999999999999999999"),
            "DELRRA requires a non-negative, integer argument"
        );
        assert_eq!(text("RRA#0"), "Failed to parse RRA# command");
        assert_eq!(
            text("RRA#0:x5"),
            "Failed to parse RRA# command: invalid operation: x"
        );
    }

    #[test]
    fn reads_index_operator_and_rows() {
        assert_eq!(scan("00:+1"), Some((0, b'+', 1)));
        assert_eq!(scan("1:+2junk"), Some((1, b'+', 2)));
        assert_eq!(scan("1:-+1"), Some((1, b'-', 1)));
        assert_eq!(scan("0:=4294967303"), Some((0, b'=', 7)));
    }

    #[test]
    fn skips_every_kind_of_leading_white_space() {
        for blank in [" ", "\t", "\n", "\x0b", "\x0c", "\r", " \t\n"] {
            assert_eq!(scan(&format!("{blank}1:+{blank}2")), Some((1, b'+', 2)));
        }
    }

    #[test]
    fn accepts_signs() {
        assert_eq!(scan("+0:+1"), Some((0, b'+', 1)));
        assert_eq!(scan("-0:+1"), Some((0, b'+', 1)));
        assert_eq!(scan("0:=-1"), Some((0, b'=', u32::MAX)));
    }

    #[test]
    fn stops_at_the_first_non_digit() {
        assert_eq!(scan("0x10:+1"), None);
        assert_eq!(scan("0:=0x10"), Some((0, b'=', 0)));
    }

    #[test]
    fn reduces_modulo_2_pow_32() {
        assert_eq!(scan("4294967296:+1"), Some((0, b'+', 1)));
        assert_eq!(scan("4294967297:+1"), Some((1, b'+', 1)));
    }

    #[test]
    fn saturates_at_2_pow_64_whatever_the_sign() {
        let max = u32::MAX;
        assert_eq!(scan("18446744073709551616:+1"), Some((max, b'+', 1)));
        assert_eq!(scan("0:=18446744073709551621"), Some((0, b'=', max)));
        assert_eq!(scan("0:=-18446744073709551621"), Some((0, b'=', max)));
        assert_eq!(scan("0:=18446744073709551615"), Some((0, b'=', max)));
        assert_eq!(scan("0:=-18446744073709551615"), Some((0, b'=', 1)));
        assert_eq!(scan("0:=99999999999999999999999999"), Some((0, b'=', max)));
    }

    #[test]
    fn takes_any_single_byte_as_the_operator() {
        assert_eq!(scan("0: +1"), Some((0, b' ', 1)));
        assert_eq!(scan("0::1"), Some((0, b':', 1)));
        assert_eq!(scan("0:x1"), Some((0, b'x', 1)));
    }

    #[test]
    fn fails_when_a_part_cannot_be_read() {
        for spec in [
            "", "x", "0", "0:", ":+1", "0:+", "0:=", "0:x", "0:+-", "0:+ ", "0 :+1", "0:é1",
        ] {
            assert_eq!(scan(spec), None, "{spec:?}");
        }
    }
}
