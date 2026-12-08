//! Where the grid of a time graph puts its lines and labels.
//!
//! Written from black-box runs of RRDtool 1.11.0, recorded as SV-100 to
//! SV-116 in docs/compatibility/graph-svg.md: the automatic and the
//! alternative (`--alt-y-grid`) linear y grids, the right axis labels and
//! the x grid rows for up to 12000 seconds per pixel. The logarithmic grid
//! and the other x rows are not known; the callers decline them.

use super::graph_args::AxisFormatter;
use super::print_format::{local_tm, locale_decimal_point, strftime_text};
use rondi::format_value::{
    Field, Notation, NumberSpec, format_duration, host_number, printf_field,
};
use rondi::numeric_cast::c_int;

/// A grid line or label position: its value or time and pixel.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Line {
    pub(crate) at: f64,
    pub(crate) major: bool,
    /// The label drawn with a major line.
    pub(crate) label: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unit {
    Second,
    Minute,
    Hour,
    Day,
    Week,
}

impl Unit {
    const fn seconds(self) -> i64 {
        match self {
            Self::Second => 1,
            Self::Minute => 60,
            Self::Hour => 3600,
            Self::Day => 86_400,
            Self::Week => 604_800,
        }
    }
}

/// One row of the automatic x grid: minor lines, major lines, labels,
/// the label's offset (as a span its label is centred on) and its format.
struct Row {
    from_seconds_per_pixel: f64,
    minor: (Unit, i64),
    major: (Unit, i64),
    label: (Unit, i64),
    label_span: i64,
    format: &'static str,
}

const fn row(
    from_seconds_per_pixel: f64,
    minor: (Unit, i64),
    major: (Unit, i64),
    label: (Unit, i64),
    label_span: i64,
    format: &'static str,
) -> Row {
    Row {
        from_seconds_per_pixel,
        minor,
        major,
        label,
        label_span,
        format,
    }
}

// Compatibility: the automatic x grid is chosen by seconds per pixel.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-101.
const ROWS: &[Row] = {
    use Unit::{Day, Hour, Minute, Second, Week};
    &[
        row(0.0, (Second, 1), (Second, 5), (Second, 5), 0, "%H:%M:%S"),
        row(0.08, (Second, 1), (Second, 5), (Second, 10), 0, "%H:%M:%S"),
        row(0.15, (Second, 5), (Second, 15), (Second, 30), 0, "%H:%M:%S"),
        row(0.4, (Second, 10), (Minute, 1), (Minute, 1), 0, "%H:%M"),
        row(0.7, (Second, 20), (Minute, 1), (Minute, 1), 0, "%H:%M"),
        row(1.0, (Second, 30), (Minute, 1), (Minute, 2), 0, "%H:%M"),
        row(2.0, (Minute, 1), (Minute, 5), (Minute, 5), 0, "%H:%M"),
        row(5.0, (Minute, 2), (Minute, 10), (Minute, 10), 0, "%H:%M"),
        row(10.0, (Minute, 5), (Minute, 20), (Minute, 20), 0, "%H:%M"),
        row(30.0, (Minute, 10), (Minute, 30), (Hour, 1), 0, "%H:%M"),
        row(60.0, (Minute, 30), (Hour, 1), (Hour, 2), 0, "%H:%M"),
        row(140.0, (Hour, 1), (Hour, 2), (Hour, 4), 0, "%a %H:%M"),
        row(180.0, (Hour, 1), (Hour, 3), (Hour, 6), 0, "%a %H:%M"),
        row(301.5, (Hour, 2), (Hour, 6), (Hour, 12), 0, "%a %H:%M"),
        row(666.0, (Hour, 6), (Day, 1), (Day, 1), 86_400, "%a %d %b"),
        row(1200.0, (Hour, 6), (Day, 1), (Day, 1), 86_400, "%d %b"),
        row(1800.0, (Hour, 12), (Day, 1), (Day, 2), 86_400, "%a %d %b"),
        row(2400.0, (Hour, 12), (Day, 1), (Day, 2), 86_400, "%d %b"),
        row(3600.0, (Day, 1), (Day, 7), (Week, 1), 604_800, "Week %V"),
    ]
};

/// The most seconds per pixel the x grid rows are known for.
pub(crate) const X_GRID_KNOWN_UP_TO: f64 = 12_000.0;

/// The local time offset from UTC in force at `time`.
fn utc_offset(time: i64) -> i64 {
    local_tm(time).tm_gmtoff
}

/// The times from `start` to `end` that fall on a multiple of `count`
/// units in local time.
fn aligned_times((unit, count): (Unit, i64), start: i64, end: i64) -> Vec<i64> {
    let step = unit.seconds() * count.max(1);
    let offset = utc_offset(start);
    // Compatibility: steps of several days, and weeks, count from a
    // Sunday.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-101.
    let from_sunday = unit == Unit::Week || (unit == Unit::Day && count > 1);
    let origin = if from_sunday { 3 * 86_400 } else { 0 };
    let local = start + offset - origin;
    let mut time = local.div_euclid(step) * step - offset + origin;
    let mut times = Vec::new();
    // Compatibility: a line at the end time is not drawn.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-101.
    while time < end {
        if time >= start {
            times.push(time);
        }
        time += step;
    }
    times
}

