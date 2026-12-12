//! Where the grid of a time graph puts its lines and labels.
//!
//! Written from black-box runs of RRDtool 1.11.0, recorded as SV-100 to
//! SV-116 in docs/compatibility/graph-svg.md: the automatic and the
//! alternative (`--alt-y-grid`) linear y grids, the right axis labels and
//! the x grid; SV-119 to SV-123 give the logarithmic y grid and SV-139 the
//! `--x-grid` specs.

use super::graph_args::AxisFormatter;
use super::print_format::{local_tm, locale_decimal_point, strftime_text};
use rondi::ArgText;
use rondi::format_value::{
    Field, Notation, NumberSpec, format_duration_bytes, host_number, printf_field,
};
use rondi::layout::nearly_equal;
use rondi::numeric_cast::c_int;

/// A grid line or label position: its value or time and pixel.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Line {
    pub(crate) at: f64,
    pub(crate) major: bool,
    /// The label drawn with a major line.
    pub(crate) label: Option<String>,
}

/// A calendar unit of the x grid, as `--x-grid` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unit {
    Second,
    Minute,
    Hour,
    Day,
    Week,
    Month,
    Year,
}

impl Unit {
    /// The unit of an `--x-grid` keyword.
    pub(crate) fn from_keyword(word: &str) -> Option<Self> {
        Some(match word {
            "SECOND" => Self::Second,
            "MINUTE" => Self::Minute,
            "HOUR" => Self::Hour,
            "DAY" => Self::Day,
            "WEEK" => Self::Week,
            "MONTH" => Self::Month,
            "YEAR" => Self::Year,
            _ => return None,
        })
    }
}

/// Every so many units.
pub(crate) type Step = (Unit, i32);

/// What an x grid is drawn from: an `--x-grid` spec, or a row of the
/// automatic grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct XSpec {
    pub(crate) minor: Step,
    pub(crate) major: Step,
    pub(crate) label: Step,
    /// The seconds a label stands for; it is centred on their middle.
    pub(crate) precision: i64,
    /// The `strftime` format of the labels.
    pub(crate) format: String,
}

/// One row of the automatic x grid, used from `from` seconds per pixel on
/// graphs of at least `span` seconds.
struct Row {
    from: f64,
    span: i64,
    minor: Step,
    major: Step,
    label: Step,
    precision: i64,
    format: &'static str,
}

const fn row(
    from: f64,
    minor: Step,
    major: Step,
    label: Step,
    precision: i64,
    format: &'static str,
) -> Row {
    Row {
        from,
        span: 0,
        minor,
        major,
        label,
        precision,
        format,
    }
}

const DAY: i64 = 86_400;
const WEEK: i64 = 7 * DAY;
/// The room of a month label.
const MONTH: i64 = 30 * DAY;
/// The room of a year label.
const YEAR: i64 = 365 * DAY;

// Compatibility: the automatic x grid is the last row that the seconds per
// pixel and the span of the graph both reach.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-101.
// One row to a line, so that the table reads as one.
#[rustfmt::skip]
const ROWS: &[Row] = {
    use Unit::{Day, Hour, Minute, Month, Second, Week};
    const CLOCK: &str = "%H:%M:%S";
    const TIME: &str = "%H:%M";
    const DAY_TIME: &str = "%a %H:%M";
    const LONG_MONTH: &str = "%B %Y";
    const MONTH_YEAR: &str = "%b %Y";
    const SHORT_MONTH: &str = "%b '%y";
    const DATE: &str = "%Y-%m-%d";
    &[
        row(0.0, (Second, 1), (Second, 5), (Second, 1), 0, CLOCK),
        row(0.015, (Second, 1), (Second, 5), (Second, 5), 0, CLOCK),
        row(0.08, (Second, 1), (Second, 5), (Second, 10), 0, CLOCK),
        row(0.15, (Second, 5), (Second, 15), (Second, 30), 0, CLOCK),
        row(0.4, (Second, 10), (Minute, 1), (Minute, 1), 0, TIME),
        row(0.7, (Second, 20), (Minute, 1), (Minute, 1), 0, TIME),
        row(1.0, (Second, 30), (Minute, 1), (Minute, 2), 0, TIME),
        row(2.0, (Minute, 1), (Minute, 5), (Minute, 5), 0, TIME),
        row(5.0, (Minute, 2), (Minute, 10), (Minute, 10), 0, TIME),
        row(10.0, (Minute, 5), (Minute, 20), (Minute, 20), 0, TIME),
        row(30.0, (Minute, 10), (Minute, 30), (Hour, 1), 0, TIME),
        row(60.0, (Minute, 30), (Hour, 1), (Hour, 2), 0, TIME),
        Row {
            span: DAY,
            ..row(60.0, (Minute, 30), (Hour, 1), (Hour, 3), 0, DAY_TIME)
        },
        row(140.0, (Hour, 1), (Hour, 2), (Hour, 4), 0, DAY_TIME),
        row(180.0, (Hour, 1), (Hour, 3), (Hour, 6), 0, DAY_TIME),
        row(300.0, (Hour, 2), (Hour, 6), (Hour, 12), 0, DAY_TIME),
        row(600.0, (Hour, 6), (Day, 1), (Day, 1), DAY, "%a %d %b"),
        row(1200.0, (Hour, 6), (Day, 1), (Day, 1), DAY, "%d %b"),
        row(1800.0, (Hour, 12), (Day, 1), (Day, 2), DAY, "%a %d %b"),
        row(2400.0, (Hour, 12), (Day, 1), (Day, 2), DAY, "%d %b"),
        row(3600.0, (Day, 1), (Week, 1), (Week, 1), WEEK, WEEK_FORMAT),
        row(12_000.0, (Day, 1), (Month, 1), (Month, 1), MONTH, LONG_MONTH),
        row(18_000.0, (Day, 2), (Month, 1), (Month, 1), MONTH, LONG_MONTH),
        row(23_000.0, (Week, 1), (Month, 1), (Month, 1), MONTH, MONTH_YEAR),
        row(32_000.0, (Week, 1), (Month, 1), (Month, 1), MONTH, SHORT_MONTH),
        row(42_000.0, (Week, 1), (Month, 1), (Month, 2), MONTH, LONG_MONTH),
        row(52_000.0, (Week, 1), (Month, 1), (Month, 2), MONTH, MONTH_YEAR),
        row(78_000.0, (Week, 1), (Month, 1), (Month, 2), MONTH, SHORT_MONTH),
        row(84_000.0, (Week, 2), (Month, 1), (Month, 3), MONTH, LONG_MONTH),
        row(94_000.0, (Week, 2), (Month, 1), (Month, 3), MONTH, MONTH_YEAR),
        row(120_000.0, (Week, 2), (Month, 1), (Month, 3), MONTH, SHORT_MONTH),
        row(130_000.0, (Month, 1), (Month, 2), (Month, 4), 0, DATE),
        row(142_000.0, (Month, 1), (Month, 3), (Month, 6), 0, DATE),
        row(220_000.0, (Month, 1), (Month, 6), (Month, 12), 0, DATE),
        row(400_000.0, (Month, 2), (Month, 12), (Month, 12), YEAR, "%Y"),
        row(800_000.0, (Month, 4), (Month, 12), (Month, 24), YEAR, "%Y"),
        row(2_000_000.0, (Month, 6), (Month, 12), (Month, 24), YEAR, "'%y"),
    ]
};

/// The label format of the week row, which `--week-fmt` replaces.
const WEEK_FORMAT: &str = "Week %V";

/// How many times in a row the C library may fail to make before the step
/// ends.
// Compatibility: an hour step ends at the fourth failed time in a row and
// a minute step at the 122nd; 120 in a row are passed over. No run of
// other units long enough to end a step was found.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-139.
const fn failed_times_that_end(unit: Unit) -> u32 {
    match unit {
        Unit::Hour => 4,
        Unit::Minute => 122,
        _ => 366,
    }
}

/// The room of an x label in bytes.
const X_LABEL_ROOM: usize = 99;

