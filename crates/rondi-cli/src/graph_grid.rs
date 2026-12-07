//! Where the automatic grid of a time graph puts its lines and labels.
//!
//! Written from black-box runs of RRDtool 1.11.0, recorded as SV-100 to
//! SV-104 in docs/compatibility/graph-svg.md. Only the linear y grid and
//! the x grid rows for up to 12000 seconds per pixel are known; the
//! callers decline the other cases.

use crate::print_format::{local_tm, strftime_text};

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

/// The SI prefixes of y labels, from 10^-24 to 10^24.
const PREFIXES: [char; 17] = [
    'y', 'z', 'a', 'f', 'p', 'n', 'u', 'm', ' ', 'k', 'M', 'G', 'T', 'P', 'E', 'Z', 'Y',
];

/// The linear y grid from `min` to `max` over `height` pixels, labels
/// sized for `axis_size` points, from the bottom up. `explicit` is a
/// `--y-grid` step and label factor.
pub(crate) fn y_grid(
    min: f64,
    max: f64,
    height: f64,
    axis_size: f64,
    explicit: Option<(f64, i32)>,
) -> Option<Vec<Line>> {
    let range = max - min;
    if !(range > 0.0 && range.is_finite() && height > 0.0) {
        return None;
    }
    let (step, label_step) = match explicit {
        Some((step, factor)) => (step, step * f64::from(factor.max(1))),
        None => {
            let per_unit = height / range;
            // A range too small or too large for a step of finite size has
            // no automatic grid.
            if !per_unit.is_finite() || per_unit <= 0.0 || !(5.0 / per_unit).is_normal() {
                return None;
            }
            automatic_steps(per_unit, axis_size)
        }
    };
    // Divergence: a grid of more than 65535 lines (a tiny `--y-grid`
    // step) is not drawn, which bounds the document; RRDtool's behaviour
    // there was not probed.
    if step.is_nan() || step <= 0.0 || range / step > f64::from(u16::MAX) {
        return None;
    }
    let format = LabelFormat::new(min, max, step);
    let first = (min / step).ceil() as i64;
    let last = (max / step).floor() as i64;
    let mut lines = Vec::new();
    for index in first..=last {
        let value = index as f64 * step;
        let ratio = value / label_step;
        let major = (ratio - ratio.round()).abs() < 1e-6;
        lines.push(Line {
            at: value,
            major,
            label: major.then(|| format.text(value)),
        });
    }
    Some(lines)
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

/// How the y labels of a range are written.
struct LabelFormat {
    decimals: usize,
    /// The SI magnitude, as a power of 1000.
    magnitude: i32,
}

impl LabelFormat {
    fn new(min: f64, max: f64, step: f64) -> Self {
        let largest = min.abs().max(max.abs());
        // Compatibility: labels are scaled by the SI prefix of the largest
        // value and get one decimal while the top plus a minor step stays
        // below 10 in those units.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-103.
        let magnitude = if largest > 0.0 {
            ((largest.log10() / 3.0).floor() as i32).clamp(-8, 8)
        } else {
            0
        };
        let scale = 1000_f64.powi(magnitude);
        let decimals = usize::from((max + step) / scale < 10.0);
        Self {
            decimals,
            magnitude,
        }
    }

    fn text(&self, value: f64) -> String {
        let scaled = value / 1000_f64.powi(self.magnitude);
        let number = format!("{scaled:4.prec$}", prec = self.decimals);
        if self.magnitude == 0 {
            number
        } else {
            let prefix = if value == 0.0 {
                ' '
            } else {
                PREFIXES[(self.magnitude + 8) as usize]
            };
            format!("{number} {prefix}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(min: f64, max: f64, height: f64) -> Vec<String> {
        y_grid(min, max, height, 7.0, None)
            .unwrap()
            .into_iter()
            .filter_map(|line| line.label)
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
            let lines = y_grid(min, max, height, 7.0, None).unwrap();
            lines[1].at - lines[0].at
        };
        assert_eq!(minor(0.0, 10.0, 25.0), 2.0);
        assert_eq!(minor(0.0, 10.0, 50.0), 1.0);
        assert_eq!(minor(0.0, 10.0, 20.0), 5.0);
        assert_eq!(minor(0.0, 25.0, 60.0), 5.0);
    }

    #[test]
    fn extreme_ranges_have_no_automatic_grid() {
        assert!(y_grid(0.0, 1e-320, 60.0, 7.0, None).is_none());
        assert!(y_grid(-1e308, 1e308, 60.0, 7.0, None).is_none());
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