/// The x grid of the time range: minor lines, major lines and labels,
/// each as times.
pub(crate) struct XGrid {
    pub(crate) minor: Vec<i64>,
    pub(crate) major: Vec<i64>,
    /// Label texts and the times they are centred on.
    pub(crate) labels: Vec<(f64, String)>,
}

pub(crate) fn x_grid(start: i64, end: i64, width: i64) -> Option<XGrid> {
    let seconds_per_pixel = (end - start) as f64 / width.max(1) as f64;
    if seconds_per_pixel >= X_GRID_KNOWN_UP_TO {
        return None;
    }
    let row = ROWS
        .iter()
        .rev()
        .find(|row| seconds_per_pixel >= row.from_seconds_per_pixel)?;
    let major = aligned_times(row.major, start, end);
    // Compatibility: a minor line where a major line is drawn is left out.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-101.
    let minor = aligned_times(row.minor, start, end)
        .into_iter()
        .filter(|time| !major.contains(time))
        .collect();
    let half = row.label_span / 2;
    // Compatibility: unlike lines, a label may sit at the end time; its
    // text is the time it is centred on.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-101.
    let labels = aligned_times(row.label, start - half, end + 1)
        .into_iter()
        .map(|time| time + half)
        .filter(|centre| (start..=end).contains(centre))
        .map(|centre| {
            let text = strftime_text(row.format, &local_tm(centre), 100);
            (centre as f64, text)
        })
        .collect();
    Some(XGrid {
        minor,
        major,
        labels,
    })
}

/// The SI prefixes of the left axis labels, for the powers −8 to 8 of
/// the base.
// Compatibility: the left axis knows the prefixes from yocto to yotta and
// writes `?` for any other power.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-103.
const LEFT_PREFIXES: [char; 17] = [
    'y', 'z', 'a', 'f', 'p', 'n', 'u', 'm', ' ', 'k', 'M', 'G', 'T', 'P', 'E', 'Z', 'Y',
];

/// The SI prefixes of the right axis labels, for the powers −6 to 6.
// Compatibility: the right axis uses the shorter table of PRINT's `%s`.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-107.
const RIGHT_PREFIXES: [char; 13] = [
    'a', 'f', 'p', 'n', 'u', 'm', ' ', 'k', 'M', 'G', 'T', 'P', 'E',
];

/// The most characters of an axis label that are drawn.
// Compatibility: axis labels are cut to their first 29 characters,
// whatever the format asks for; this also bounds what a huge width or
// precision in `--left-axis-format` or `--right-axis-format` produces.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-117.
const MOST_LABEL_CHARS: usize = 29;

/// The first [`MOST_LABEL_CHARS`] characters of `field`.
fn label(field: &Field) -> String {
    // No character takes more than 4 bytes in UTF-8, so these bytes hold
    // every character the label keeps; only a character past the cut can
    // be split.
    let mut bytes = Vec::new();
    field.write_prefix(&mut bytes, 4 * MOST_LABEL_CHARS as u64);
    String::from_utf8_lossy(&bytes)
        .chars()
        .take(MOST_LABEL_CHARS)
        .collect()
}

/// `text` cut as a label is.
fn label_text(text: &str) -> String {
    let mut field = Field::new();
    field.push_str(text);
    label(&field)
}

/// `value` written with a C format, cut as a label is.
fn label_printf(format: &str, value: f64) -> String {
    label(&printf_field(format, value, &locale_decimal_point()))
}

/// The prefix of `power` in a table centred on power 0, `?` outside it.
fn prefix(table: &[char], power: i32) -> char {
    let centre = (table.len() / 2) as i32;
    power
        .checked_add(centre)
        .and_then(|index| usize::try_from(index).ok())
        .and_then(|index| table.get(index))
        .copied()
        .unwrap_or('?')
}

/// What the linear y grid depends on.
#[derive(Clone, Debug)]
pub(crate) struct YAxis<'a> {
    pub(crate) min: f64,
    pub(crate) max: f64,
    /// The graph height in pixels.
    pub(crate) height: f64,
    /// The axis font size in points.
    pub(crate) axis_size: f64,
    /// A `--y-grid` step and label factor.
    pub(crate) explicit: Option<(f64, i32)>,
    /// `--alt-y-grid`.
    pub(crate) alternative: bool,
    /// `--base`, 1000 or 1024.
    pub(crate) base: f64,
    pub(crate) units_exponent: Option<i32>,
    /// `--left-axis-format`, used by the alternative grid.
    pub(crate) left_format: Option<&'a str>,
    /// The graph is logarithmic: the linear grid stands in for the
    /// logarithmic one and keeps to the range.
    pub(crate) logarithmic: bool,
}

