//! The y-axis value range (GR-70 to GR-73).

/// Bound values a range is rounded to, as multiples of a power of the base
/// (GR-70).
const SENSIBLE: [f64; 46] = [
    0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 1.0, 1.2, 1.5, 1.8, 2.0, 2.5, 3.0, 3.5, 4.0, 5.0, 6.0,
    7.0, 8.0, 9.0, 10.0, 20.0, 25.0, 30.0, 40.0, 50.0, 60.0, 70.0, 75.0, 80.0, 90.0, 100.0, 125.0,
    200.0, 250.0, 300.0, 400.0, 500.0, 600.0, 700.0, 750.0, 800.0, 900.0, 1000.0,
];

/// The extremes a logarithmic axis assumes without a positive value; they
/// are widened like data to 2.55e-9 and 10.2 (GR-72).
const LOG_EMPTY: (f64, f64) = (5.1e-9, 5.1);

/// How the value range is chosen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RangeOptions {
    pub lower: Option<f64>,
    pub upper: Option<f64>,
    pub rigid: bool,
    pub allow_shrink: bool,
    pub alt_autoscale: bool,
    pub alt_autoscale_min: bool,
    pub alt_autoscale_max: bool,
    pub logarithmic: bool,
    pub base: f64,
    /// `--y-grid` step and label factor.
    pub y_grid: Option<(f64, i32)>,
}

impl RangeOptions {
    /// Whether the graph is abandoned without output (GR-21): an upper
    /// limit of +infinity or a lower limit of -infinity. Other infinite or
    /// overflowing ranges are drawn.
    //
    // Compatibility: `-u 1.7e308` reports `value_max = inf` and
    // `-u 1e308 -l -1e308` a range wider than the largest double; neither
    // abandons the graph.
    // Provenance: black-box compatibility test (num-024, -027, -036 and
    // probes with -u 1.7e308 and -u 1e308 -l -1e308).
    pub fn abandons(&self) -> bool {
        self.upper == Some(f64::INFINITY) || self.lower == Some(f64::NEG_INFINITY)
    }
}

impl Default for RangeOptions {
    fn default() -> Self {
        Self {
            lower: None,
            upper: None,
            rigid: false,
            allow_shrink: false,
            alt_autoscale: false,
            alt_autoscale_min: false,
            alt_autoscale_max: false,
            logarithmic: false,
            base: 1000.0,
            y_grid: None,
        }
    }
}

/// The chosen range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ValueRange {
    pub min: f64,
    pub max: f64,
}

/// The values that take part in scaling, already stacked.
#[derive(Clone, Debug, Default)]
pub struct Scale {
    min: f64,
    max: f64,
    min_positive: f64,
    any: bool,
}

impl Scale {
    pub fn new() -> Self {
        Self {
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            min_positive: f64::INFINITY,
            any: false,
        }
    }

    /// Adds one value; unknown and infinite values are ignored.
    pub fn add(&mut self, value: f64) {
        // Compatibility: infinite data does not stretch the range.
        // Provenance: black-box compatibility test (scale-144 to -154).
        if !value.is_finite() {
            return;
        }
        self.any = true;
        // Strict comparisons keep the first of equal values, so a negative
        // zero after a positive one is not the minimum.
        if value < self.min {
            self.min = value;
        }
        if value > self.max {
            self.max = value;
        }
        if value > 0.0 {
            self.min_positive = self.min_positive.min(value);
        }
    }
}

fn known(value: Option<f64>) -> Option<f64> {
    value.filter(|value| !value.is_nan())
}

/// The largest power of `base` not above `magnitude`.
fn power_below(magnitude: f64, base: f64) -> f64 {
    if magnitude <= 0.0 || !magnitude.is_finite() {
        return 1.0;
    }
    let mut exponent = (magnitude.ln() / base.ln()).floor();
    // Correct for logarithms that land just beside an exact power.
    while base.powf(exponent) > magnitude {
        exponent -= 1.0;
    }
    while base.powf(exponent + 1.0) <= magnitude {
        exponent += 1.0;
    }
    base.powf(exponent)
}