/// The weekday that weeks begin on, Sunday being 0.
// Compatibility: Sunday, except with glibc, where it is the first weekday
// of the `LC_TIME` locale (Monday in `de_DE`, Saturday in `fa_IR`).
// Provenance: black-box; docs/compatibility/graph-svg.md SV-139.
fn first_weekday() -> i32 {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // glibc's `_NL_TIME_FIRST_WEEKDAY`, item 104 of `LC_TIME`, which
        // the libc crate does not name.
        const FIRST_WEEKDAY: libc::nl_item = (libc::LC_TIME << 16) | 104;
        // SAFETY: nl_langinfo returns a pointer to static data of the
        // locale, an empty string for an item it does not know; this item
        // is one byte, 1 for Sunday to 7 for Saturday.
        let day = unsafe { *libc::nl_langinfo(FIRST_WEEKDAY).cast::<u8>() };
        if (1..=7).contains(&day) {
            return i32::from(day) - 1;
        }
    }
    0
}

/// Calendar arithmetic in local time, or in UTC with `--utc`.
#[derive(Clone, Copy)]
struct Calendar {
    utc: bool,
}

/// The times of a step between two times.
struct Walk {
    times: Vec<i64>,
    /// The last time made, when the step ended on times that the C library
    /// could not make.
    cut: Option<i64>,
}

impl Calendar {
    /// The calendar fields of `time`, or `None` for a time the C library
    /// cannot convert.
    fn fields(self, time: i64) -> Option<libc::tm> {
        let time = libc::time_t::try_from(time).ok()?;
        // SAFETY: libc::tm is plain data; all-zero is a valid value.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: both pointers refer to live, properly aligned values.
        let converted = unsafe {
            if self.utc {
                libc::gmtime_r(&time, &mut tm)
            } else {
                libc::localtime_r(&time, &mut tm)
            }
        };
        (!converted.is_null()).then_some(tm)
    }

    /// The time of `tm`, whose fields the C library brings into their
    /// ranges in place.
    fn time(self, tm: &mut libc::tm) -> i64 {
        // SAFETY: `tm` is a valid, exclusively borrowed value.
        let time = unsafe {
            if self.utc {
                libc::timegm(tm)
            } else {
                libc::mktime(tm)
            }
        };
        // time_t is 32-bit on some targets.
        #[allow(clippy::useless_conversion)]
        i64::from(time)
    }

    /// The times from `from` to `to` that `step` falls on; `to` itself
    /// only when `closed`.
    // Compatibility: the fields of the first time are cut down to a
    // multiple of the step: seconds, minutes and hours within their minute,
    // hour and day, months within their year, and years counted from year
    // 0; days start at the first day's midnight and weeks on the first
    // weekday on or before it.
    // Each further time adds the step to one field of the time before,
    // as the C library brought it into range, daylight saving flag
    // included. So after a change of the clock the lines of days, weeks,
    // months and years keep the offset from UTC they began with and fall
    // an hour before or after midnight.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-101.
    fn times(self, step: Step, from: i64, to: i64, closed: bool) -> Vec<i64> {
        self.walk(step, from, to, closed).times
    }

    /// The times of `step` as [`Self::times`] gives them, and how the step
    /// ended.
    fn walk(self, (unit, count): Step, from: i64, to: i64, closed: bool) -> Walk {
        let mut times = Vec::new();
        // A count below 1 is never finished by RRDtool (SV-139).
        if count < 1 {
            return Walk { times, cut: None };
        }
        let Some(mut tm) = self.fields(from) else {
            return Walk { times, cut: None };
        };
        if unit != Unit::Second {
            tm.tm_sec = 0;
        }
        if !matches!(unit, Unit::Second | Unit::Minute) {
            tm.tm_min = 0;
        }
        if !matches!(unit, Unit::Second | Unit::Minute | Unit::Hour) {
            tm.tm_hour = 0;
        }
        match unit {
            Unit::Second => tm.tm_sec -= tm.tm_sec % count,
            Unit::Minute => tm.tm_min -= tm.tm_min % count,
            Unit::Hour => tm.tm_hour -= tm.tm_hour % count,
            Unit::Day => {}
            Unit::Week => tm.tm_mday -= (tm.tm_wday - first_weekday()).rem_euclid(7),
            Unit::Month => {
                tm.tm_mday = 1;
                tm.tm_mon -= tm.tm_mon % count;
            }
            Unit::Year => {
                tm.tm_mday = 1;
                tm.tm_mon = 0;
                tm.tm_year -= tm.tm_year.wrapping_add(1900) % count;
            }
        }
        let mut before = i64::MIN;
        let mut failures = 0;
        loop {
            let time = self.time(&mut tm);
            // Compatibility: a time the C library cannot make, such as a
            // day that the zone skipped, is left out and the step goes on
            // unless too many follow one another.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-139.
            let failed = time == -1;
            failures = if failed { failures + 1 } else { 0 };
            // A time before the one before it is a field that wrapped
            // around.
            // Compatibility: a step whose first time cannot be made ends at
            // once (`YEAR:1700` from 2001).
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-139.
            let no_first = failed && before == i64::MIN;
            if no_first || failures >= failed_times_that_end(unit) {
                return Walk {
                    times,
                    cut: Some(before),
                };
            }
            if !failed && (time <= before || time > to || (time == to && !closed)) {
                return Walk { times, cut: None };
            }
            if !failed {
                if time >= from {
                    times.push(time);
                }
                before = time;
            }
            let (field, amount) = match unit {
                Unit::Second => (&mut tm.tm_sec, count),
                Unit::Minute => (&mut tm.tm_min, count),
                Unit::Hour => (&mut tm.tm_hour, count),
                Unit::Day => (&mut tm.tm_mday, count),
                Unit::Week => (&mut tm.tm_mday, count.wrapping_mul(7)),
                Unit::Month => (&mut tm.tm_mon, count),
                Unit::Year => (&mut tm.tm_year, count),
            };
            *field = field.wrapping_add(amount);
        }
    }
}

/// What the x grid depends on.
#[derive(Clone, Copy, Debug)]
pub(crate) struct XAxis<'a> {
    pub(crate) start: i64,
    pub(crate) end: i64,
    /// The graph width in pixels.
    pub(crate) width: i64,
    /// An `--x-grid` spec, in place of the automatic grid.
    pub(crate) spec: Option<&'a XSpec>,
    /// `--week-fmt`.
    pub(crate) week_format: Option<&'a str>,
    /// `--utc`.
    pub(crate) utc: bool,
}

/// The x grid of the time range: minor lines, major lines and labels,
/// each as times.
pub(crate) struct XGrid {
    pub(crate) minor: Vec<i64>,
    pub(crate) major: Vec<i64>,
    /// Label texts and the times they are centred on.
    pub(crate) labels: Vec<(f64, String)>,
}

/// The row of the automatic grid for a graph of `span` seconds on `width`
/// pixels.
fn automatic(span: i64, width: i64, week_format: Option<&str>) -> XSpec {
    let seconds_per_pixel = span as f64 / width as f64;
    let row = ROWS
        .iter()
        .rev()
        .find(|row| seconds_per_pixel >= row.from && span >= row.span)
        .unwrap_or(&ROWS[0]);
    // Compatibility: `--week-fmt` is the label format of the week row
    // only.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-101.
    let format = match week_format {
        Some(format) if row.label.0 == Unit::Week => format,
        _ => row.format,
    };
    XSpec {
        minor: row.minor,
        major: row.major,
        label: row.label,
        precision: row.precision,
        format: format.to_owned(),
    }
}