/// The lines of the y grid, from the bottom up, and the steps they follow.
#[derive(Clone, Debug)]
pub(crate) struct YLines {
    pub(crate) lines: Vec<Line>,
    /// The value distance between consecutive lines.
    pub(crate) step: f64,
    /// The value distance between consecutive labelled lines.
    pub(crate) label_step: f64,
    /// Whether the automatic labels of the range would have a decimal
    /// (SV-103), whichever grid is drawn.
    pub(crate) left_decimal: bool,
}

/// The linear y grid of `axis`, or `None` when the range has none.
pub(crate) fn y_grid(axis: &YAxis<'_>) -> Option<YLines> {
    let YAxis {
        min, max, height, ..
    } = *axis;
    let range = max - min;
    if !(range > 0.0 && range.is_finite() && height > 0.0) {
        return None;
    }
    let per_unit = height / range;
    let (step, label_step) = match axis.explicit {
        Some((step, factor)) => (step, step * f64::from(factor.max(1))),
        None => {
            // A range too small or too large for a step of finite size has
            // no automatic grid.
            if !per_unit.is_finite() || per_unit <= 0.0 || !(5.0 / per_unit).is_normal() {
                return None;
            }
            if axis.alternative {
                alternative_steps(min, max, axis.base, left_magnitude(axis))
            } else {
                automatic_steps(per_unit, axis.axis_size)
            }
        }
    };
    // Divergence: a grid of more than 65535 lines (a tiny `--y-grid`
    // step) is not drawn, which bounds the document; RRDtool's behaviour
    // there was not probed.
    if step.is_nan() || step <= 0.0 || range / step > f64::from(u16::MAX) {
        return None;
    }
    // Compatibility: automatic lines (either grid) are drawn up to half a
    // pixel outside the value range; `--y-grid` lines only within it.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-116.
    let slack = if axis.explicit.is_some() || axis.logarithmic {
        0.0
    } else {
        0.5
    };
    let drawn = |value: f64| {
        let offset = (value - min) * height / range;
        (min..=max).contains(&value) || (slack > 0.0 && (-slack..=height + slack).contains(&offset))
    };
    let first = ((min - slack / per_unit) / step).floor() as i64;
    let last = ((max + slack / per_unit) / step).ceil() as i64;
    let mut lines: Vec<Line> = (first..=last)
        .map(|index| index as f64 * step)
        .filter(|&value| drawn(value))
        .map(|value| {
            let ratio = value / label_step;
            Line {
                at: value,
                major: (ratio - ratio.round()).abs() < 1e-6,
                label: None,
            }
        })
        .collect();
    if axis.alternative && axis.explicit.is_none() {
        // Compatibility: with a single labelled line inside the range, the
        // highest line inside it is labelled too.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-113.
        let inside = |line: &Line| (min..=max).contains(&line.at);
        if lines
            .iter()
            .filter(|line| line.major && inside(line))
            .count()
            == 1
            && let Some(highest) = lines.iter_mut().rev().find(|line| inside(line))
        {
            highest.major = true;
        }
    }
    // Compatibility: `--alt-y-grid` with `--y-grid` draws the `--y-grid`
    // lines without any label.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-115.
    let labelled = !(axis.alternative && axis.explicit.is_some());
    let left_decimal = (max + step) / 1000_f64.powi(automatic_magnitude(axis)) < 10.0;
    if labelled {
        let text = |value: f64| match (axis.alternative, axis.left_format) {
            (true, Some(format)) => label_printf(format, value),
            (true, None) => alternative_label(axis, label_step, value),
            (false, _) => automatic_label(axis, left_decimal, value),
        };
        for line in lines.iter_mut().filter(|line| line.major) {
            line.label = Some(text(line.at));
        }
    }
    Some(YLines {
        lines,
        step,
        label_step,
        left_decimal,
    })
}

/// The minor step and the label step of the automatic grid.
fn automatic_steps(per_unit: f64, axis_size: f64) -> (f64, f64) {
    // Compatibility: the minor step is the smallest 1, 2 or 5 times a power
    // of ten at least 5 pixels apart; labels go on the smallest multiple at
    // least twice the axis font size apart.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-102.
    let mut exponent = ((5.0 / per_unit).log10().floor() as i32).saturating_sub(1);
    let (step, mantissa) = loop {
        let power = 10_f64.powi(exponent);
        if let Some(&mantissa) = [1.0, 2.0, 5.0]
            .iter()
            .find(|&&mantissa| mantissa * power * per_unit >= 5.0)
        {
            break (mantissa * power, mantissa);
        }
        exponent += 1;
    };
    let factors: &[f64] = match mantissa as i32 {
        1 => &[2.0, 5.0],
        2 => &[5.0],
        _ => &[2.0, 4.0],
    };
    let spacing = 2.0 * axis_size;
    let factor = factors
        .iter()
        .copied()
        .find(|factor| factor * step * per_unit >= spacing)
        .unwrap_or(*factors.last().unwrap_or(&1.0));
    (step, factor * step)
}