/// Moves `value` (already divided by the power) away from zero to a
/// sensible value, keeping it when it is already one.
fn away(magnitude: f64) -> Option<f64> {
    SENSIBLE
        .iter()
        .copied()
        .find(|&candidate| candidate >= magnitude)
}

/// Moves towards zero to the next smaller sensible value.
fn toward(magnitude: f64) -> Option<f64> {
    SENSIBLE
        .iter()
        .rev()
        .copied()
        .find(|&candidate| candidate < magnitude)
}

fn round_bound(value: f64, power: f64, up: bool) -> f64 {
    let scaled = value / power;
    let magnitude = scaled.abs();
    // Compatibility: a bound below the smallest sensible value is kept.
    // Provenance: black-box compatibility test (scale-019, -096).
    if magnitude < SENSIBLE[0] {
        return value;
    }
    let outward = (scaled >= 0.0) == up;
    let chosen = if outward {
        away(magnitude)
    } else {
        toward(magnitude)
    };
    match chosen {
        Some(candidate) => candidate.copysign(scaled) * power,
        None => value,
    }
}

/// Chooses the value range (GR-70 to GR-73).
pub fn value_range(scale: &Scale, options: &RangeOptions) -> ValueRange {
    if options.logarithmic {
        let (min, max) = settled(scale, options);
        return ValueRange { min, max };
    }
    let (min, max) = settled(scale, options);
    if options.rigid && !options.allow_shrink {
        return ValueRange { min, max };
    }
    let alt_min = options.alt_autoscale || options.alt_autoscale_min;
    let alt_max = options.alt_autoscale || options.alt_autoscale_max;
    if alt_min || alt_max {
        let spread = if options.alt_autoscale {
            alt_spread(min, max, options.base)
        } else {
            (max - min) * 0.1
        };
        return ValueRange {
            min: if alt_min { min - spread } else { min },
            max: if alt_max { max + spread } else { max },
        };
    }
    if let Some((step, factor)) = options.y_grid {
        // Compatibility: with --y-grid the bounds move out to whole label
        // intervals instead of sensible values.
        // Provenance: black-box compatibility test (scale-189 to -191).
        let interval = step * f64::from(factor);
        if interval > 0.0 && interval.is_finite() {
            return ValueRange {
                min: (min / interval).floor() * interval,
                max: (max / interval).ceil() * interval,
            };
        }
    }
    let power = power_below(min.abs().max(max.abs()), options.base);
    ValueRange {
        min: round_bound(min, power, false),
        max: round_bound(max, power, true),
    }
}

/// How far `--alt-autoscale` moves each bound (GR-71): a tenth of the
/// range, or more for a range narrower than a floor set by the magnitude.
//
// Compatibility: with *m* the larger magnitude and *k* the largest power of
// the base not above it, the floor is 2·10^(floor(log10(m/k)) − 2) (0.02 for
// 1 to 9.99, 0.2 for 10 to 99, 2 for 100 to 999, repeating every power of
// the base); a narrower range moves each bound by 0.55 of what it lacks.
// Only `--alt-autoscale` does this, not `--alt-autoscale-min` or `-max`.
// Provenance: black-box compatibility test (two-valued data from 1e-4 to
// 2001 with -A, -J, -M and --base 1024; scale-024, -079).
fn alt_spread(min: f64, max: f64, base: f64) -> f64 {
    let width = max - min;
    let magnitude = min.abs().max(max.abs());
    let floor = 2.0 * 10f64.powf((magnitude / power_below(magnitude, base)).log10().floor() - 2.0);
    if width < floor {
        (floor - width) * 0.55
    } else {
        width * 0.1
    }
}

/// The range after step 2 of GR-70, before any rounding: the limited data
/// range, or the logarithmic one of GR-72, settled.
fn settled(scale: &Scale, options: &RangeOptions) -> (f64, f64) {
    if options.logarithmic {
        // Compatibility: step 2 of GR-70 applies to the logarithmic range
        // too, so 1e100..1e106 ends at 1.01e106 and 1e-60..1e-50 at 1.
        // Provenance: black-box; docs/compatibility/graph.md GR-72.
        settle(logarithmic_limits(scale, options))
    } else {
        settle(limited(scale, options))
    }
}