pub(crate) fn x_grid(axis: &XAxis<'_>) -> XGrid {
    let (start, end) = (axis.start, axis.end);
    let chosen;
    let spec = match axis.spec {
        Some(spec) => spec,
        None => {
            chosen = automatic(end.saturating_sub(start), axis.width, axis.week_format);
            &chosen
        }
    };
    let calendar = Calendar { utc: axis.utc };
    // Compatibility: a line at the end time is not drawn, and a minor line
    // at the time of a major line is left out.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-101.
    // Compatibility: where the major step ended on times that the C library
    // could not make, no minor line after its last time is drawn.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-139.
    let Walk { times: major, cut } = calendar.walk(spec.major, start, end, false);
    let minor = calendar
        .times(spec.minor, start, end, false)
        .into_iter()
        .take_while(|&time| cut.is_none_or(|last| time <= last))
        .filter(|time| major.binary_search(time).is_err())
        .collect();
    // Compatibility: a label is centred half its precision after its time,
    // may sit at the end time, and shows the time it is centred on.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-101.
    let half = spec.precision / 2;
    let labels = calendar
        .times(
            spec.label,
            start.saturating_sub(half),
            end.saturating_sub(half),
            true,
        )
        .into_iter()
        .filter_map(|time| {
            let centre = time.checked_add(half)?;
            let tm = calendar.fields(centre)?;
            // Compatibility: a label that does not fit is what the C
            // library leaves of it in the label's room.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-139.
            let text = strftime_text(
                &ArgText::from_pieces(spec.format.clone()),
                &tm,
                X_LABEL_ROOM,
            )
            .parse_str()
            .to_owned();
            Some((centre as f64, text))
        })
        .collect();
    XGrid {
        minor,
        major,
        labels,
    }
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

/// The most characters of a label that is read as markup.
// Compatibility: under `--pango-markup` the text of a label is cut to its
// first 99 characters before it is read, so that a tag the cut splits
// makes the text unreadable (SV-138).
// Provenance: black-box; docs/compatibility/graph-svg.md SV-140.
const MOST_MARKUP_LABEL_CHARS: usize = 99;

/// The first [`MOST_LABEL_CHARS`] characters of `field`.
fn label(field: &Field) -> String {
    label_up_to(field, MOST_LABEL_CHARS)
}

/// The first `most` characters of `field`.
fn label_up_to(field: &Field, most: usize) -> String {
    // No character takes more than 4 bytes in UTF-8, so these bytes hold
    // every character the label keeps; only a character past the cut can
    // be split.
    let mut bytes = Vec::new();
    field.write_prefix(&mut bytes, 4 * most as u64);
    String::from_utf8_lossy(&bytes).chars().take(most).collect()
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

/// `value` written with a format of `--left-axis-format` or
/// `--right-axis-format`, which may hold markup.
fn formatted_label(format: &str, value: f64, markup: bool) -> String {
    let most = if markup {
        MOST_MARKUP_LABEL_CHARS
    } else {
        MOST_LABEL_CHARS
    };
    label_up_to(&printf_field(format, value, &locale_decimal_point()), most)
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
    /// The larger magnitude of the bounds before they were rounded, which
    /// the SI magnitude of the labels follows.
    pub(crate) extent: f64,
    /// The pixel row of the top of the graph area.
    pub(crate) top: f64,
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
    /// `--pango-markup`, which lets a format hold markup (SV-140).
    pub(crate) markup: bool,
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
                automatic_steps(per_unit, (height, range), axis.axis_size, units(axis))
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
    let slack = if axis.explicit.is_some() { 0.0 } else { 0.5 };
    let drawn = |value: f64| {
        let offset = (value - min) * height / range;
        (min..=max).contains(&value) || (slack > 0.0 && (-slack..=height + slack).contains(&offset))
    };
    // Half a pixel beyond a range near the largest double overflows; the
    // range end itself bounds the walk then.
    let bound = |widened: f64, end: f64| if widened.is_finite() { widened } else { end };
    let first = (bound(min - slack / per_unit, min) / step).floor() as i64;
    let last = (bound(max + slack / per_unit, max) / step).ceil() as i64;
    // The check above keeps the walk to about 65535 lines; never walk more.
    if last.saturating_sub(first) > 2 * i64::from(u16::MAX) {
        return None;
    }
    let automatic = !axis.alternative && axis.explicit.is_none();
    // Compatibility: the automatic grid draws only the lines whose value,
    // in units of the SI magnitude of the range, is a whole number of
    // tenths; the others are left out, labelled or not.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-102.
    let every = if automatic {
        tenth_lines(step, units(axis))
    } else {
        Every::All
    };
    let mut lines: Vec<Line> = (first..=last)
        .filter(|&index| every.keeps(index))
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
    if axis.explicit.is_none() {
        mark_lone_major(axis, &mut lines);
    }
    let left_decimal = label_lines(axis, &mut lines, step, label_step);
    Some(YLines {
        lines,
        step,
        label_step,
        left_decimal,
    })
}

/// Makes the highest line inside the graph major when only one line
/// inside it is.
fn mark_lone_major(axis: &YAxis<'_>, lines: &mut [Line]) {
    // Compatibility: with a single labelled line inside the graph, the
    // highest line inside it is labelled too. Whether a line at the top
    // edge is inside depends on the host's rounding (SV-81).
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-81, SV-102, SV-113.
    let inside = |line: &Line| inside_graph(axis, line.at);
    let majors = lines
        .iter()
        .filter(|line| line.major && inside(line))
        .count();
    if majors == 1
        && let Some(highest) = lines.iter_mut().rev().find(|line| inside(line))
    {
        highest.major = true;
    }
}

/// Gives the major lines their labels and returns whether the left labels
/// have a decimal by the first rule of SV-144.
fn label_lines(axis: &YAxis<'_>, lines: &mut [Line], step: f64, label_step: f64) -> bool {
    let unit = axis.base.powi(automatic_magnitude(axis));
    // Compatibility: a label has a decimal when the line after the last one
    // inside the range is below 10 units, or when the label step is below a
    // unit.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-144.
    let left_decimal = ((axis.max / step).floor() * step + step) / unit < 10.0;
    // Compatibility: `--alt-y-grid` with `--y-grid` draws the `--y-grid`
    // lines without any label.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-115.
    if axis.alternative && axis.explicit.is_some() {
        return left_decimal;
    }
    let decimal = left_decimal || label_step / unit < 1.0;
    let text = |value: f64| match (axis.alternative, axis.left_format) {
        // Compatibility: `--left-axis-format` also applies to the automatic
        // grid, to the value in units, without a prefix.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-144.
        (_, Some(format)) => formatted_label(format, value / unit, axis.markup),
        (true, None) => alternative_label(axis, label_step, value),
        (false, None) => automatic_label(axis, decimal, value),
    };
    for line in lines.iter_mut().filter(|line| line.major) {
        line.label = Some(text(line.at));
    }
    left_decimal
}

/// The minor step and the label step of the automatic grid.
fn automatic_steps(
    per_unit: f64,
    (height, range): (f64, f64),
    axis_size: f64,
    units: Units,
) -> (f64, f64) {
    // Compatibility: the minor step is the smallest 1, 2 or 5 times a power
    // of ten, in units of the base to the magnitude of the range, at least
    // 5 pixels apart; labels go on the smallest multiple at least twice the
    // axis font size apart.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-102.
    let mut exponent = ((5.0 / (per_unit * units.unit())).log10().floor() as i32).saturating_sub(1);
    let (step, mantissa) = loop {
        if let Some(&mantissa) = [1.0, 2.0, 5.0]
            .iter()
            .find(|&&mantissa| apart(mantissa, exponent, (height, range), units))
        {
            break (units.step(mantissa, exponent), mantissa);
        }
        exponent += 1;
    };
    let factors: &[f64] = match mantissa as i32 {
        1 => &[2.0, 5.0],
        2 => &[5.0],
        _ => &[2.0, 4.0],
    };
    // Compatibility: when the tenths rule leaves every second line of a
    // 5·10^n step, labels need one pixel less than twice the font size.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-102.
    let halved = mantissa as i32 == 5 && tenth_lines(step, units) == Every::Nth(2);
    let spacing = 2.0 * axis_size - if halved { 1.0 } else { 0.0 };
    let factor = factors
        .iter()
        .copied()
        .find(|factor| factor * step * per_unit >= spacing)
        .unwrap_or(*factors.last().unwrap_or(&1.0));
    (step, factor * step)
}

/// Whether lines `mantissa` times 10^`exponent` units apart are at least 5
/// pixels apart on a graph `height` pixels high over `range`.
fn apart(mantissa: f64, exponent: i32, (height, range): (f64, f64), units: Units) -> bool {
    // Compatibility: the pixels are the height times the step in units,
    // divided by the range in units, so a step that is exactly 5 pixels
    // apart in exact arithmetic can fall just short: 0 to 1e-6 reached
    // through 9.9e-7 draws every 1e-7 and not every 5e-8, as RRDtool does.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-102.
    let grid = mantissa * 10_f64.powf(f64::from(exponent));
    let pixels = height * grid / (range / units.unit());
    if pixels.is_nan() {
        return units.step(mantissa, exponent) * height / range >= 5.0;
    }
    pixels >= 5.0
}

/// What the automatic y grid counts in.
#[derive(Clone, Copy, Debug)]
struct Units {
    /// The larger magnitude of the bounds before they were rounded.
    extent: f64,
    /// `--base`, 1000 or 1024.
    base: f64,
}

impl Units {
    /// The power of the base the labels of a range of this extent are
    /// written in, without `--units-exponent` (SV-103).
    fn magnitude(self) -> i32 {
        if self.extent <= 0.0 {
            0
        } else if self.base == 1000.0 {
            (self.extent.log10() / 3.0).floor() as i32
        } else {
            (self.extent.ln() / self.base.ln()).floor() as i32
        }
    }

    /// The base to the magnitude.
    fn unit(self) -> f64 {
        self.base.powf(f64::from(self.magnitude()))
    }

    /// `mantissa` times 10^`exponent` units, rounded as RRDtool's lines
    /// show.
    fn step(self, mantissa: f64, exponent: i32) -> f64 {
        // Compatibility: the step is the mantissa times a power of ten in
        // units, then times the unit. This can differ from a single power
        // of ten by a rounding error, enough to move a line at the top
        // edge across it (SV-81).
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-102.
        let scaled = mantissa * 10_f64.powf(f64::from(exponent)) * self.unit();
        if scaled.is_normal() {
            scaled
        } else {
            mantissa * 10_f64.powi(exponent.saturating_add(3 * self.magnitude()))
        }
    }
}

/// The units of the automatic grid of `axis`.
fn units(axis: &YAxis<'_>) -> Units {
    Units {
        extent: axis.extent,
        base: axis.base,
    }
}

/// Whether a y line at `value` lies inside the graph area for the single
/// label rule: not above its top edge, from its pixel row.
fn inside_graph(axis: &YAxis<'_>, value: f64) -> bool {
    let (top, height) = (axis.top, axis.height);
    let bottom = top + height;
    let offset = value - axis.min;
    let per_unit = height / (axis.max - axis.min);
    // Compatibility: the row is the bottom minus the offset times the
    // pixels per unit. RRDtool on aarch64 hosts (macOS and Linux) rounds
    // that product and the subtraction once, on x86_64 each, so a line at
    // the top edge can fall a rounding error above it on one host and
    // exactly on it on another; Rondi rounds as its target does.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-81.
    let row = if cfg!(target_arch = "aarch64") {
        (-offset).mul_add(per_unit, bottom)
    } else {
        bottom - offset * per_unit
    };
    // Compatibility: only the top edge bounds the test, so a line drawn up
    // to half a pixel below the bottom (SV-116) counts as inside.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-102.
    row >= top
}

/// Which multiples of the step the automatic grid draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Every {
    All,
    /// Only multiples of this many steps.
    Nth(i64),
    /// Only the line at 0.
    Zero,
}

impl Every {
    fn keeps(self, index: i64) -> bool {
        match self {
            Self::All => true,
            Self::Nth(count) => index.rem_euclid(count) == 0,
            Self::Zero => index == 0,
        }
    }
}

/// The lines whose value is a whole number of tenths of the SI unit of
/// `largest` (SV-102), as multiples of `step`.
fn tenth_lines(step: f64, units: Units) -> Every {
    // A step of 1, 2 or 5 times a power of ten below a tenth divides it, so
    // the kept lines are every so many steps; counting them avoids the
    // rounding of the line values of very short ranges.
    let steps = (0.1 * units.base.powi(units.magnitude()) / step).round();
    if !steps.is_finite() || steps <= 1.0 {
        Every::All
    } else if steps >= 1e15 {
        Every::Zero
    } else {
        Every::Nth(steps as i64)
    }
}

/// The power of 1000 the automatic labels are written in.
fn automatic_magnitude(axis: &YAxis<'_>) -> i32 {
    // Compatibility: the SI magnitude is that of the largest end, or the
    // `--units-exponent` divided by 3.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-103, SV-109.
    match axis.units_exponent {
        Some(exponent) => exponent / 3,
        None => units(axis).magnitude(),
    }
}

/// The power of the base the alternative labels are written in.
fn left_magnitude(axis: &YAxis<'_>) -> i32 {
    // Compatibility: the alternative grid counts in powers of `--base`.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-114, SV-115.
    match axis.units_exponent {
        Some(exponent) => exponent / 3,
        None if axis.extent > 0.0 => (axis.extent.ln() / axis.base.ln()).floor() as i32,
        None => 0,
    }
}

/// An automatic label: `%4.0f` or `%4.1f`, then the prefix (SV-103).
fn automatic_label(axis: &YAxis<'_>, decimal: bool, value: f64) -> String {
    let magnitude = automatic_magnitude(axis);
    let format = if decimal { "%4.1f" } else { "%4.0f" };
    let number = label_printf(format, value / axis.base.powi(magnitude));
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
    // Compatibility: the digits are counted on the rounded range; only
    // the unit follows the extent (SV-143).
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-114.
    let reach = axis.min.abs().max(axis.max.abs());
    let digits = count((reach / unit).log10().ceil()).max(1);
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

/// A logarithmic value scale: how many pixels a value lies above the
/// bottom of the graph.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LogScale {
    /// The logarithm of the lower end of the range.
    low: f64,
    /// Pixels per decade.
    per_decade: f64,
}

impl LogScale {
    /// The scale of `min..max` over `height` pixels, `None` when the range
    /// cannot be placed on one (not positive, empty, inverted or not
    /// finite).
    pub(crate) fn new(min: f64, max: f64, height: f64) -> Option<Self> {
        let (low, high) = (min.log10(), max.log10());
        // Compatibility: a value lies (log10 v − log10 lo)·p above the
        // bottom, with p = height / (log10 hi − log10 lo).
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-119, SV-124.
        let per_decade = height / (high - low);
        (min > 0.0 && low.is_finite() && per_decade.is_finite() && per_decade > 0.0)
            .then_some(Self { low, per_decade })
    }

    /// Pixels above the bottom; −∞ for 0 and NaN below it.
    pub(crate) fn offset(self, value: f64) -> f64 {
        (value.log10() - self.low) * self.per_decade
    }
}

/// Which lines of each decade a logarithmic grid draws (SV-119).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LogRow {
    /// Rows A to E: these mantissas of every decade, major and minor.
    Mantissas {
        major: &'static [u8],
        minor: &'static [u8],
    },
    /// Row F: a major line every `every` decades (a multiple of 3), and
    /// minor lines a third and two thirds of the way to the next.
    Decades { every: i32 },
}

