//! Text of graph PRINT and GPRINT items, and the C library time and locale
//! calls it needs.
//!
//! The formatting rules live in `rondi::format_value`; this module walks
//! the graph elements in order, picks the value and time each item shows,
//! and stores the result as a `print[n]` entry or a GPRINT legend. The
//! behavior is specified in docs/compatibility/format-strings.md.

use std::ffi::{CStr, CString};

use rondi::ArgText;
use rondi::format_value::{
    DurationError, InvalidPrintFormat, NumberSpec, PrintFormat, Printer, UnitScale,
    format_duration_bytes, host_number, missing_time_bytes, printf_number,
};
use rondi::graph::{Graph, Kind, ValueFormatter};

// `super`, not `crate`: the fuzz crate includes the CLI as a submodule.
use super::graph_report::GraphReport;

/// How the print pass ended.
pub(crate) enum PrintOutcome {
    /// Every item was formatted; `draws` tells whether any element puts
    /// something on the canvas.
    Finished { draws: bool },
    /// A duration needed more text than the C library can produce.
    /// RRDtool then ends the command with no output and status 0.
    Abandoned,
}

/// PRINT text longer than this fails instead of being built.
// Compatibility: RRDtool prints any width or precision the format check
// accepts (FS-10), up to what printf can return; Rondi fails cleanly above
// this bound (FS-50).
// Provenance: black-box compatibility test; docs/compatibility/format-strings.md.
const MOST_PRINT_BYTES: u64 = 1 << 24;

// Compatibility: a numeric GPRINT keeps the first 197 bytes of its text,
// and a text the C library cannot produce (more than INT_MAX bytes) leaves
// the legend empty.
// Provenance: black-box compatibility test (graphv legend[n] for
// GPRINT:v:%200lf and GPRINT:v:%2147483648lf).
const MOST_GPRINT_BYTES: u64 = 197;
const MOST_PRINTF_BYTES: u64 = i32::MAX as u64;

// Compatibility: a GPRINT `:valstrftime` value printed as digits keeps its
// first 199 bytes; PRINT keeps them all.
// Provenance: black-box compatibility test (GPRINT:v:%s:valstrftime of
// 1.55e302 shows a 199-byte legend, PRINT 301 bytes).
const MOST_GPRINT_DIGITS: u64 = 199;

/// RRDtool formats times into a 200-byte buffer.
pub(crate) const STRFTIME_CAPACITY: usize = 200;

/// The value format of `:valstrftime` when none is given (FS-31).
const DEFAULT_TIMESTAMP_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

/// Formats every PRINT and GPRINT item of `im` in element order, records
/// PRINT text as `print[n]` keys of `report`, stores GPRINT text as the item's
/// legend and gives HRULE/VRULE items their VDEF value or time.
pub(crate) fn format_print_items(
    im: &mut Graph,
    si_base: u32,
    force_utc: bool,
    report: &mut GraphReport,
) -> Result<PrintOutcome, Box<dyn std::error::Error>> {
    let decimal_point = locale_decimal_point();
    let mut scale = UnitScale::new(si_base);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64);
    // Compatibility: a strftime item shows the time of the most recent
    // PRINT or GPRINT item that read a VDEF, or the current time before
    // any did; a VDEF without a time contributes time 0 (FS-30).
    // Provenance: black-box compatibility test (PRINT:x:AVERAGE:%F:strftime
    // after PRINT:v:%lf prints the date of v, after an AVERAGE VDEF 1970).
    let mut shown_time = broken_down_time(now, force_utc);
    let mut draws = false;
    for index in 0..im.elements.len() {
        let kind = im.elements[index].kind;
        let vdef = im.elements[index]
            .source
            .map(|index| &im.elements[index])
            .filter(|source| source.kind == Kind::Vdef)
            .map(|source| source.vdef);
        match kind {
            Kind::Print | Kind::Gprint => {
                if let Some(vdef) = vdef {
                    shown_time = broken_down_time(vdef.time.unwrap_or(0), force_utc);
                }
                let missing_time = vdef.is_some_and(|vdef| vdef.time.is_none());
                let Some(text) = print_item_text(
                    im,
                    index,
                    missing_time,
                    &shown_time,
                    &decimal_point,
                    &mut scale,
                )?
                else {
                    return Ok(PrintOutcome::Abandoned);
                };
                let text = ArgText::from_bytes(&text);
                if kind == Kind::Print {
                    report.print(text);
                } else {
                    im.elements[index].legend = text;
                }
            }
            Kind::Hrule => {
                if let Some(vdef) = vdef {
                    im.elements[index].value = vdef.value;
                }
            }
            Kind::Vrule => {
                if let Some(vdef) = vdef {
                    im.elements[index].time = vdef.time.unwrap_or(0);
                }
            }
            _ => {}
        }
        draws |= matches!(
            kind,
            Kind::Gprint | Kind::Line | Kind::Area | Kind::Tick | Kind::Hrule | Kind::Vrule
        );
    }
    Ok(PrintOutcome::Finished { draws })
}