/// Whether the graph is abandoned for its range: an infinite limit
/// ([`RangeOptions::abandons`]), or a range that step 2 of GR-70 leaves
/// infinite. RRDtool then writes nothing and succeeds.
//
// Compatibility: `-l 1e300 -u 1.79e308 -r`, whose upper end grows by 1 %
// past the largest double, gives no output and exit status 0, while
// `-u 1.7e308`, which only the later rounding makes infinite, is drawn.
// Provenance: black-box; docs/compatibility/graph.md GR-70.
pub fn range_abandons(scale: &Scale, options: &RangeOptions) -> bool {
    let (min, max) = settled(scale, options);
    options.abandons() || min.is_infinite() || max.is_infinite()
}

/// The limits of a logarithmic axis before step 2 of GR-70 (GR-72).
fn logarithmic_limits(scale: &Scale, options: &RangeOptions) -> (f64, f64) {
    let (low, high) = if scale.min_positive.is_finite() {
        (scale.min_positive, scale.max)
    } else {
        LOG_EMPTY
    };
    // Compatibility: a limit that reaches past the extreme replaces it;
    // otherwise the extreme is halved or doubled.
    // Provenance: black-box compatibility test (layout fuzzing against the
    // oracle; -o with -u between 5 and 10.2 and no positive value, and
    // -u 100 with a largest value of 56.67).
    let min = match known(options.lower) {
        // Compatibility: a lower limit equal to the extreme is still halved,
        // while an equal upper limit is kept (-l 5.1e-9 and -u 5.1 without
        // a positive value).
        Some(lower) if options.rigid || lower < low => lower,
        _ => low / 2.0,
    };
    let max = match known(options.upper) {
        Some(upper) if options.rigid || upper >= high => upper,
        _ => high * 2.0,
    };
    (min, max)
}

/// The data extremes with the limits applied (GR-70).
fn limited(scale: &Scale, options: &RangeOptions) -> (f64, f64) {
    // Compatibility: a data extreme of -0 counts as 0 (range-021), while a
    // limit of -0 keeps its sign and wins over an equal data extreme
    // (`-l -0.0` gives a minimum of -0).
    // Provenance: black-box; docs/compatibility/graph.md GR-70.
    let (min, max) = if scale.any {
        (scale.min + 0.0, scale.max + 0.0)
    } else {
        (0.0, 1.0)
    };
    let (lower, upper) = (known(options.lower), known(options.upper));
    if !options.rigid {
        return (
            lower.map_or(min, |lower| if lower <= min { lower } else { min }),
            upper.map_or(max, |upper| if upper >= max { upper } else { max }),
        );
    }
    if options.allow_shrink {
        // Compatibility: shrinking keeps the part of the limits the data
        // covers, which is then rounded like data.
        // Provenance: black-box compatibility test (scale-170, -171).
        return (
            lower.map_or(min, |lower| min.max(lower)),
            upper.map_or(max, |upper| max.min(upper)),
        );
    }
    (lower.unwrap_or(min), upper.unwrap_or(max))
}

/// Where `value` lies among the single-precision numbers, as a count of
/// representable steps from zero (negative below it). Values beyond the
/// single range count as the infinity of their sign, and both zeros as 0.
fn single_steps(value: f64) -> i64 {
    // The conversion rounds to nearest and saturates to ±infinity.
    let bits = (value as f32).to_bits();
    let magnitude = i64::from(bits & 0x7fff_ffff);
    if bits >> 31 == 1 {
        -magnitude
    } else {
        magnitude
    }
}

/// Whether two values count as the same where RRDtool compares them
/// loosely (step 2 of GR-70, the logarithmic grid walk of graph-svg.md
/// SV-120): at most four single-precision steps apart.
//
// Compatibility: the bounds count as equal when, rounded to single
// precision, at most four representable numbers separate them, so that
// 1..1+4·2^-23, two bounds beyond the single range (1e100..1e106) and two
// below its smallest step (1e-60..1e-46) are equal, and 1..1+5·2^-23 is not.
// Provenance: black-box; docs/compatibility/graph.md GR-70.
pub fn nearly_equal(a: f64, b: f64) -> bool {
    (single_steps(a) - single_steps(b)).abs() <= 4
}