/// The most decades between two major lines of row F: far more than the
/// 650 decades of the whole double range need.
const MOST_DECADES_PER_MAJOR: f64 = 1e6;

impl LogRow {
    /// The row for `per_decade` pixels per decade.
    fn of(per_decade: f64) -> Option<Self> {
        // Compatibility: rows A to D need 16 pixels between their largest
        // major mantissa and the next power of ten, row E 24 pixels per
        // decade; below that whole decades are skipped.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-119.
        let room = |mantissa: f64| per_decade * (10.0 / mantissa).log10() >= 16.0;
        let row = if room(9.0) {
            Self::Mantissas {
                major: &[1, 2, 3, 4, 5, 6, 7, 8, 9],
                minor: &[],
            }
        } else if room(8.0) {
            Self::Mantissas {
                major: &[1, 2, 4, 6, 8],
                minor: &[3, 5, 7, 9],
            }
        } else if room(7.0) {
            Self::Mantissas {
                major: &[1, 2, 5, 7],
                minor: &[3, 4, 6, 8, 9],
            }
        } else if room(5.0) {
            Self::Mantissas {
                major: &[1, 5],
                minor: &[2, 3, 4, 6, 7, 8, 9],
            }
        } else if per_decade >= 24.0 {
            Self::Mantissas {
                major: &[1],
                minor: &[2, 3, 4, 5, 6, 7, 8, 9],
            }
        } else {
            // Compatibility: the smallest multiple of 3 decades whose
            // major lines are at least 24 pixels apart.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-119.
            let mut thirds = (8.0 / per_decade).ceil().max(1.0);
            if thirds >= MOST_DECADES_PER_MAJOR {
                return None;
            }
            if 3.0 * thirds * per_decade < 24.0 {
                thirds += 1.0;
            }
            // Below MOST_DECADES_PER_MAJOR, so the cast is exact.
            Self::Decades {
                every: 3 * thirds as i32,
            }
        };
        Some(row)
    }
}

/// What the logarithmic y grid depends on.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LogAxis {
    pub(crate) min: f64,
    pub(crate) max: f64,
    /// The graph height in pixels.
    pub(crate) height: f64,
    /// `--units=si`.
    pub(crate) si: bool,
}