/// The larger magnitude of the two ends of the range.
fn largest(axis: &YAxis<'_>) -> f64 {
    axis.min.abs().max(axis.max.abs())
}

/// The power of 1000 the automatic labels are written in.
fn automatic_magnitude(axis: &YAxis<'_>) -> i32 {
    // Compatibility: the SI magnitude is that of the largest end, or the
    // `--units-exponent` divided by 3.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-103, SV-109.
    match axis.units_exponent {
        Some(exponent) => exponent / 3,
        None if largest(axis) > 0.0 => (largest(axis).log10() / 3.0).floor() as i32,
        None => 0,
    }
}

/// The power of the base the alternative labels are written in.
fn left_magnitude(axis: &YAxis<'_>) -> i32 {
    // Compatibility: the alternative grid counts in powers of `--base`.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-114, SV-115.
    match axis.units_exponent {
        Some(exponent) => exponent / 3,
        None if largest(axis) > 0.0 => (largest(axis).ln() / axis.base.ln()).floor() as i32,
        None => 0,
    }
}

/// An automatic label: `%4.0f` or `%4.1f`, then the prefix (SV-103).
fn automatic_label(axis: &YAxis<'_>, decimal: bool, value: f64) -> String {
    let magnitude = automatic_magnitude(axis);
    let format = if decimal { "%4.1f" } else { "%4.0f" };
    let number = label_printf(format, value / 1000_f64.powi(magnitude));
    if magnitude == 0 {
        return number;
    }
    // Compatibility: a label of 0 has a space in place of the prefix.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-103.
    let shown = if value == 0.0 {
        ' '
    } else {
        prefix(&LEFT_PREFIXES, magnitude)
    };
    label_text(&format!("{number} {shown}"))
}

/// The minor and major steps of `--alt-y-grid`.
fn alternative_steps(min: f64, max: f64, base: f64, magnitude: i32) -> (f64, f64) {
    // Compatibility: the steps follow the leading digits of the range in
    // units of the label magnitude; ranges of 100 or more take finer
    // labels.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-112.
    let unit = base.powi(magnitude);
    let range = max - min;
    let scaled = range / unit;
    let decade = 10_f64.powf(scaled.log10().floor());
    let leading = scaled / decade;
    let wide = range >= 100.0;
    let (minor, major) = if leading <= 1.5 {
        if wide { (0.1, 0.2) } else { (0.2, 1.0) }
    } else if leading <= 5.0 {
        (0.2, 1.0)
    } else if leading <= 8.0 && wide {
        (1.0, 1.0)
    } else {
        (1.0, 2.0)
    };
    (minor * decade * unit, major * decade * unit)
}

/// An `--alt-y-grid` label: as wide as the integer digits of the range and
/// the decimals of the label step need, then the prefix.
fn alternative_label(axis: &YAxis<'_>, label_step: f64, value: f64) -> String {
    // Compatibility: `%W.Df` with D the decimals of the label step and W
    // one more than the integer and decimal digits.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-114.
    let magnitude = left_magnitude(axis);
    let unit = axis.base.powi(magnitude);
    // Digit counts as unsigned integers: a NaN count (from a zero or
    // infinite unit) is 0 and a huge one saturates; the label cut keeps
    // the text short either way.
    let count = |digits: f64| digits.max(0.0) as u64;
    let decimals = count(-(label_step / unit).log10().floor());
    let digits = count((largest(axis) / unit).log10().ceil()).max(1);
    let spec = NumberSpec {
        width: digits.saturating_add(decimals).saturating_add(1),
        precision: Some(decimals),
        ..NumberSpec::new(Notation::Fixed)
    };
    let mut text = host_number(&spec, value / unit, &locale_decimal_point());
    if magnitude != 0 {
        let shown = if value == 0.0 {
            ' '
        } else {
            prefix(&LEFT_PREFIXES, magnitude)
        };
        text.push_str(&format!(" {shown}"));
    }
    label(&text)
}

/// What the right axis labels depend on (`--right-axis` and the options
/// that go with it).
#[derive(Clone, Debug)]
pub(crate) struct RightAxis<'a> {
    pub(crate) scale: f64,
    pub(crate) shift: f64,
    pub(crate) base: f64,
    /// `--right-axis-range`; `None` and NaN are unbounded.
    pub(crate) range: (Option<f64>, Option<f64>),
    pub(crate) formatter: AxisFormatter,
    pub(crate) format: Option<&'a str>,
}