/// Step 2 of GR-70: an empty or inverted range.
fn settle((min, max): (f64, f64)) -> (f64, f64) {
    let min = if min > max {
        // Compatibility: inverted limits keep the upper one and put the
        // lower one just beside it, below for a positive lower limit and
        // otherwise past it, so the range can stay inverted.
        // Provenance: black-box compatibility test (graph_data_differential
        // and the inverted-limit probes recorded under GR-70).
        max * if min > 0.0 { 0.99 } else { 1.01 }
    } else {
        min
    };
    // Compatibility: the equal-ends test applies to the result of the
    // inverted-limit fix, so -l 1 -u 0 -r gives 0..1 and -l 1e106 -u 1e100
    // -r gives 9.9e99..1.01e100.
    // Provenance: black-box; docs/compatibility/graph.md GR-70.
    if nearly_equal(min, max) {
        if nearly_equal(max, 0.0) {
            // Compatibility: a range of zeros, or of values within four
            // single steps of zero, ends at 1 and keeps its lower end.
            // Provenance: black-box; docs/compatibility/graph.md GR-70
            // (range-021).
            (min, 1.0)
        } else {
            (min, max + max.abs() * 0.01)
        }
    } else {
        (min, max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(values: &[f64], change: impl FnOnce(&mut RangeOptions)) -> (f64, f64) {
        let mut scale = Scale::new();
        for value in values {
            scale.add(*value);
        }
        let mut options = RangeOptions::default();
        change(&mut options);
        let range = value_range(&scale, &options);
        (range.min, range.max)
    }

    #[test]
    fn sensible_rounding() {
        assert_eq!(range(&[1.333, 19.333], |_| {}), (1.2, 20.0));
        assert_eq!(range(&[0.0, 1.0], |_| {}), (0.0, 1.0));
        assert_eq!(range(&[3.0], |_| {}), (2.5, 3.5));
        assert_eq!(range(&[-3.0], |_| {}), (-3.0, -2.5));
        assert_eq!(range(&[1.5, 2000.0], |_| {}), (1.5, 2000.0));
        assert_eq!(range(&[900.0, 2000.0], |_| {}), (800.0, 2000.0));
        assert_eq!(range(&[], |_| {}), (0.0, 1.0));
        assert_eq!(range(&[0.0], |_| {}), (0.0, 1.0));
        let negative_zeros = range(&[-0.0, -0.0], |_| {});
        assert!(negative_zeros.0.is_sign_positive() && negative_zeros.1 == 1.0);
        assert_eq!(range(&[f64::NAN, 5.0], |_| {}), (4.0, 6.0));
    }

    #[test]
    fn limits_equal_within_four_single_steps() {
        let rigid = |lower: f64, upper: f64| {
            range(&[], |o| {
                o.lower = Some(lower);
                o.upper = Some(upper);
                o.rigid = true;
            })
        };
        let step = f64::from(f32::EPSILON);
        // GR-70 step 2: four single steps apart are equal, five are not.
        assert_eq!(rigid(1.0, 1.0 + 4.0 * step).1, (1.0 + 4.0 * step) * 1.01);
        assert_eq!(rigid(1.0, 1.0 + 5.0 * step), (1.0, 1.0 + 5.0 * step));
        assert_eq!(
            rigid(1.0 - step, 1.0 + 2.0 * step).1,
            (1.0 + 2.0 * step) * 1.01
        );
        assert_eq!(
            rigid(1.0 - 1.5 * step, 1.0 + 2.0 * step).0,
            1.0 - 1.5 * step
        );
        // Beyond the single range both ends are the same infinity.
        assert_eq!(rigid(1e100, 1e106), (1e100, 1e106 * 1.01));
        assert_eq!(rigid(-1e300, -3.5e38), (-1e300, -3.5e38 + 3.5e36));
        assert_eq!(rigid(3e38, 1e45), (3e38, 1e45));
        // Within four steps of zero the range ends at 1; -0 is kept.
        assert_eq!(rigid(1e-60, 1e-50), (1e-60, 1.0));
        assert_eq!(rigid(0.0, 5.6e-45), (0.0, 1.0));
        assert_eq!(rigid(0.0, 7.1e-45), (0.0, 7.1e-45));
        assert_eq!(rigid(5.6e-45, 7e-45).1, 7e-45 * 1.01);
        assert!(rigid(-0.0, -0.0).0.is_sign_negative());
        // A limit of -0 keeps its sign without --rigid; data of -0 does not.
        let limit = range(&[1.0, 19.0], |o| o.lower = Some(-0.0));
        assert!(limit.0 == 0.0 && limit.0.is_sign_negative());
        assert!(range(&[-0.0, 5.0], |_| {}).0.is_sign_positive());
        // Inverted limits are settled first, and the equal-ends test then
        // applies to the result.
        assert_eq!(rigid(1.0 + step, 1.0), (0.99, 1.0));
        assert_eq!(rigid(1.0, 0.0), (0.0, 1.0));
        let negative_zero = rigid(1.0, -0.0);
        assert!(negative_zero.0.is_sign_negative() && negative_zero.1 == 1.0);
        assert_eq!(rigid(2.0, 1e-50), (1e-50 * 0.99, 1.0));
        assert_eq!(rigid(1e106, 1e100), (1e100 * 0.99, 1e100 * 1.01));
        // Both ends are the single -infinity: -1.7721e308 twice, as in
        // RRDtool.
        assert_eq!(
            rigid(1.0, -1.79e308),
            (-1.79e308 * 0.99, -1.79e308 + 1.79e306)
        );
        // The logarithmic range is settled the same way.
        let log = range(&[], |o| {
            o.lower = Some(1e100);
            o.upper = Some(1e106);
            o.rigid = true;
            o.logarithmic = true;
        });
        assert_eq!(log, (1e100, 1e106 * 1.01));
        let inverted_log = range(&[], |o| {
            o.lower = Some(1e106);
            o.upper = Some(1e100);
            o.rigid = true;
            o.logarithmic = true;
        });
        assert_eq!(inverted_log, (1e100 * 0.99, 1e100 * 1.01));
    }

    #[test]
    fn ranges_widened_past_the_largest_double_abandon_the_graph() {
        let abandons = |lower: f64, upper: f64, rigid: bool| {
            let mut scale = Scale::new();
            scale.add(5.0);
            let options = RangeOptions {
                lower: Some(lower),
                upper: Some(upper),
                rigid,
                ..RangeOptions::default()
            };
            range_abandons(&scale, &options)
        };
        // GR-70 step 2 makes the upper end infinite.
        assert!(abandons(1e300, 1.79e308, true));
        assert!(abandons(1.7e308, 1.79e308, true));
        // Only the sensible rounding of step 3 overflows: drawn.
        assert!(!abandons(1.0, 1.7e308, false));
        assert!(!abandons(-1e308, 1e308, true));
        assert!(!abandons(1.79e308, 1.7e308, true));
        assert!(abandons(1.0, f64::INFINITY, false));
    }

    #[test]
    fn limits_rigid_and_shrink() {
        let data = [-70.0, 56.67];
        assert_eq!(range(&data, |o| o.upper = Some(10.0)), (-70.0, 60.0));
        assert_eq!(
            range(&data, |o| {
                o.upper = Some(2.0);
                o.lower = Some(1.0);
                o.rigid = true;
            }),
            (1.0, 2.0)
        );
        assert_eq!(
            range(&data, |o| {
                o.upper = Some(2.0);
                o.lower = Some(1.0);
                o.rigid = true;
                o.allow_shrink = true;
            }),
            (0.8, 2.0)
        );
        assert_eq!(
            range(&data, |o| {
                o.upper = Some(100.0);
                o.lower = Some(0.0);
                o.rigid = true;
                o.allow_shrink = true;
            }),
            (0.0, 60.0)
        );
        assert_eq!(
            range(&[5.0], |o| {
                o.upper = Some(5.0);
                o.lower = Some(5.0);
                o.rigid = true;
            }),
            (5.0, 5.05)
        );
        let wide = range(&[1.2e6, 2.0e7], |o| {
            o.upper = Some(1000.0);
            o.lower = Some(-1000.0);
        });
        assert_eq!(wide, (-1000.0, 2.0e7));
        let abandons = |upper: f64, lower: f64| {
            RangeOptions {
                upper: Some(upper),
                lower: Some(lower),
                ..RangeOptions::default()
            }
            .abandons()
        };
        assert!(abandons(f64::INFINITY, 0.0));
        assert!(abandons(1.0, f64::NEG_INFINITY));
        assert!(!abandons(f64::NEG_INFINITY, f64::INFINITY));
        assert!(!abandons(1e308, -1e308));
    }

    #[test]
    fn alternative_autoscale_and_logarithmic() {
        let data = [1.3333333333333333, 19.333333333333332];
        let (min, max) = range(&data, |o| o.alt_autoscale = true);
        assert!(
            (min + 0.4666666666666666).abs() < 1e-12 && (max - 21.133333333333333).abs() < 1e-12
        );
        let (min, max) = range(&data, |o| o.alt_autoscale_min = true);
        assert!((min + 0.4666666666666666).abs() < 1e-12 && max == data[1]);
        assert_eq!(range(&[0.0], |o| o.alt_autoscale = true), (-0.1, 1.1));
        assert_eq!(
            range(&[-70.0, 3.33, 56.0], |o| o.logarithmic = true),
            (1.665, 112.0)
        );
        assert_eq!(range(&[-1.0], |o| o.logarithmic = true), (2.55e-9, 10.2));
        // A limit past the extreme replaces it; otherwise it is halved or
        // doubled.
        let log = |upper: Option<f64>, lower: Option<f64>| {
            range(&[-70.0, 3.33, 56.0], |o| {
                o.logarithmic = true;
                o.upper = upper;
                o.lower = lower;
            })
        };
        assert_eq!(log(Some(100.0), None), (1.665, 100.0));
        assert_eq!(log(Some(50.0), Some(1.0)), (1.0, 112.0));
        assert_eq!(log(None, Some(5.0)), (1.665, 112.0));
        assert_eq!(
            range(&[-1.0], |o| {
                o.logarithmic = true;
                o.upper = Some(5.1);
                o.lower = Some(5.1e-9);
            }),
            (2.55e-9, 5.1)
        );
        assert_eq!(
            range(&[-70.0, 56.67], |o| o.y_grid = Some((2.0, 1))),
            (-70.0, 58.0)
        );
        assert_eq!(
            range(&[-70.0, 56.67], |o| o.y_grid = Some((0.5, 4))),
            (-70.0, 58.0)
        );
    }

    #[test]
    fn alternative_autoscale_widens_narrow_ranges() {
        let alt = |data: &[f64], change: fn(&mut RangeOptions)| {
            let (min, max) = range(data, change);
            ((min * 1e6).round() / 1e6, (max * 1e6).round() / 1e6)
        };
        assert_eq!(
            alt(&[0.1, 0.2], |o| o.alt_autoscale = true),
            (-0.945, 1.245)
        );
        assert_eq!(
            alt(&[5.0, 5.001], |o| o.alt_autoscale = true),
            (4.98955, 5.01145)
        );
        assert_eq!(
            alt(&[1000.0, 1001.0], |o| o.alt_autoscale = true),
            (999.9, 1001.1)
        );
        assert_eq!(
            alt(&[1000.0, 1001.0], |o| {
                o.alt_autoscale = true;
                o.base = 1024.0;
            }),
            (989.55, 1011.45)
        );
        // Only the full --alt-autoscale applies the floor.
        assert_eq!(
            alt(&[0.1, 0.2], |o| o.alt_autoscale_min = true),
            (0.09, 0.2)
        );
    }

    #[test]
    fn base_1024_powers() {
        assert_eq!(
            range(&[1.3333e6, 2.0e7], |o| o.base = 1024.0),
            (1.2 * 1_048_576.0, 20.0 * 1_048_576.0)
        );
    }
}