/// `10^exponent * mantissa`, as a line value.
fn line_value(mantissa: u8, exponent: i32) -> f64 {
    f64::from(mantissa) * 10_f64.powf(f64::from(exponent))
}

/// The lines of the logarithmic y grid in drawing order, majors labelled,
/// or `None` when the range has no logarithmic scale.
pub(crate) fn log_grid(axis: &LogAxis) -> Option<Vec<Line>> {
    let LogAxis {
        min, max, height, ..
    } = *axis;
    let scale = LogScale::new(min, max, height)?;
    let high = max.log10();
    if !high.is_finite() {
        return None;
    }
    // Both logarithms of finite positive doubles lie within ±324, so the
    // exponents below are small.
    let lowest = min.log10().floor() as i32 - 1;
    // Compatibility: a line is drawn from the lower end of the range up to
    // half a pixel below the top; none outside the graph.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-120.
    let drawn = |value: f64| value >= min && scale.offset(value) <= height - 0.5;
    // Every line of the walk as (value, major), in increasing value, from
    // below the range to the first major line above it.
    let mut walk: Vec<(f64, bool)> = Vec::new();
    match LogRow::of(scale.per_decade)? {
        LogRow::Mantissas { major, minor } => {
            let mut exponent = lowest;
            loop {
                for mantissa in 1..=9 {
                    let is_major = major.contains(&mantissa);
                    if is_major || minor.contains(&mantissa) {
                        walk.push((line_value(mantissa, exponent), is_major));
                    }
                }
                if f64::from(exponent) > high {
                    break;
                }
                exponent += 1;
            }
        }
        LogRow::Decades { every } => {
            // Compatibility: the major lines are counted from the first
            // power of ten at or above the lower end, moved up by its
            // remainder after division by the step.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-120.
            let ceiling = min.log10().ceil() as i32;
            let anchor = ceiling + (ceiling % every).abs();
            let mut exponent = anchor - (anchor - lowest).div_euclid(every) * every - every;
            loop {
                walk.push((line_value(1, exponent), true));
                if f64::from(exponent) > high {
                    break;
                }
                for third in 1..=2 {
                    walk.push((line_value(1, exponent + third * every / 3), false));
                }
                exponent += every;
            }
        }
    }
    // Compatibility: each major line comes with its label, then the minor
    // lines between the previous major line and it.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-121.
    let mut lines = Vec::new();
    let mut minors: Vec<f64> = Vec::new();
    let mut last_major: Option<f64> = None;
    for (value, major) in walk {
        // A power of ten beyond the double range is 0 or infinite: no line,
        // but a major one still ends the minor lines below it.
        let placeable = value.is_finite() && value > 0.0;
        if !major {
            if placeable {
                minors.push(value);
            }
            continue;
        }
        // Compatibility: the walk ends at a major line that is the same as
        // the last drawn major line within four single-precision steps, as
        // at the first major line above the range: the minor lines below
        // it are still drawn. Beyond about 3.4e38 or below about 1e-45
        // every line is the same, so one major line at most follows the
        // first one drawn there.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-120.
        let repeated = last_major.is_some_and(|last| nearly_equal(last, value));
        if placeable && !repeated && drawn(value) {
            last_major = Some(value);
            lines.push(Line {
                at: value,
                major: true,
                label: Some(log_label(value, axis.si)),
            });
        }
        lines.extend(minors.drain(..).filter(|&v| drawn(v)).map(|at| Line {
            at,
            major: false,
            label: None,
        }));
        if repeated {
            break;
        }
    }
    Some(lines)
}

/// The power of 1000 `value` is written in under `--units=si`.
fn thousands(value: f64) -> i32 {
    if value == 0.0 {
        0
    } else {
        // A saturating cast: a non-finite value gives a power no prefix
        // names.
        (value.abs().log10() / 3.0).floor() as i32
    }
}

/// `value` divided by its power of 1000, written with `format`, then a
/// space and the prefix of that power from `prefixes`.
fn si_label(format: &str, value: f64, prefixes: &[char]) -> String {
    let power = thousands(value);
    let number = label_printf(format, value / 1000_f64.powf(f64::from(power)));
    label_text(&format!("{number} {}", prefix(prefixes, power)))
}