impl RightAxis<'_> {
    /// The right label of each line of `grid`, for the range `min` to
    /// `max`: `None` where the line has no left label or its right value
    /// is outside `--right-axis-range`.
    pub(crate) fn labels(&self, grid: &YLines, min: f64, max: f64) -> Vec<Option<String>> {
        let magnitude = self.magnitude(grid.step, min, max);
        let unit = right_unit(self.base, magnitude);
        // Compatibility: one decimal when the left labels of the range
        // would have one, or when a label step is below 1 on the right.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-109.
        let decimal = grid.left_decimal || (grid.label_step * self.scale).abs() / unit < 1.0;
        grid.lines
            .iter()
            .map(|line| {
                // Compatibility: right labels go on the major lines, also
                // when `--alt-y-grid` with `--y-grid` leaves them without a
                // left label.
                // Provenance: black-box; docs/compatibility/graph-svg.md SV-115.
                if !line.major {
                    return None;
                }
                // Compatibility: the right value is the left one scaled and
                // shifted, kept only within `--right-axis-range`.
                // Provenance: black-box; docs/compatibility/graph-svg.md SV-106.
                let value = line.at * self.scale + self.shift;
                let (low, high) = self.range;
                let below = low.is_some_and(|low| value < low);
                let above = high.is_some_and(|high| value > high);
                if below || above {
                    return None;
                }
                self.text(value, magnitude, decimal)
            })
            .collect()
    }

    /// The power of the base the numeric labels are written in.
    fn magnitude(&self, step: f64, min: f64, max: f64) -> i32 {
        // Compatibility: the magnitude comes from the scaled middle of the
        // range cut to whole grid steps toward zero.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-108.
        let low = if 0.0 < min && min < step {
            step
        } else {
            (min / step).trunc() * step
        };
        let high = if -step < max && max < 0.0 {
            -step
        } else {
            (max / step).trunc() * step
        };
        let middle = self.scale * (low + high) / 2.0 + self.shift;
        // Compatibility: an infinite middle gives a power beyond any
        // `int`, converted as the host's C cast does: the largest power on
        // aarch64 (labels `    0 ?`), the smallest on x86_64 (`  inf ?`).
        // Provenance: black-box compatibility test (`--right-axis
        // 1e308:1e308` on macOS, linux-aarch64 and linux-x86_64).
        if middle == 0.0 {
            0
        } else {
            c_int((middle.abs().ln() / self.base.ln()).floor())
        }
    }

    fn text(&self, value: f64, magnitude: i32, decimal: bool) -> Option<String> {
        // Compatibility: a format or another formatter writes the value as
        // is; the numeric default divides it and adds the prefix, also for
        // 0.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-107, SV-110.
        match (self.formatter, self.format) {
            (AxisFormatter::Numeric, Some(format)) => Some(label_printf(format, value)),
            (AxisFormatter::Numeric, None) => {
                let format = if decimal { "%5.1f" } else { "%5.0f" };
                let number = label_printf(format, value / right_unit(self.base, magnitude));
                Some(label_text(&format!(
                    "{number} {}",
                    prefix(&RIGHT_PREFIXES, magnitude)
                )))
            }
            (AxisFormatter::Timestamp, format) => {
                Some(label_text(&timestamp(format.unwrap_or(""), value)))
            }
            (AxisFormatter::Duration, format) => {
                format_duration(format.unwrap_or(""), value, &locale_decimal_point())
                    .ok()
                    .map(|bytes| label_text(&String::from_utf8_lossy(&bytes)))
            }
        }
    }
}

/// The unit of the right labels at `magnitude`.
fn right_unit(base: f64, magnitude: i32) -> f64 {
    // Compatibility: the unit is the power of the base computed directly,
    // so 1000^-103 stays above 0 where its reciprocal would overflow.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-107.
    base.powf(f64::from(magnitude))
}