/// The bytes element `index` of `im` shows, or `None` when a duration
/// needs more text than the C library can produce.
fn print_item_text(
    im: &mut Graph,
    index: usize,
    missing_time: bool,
    shown_time: &libc::tm,
    decimal_point: &str,
    scale: &mut UnitScale,
) -> Result<Option<Vec<u8>>, Box<dyn std::error::Error>> {
    let kind = im.elements[index].kind;
    let value = im.print_value(index);
    let element = &im.elements[index];
    // Compatibility: the format is used as the bytes it holds, in every
    // kind of item, and the text keeps them.
    // Provenance: black-box; docs/compatibility/graph.md GR-127.
    let format_bytes = element.format.to_bytes();
    if element.strftime {
        return Ok(Some(if missing_time {
            missing_time_bytes(&format_bytes)
        } else {
            strftime_bytes(&format_bytes, shown_time, STRFTIME_CAPACITY)
        }));
    }
    let text = match element.formatter {
        ValueFormatter::Timestamp => {
            let limit = if kind == Kind::Print {
                MOST_PRINT_BYTES
            } else {
                MOST_GPRINT_DIGITS
            };
            timestamp_text(&format_bytes, value, decimal_point, limit)
        }
        ValueFormatter::Duration => {
            match format_duration_bytes(&format_bytes, value, decimal_point) {
                Ok(text) => text,
                Err(DurationError::TooLong) => return Ok(None),
                Err(error) => return Err(error.to_string().into()),
            }
        }
        ValueFormatter::Numeric => {
            let format = checked_print_format(&element.format)?;
            let printer = Printer::Host { decimal_point };
            let field = format.render(value, scale, printer).field;
            im.elements[index].format = ArgText::from_text(format.field());
            numeric_text(kind, &field, format.field())?
        }
    };
    Ok(Some(text))
}

/// The bytes a numeric PRINT or GPRINT item shows.
fn numeric_text(
    kind: Kind,
    field: &rondi::format_value::Field,
    format: &str,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut text = Vec::new();
    if kind == Kind::Print {
        if field.len() > MOST_PRINT_BYTES {
            return Err(carried(&format!(
                "PRINT format '{format}' produces more than {MOST_PRINT_BYTES} bytes"
            ))
            .into());
        }
        field.write_prefix(&mut text, MOST_PRINT_BYTES);
    } else if field.len() <= MOST_PRINTF_BYTES {
        field.write_prefix(&mut text, MOST_GPRINT_BYTES);
    }
    Ok(text)
}

/// The text of an xport PRINT or GPRINT entry, formatted with RRDtool's
/// own printf. The first `%S` of `format` is rewritten to `%s` in place,
/// so a later graph pass over the same item scales afresh.
pub(crate) fn xport_print_text(
    value: f64,
    format: &mut ArgText,
    scale: &mut UnitScale,
) -> Result<ArgText, Box<dyn std::error::Error>> {
    let parsed = checked_print_format(format)?;
    *format = ArgText::from_text(parsed.field());
    let text = parsed.render(value, scale, Printer::Scaled);
    if text.field.len() > MOST_PRINT_BYTES {
        return Err(carried(&format!(
            "PRINT format '{}' produces more than {MOST_PRINT_BYTES} bytes",
            parsed.field()
        ))
        .into());
    }
    let mut bytes = Vec::new();
    text.field.write_prefix(&mut bytes, MOST_PRINT_BYTES);
    Ok(ArgText::from_bytes(&bytes))
}

/// A message made of genuine text, as the argument text a command that
/// reads bytes fails with: such a message is turned back into the bytes it
/// carries, so a character that is a spelling of a byte is spelled again.
pub(crate) fn carried(message: &str) -> String {
    ArgText::from_text(message).parse_str().to_owned()
}

/// Checks a PRINT or GPRINT value format, which also has to be UTF-8.
// Compatibility: a format with a byte that is not part of a UTF-8
// character does not match the format pattern, whatever else it holds, and
// the error quotes it as it was given.
// Provenance: black-box; docs/compatibility/graph.md GR-128.
pub(crate) fn checked_print_format(
    format: &ArgText,
) -> Result<PrintFormat, Box<dyn std::error::Error>> {
    if let Some(text) = format.as_utf8() {
        return PrintFormat::parse(&text).map_err(|error| carried(&error.to_string()).into());
    }
    Err(InvalidPrintFormat {
        field: format.parse_str().replacen("%S", "%s", 1),
    }
    .into())
}