/// The left label of a logarithmic grid line.
fn log_label(value: f64, si: bool) -> String {
    // Compatibility: `%.0e`, or under `--units=si` the value in its power
    // of 1000 as `%3.0f` and the prefix of SV-103.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-121.
    if si {
        si_label("%3.0f", value, &LEFT_PREFIXES)
    } else {
        label_printf("%.0e", value)
    }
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
    /// `--pango-markup`, which lets a format hold markup (SV-140).
    pub(crate) markup: bool,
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

    /// The right label of a major line of the logarithmic grid at `value`.
    pub(crate) fn logarithmic_label(&self, value: f64, si: bool) -> String {
        // Compatibility: under `--logarithmic` the right value is written
        // with `--right-axis-format`, else `%.0e`, else under `--units=si`
        // in its own power of 1000 as `%4.0f` with the prefix of SV-107
        // (`a` to `E`, `?` beyond);
        // the formatter and `--right-axis-range` are ignored.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-123.
        let right = value * self.scale + self.shift;
        match self.format {
            Some(format) => formatted_label(format, right, self.markup),
            None if si => si_label("%4.0f", right, &RIGHT_PREFIXES),
            None => label_printf("%.0e", right),
        }
    }

    fn text(&self, value: f64, magnitude: i32, decimal: bool) -> Option<String> {
        // Compatibility: a format or another formatter writes the value as
        // is; the numeric default divides it and adds the prefix, also for
        // 0.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-107, SV-110.
        match (self.formatter, self.format) {
            (AxisFormatter::Numeric, Some(format)) => {
                Some(formatted_label(format, value, self.markup))
            }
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
                let format = ArgText::from_pieces(format.unwrap_or("").to_owned());
                format_duration_bytes(&format.to_bytes(), value, &locale_decimal_point())
                    .ok()
                    .map(|bytes| label_text(ArgText::from_bytes(&bytes).parse_str()))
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
        &ArgText::from_pieces(format.to_owned()),
        &local_tm(seconds as i64),
        super::print_format::STRFTIME_CAPACITY,
    )
    .parse_str()
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn axis(min: f64, max: f64, height: f64) -> YAxis<'static> {
        YAxis {
            min,
            max,
            extent: min.abs().max(max.abs()),
            top: 15.0,
            height,
            axis_size: 7.0,
            explicit: None,
            alternative: false,
            base: 1000.0,
            units_exponent: None,
            left_format: None,
            markup: false,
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
            markup: false,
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

    /// The trimmed labels of a range rounded from data of this `extent`.
    fn rounded_labels(min: f64, max: f64, extent: f64, height: f64, base: f64) -> Vec<String> {
        let axis = YAxis {
            extent,
            base,
            ..axis(min, max, height)
        };
        labels_of(&axis)
            .iter()
            .map(|label| label.trim().to_owned())
            .collect()
    }

    #[test]
    fn labels_follow_the_unrounded_extent() {
        // SV-143: data up to 999 give the range 0..1000, written in units
        // (`1000`), not in thousands (`1.0 k`); data up to 1000 give the
        // latter.
        assert_eq!(
            rounded_labels(0.0, 1000.0, 999.0, 100.0, 1000.0),
            ["0", "200", "400", "600", "800", "1000"]
        );
        assert_eq!(
            rounded_labels(0.0, 1000.0, 1000.0, 100.0, 1000.0),
            ["0.0", "0.2 k", "0.4 k", "0.6 k", "0.8 k", "1.0 k"]
        );
        assert_eq!(
            rounded_labels(-1000.0, 500.0, 999.0, 100.0, 1000.0)[..2],
            ["-1000", "-500"]
        );
        // The tenths of the unit follow it too: 5 pixels is 50000 over
        // 0..1e6, and 50000 is no tenth of a million.
        let lines = |extent| {
            let axis = YAxis {
                extent,
                ..axis(0.0, 1e6, 100.0)
            };
            y_grid(&axis).unwrap().lines.len()
        };
        assert_eq!(lines(999_000.0), 21);
        assert_eq!(lines(1e6), 11);
    }

    #[test]
    fn steps_of_other_bases_count_in_units_of_the_base() {
        // SV-143: over 0..0.48828125 (0.4 rounded in base 1024) the lines
        // are 50/1024 apart and the labels write multiples of 1/1024.
        let base = 1024.0;
        assert_eq!(
            rounded_labels(0.0, 0.488_281_25, 0.4, 100.0, base),
            ["0", "100 m", "200 m", "300 m", "400 m", "500 m"]
        );
        let axis = YAxis {
            extent: 0.4,
            base,
            ..axis(0.0, 0.488_281_25, 100.0)
        };
        let grid = y_grid(&axis).unwrap();
        assert!((grid.step - 50.0 / 1024.0).abs() < 1e-15);
        assert_eq!(grid.lines.len(), 11);
    }

    #[test]
    fn a_step_just_short_of_five_pixels_is_not_drawn() {
        // SV-102: over 0..0.001 at 50 pixels the step 1e-4 is exactly 5
        // pixels, but counted in micro units (data up to 0.000908) the
        // pixels fall just short and the lines are 2e-4 apart; counted in
        // milli units (a limit of 0.001) they are 1e-4 apart.
        let lines = |extent| {
            let axis = YAxis {
                extent,
                ..axis(0.0, 1000.0 * 1000_f64.powf(-2.0), 50.0)
            };
            y_grid(&axis).unwrap().lines.len()
        };
        assert_eq!(lines(0.000_908), 6);
        assert_eq!(lines(0.001), 11);
    }

    #[test]
    fn labels_need_a_decimal_when_their_step_is_below_a_unit() {
        // SV-144: the label step in units below 1, or the line after the
        // last one inside the range (counted down for a range below 0)
        // below 10 units.
        assert_eq!(
            rounded_labels(-600.0, -5.0, 5.0, 100.0, 1000.0)[0],
            "-600.0"
        );
        assert_eq!(rounded_labels(-600.0, 0.0, 600.0, 100.0, 1000.0)[0], "-600");
        assert_eq!(
            rounded_labels(14.0, 14.5, 14.5, 100.0, 1000.0),
            ["14.0", "14.1", "14.2", "14.3", "14.4", "14.5"]
        );
        assert_eq!(
            rounded_labels(50_000.0, 53_000.0, 53_000.0, 200.0, 1000.0)[..2],
            ["50.0 k", "50.5 k"]
        );
        // A label step of exactly a unit has none.
        assert_eq!(
            rounded_labels(100.0, 105.0, 105.0, 200.0, 1000.0),
            ["100", "101", "102", "103", "104", "105"]
        );
    }

    #[test]
    fn labels_are_closer_by_a_pixel_when_the_tenths_rule_halves_the_lines() {
        // SV-102: 0..1.1535e6 at 150 pixels has a label for each remaining
        // line (13.0 pixels apart), one a pixel further out for every second.
        let labelled = |max: f64| {
            labels_of(&YAxis {
                extent: max,
                ..axis(0.0, max, 150.0)
            })
            .len()
        };
        assert_eq!(labelled(1_153_000.0), 12);
        assert_eq!(labelled(1_154_000.0), 6);
    }

    #[test]
    fn left_axis_format_writes_the_value_in_units() {
        // SV-144: the automatic grid and the alternative one both divide
        // the value by the unit of its magnitude before the format.
        for alternative in [false, true] {
            let axis = YAxis {
                alternative,
                left_format: Some("%.2lf"),
                extent: 5000.0,
                ..axis(0.0, 5000.0, 100.0)
            };
            let labels = labels_of(&axis);
            assert_eq!(labels.first().map(String::as_str), Some("0.00"));
            assert_eq!(labels.last().map(String::as_str), Some("5.00"));
        }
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
    fn grids_near_the_largest_double_end() {
        // Half a pixel beyond these ranges overflows; the walk must still
        // be short (it once ran over every i64).
        for (min, max) in [(0.0, 1.79e308), (1.0, 1.79e308), (-1.79e308, 20.0)] {
            if let Some(grid) = y_grid(&axis(min, max, 100.0)) {
                assert!(
                    grid.lines.len() <= 2 * usize::from(u16::MAX),
                    "{min}..{max}"
                );
            }
        }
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
    fn only_whole_tenths_of_the_si_unit_are_drawn() {
        // SV-102: 1.00..1.05 and 1000..1050 draw the line 1.0 alone; 100..105
        // keeps its half-unit lines.
        for (min, max) in [(1.0, 1.05), (1000.0, 1050.0)] {
            let grid = y_grid(&axis(min, max, 60.0)).unwrap();
            assert_eq!(grid.lines.len(), 1, "{min}..{max}");
        }
        assert_eq!(y_grid(&axis(100.0, 105.0, 60.0)).unwrap().lines.len(), 11);
        // Lines are counted, not compared by value: over 0.9999993..1.0000013
        // at 600 px the step is 2e-8, so neighbouring lines miss a whole
        // tenth by only 2e-7 tenths, and only the line 1.0 is kept, as
        // RRDtool keeps it.
        let lines = y_grid(&axis(0.9999993, 1.0000013, 600.0)).unwrap().lines;
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].at, 1.0);
        // The SI magnitude decides, not `--units-exponent`.
        let raw_units = YAxis {
            units_exponent: Some(0),
            ..axis(1000.0, 1050.0, 60.0)
        };
        assert_eq!(y_grid(&raw_units).unwrap().lines.len(), 1);
        // 2.43..2.56 labels 2.5 and draws nothing else.
        assert_eq!(labels(2.43, 2.56, 60.0), [" 2.5"]);
    }

    #[test]
    fn a_single_label_gets_the_highest_line_inside() {
        // SV-102: 0 is the only multiple of 100 in -70..61; 60 lies inside.
        assert_eq!(labels(-70.0, 61.0, 60.0), ["   0", "  60"]);
        // A labelled line half a pixel below the bottom counts.
        assert_eq!(labels(-999.0, -869.0, 60.0), ["-1000.0", "-900.0"]);
        // SV-81: a line at the top edge is a rounding error above it on
        // aarch64 and on it on x86_64.
        let fused = cfg!(target_arch = "aarch64");
        let top = labels(-70.0, 60.0, 60.0);
        assert_eq!(
            top,
            if fused {
                ["   0", "  40"]
            } else {
                ["   0", "  60"]
            }
        );
        let edge = labels(1.2, 20.0, 60.0);
        if fused {
            assert_eq!(edge, ["  10", "  18", "  20"]);
        } else {
            assert_eq!(edge, ["  10", "  20"]);
        }
        // The row is measured from the bottom of the graph where it lies:
        // under a title the top edge of 354e6..370e6 is inside again.
        let titled = YAxis {
            top: 28.0,
            ..axis(354e6, 370e6, 60.0)
        };
        assert_eq!(labels_of(&titled), [" 360 M", " 370 M"]);
        assert_eq!(labels(354e6, 370e6, 60.0).len(), if fused { 3 } else { 2 });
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
    fn marked_up_labels_are_cut_at_99_characters() {
        let marked = |format| YAxis {
            left_format: Some(format),
            markup: true,
            ..alternative(0.0, 1.0)
        };
        // Markup that is longer than a plain label may be is kept whole.
        let span = "<span size=\"x-large\">%.1lf</span>";
        assert_eq!(
            labels_of(&marked(span)),
            [
                "<span size=\"x-large\">0.0</span>",
                "<span size=\"x-large\">1.0</span>"
            ]
        );
        // Up to the 99th character, which may split a tag.
        let long = format!("<b>{}%.1lf</b>", "a".repeat(100));
        let cut = labels_of(&marked(&long));
        assert_eq!(cut[0].chars().count(), 99);
        assert!(cut[0].starts_with("<b>aaa") && !cut[0].contains("</b>"));
        let plain = YAxis {
            markup: false,
            ..marked(&long)
        };
        assert_eq!(labels_of(&plain)[0].chars().count(), 29);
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
        // The width counts the digits of the rounded range, not of the
        // extent that gives the unit.
        let small = YAxis {
            extent: 1e-5,
            ..alternative(0.0, 1.2e-4)
        };
        assert_eq!(labels_of(&small), ["   0  ", " 100 u"]);
        // SV-143: the unit follows the extent, not the rounded range.
        let below = YAxis {
            extent: 999.0,
            ..alternative(0.0, 1200.0)
        };
        assert_eq!(
            labels_of(&below),
            [
                "    0", "  200", "  400", "  600", "  800", " 1000", " 1200"
            ]
        );
        // SV-115: `--base 1024` counts in its own powers.
        let binary = YAxis {
            base: 1024.0,
            extent: 3000.0,
            ..alternative(0.0, 3072.0)
        };
        assert_eq!(labels_of(&binary), [" 0  ", " 1 k", " 2 k", " 3 k"]);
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

    fn log_axis(min: f64, max: f64, height: f64) -> LogAxis {
        LogAxis {
            min,
            max,
            height,
            si: false,
        }
    }

    /// The values of the logarithmic grid in drawing order.
    fn log_values(min: f64, max: f64, height: f64) -> Vec<f64> {
        log_grid(&log_axis(min, max, height))
            .unwrap()
            .into_iter()
            .map(|line| line.at)
            .collect()
    }

    fn log_majors(min: f64, max: f64, height: f64) -> Vec<f64> {
        log_grid(&log_axis(min, max, height))
            .unwrap()
            .into_iter()
            .filter(|line| line.major)
            .map(|line| line.at)
            .collect()
    }

    #[test]
    fn log_rows_follow_the_bisected_boundaries() {
        let every = |per_decade: f64| match LogRow::of(per_decade).unwrap() {
            LogRow::Mantissas { major, .. } => -(major.len() as i32),
            LogRow::Decades { every } => every,
        };
        // SV-119: rows A to E by their major mantissas, F by its step.
        for (per_decade, row) in [
            (349.67, -9),
            (348.0, -5),
            (165.11, -5),
            (165.09, -4),
            (103.3, -4),
            (103.28, -2),
            (53.1509, -2),
            (53.1507, -1),
            (24.0, -1),
            (23.99, 3),
            (8.0, 3),
            (7.99, 6),
            (4.0, 6),
            (3.99, 9),
            (2.67, 9),
            (2.66, 12),
            (2.0, 12),
            (1.99, 15),
            (1.6, 15),
            (1.34, 18),
            (0.5, 48),
            (0.49, 51),
        ] {
            assert_eq!(every(per_decade), row, "{per_decade}");
        }
        // Steps beyond any finite range are refused, not overflowed.
        assert_eq!(LogRow::of(1e-300), None);
        assert_eq!(LogRow::of(f64::MIN_POSITIVE), None);
    }

    #[test]
    fn log_lines_come_major_by_major() {
        // SV-121: 1..1e6 at 60 px; the line 1e6 on the top is not drawn.
        let grid = log_grid(&log_axis(1.0, 1e6, 60.0)).unwrap();
        let order: Vec<(f64, Option<&str>)> = grid
            .iter()
            .map(|line| (line.at, line.label.as_deref()))
            .collect();
        assert_eq!(
            order,
            [
                (1.0, Some("1e+00")),
                (1000.0, Some("1e+03")),
                (10.0, None),
                (100.0, None),
                (1e4, None),
                (1e5, None),
            ]
        );
        // Row D at 400 px.
        assert_eq!(
            log_values(1.0, 1e6, 400.0)[..11],
            [1.0, 5.0, 2.0, 3.0, 4.0, 10.0, 6.0, 7.0, 8.0, 9.0, 50.0]
        );
    }

    #[test]
    fn log_majors_depend_on_the_lower_end() {
        // SV-120.
        assert_eq!(log_majors(100.0, 1e8, 60.0), [1e4, 1e7]);
        assert_eq!(log_majors(3.0, 3e6, 60.0), [1e2, 1e5]);
        assert_eq!(log_majors(1e-8, 1e-2, 60.0), [1e-6, 1e-3]);
        assert_eq!(log_majors(10.0, 1e13, 60.0), [1e2, 1e8]);
        assert_eq!(log_majors(1.0, 1e30, 60.0), [1.0, 1e12, 1e24]);
    }

    #[test]
    fn log_walks_end_at_a_repeated_single_precision_major() {
        // SV-120: past the single range every power of ten is the same
        // single, so the walk ends at the second major line it reaches,
        // keeping the minor lines below it.
        assert_eq!(log_values(1e40, 1e46, 600.0), [1e40, 2e40, 3e40, 4e40]);
        let tens = log_values(1.0, 1e60, 600.0);
        assert_eq!(tens.iter().copied().fold(0.0, f64::max), 1e41);
        assert_eq!(log_majors(1.0, 1e60, 600.0).last(), Some(&1e39));
        // Below the smallest single step: 1e-50 and 5e-50 are both 0.
        assert_eq!(log_majors(1e-50, 1e-44, 600.0), [1e-50]);
        // Four single steps apart (1e-45 and 5e-45) still count as equal.
        assert_eq!(log_majors(1e-45, 1e-39, 600.0), [1e-45]);
        // Ordinary ranges are not cut.
        assert_eq!(log_majors(1e-44, 1e-38, 600.0).len(), 12);
    }

    #[test]
    fn log_lines_stay_inside_the_graph() {
        // SV-120: half a pixel below the top is the limit, the lower end
        // itself is drawn.
        assert!(!log_values(1.0, 1.1e6, 60.0).contains(&1e6));
        assert!(log_values(1.0, 1.2e6, 60.0).contains(&1e6));
        assert!(!log_values(2.0001, 1000.0, 120.0).contains(&2.0));
        assert!(log_values(1.0, 2070.0, 120.0).contains(&2000.0));
        assert_eq!(
            log_values(2.0, 9.0, 60.0),
            [5.0, 2.0, 3.0, 4.0, 6.0, 7.0, 8.0]
        );
        assert!(log_values(1.1, 1.9, 60.0).is_empty());
        assert_eq!(log_majors(7.0, 13.0, 60.0), [8.0, 10.0]);
    }

    #[test]
    fn log_labels_follow_the_probes() {
        assert_eq!(log_label(1e103, false), "1e+103");
        assert_eq!(log_label(0.05, false), "5e-02");
        // SV-121 under `--units=si`.
        for (value, text) in [
            (1.0, "  1  "),
            (5.0, "  5  "),
            (10.0, " 10  "),
            (1000.0, "  1 k"),
            (1e5, "100 k"),
            (1e24, "  1 Y"),
            (1e27, "  1 ?"),
            (1e-30, "  1 ?"),
            (0.5, "500 m"),
        ] {
            assert_eq!(log_label(value, true), text, "{value}");
        }
    }

    #[test]
    fn log_right_labels_follow_the_probes() {
        let label = |scale: f64, shift: f64, value: f64, si: bool| {
            right(scale, shift).logarithmic_label(value, si)
        };
        // SV-123.
        assert_eq!(label(2.0, 0.0, 1.0, false), "2e+00");
        assert_eq!(label(2.0, 0.0, 1000.0, false), "2e+03");
        assert_eq!(label(-1.0, 5.0, 1.0, false), "4e+00");
        assert_eq!(label(-1.0, 5.0, 1000.0, false), "-1e+03");
        assert_eq!(label(1000.0, 0.0, 1.0, true), "   1 k");
        assert_eq!(label(1000.0, 0.0, 1000.0, true), "   1 M");
        assert_eq!(label(1.0, -1.0, 1.0, true), "   0  ");
        assert_eq!(label(1.0, -1.0, 1000.0, true), " 999  ");
        assert_eq!(label(0.9999, 0.0, 1.0, true), "1000 m");
        assert_eq!(label(0.9999, 0.0, 1000.0, true), "1000  ");
        assert_eq!(label(-2.5, 0.0, 1.0, true), "  -2  ");
        assert_eq!(label(-2.5, 0.0, 1000.0, true), "  -2 k");
        assert_eq!(label(1e30, 0.0, 1.0, true), "   1 ?");
        // SV-123: the right prefixes stop at `a` and `E` (SV-107), while
        // the left ones go on to `y` and `Y`.
        assert_eq!(label(1.0, 0.0, 1e-22, true), " 100 ?");
        assert_eq!(label(1.0, 0.0, 1e-18, true), "   1 a");
        assert_eq!(label(1.0, 0.0, 1e18, true), "   1 E");
        assert_eq!(label(1.0, 0.0, 1e21, true), "   1 ?");
        assert_eq!(label(-1.0, 0.0, 1e-19, true), "-100 ?");
        assert_eq!(log_label(1e-22, true), "100 y");
        // The format wins, also under `--units=si`; formatter and range are
        // ignored.
        let formatted = RightAxis {
            format: Some("%.2lf"),
            markup: false,
            formatter: AxisFormatter::Duration,
            range: (Some(0.0), Some(10.0)),
            ..right(1.0, 0.0)
        };
        assert_eq!(formatted.logarithmic_label(1000.0, true), "1000.00");
        let timestamp = RightAxis {
            formatter: AxisFormatter::Timestamp,
            ..right(1000.0, 0.0)
        };
        assert_eq!(timestamp.logarithmic_label(1.0, false), "1e+03");
        // Values beyond the double range give text, not a panic.
        for (scale, shift) in [(1e308, 1e308), (f64::NAN, 0.0), (-f64::MAX, -f64::MAX)] {
            for si in [false, true] {
                let text = right(scale, shift).logarithmic_label(1e6, si);
                assert!(text.chars().count() <= 29, "{scale} {shift}: {text:?}");
            }
        }
    }

    #[test]
    fn log_grids_of_extreme_ranges_are_bounded() {
        let ranges = [
            (1e-300, 1e300),
            (5e-324, f64::MAX),
            (f64::MIN_POSITIVE, 1e-300),
            (1e-320, 1e-310),
            (1.0, 1.0 + f64::EPSILON),
            (1e300, f64::MAX),
            (1.0, 1e100),
        ];
        let mut grids = 0;
        for (min, max) in ranges {
            for height in [1.0, 3.0, 60.0, 1e4, 1e7] {
                // Every one of these ranges has a scale; heights below a
                // pixel per decade still draw no more than a few lines.
                let lines = log_grid(&LogAxis {
                    si: height > 100.0,
                    ..log_axis(min, max, height)
                })
                .unwrap_or_else(|| panic!("{min}..{max} at {height}: no grid"));
                grids += usize::from(!lines.is_empty());
                assert!(lines.len() < 10_000, "{min}..{max} at {height}");
                for line in &lines {
                    assert!(line.at.is_finite() && line.at >= min, "{min}..{max}");
                    let offset = LogScale::new(min, max, height).unwrap().offset(line.at);
                    assert!((0.0..=height).contains(&offset), "{min}..{max} {offset}");
                    assert_eq!(line.label.is_some(), line.major);
                    assert!(line.label.iter().all(|text| text.chars().count() <= 29));
                }
            }
        }
        // Most of the 35 grids draw lines; the 1 px ones may draw none.
        assert!(grids >= 29, "only {grids} grids draw lines");
        // Ranges with no logarithmic scale have no grid.
        for (min, max, height) in [
            (0.0, 1.0, 60.0),
            (-1.0, 1.0, 60.0),
            (1.0, 1.0, 60.0),
            (2.0, 1.0, 60.0),
            (1.0, f64::INFINITY, 60.0),
            (1.0, f64::NAN, 60.0),
            (f64::NAN, 1.0, 60.0),
            (1.0, 10.0, 0.0),
            (1.0, 10.0, -5.0),
            (1.0, 10.0, f64::NAN),
            (1.0, 10.0, f64::INFINITY),
        ] {
            assert!(
                log_grid(&log_axis(min, max, height)).is_none(),
                "{min}..{max} {height}"
            );
        }
    }

    fn x_axis(start: i64, end: i64, width: i64) -> XAxis<'static> {
        XAxis {
            start,
            end,
            width,
            spec: None,
            week_format: None,
            utc: true,
        }
    }

    fn x_spec(minor: Step, major: Step, label: Step, precision: i64, format: &str) -> XSpec {
        XSpec {
            minor,
            major,
            label,
            precision,
            format: format.to_owned(),
        }
    }

    #[test]
    fn x_grid_of_twenty_minutes_on_120_pixels() {
        let grid = x_grid(&x_axis(1_000_000_000, 1_000_001_200, 120));
        assert_eq!(grid.major, [1_000_000_800]);
        assert_eq!(grid.minor, [1_000_000_200, 1_000_000_500, 1_000_001_100]);
        assert_eq!(grid.labels, [(1_000_000_800.0, "02:00".to_owned())]);
    }

    #[test]
    fn automatic_rows_follow_seconds_per_pixel_and_span() {
        let row = |span: i64, width: i64| {
            let spec = automatic(span, width, Some("W%U"));
            (
                spec.minor,
                spec.major,
                spec.label,
                spec.precision,
                spec.format,
            )
        };
        use Unit::{Day, Hour, Minute, Month, Second, Week};
        let clock = || "%H:%M:%S".to_owned();
        assert_eq!(
            row(14, 1000),
            ((Second, 1), (Second, 5), (Second, 1), 0, clock())
        );
        assert_eq!(
            row(15, 1000),
            ((Second, 1), (Second, 5), (Second, 5), 0, clock())
        );
        // The same 100 seconds per pixel, below and from a day's span.
        assert_eq!(
            row(40_000, 400),
            ((Minute, 30), (Hour, 1), (Hour, 2), 0, "%H:%M".to_owned())
        );
        assert_eq!(
            row(100_000, 1000),
            ((Minute, 30), (Hour, 1), (Hour, 3), 0, "%a %H:%M".to_owned())
        );
        assert_eq!(
            row(5000 * 400, 400),
            ((Day, 1), (Week, 1), (Week, 1), WEEK, "W%U".to_owned())
        );
        assert_eq!(
            row(63_072 * 500, 500),
            ((Week, 1), (Month, 1), (Month, 2), MONTH, "%b %Y".to_owned())
        );
        assert_eq!(
            row(i64::from(i32::MAX), 10),
            ((Month, 6), (Month, 12), (Month, 24), YEAR, "'%y".to_owned())
        );
    }

    #[test]
    fn months_and_years_step_through_the_calendar() {
        // From Sunday 9 September 2001 01:46:40 UTC for three years.
        let (start, end) = (1_000_000_000, 1_094_608_000);
        let calendar = Calendar { utc: true };
        let date = |time: i64| {
            let tm = calendar.fields(time).unwrap();
            (tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour)
        };
        let dates = |step| -> Vec<_> {
            calendar
                .times(step, start, end, false)
                .into_iter()
                .map(date)
                .collect()
        };
        // Months are cut down within the first year, then counted on.
        assert_eq!(
            dates((Unit::Month, 5)),
            [
                (2001, 11, 1, 0),
                (2002, 4, 1, 0),
                (2002, 9, 1, 0),
                (2003, 2, 1, 0),
                (2003, 7, 1, 0),
                (2003, 12, 1, 0),
                (2004, 5, 1, 0)
            ]
        );
        assert_eq!(dates((Unit::Year, 3)), [(2004, 1, 1, 0)]);
        assert_eq!(dates((Unit::Year, 1)).len(), 3);
        // Days start at the first day, weeks on its Sunday.
        assert_eq!(
            calendar.times((Unit::Day, 3), start, start + 7 * DAY, false),
            [start - 6400 + 3 * DAY, start - 6400 + 6 * DAY]
        );
        assert_eq!(
            calendar.times((Unit::Week, 1), start + DAY, start + 15 * DAY, false),
            [start - 6400 + WEEK, start - 6400 + 2 * WEEK]
        );
    }

    #[test]
    fn steps_that_cannot_advance_draw_nothing() {
        let calendar = Calendar { utc: true };
        let (start, end) = (1_000_000_000, 1_000_000_180);
        for count in [0, -1, i32::MIN] {
            assert!(
                calendar
                    .times((Unit::Minute, count), start, end, true)
                    .is_empty()
            );
        }
        for unit in [Unit::Second, Unit::Week, Unit::Month, Unit::Year] {
            assert!(calendar.times((unit, i32::MAX), start, end, false).len() <= 1);
        }
        assert!(
            calendar
                .times((Unit::Minute, 1), i64::MAX - 5, i64::MAX, true)
                .is_empty()
        );
    }

    #[test]
    fn labels_are_centred_half_their_precision_on() {
        let step = (Unit::Minute, 1);
        let labels = |precision| {
            let spec = x_spec(step, step, step, precision, "%M.%S");
            let axis = XAxis {
                spec: Some(&spec),
                ..x_axis(1_000_000_020, 1_000_000_140, 300)
            };
            let grid = x_grid(&axis);
            assert_eq!(grid.major, [1_000_000_020, 1_000_000_080]);
            assert!(grid.minor.is_empty());
            grid.labels
                .into_iter()
                .map(|(_, text)| text)
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(0), ["47.00", "48.00", "49.00"]);
        // Half of an odd precision is cut towards zero.
        for precision in [60, 61, -60, -61] {
            assert_eq!(labels(precision), ["47.30", "48.30"], "{precision}");
        }
        assert!(labels(i64::MAX).is_empty());
        assert!(labels(i64::MIN).is_empty());
    }
}
