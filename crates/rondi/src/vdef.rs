//! RRDtool-compatible whole-series VDEF aggregation semantics.
//!
//! This evaluates the aggregation functions accepted by RRDtool 1.11.0 VDEF
//! expressions. It does not parse graph scripts or render graphs.

use thiserror::Error;

use crate::rrd_binary::{rrd_mul_add, rrd_nan};

/// Compatibility: which VDEF products are fused with the following add
/// differs between the pinned Linux aarch64 and macOS arm64 builds; x86_64
/// never fuses, so there both forms round the same.
/// Provenance: black-box compatibility test; see GR-100 in
/// docs/compatibility/graph.md.
const GCC_CONTRACTION: bool = cfg!(all(target_arch = "aarch64", target_os = "linux"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VdefFunction {
    Maximum,
    Minimum,
    Average,
    Stdev,
    Percent,
    PercentNan,
    Total,
    First,
    Last,
    LslSlope,
    LslIntercept,
    LslCorrelation,
}

impl VdefFunction {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "MAXIMUM" => Self::Maximum,
            "MINIMUM" => Self::Minimum,
            "AVERAGE" => Self::Average,
            "STDEV" => Self::Stdev,
            "PERCENT" => Self::Percent,
            "PERCENTNAN" => Self::PercentNan,
            "TOTAL" => Self::Total,
            "FIRST" => Self::First,
            "LAST" => Self::Last,
            "LSLSLOPE" => Self::LslSlope,
            "LSLINT" => Self::LslIntercept,
            "LSLCORREL" => Self::LslCorrelation,
            _ => return None,
        })
    }

    fn needs_percentile(self) -> bool {
        matches!(self, Self::Percent | Self::PercentNan)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VdefResult {
    pub value: f64,
    /// VDEF's time component. MAXIMUM/MINIMUM/FIRST/LAST produce a time;
    /// other operations have no time component.
    pub timestamp: Option<i64>,
}

#[derive(Debug, Error, PartialEq)]
pub enum VdefError {
    #[error("VDEF {function} requires a percentile argument")]
    MissingPercentile { function: &'static str },
    #[error("VDEF {function} does not accept a percentile argument")]
    UnexpectedPercentile { function: &'static str },
    #[error("VDEF percentile must be between 0 and 100")]
    PercentileOutOfRange,
    #[error("VDEF step must be positive")]
    InvalidStep,
    #[error("VDEF series timestamps overflow")]
    TimestampOverflow,
}

/// Evaluate one RRDtool VDEF aggregate over regularly spaced values.
///
/// `start` is the beginning of the first interval, and values are ordered in
/// ascending time. NaN and infinity handling and the rounding of each
/// aggregate follow GR-46 and GR-100 of docs/compatibility/graph.md.
pub fn evaluate_vdef(
    function: VdefFunction,
    percentile: Option<f64>,
    values: &[f64],
    start: i64,
    step: u64,
) -> Result<VdefResult, VdefError> {
    let percentile = checked_percentile(function, percentile)?;
    if step == 0 {
        return Err(VdefError::InvalidStep);
    }

    let result = match function {
        VdefFunction::Percent | VdefFunction::PercentNan => {
            percentile_value(function, values, percentile)
        }
        VdefFunction::Maximum | VdefFunction::Minimum => extrema(function, values, start, step)?,
        VdefFunction::First => match values.iter().position(|value| !value.is_nan()) {
            Some(index) => VdefResult {
                value: values[index],
                timestamp: Some(interval_start(start, index, step)?),
            },
            None => no_time(rrd_nan()),
        },
        VdefFunction::Last => match values.iter().rposition(|value| !value.is_nan()) {
            Some(index) => VdefResult {
                value: values[index],
                timestamp: Some(interval_timestamp(start, index, step)?),
            },
            None => no_time(rrd_nan()),
        },
        VdefFunction::Average | VdefFunction::Stdev | VdefFunction::Total => {
            mean_family(function, values, step)
        }
        VdefFunction::LslSlope | VdefFunction::LslIntercept | VdefFunction::LslCorrelation => {
            least_squares(function, values)
        }
    };
    Ok(result)
}

fn no_time(value: f64) -> VdefResult {
    VdefResult {
        value,
        timestamp: None,
    }
}

/// Validates the percentile argument against what `function` takes.
fn checked_percentile(
    function: VdefFunction,
    percentile: Option<f64>,
) -> Result<Option<f64>, VdefError> {
    let name = function.name();
    match (function.needs_percentile(), percentile) {
        (true, None) => Err(VdefError::MissingPercentile { function: name }),
        (false, Some(_)) => Err(VdefError::UnexpectedPercentile { function: name }),
        (true, Some(value)) if !value.is_finite() || !(0.0..=100.0).contains(&value) => {
            Err(VdefError::PercentileOutOfRange)
        }
        (_, value) => Ok(value),
    }
}

fn percentile_value(function: VdefFunction, values: &[f64], percentile: Option<f64>) -> VdefResult {
    let mut sorted = values.to_vec();
    if function == VdefFunction::PercentNan {
        sorted.retain(|value| !value.is_nan());
    }
    if sorted.is_empty() {
        no_time(rrd_nan())
    } else {
        rrd_qsort_compatible(&mut sorted);
        let index = (percentile.unwrap() * (sorted.len() - 1) as f64 / 100.0).round() as usize;
        no_time(sorted[index])
    }
}

/// AVERAGE, STDEV and TOTAL over the finite values.
fn mean_family(function: VdefFunction, values: &[f64], step: u64) -> VdefResult {
    let finite: Vec<_> = values
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .collect();
    if finite.is_empty() {
        return no_time(rrd_nan());
    }
    // GR-100: the sum starts at +0.0; Rust's f64 sum starts at -0.0.
    let sum = finite.iter().fold(0.0, |sum, value| sum + value);
    let average = sum / finite.len() as f64;
    let value = match function {
        VdefFunction::Average => average,
        VdefFunction::Total => sum * step as f64,
        VdefFunction::Stdev => {
            let squares = finite.iter().fold(0.0, |sum, value| {
                let deviation = value - average;
                if GCC_CONTRACTION {
                    rrd_mul_add(deviation, deviation, sum)
                } else {
                    sum + deviation * deviation
                }
            });
            (squares / finite.len() as f64).sqrt()
        }
        _ => unreachable!(),
    };
    no_time(value)
}

/// LSLSLOPE, LSLINT and LSLCORREL over the finite values.
fn least_squares(function: VdefFunction, values: &[f64]) -> VdefResult {
    let mut count = 0.0;
    let (mut sum_x, mut sum_y, mut sum_xy, mut sum_xx, mut sum_yy) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (index, value) in values.iter().copied().enumerate() {
        if value.is_finite() {
            let x = index as f64;
            count += 1.0;
            sum_x += x;
            sum_y += value;
            sum_xy = rrd_mul_add(x, value, sum_xy);
            // GR-100: i² is an unsigned 64-bit product, then converted.
            sum_xx += index.wrapping_mul(index) as f64;
            sum_yy = rrd_mul_add(value, value, sum_yy);
        }
    }
    if count == 0.0 {
        return no_time(rrd_nan());
    }
    // GR-100: macOS rounds the count products and fuses the
    // others; Linux aarch64 does the reverse. The correlation
    // stays unfused on both.
    let slope = if GCC_CONTRACTION {
        rrd_mul_add(-sum_xy, count, sum_x * sum_y) / rrd_mul_add(-sum_xx, count, sum_x * sum_x)
    } else {
        rrd_mul_add(sum_x, sum_y, -(count * sum_xy)) / rrd_mul_add(sum_x, sum_x, -(count * sum_xx))
    };
    let intercept = rrd_mul_add(-slope, sum_x, sum_y) / count;
    let correlation = (sum_xy - sum_x * sum_y / count)
        / ((sum_xx - sum_x * sum_x / count) * (sum_yy - sum_y * sum_y / count)).sqrt();
    no_time(match function {
        VdefFunction::LslSlope => slope,
        VdefFunction::LslIntercept => intercept,
        VdefFunction::LslCorrelation => correlation,
        _ => unreachable!(),
    })
}

fn extrema(
    function: VdefFunction,
    values: &[f64],
    start: i64,
    step: u64,
) -> Result<VdefResult, VdefError> {
    let Some(mut index) = values.iter().position(|value| !value.is_nan()) else {
        return Ok(VdefResult {
            value: rrd_nan(),
            timestamp: None,
        });
    };
    let mut best = values[index];
    for (next_index, value) in values.iter().copied().enumerate().skip(index + 1) {
        // The initial value is accepted even if infinite; later values
        // are considered only when finite, matching RRDtool's source.
        if value.is_finite()
            && ((function == VdefFunction::Maximum && value > best)
                || (function == VdefFunction::Minimum && value < best))
        {
            best = value;
            index = next_index;
        }
    }
    Ok(VdefResult {
        value: best,
        timestamp: Some(interval_timestamp(start, index, step)?),
    })
}

impl VdefFunction {
    fn name(self) -> &'static str {
        match self {
            Self::Maximum => "MAXIMUM",
            Self::Minimum => "MINIMUM",
            Self::Average => "AVERAGE",
            Self::Stdev => "STDEV",
            Self::Percent => "PERCENT",
            Self::PercentNan => "PERCENTNAN",
            Self::Total => "TOTAL",
            Self::First => "FIRST",
            Self::Last => "LAST",
            Self::LslSlope => "LSLSLOPE",
            Self::LslIntercept => "LSLINT",
            Self::LslCorrelation => "LSLCORREL",
        }
    }
}

fn interval_start(start: i64, index: usize, step: u64) -> Result<i64, VdefError> {
    let offset = i64::try_from(index)
        .ok()
        .and_then(|index| index.checked_mul(i64::try_from(step).ok()?))
        .ok_or(VdefError::TimestampOverflow)?;
    start
        .checked_add(offset)
        .ok_or(VdefError::TimestampOverflow)
}

fn interval_timestamp(start: i64, index: usize, step: u64) -> Result<i64, VdefError> {
    interval_start(
        start,
        index.checked_add(1).ok_or(VdefError::TimestampOverflow)?,
        step,
    )
}

fn rrd_qsort_compatible(values: &mut [f64]) {
    // Compatibility: PERCENT and PERCENTNAN order their values with the
    // platform qsort. With infinities present the comparison is not a strict
    // weak order, so the result depends on that qsort and a Rust sort gives
    // different results (graph.md GR-101; rpn.md, "Ordering used by SORT,
    // MEDIAN, PERCENT and PREDICTPERC"). Unknown values sort first, and an
    // infinity compares by the libc's isinf sign.
    // Provenance: black-box compatibility test, see graph.md GR-101
    // (vdef_percentiles_with_infinities_match_pinned_rrdtool_qsort).
    extern "C" fn compare(left: *const libc::c_void, right: *const libc::c_void) -> libc::c_int {
        // SAFETY: qsort passes pointers to f64 elements inside `values`,
        // which are aligned and initialized for the duration of the sort.
        let (left, right) = unsafe { (*left.cast::<f64>(), *right.cast::<f64>()) };
        // Compatibility: unlike RPN SORT, RRDtool's VDEF PERCENT comparator
        // has no 0 return for (NaN, NaN) or equal finite values; changing
        // either to 0 alters libc::qsort's pivot swaps when infinities are
        // present (`rpn_vectors.json` `vdef-22`).
        // Provenance: black-box compatibility test (`vdef-22`).
        if left.is_nan() {
            return -1;
        }
        if right.is_nan() {
            return 1;
        }
        if left.is_infinite() {
            return c_isinf(left);
        }
        if right.is_infinite() {
            return c_isinf(right);
        }
        if left < right { -1 } else { 1 }
    }
    // Apple and BSD libcs' isinf() return 1 for both signs; Linux libcs
    // classify negative infinity as -1.
    fn c_isinf(value: f64) -> libc::c_int {
        if !cfg!(any(
            target_vendor = "apple",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly",
        )) && value.is_sign_negative()
        {
            -1
        } else {
            1
        }
    }
    // SAFETY: `values` is a valid mutable slice of `values.len()` `f64`
    // elements, and `compare` does not unwind or mutate elements.
    unsafe {
        libc::qsort(
            values.as_mut_ptr().cast(),
            values.len(),
            std::mem::size_of::<f64>(),
            Some(compare),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_unknown_aggregates_use_rrdtool_dnan_bits() {
        // RRDtool stores its DNAN, the runtime 0.0/0.0. That
        // is the target's default NaN: sign set on x86-64 SSE, clear on AArch64.
        #[cfg(target_arch = "x86_64")]
        assert_eq!(rrd_nan().to_bits(), 0xfff8_0000_0000_0000);
        #[cfg(target_arch = "aarch64")]
        assert_eq!(rrd_nan().to_bits(), 0x7ff8_0000_0000_0000);
        let expected = rrd_nan().to_bits();
        // Unknown inputs carry the other sign and a payload, so passing an
        // input NaN through instead of generating DNAN fails on every target.
        let foreign = f64::from_bits((expected ^ (1 << 63)) | 1);
        assert!(foreign.is_nan());
        for function in [
            VdefFunction::Maximum,
            VdefFunction::Minimum,
            VdefFunction::Average,
            VdefFunction::Stdev,
            VdefFunction::Total,
            VdefFunction::First,
            VdefFunction::Last,
            VdefFunction::PercentNan,
            VdefFunction::LslSlope,
            VdefFunction::LslIntercept,
            VdefFunction::LslCorrelation,
        ] {
            let percentile = (function == VdefFunction::PercentNan).then_some(50.0);
            for values in [&[][..], &[foreign, foreign][..]] {
                let result = evaluate_vdef(function, percentile, values, 100, 10).unwrap();
                assert_eq!(result.value.to_bits(), expected, "{function:?}");
                assert_eq!(result.timestamp, None);
            }
        }
    }

    #[test]
    fn vdef_function_names_match_rrdtool_vocabulary() {
        for name in [
            "MAXIMUM",
            "MINIMUM",
            "AVERAGE",
            "STDEV",
            "PERCENT",
            "PERCENTNAN",
            "TOTAL",
            "FIRST",
            "LAST",
            "LSLSLOPE",
            "LSLINT",
            "LSLCORREL",
        ] {
            assert!(VdefFunction::parse(name).is_some(), "{name}");
        }
        assert!(VdefFunction::parse("MAX").is_none());
    }

    #[test]
    fn negative_zero_sums_start_from_positive_zero() {
        for function in [VdefFunction::Average, VdefFunction::Total] {
            let value = evaluate_vdef(function, None, &[-0.0, -0.0, f64::NAN], 0, 10)
                .unwrap()
                .value;
            assert!(value == 0.0 && value.is_sign_positive(), "{function:?}");
        }
    }

    #[test]
    fn extrema_and_first_last_keep_rrd_interval_timestamp_conventions() {
        let values = [f64::NAN, 2.0, 5.0, 5.0, f64::NAN];
        assert_eq!(
            evaluate_vdef(VdefFunction::Maximum, None, &values, 100, 10).unwrap(),
            VdefResult {
                value: 5.0,
                timestamp: Some(130)
            }
        );
        assert_eq!(
            evaluate_vdef(VdefFunction::First, None, &values, 100, 10)
                .unwrap()
                .timestamp,
            Some(110)
        );
        assert_eq!(
            evaluate_vdef(VdefFunction::Last, None, &values, 100, 10)
                .unwrap()
                .timestamp,
            Some(140)
        );
    }

    #[test]
    fn percentile_nan_and_finite_semantics_are_distinct() {
        let values = [f64::NAN, 1.0, 3.0, f64::INFINITY];
        assert!(
            evaluate_vdef(VdefFunction::Percent, Some(0.0), &values, 0, 1)
                .unwrap()
                .value
                .is_nan()
        );
        // RRDtool's percentile sort orders +INF as the host libc's qsort
        // leaves it; this is the observed pinned-libc ordering.
        assert!(
            evaluate_vdef(VdefFunction::PercentNan, Some(0.0), &values, 0, 1)
                .unwrap()
                .value
                .is_infinite()
        );
    }

    #[test]
    fn percentile_comparator_follows_the_libc_isinf_sign() {
        let mut values = [f64::NEG_INFINITY, 1.0];
        rrd_qsort_compatible(&mut values);
        if cfg!(target_env = "gnu") {
            assert_eq!(values, [f64::NEG_INFINITY, 1.0]);
        } else {
            assert_eq!(values, [1.0, f64::NEG_INFINITY]);
        }
    }

    #[test]
    fn averages_total_and_population_stdev_skip_non_finite_values() {
        let values = [1.0, 3.0, f64::NAN, f64::INFINITY];
        assert_eq!(
            evaluate_vdef(VdefFunction::Average, None, &values, 0, 10)
                .unwrap()
                .value,
            2.0
        );
        assert_eq!(
            evaluate_vdef(VdefFunction::Total, None, &values, 0, 10)
                .unwrap()
                .value,
            40.0
        );
        assert_eq!(
            evaluate_vdef(VdefFunction::Stdev, None, &values, 0, 10)
                .unwrap()
                .value,
            1.0
        );
    }

    #[test]
    fn least_squares_uses_series_indices_including_unknown_gaps() {
        let values = [1.0, f64::NAN, 5.0];
        assert_eq!(
            evaluate_vdef(VdefFunction::LslSlope, None, &values, 0, 1)
                .unwrap()
                .value,
            2.0
        );
        assert_eq!(
            evaluate_vdef(VdefFunction::LslIntercept, None, &values, 0, 1)
                .unwrap()
                .value,
            1.0
        );
        assert_eq!(
            evaluate_vdef(VdefFunction::LslCorrelation, None, &values, 0, 1)
                .unwrap()
                .value,
            1.0
        );
    }

    #[test]
    fn rejects_invalid_percentile_and_argument_shapes() {
        assert_eq!(
            evaluate_vdef(VdefFunction::Percent, None, &[], 0, 1),
            Err(VdefError::MissingPercentile {
                function: "PERCENT"
            })
        );
        assert_eq!(
            evaluate_vdef(VdefFunction::Average, Some(50.0), &[], 0, 1),
            Err(VdefError::UnexpectedPercentile {
                function: "AVERAGE"
            })
        );
        assert_eq!(
            evaluate_vdef(VdefFunction::Percent, Some(101.0), &[], 0, 1),
            Err(VdefError::PercentileOutOfRange)
        );
    }

    #[test]
    fn qsort_compatible_handles_repeated_equal_and_nan_elements() {
        let mut values = vec![f64::NAN, 5.0, 5.0, f64::NAN, 2.0, 5.0, 2.0];
        rrd_qsort_compatible(&mut values);
        assert!(values[0].is_nan() && values[1].is_nan());
        assert_eq!(&values[2..], &[2.0, 2.0, 5.0, 5.0, 5.0]);
    }
}