/// `:valstrftime`: the value is a UTC time in seconds, truncated towards
/// zero (FS-31, FS-32). A value printed as digits keeps at most `limit`
/// bytes.
fn timestamp_text(format: &[u8], value: f64, decimal_point: &str, limit: u64) -> Vec<u8> {
    let format = if format.is_empty() {
        DEFAULT_TIMESTAMP_FORMAT.as_bytes()
    } else {
        format
    };
    // Compatibility: a value that is not finite, or whose integer part
    // does not fit the 64-bit time type, prints as printf("%.0f").
    // Provenance: black-box compatibility test (1e20, -1e20, 1e300, inf).
    const TIME_RANGE: f64 = 9_223_372_036_854_775_808.0;
    let seconds = value.trunc();
    if !value.is_finite() || !(-TIME_RANGE..TIME_RANGE).contains(&seconds) {
        let spec = NumberSpec {
            precision: Some(0),
            ..NumberSpec::new(rondi::format_value::Notation::Fixed)
        };
        let field = host_number(&spec, value, decimal_point);
        let mut text = Vec::new();
        field.write_prefix(&mut text, limit);
        return text;
    }
    // Compatibility: when the C library cannot convert the time it leaves
    // the zeroed broken-down time partly filled in, and that is printed
    // (FS-32: large convertible values follow the platform).
    // Provenance: black-box compatibility test (9.2e18 on macOS and glibc).
    let mut tm = zeroed_tm();
    let time = seconds as libc::time_t;
    // SAFETY: both pointers refer to live, properly aligned values.
    unsafe { libc::gmtime_r(&time, &mut tm) };
    strftime_bytes(format, &tm, STRFTIME_CAPACITY)
}

fn zeroed_tm() -> libc::tm {
    // SAFETY: libc::tm is plain data; all-zero is a valid value.
    unsafe { std::mem::zeroed() }
}

/// The local broken-down time of `time`, or UTC with `--utc`.
fn broken_down_time(time: i64, utc: bool) -> libc::tm {
    if utc { utc_tm(time) } else { local_tm(time) }
}

/// `time` as local broken-down time (the `TZ` zone).
pub(crate) fn local_tm(time: i64) -> libc::tm {
    let time = time as libc::time_t;
    let mut tm = zeroed_tm();
    // SAFETY: both pointers refer to live, properly aligned values.
    unsafe { libc::localtime_r(&time, &mut tm) };
    tm
}

/// `time` as UTC broken-down time.
pub(crate) fn utc_tm(time: i64) -> libc::tm {
    let time = time as libc::time_t;
    let mut tm = zeroed_tm();
    // SAFETY: both pointers refer to live, properly aligned values.
    unsafe { libc::gmtime_r(&time, &mut tm) };
    tm
}

/// Formats `tm` with the C library's `strftime` into a buffer of
/// `capacity` bytes, falling back to Rondi's pure-Rust `LC_TIME` tables when
/// the user requested a supported non-English locale that the host C library
/// does not have installed.
///
/// When the result does not fit, `strftime` reports failure but leaves
/// what it wrote in the buffer. RRDtool prints that partial text, so this
/// returns it too: the first `capacity` bytes on macOS, the complete
/// conversions that fit in `capacity - 1` bytes on glibc (FS-34).
pub(crate) fn strftime_bytes(format: &[u8], tm: &libc::tm, capacity: usize) -> Vec<u8> {
    if capacity == 0 || format.contains(&0) {
        return Vec::new();
    }
    let time_locale = super::i18n::time_locale();
    if time_locale != rondi::TimeLocale::En && os_lc_time_is_posix() {
        let dt = tm_to_datetime_parts(tm);
        return rondi::locale::format_strftime_bytes(
            &String::from_utf8_lossy(format),
            &dt,
            time_locale,
            capacity,
        );
    }
    let Ok(format) = CString::new(format) else {
        return Vec::new();
    };
    // One spare zero byte ends the text when strftime fills the buffer.
    let mut buffer = vec![0_u8; capacity + 1];
    // SAFETY: the buffer holds `capacity + 1` bytes and strftime writes at
    // most `capacity`; `format` is NUL-terminated and `tm` is valid.
    let length =
        unsafe { libc::strftime(buffer.as_mut_ptr().cast(), capacity, format.as_ptr(), tm) };
    let end = if length > 0 {
        length
    } else {
        buffer
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(capacity)
    };
    buffer.truncate(end);
    buffer
}