/// A right value as seconds since the epoch in local time, truncated
/// toward zero.
fn timestamp(format: &str, value: f64) -> String {
    let format = if format.is_empty() {
        "%Y-%m-%d %H:%M:%S"
    } else {
        format
    };
    // Compatibility: a value beyond the range of the time type is written
    // as `%.0f`.
    // Provenance: black-box compatibility test (`--right-axis 1e30:0
    // --right-axis-formatter timestamp`).
    const TIME_RANGE: f64 = 9_223_372_036_854_775_808.0;
    let seconds = value.trunc();
    if !(-TIME_RANGE..TIME_RANGE).contains(&seconds) {
        return label_printf("%.0f", value);
    }
    strftime_text(
        format,
        &local_tm(seconds as i64),
        super::print_format::STRFTIME_CAPACITY,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn axis(min: f64, max: f64, height: f64) -> YAxis<'static> {
        YAxis {
            min,
            max,
            height,
            axis_size: 7.0,
            explicit: None,
            alternative: false,
            base: 1000.0,
            units_exponent: None,
            left_format: None,
            logarithmic: false,
        }
    }

    fn labels_of(axis: &YAxis<'_>) -> Vec<String> {
        y_grid(axis)
            .unwrap()
            .lines
            .into_iter()
            .filter_map(|line| line.label)
            .collect()
    }

    fn labels(min: f64, max: f64, height: f64) -> Vec<String> {
        labels_of(&axis(min, max, height))
    }

    fn alternative(min: f64, max: f64) -> YAxis<'static> {
        YAxis {
            alternative: true,
            ..axis(min, max, 60.0)
        }
    }

    fn right(scale: f64, shift: f64) -> RightAxis<'static> {
        RightAxis {
            scale,
            shift,
            base: 1000.0,
            range: (None, None),
            formatter: AxisFormatter::Numeric,
            format: None,
        }
    }

    fn right_labels(right: &RightAxis<'_>, axis: &YAxis<'_>) -> Vec<String> {
        let grid = y_grid(axis).unwrap();
        right
            .labels(&grid, axis.min, axis.max)
            .into_iter()
            .flatten()
            .collect()
    }

    #[test]
    fn y_labels_follow_the_probes() {
        assert_eq!(labels(0.0, 25.0, 60.0), ["   0", "  10", "  20"]);
        assert_eq!(
            labels(0.0, 8.0, 60.0),
            [" 0.0", " 2.0", " 4.0", " 6.0", " 8.0"]
        );
        assert_eq!(labels(0.0, 9.0, 60.0), ["   0", "   5"]);
        assert_eq!(labels(0.0, 1.0, 60.0), [" 0.0", " 0.5", " 1.0"]);
        assert_eq!(labels(0.0, 0.5, 60.0), ["   0  ", " 200 m", " 400 m"]);
        assert_eq!(labels(-5.0, 5.0, 60.0), ["-5.0", " 0.0", " 5.0"]);
        assert_eq!(labels(0.0, 9.0, 200.0).len(), 10);
        assert_eq!(labels(0.0, 9.0, 200.0)[1], " 1.0");
    }

    #[test]
    fn y_steps_follow_the_probes() {
        let minor = |min: f64, max: f64, height: f64| {
            let lines = y_grid(&axis(min, max, height)).unwrap().lines;
            lines[1].at - lines[0].at
        };
        assert_eq!(minor(0.0, 10.0, 25.0), 2.0);
        assert_eq!(minor(0.0, 10.0, 50.0), 1.0);
        assert_eq!(minor(0.0, 10.0, 20.0), 5.0);
        assert_eq!(minor(0.0, 25.0, 60.0), 5.0);
    }

    #[test]
    fn extreme_ranges_have_no_automatic_grid() {
        assert!(y_grid(&axis(0.0, 1e-320, 60.0)).is_none());
        assert!(y_grid(&axis(-1e308, 1e308, 60.0)).is_none());
    }

    #[test]
    fn left_prefixes_end_in_a_question_mark() {
        assert_eq!(prefix(&LEFT_PREFIXES, -8), 'y');
        assert_eq!(prefix(&LEFT_PREFIXES, 8), 'Y');
        assert_eq!(prefix(&LEFT_PREFIXES, 9), '?');
        assert_eq!(prefix(&RIGHT_PREFIXES, -6), 'a');
        assert_eq!(prefix(&RIGHT_PREFIXES, 6), 'E');
        assert_eq!(prefix(&RIGHT_PREFIXES, -7), '?');
        // SV-103: the automatic grid divides by the power it cannot name.
        assert_eq!(labels(0.0, 3e27, 60.0)[1], " 1.0 ?");
    }

    #[test]
    fn units_exponent_sets_the_automatic_magnitude() {
        let shown = labels_of(&YAxis {
            units_exponent: Some(0),
            ..axis(0.0, 1000.0, 60.0)
        });
        assert_eq!(shown[1], " 500");
        assert_eq!(labels(0.0, 1000.0, 60.0)[1], " 0.5 k");
    }

    #[test]
    fn lines_half_a_pixel_outside_are_drawn() {
        // SV-116: 10 is 0.484 px above 0..9.92 and 0.545 px above 0..9.91.
        assert_eq!(labels(0.0, 9.92, 60.0).last().unwrap(), "  10");
        assert_eq!(labels(0.0, 9.91, 60.0).last().unwrap(), "   5");
        // `--y-grid` lines stay within the range.
        let explicit = YAxis {
            explicit: Some((10.0, 1)),
            ..axis(0.0, 9.92, 60.0)
        };
        assert_eq!(labels_of(&explicit), ["   0"]);
    }

    #[test]
    fn alternative_steps_follow_the_probed_boundaries() {
        let steps = |max: f64| alternative_steps(0.0, max, 1000.0, 0);
        // SV-112: 1.5, 5 and 8 belong to the lower row.
        assert_eq!(steps(150.0), (10.0, 20.0));
        assert_eq!(steps(150.1), (20.0, 100.0));
        assert_eq!(steps(5.0), (0.2, 1.0));
        assert_eq!(steps(5.001), (1.0, 2.0));
        assert_eq!(steps(500.0), (20.0, 100.0));
        assert_eq!(steps(500.1), (100.0, 100.0));
        assert_eq!(steps(800.0), (100.0, 100.0));
        assert_eq!(steps(800.1), (100.0, 200.0));
        assert_eq!(steps(7.0), (1.0, 2.0));
        assert_eq!(steps(80.0), (10.0, 20.0));
    }

    #[test]
    fn alternative_labels_follow_the_probes() {
        assert_eq!(labels_of(&alternative(0.0, 1.0)), [" 0", " 1"]);
        assert_eq!(labels_of(&alternative(0.0, 13.0)), ["  0", " 10"]);
        assert_eq!(labels_of(&alternative(-5.0, 5.0)), [" 0", " 4"]);
        assert_eq!(
            labels_of(&alternative(-0.5, 0.25)),
            ["-400 m", "-200 m", "   0  ", " 200 m"]
        );
        let formatted = YAxis {
            left_format: Some("%.2lf"),
            ..alternative(0.0, 1.0)
        };
        assert_eq!(labels_of(&formatted), ["0.00", "1.00"]);
        // SV-115: with `--y-grid` no line is labelled.
        let explicit = YAxis {
            explicit: Some((5.0, 2)),
            ..alternative(0.0, 25.0)
        };
        let grid = y_grid(&explicit).unwrap();
        assert_eq!(grid.lines.len(), 6);
        assert!(grid.lines.iter().all(|line| line.label.is_none()));
    }

    #[test]
    fn right_labels_follow_the_probes() {
        let axis = axis(0.0, 25.0, 60.0);
        assert_eq!(
            right_labels(&right(2.0, 0.0), &axis),
            ["    0  ", "   20  ", "   40  "]
        );
        // SV-109: a label step of exactly 1 on the right has no decimal.
        assert_eq!(right_labels(&right(0.1, 0.0), &axis)[1], "    1  ");
        assert_eq!(right_labels(&right(0.0999, 0.0), &axis)[1], "  1.0  ");
        // SV-107: C rounding of the binary value.
        assert_eq!(
            right_labels(&right(1.0, -12.5), &axis),
            ["  -12  ", "   -2  ", "    8  "]
        );
        let ranged = RightAxis {
            range: (Some(f64::NAN), Some(15.0)),
            ..right(1.0, 0.0)
        };
        assert_eq!(right_labels(&ranged, &axis), ["    0  ", "   10  "]);
        let duration = RightAxis {
            formatter: AxisFormatter::Duration,
            ..right(1000.0, 0.0)
        };
        assert_eq!(right_labels(&duration, &axis)[1], "0:00:10");
    }

    #[test]
    fn labels_are_cut_to_29_characters() {
        let axis = axis(0.0, 25.0, 60.0);
        for format in ["%999999999.1lf", "%-2147483648.1lf", "%.999999999lf"] {
            let huge = RightAxis {
                format: Some(format),
                ..right(1.0, 0.0)
            };
            let shown = right_labels(&huge, &axis);
            assert_eq!(shown.len(), 3, "{format}");
            assert!(shown.iter().all(|text| text.len() == 29), "{format}");
        }
        // SV-117: characters, not bytes, whole multibyte characters kept.
        let accented = |format| RightAxis {
            format: Some(format),
            ..right(1.0, 0.0)
        };
        let short = right_labels(&accented("ééééééééééééé%.1lf"), &axis);
        assert_eq!(short[1], "ééééééééééééé10.0");
        let long = right_labels(
            &accented("€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€€%.1lf"),
            &axis,
        );
        assert_eq!(long[0], "€".repeat(29));
        // Four-byte characters fill the bytes read up to the cut exactly.
        let wide = right_labels(&accented(&format!("{}%.1lf", "😀".repeat(40))), &axis);
        assert_eq!(wide[0], "😀".repeat(29));
        let timestamp = RightAxis {
            formatter: AxisFormatter::Timestamp,
            format: Some("aééééééééééééééé%Y"),
            ..right(1e8, 0.0)
        };
        assert_eq!(right_labels(&timestamp, &axis)[1], "aééééééééééééééé2001");
        let duration = RightAxis {
            formatter: AxisFormatter::Duration,
            format: Some("ééééééééééééééééééééééééééééé%H"),
            ..right(1000.0, 0.0)
        };
        assert_eq!(right_labels(&duration, &axis)[1], "é".repeat(29));
        let formatted = YAxis {
            left_format: Some("%.40lf"),
            ..alternative(0.0, 1.0)
        };
        assert_eq!(labels_of(&formatted)[1], format!("1.{}", "0".repeat(27)));
    }

    #[test]
    fn alternative_labels_of_extreme_ranges_stay_short() {
        // A unit of 0 or infinity, or a label step that underflows, gives
        // digit counts that are NaN or huge; they must neither overflow
        // nor build a long text.
        for (min, max, exponent) in [
            (1e-300, 2e-300, None),
            (0.0, 1e300, None),
            (0.0, 25.0, Some(3000)),
            (0.0, 25.0, Some(-3000)),
            (0.0, 25.0, Some(300)),
        ] {
            let extreme = YAxis {
                units_exponent: exponent,
                ..alternative(min, max)
            };
            for step in [0.0, f64::MIN_POSITIVE, 1e-320, 1.0, f64::INFINITY] {
                let text = alternative_label(&extreme, step, max);
                assert!(
                    text.len() <= 29,
                    "{min}..{max} {exponent:?} {step}: {text:?}"
                );
            }
            if let Some(grid) = y_grid(&extreme) {
                assert!(
                    grid.lines
                        .iter()
                        .filter_map(|line| line.label.as_ref())
                        .all(|text| text.len() <= 29)
                );
            }
        }
    }

    #[test]
    fn logarithmic_graphs_keep_the_linear_lines_in_the_range() {
        // Over 2..1000 the line at 0 lies within half a pixel below the
        // range, which a logarithmic scale cannot place.
        let logarithmic = YAxis {
            logarithmic: true,
            ..axis(2.0, 1000.0, 60.0)
        };
        let grid = y_grid(&logarithmic).unwrap();
        assert!(grid.lines.iter().all(|line| line.at >= 2.0));
        assert!(y_grid(&axis(2.0, 1000.0, 60.0)).unwrap().lines[0].at < 2.0);
    }

    #[test]
    fn right_labels_follow_major_lines_without_left_labels() {
        // SV-115: `--alt-y-grid` with `--y-grid` has no left labels.
        let explicit = YAxis {
            explicit: Some((5.0, 2)),
            ..alternative(0.0, 25.0)
        };
        assert_eq!(
            right_labels(&right(2.0, 0.0), &explicit),
            ["    0  ", "   20  ", "   40  "]
        );
    }

    #[test]
    fn tiny_right_units_do_not_underflow() {
        // 1000^-103 is above the smallest double; its reciprocal of
        // 1000^103 is not.
        let tiny = right(1e-308, 0.0);
        assert_eq!(tiny.magnitude(5.0, 0.0, 25.0), -103);
        assert_eq!(
            right_labels(&tiny, &axis(0.0, 25.0, 60.0)),
            ["    0 ?", "  100 ?", "  200 ?"]
        );
    }

    #[test]
    fn an_infinite_right_middle_takes_the_largest_power() {
        let huge = right(1e308, 1e308);
        let shown = right_labels(&huge, &axis(0.0, 25.0, 60.0));
        if cfg!(any(target_arch = "x86_64", target_arch = "x86")) {
            assert_eq!(huge.magnitude(5.0, 0.0, 25.0), i32::MIN);
            assert_eq!(shown[0], "  inf ?");
            return;
        }
        assert_eq!(huge.magnitude(5.0, 0.0, 25.0), i32::MAX);
        assert_eq!(shown[0], "    0 ?");
        // inf / inf is a NaN whose sign depends on the processor, and
        // printf shows it (format-strings.md FS-20): `  nan ?` on aarch64,
        // ` -nan ?` on x86_64.
        assert_eq!(shown[2].trim_start().trim_start_matches('-'), "nan ?");
    }

    #[test]
    fn right_magnitude_cuts_the_range_to_grid_steps() {
        let one = right(1.0, 0.0);
        // SV-108: A is g for 0 < lo < g, B is -g for -g < hi < 0.
        assert_eq!(one.magnitude(0.5, 0.3, 3.0), 0);
        assert_eq!(right(580.0, 0.0).magnitude(0.5, 0.3, 3.0), 1);
        assert_eq!(right(-500.0, 0.0).magnitude(0.5, -3.0, -0.3), 0);
        assert_eq!(right(-600.0, 0.0).magnitude(0.5, -3.0, -0.3), 1);
        // 0.6 / 0.2 is just below 3, so A is 0.4: X = 1.7 * 560 = 952.
        assert_eq!(right(560.0, 0.0).magnitude(0.2, 0.6, 3.0), 0);
        assert_eq!(one.magnitude(5.0, -25.0, 25.0), 0);
        assert_eq!(right(1e-21, 0.0).magnitude(5.0, 0.0, 25.0), -7);
    }

    #[test]
    fn x_grid_of_twenty_minutes_on_120_pixels() {
        // The expected labels hold in UTC only.
        let grid = x_grid(1_000_000_000, 1_000_001_200, 120).unwrap();
        if utc_offset(1_000_000_000) != 0 {
            return;
        }
        assert_eq!(grid.major, [1_000_000_800]);
        assert_eq!(grid.minor, [1_000_000_200, 1_000_000_500, 1_000_001_100]);
        assert_eq!(grid.labels, [(1_000_000_800.0, "02:00".to_owned())]);
    }
}
