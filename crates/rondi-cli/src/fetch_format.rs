//! Fetch row values as RRDtool prints them: C's `%0.10e`, with the numeric
//! locale's decimal point.

#![forbid(unsafe_code)]

use std::fmt::Write as _;

/// Writes finite or infinite values in the form `%0.10e` gives: one digit,
/// the decimal point, ten digits, `e`, a sign and at least two exponent
/// digits. Rust's exponent formatting is correctly rounded with ties to
/// even, as the C library's is in the default rounding mode, so only the
/// exponent's spelling and the decimal point differ.
pub(crate) struct FetchValueFormatter {
    decimal_point: String,
    scratch: String,
}

impl FetchValueFormatter {
    pub(crate) fn new(decimal_point: String) -> Self {
        Self {
            decimal_point,
            scratch: String::with_capacity(32),
        }
    }

    /// Appends `value` to `out`. NaN is left to the caller: the C
    /// library decides whether its sign is printed.
    pub(crate) fn push(&mut self, out: &mut Vec<u8>, value: f64) {
        if value.is_infinite() {
            out.extend_from_slice(if value < 0.0 { b"-inf" } else { b"inf" });
            return;
        }
        self.scratch.clear();
        // Writing to a String cannot fail.
        let _ = write!(self.scratch, "{value:.10e}");
        let (mantissa, exponent) = self
            .scratch
            .split_once('e')
            .unwrap_or((self.scratch.as_str(), "0"));
        match mantissa.split_once('.') {
            Some((whole, fraction)) => {
                out.extend_from_slice(whole.as_bytes());
                out.extend_from_slice(self.decimal_point.as_bytes());
                out.extend_from_slice(fraction.as_bytes());
            }
            None => out.extend_from_slice(mantissa.as_bytes()),
        }
        out.push(b'e');
        let (sign, digits) = match exponent.strip_prefix('-') {
            Some(digits) => (b'-', digits),
            None => (b'+', exponent),
        };
        out.push(sign);
        if digits.len() < 2 {
            out.push(b'0');
        }
        out.extend_from_slice(digits.as_bytes());
    }
}