#[cfg(unix)]
fn os_lc_time_is_posix() -> bool {
    // SAFETY: passing null queries the current LC_TIME locale without mutating state.
    unsafe {
        let ptr = libc::setlocale(libc::LC_TIME, std::ptr::null());
        if ptr.is_null() {
            return true;
        }
        matches!(CStr::from_ptr(ptr).to_str(), Ok("C" | "POSIX") | Err(_))
    }
}

#[cfg(not(unix))]
fn os_lc_time_is_posix() -> bool {
    true
}

fn tm_to_datetime_parts(tm: &libc::tm) -> rondi::locale::DateTimeParts {
    #[cfg(unix)]
    let (utc_offset_secs, tz_name) = {
        let tz = if tm.tm_zone.is_null() {
            "UTC".to_owned()
        } else {
            // SAFETY: tm_zone from localtime_r/gmtime_r points to a static NUL-terminated string.
            unsafe { CStr::from_ptr(tm.tm_zone) }
                .to_string_lossy()
                .into_owned()
        };
        (tm.tm_gmtoff as i32, tz)
    };
    #[cfg(not(unix))]
    let (utc_offset_secs, tz_name) = (0_i32, "UTC".to_owned());
    rondi::locale::DateTimeParts {
        year: tm.tm_year.saturating_add(1900),
        month: (tm.tm_mon + 1).clamp(1, 12) as u8,
        day: tm.tm_mday.clamp(1, 31) as u8,
        weekday: tm.tm_wday.rem_euclid(7) as u8,
        yearday: (tm.tm_yday + 1).clamp(1, 366) as u16,
        hour: tm.tm_hour.clamp(0, 23) as u8,
        minute: tm.tm_min.clamp(0, 59) as u8,
        second: tm.tm_sec.clamp(0, 60) as u8,
        utc_offset_secs,
        tz_name,
        epoch_secs: None,
    }
}

/// [`strftime_bytes`] as argument text, which keeps bytes that are not
/// UTF-8.
pub(crate) fn strftime_text(format: &ArgText, tm: &libc::tm, capacity: usize) -> ArgText {
    ArgText::from_bytes(&strftime_bytes(&format.to_bytes(), tm, capacity))
}

/// The decimal point of the current numeric locale.
pub(crate) fn locale_decimal_point() -> String {
    // SAFETY: localeconv returns a pointer to static locale data that
    // stays valid until the locale changes; it is copied at once.
    unsafe {
        let conventions = libc::localeconv();
        if conventions.is_null() || (*conventions).decimal_point.is_null() {
            return ".".to_owned();
        }
        let point = CStr::from_ptr((*conventions).decimal_point);
        match point.to_str() {
            Ok("") | Err(_) => ".".to_owned(),
            Ok(point) => point.to_owned(),
        }
    }
}

/// Formats `value` with a C format holding one floating-point conversion,
/// as the C library's printf would in the current locale.
pub(crate) fn printf_double(format: &str, value: f64) -> String {
    printf_number(format, value, &locale_decimal_point())
}

#[cfg(test)]
mod tests {
    use super::{strftime_bytes, timestamp_text, utc_tm};

    #[test]
    fn strftime_keeps_partial_text_when_full() {
        let tm = utc_tm(1_000_000_000);
        assert_eq!(strftime_bytes(b"%Y-%m-%d", &tm, 200), b"2001-09-09");
        assert_eq!(strftime_bytes(b"", &tm, 200), b"");
        let long = "%Y".repeat(60);
        let text = strftime_bytes(long.as_bytes(), &tm, 200);
        if cfg!(target_os = "macos") {
            assert_eq!(text.len(), 200);
        } else {
            assert_eq!(text.len(), 196);
        }
        assert!(text.iter().all(|byte| b"2001".contains(byte)));
        assert_eq!(strftime_bytes(b"a\0b", &tm, 200), b"");
    }

    #[test]
    fn timestamps_truncate_towards_zero() {
        assert_eq!(timestamp_text(b"%H:%M:%S", 1.9, ".", 64), b"00:00:01");
        assert_eq!(timestamp_text(b"", 0.0, ".", 64), b"1970-01-01 00:00:00");
        assert_eq!(timestamp_text(b"%Y", -1.0, ".", 64), b"1969");
        assert_eq!(
            timestamp_text(b"x%Y", 1e20, ".", 64),
            b"100000000000000000000"
        );
        assert_eq!(
            timestamp_text(b"%Y", -1e20, ".", 64),
            b"-100000000000000000000"
        );
        assert_eq!(timestamp_text(b"%Y", f64::INFINITY, ".", 64), b"inf");
        assert_eq!(timestamp_text(b"%Y", 1e300, ".", 199).len(), 199);
    }
}
