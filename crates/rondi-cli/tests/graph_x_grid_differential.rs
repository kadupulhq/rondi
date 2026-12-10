#![cfg(unix)]
//! Differential tests for the x grid of SVG graphs against pinned RRDtool
//! 1.11.0 (`docs/compatibility/graph-svg.md` SV-100, SV-101 and SV-139):
//! every row of the automatic grid, `--week-fmt`, `--utc`, `--x-grid`
//! specs, and the pixel column of a time. Each graph is compared by the
//! lines it strokes and by the glyphs of its labels.

#[macro_use]
mod common;

use common::Sides;

/// Wednesday 12 September 2001 13:06:40 UTC: no minute, hour, day, week,
/// month or year starts here.
const START: i64 = 1_000_300_000;

const NEW_YORK: &str = "America/New_York";
const LORD_HOWE: &str = "Australia/Lord_Howe";

fn sides() -> Option<Sides> {
    Sides::new(
        &[&[
            "create",
            "m.rrd",
            "--start",
            "999999940",
            "--step",
            "60",
            "DS:ab:GAUGE:120:U:U",
            "RRA:AVERAGE:0.5:1:10",
        ]],
        &[],
    )
}

/// What an SVG document draws, in document order: the path of every
/// stroke, and the number within its font and the position of every
/// glyph.
fn drawn(document: &str) -> Vec<String> {
    let attribute = |element: &str, name: &str| {
        let value = element.split_once(&format!(" {name}=\""))?.1;
        Some(value.split_once('"')?.0.to_owned())
    };
    document
        .lines()
        .filter_map(|line| {
            if line.starts_with("<path fill=\"none\"") {
                attribute(line, "d")
            } else if let Some(glyph) = line.strip_prefix("<use xlink:href=\"#glyph-") {
                let id = glyph.split_once('"')?.0;
                Some(format!(
                    "{id} {} {}",
                    attribute(line, "x")?,
                    attribute(line, "y")?
                ))
            } else {
                None
            }
        })
        .collect()
}

/// Asserts that RRDtool and Rondi draw the same graph of `span` seconds
/// from [`START`] on `width` pixels in the time zone `zone`.
fn assert_same_grid(sides: &Sides, zone: &str, span: i64, width: i64, args: &[&str]) {
    assert_same_graph(sides, zone, (START, START + span), width, args);
}

fn assert_same_graph(sides: &Sides, zone: &str, range: (i64, i64), width: i64, args: &[&str]) {
    assert_same_in(sides, &[("TZ", zone)], range, width, args);
}

/// Asserts that both draw the same graph in the environment `env`.
fn assert_same_in(
    sides: &Sides,
    env: &[(&str, &str)],
    (start, end): (i64, i64),
    width: i64,
    args: &[&str],
) {
    let (start, end, width) = (start.to_string(), end.to_string(), width.to_string());
    let mut command = vec![
        "graph",
        "-",
        "--imgformat",
        "SVG",
        "--start",
        &start,
        "--end",
        &end,
        "--width",
        &width,
        "--height",
        "60",
        "--y-grid",
        "none",
        "DEF:x=m.rrd:ab:AVERAGE",
        "LINE1:x#f00",
    ];
    command.extend_from_slice(args);
    let (up, ro) = sides.both(&command, env);
    let case = format!("{env:?} {start}..{end} on {width} px {args:?}");
    assert_eq!(up.status, Some(0), "{case}: {}", up.stderr);
    assert_eq!(ro.status, up.status, "{case}: {}", ro.stderr);
    let (up, ro) = (drawn(&up.stdout), drawn(&ro.stdout));
    assert!(!up.is_empty(), "{case}");
    assert_eq!(ro, up, "{case}");
}

/// A span for each row of the automatic grid on 400 pixels, in the order
/// of the table of SV-101.
const ROW_SPANS: &[i64] = &[
    5,
    10,
    40,
    100,
    200,
    300,
    500,
    1000,
    2500,
    5000,
    16_000,
    30_000,
    60_000,
    100_000,
    180_000,
    320_000,
    600_000,
    800_000,
    1_200_000,
    2_000_000,
    6_000_000,
    8_000_000,
    10_000_000,
    14_000_000,
    18_000_000,
    24_000_000,
    32_000_000,
    36_000_000,
    40_000_000,
    50_000_000,
    54_000_000,
    60_000_000,
    100_000_000,
    200_000_000,
    400_000_000,
    1_000_000_000,
];

#[test]
fn every_automatic_row_matches() {
    let Some(sides) = sides() else { return };
    for &span in ROW_SPANS {
        assert_same_grid(&sides, "UTC", span, 400, &[]);
    }
    // The row for a span of a day or more at 60 to 140 seconds per pixel,
    // and the row below it just under a day.
    assert_same_grid(&sides, "UTC", 100_000, 1000, &[]);
    assert_same_grid(&sides, "UTC", 86_400, 900, &[]);
    assert_same_grid(&sides, "UTC", 86_399, 900, &[]);
}

#[test]
fn automatic_rows_follow_the_clock_changes_of_a_zone() {
    let Some(sides) = sides() else { return };
    // From 30000 seconds on these graphs cross a change of the clock, or
    // many of them.
    for &span in ROW_SPANS.iter().filter(|&&span| span >= 30_000) {
        assert_same_grid(&sides, NEW_YORK, span, 400, &[]);
    }
    // The half-hour change of Lord Howe Island, and a zone 3:30 and one
    // 5:30 from UTC.
    for zone in [LORD_HOWE, "America/St_Johns", "Asia/Kolkata"] {
        for span in [100_000, 2_000_000, 24_000_000, 100_000_000] {
            assert_same_grid(&sides, zone, span, 733, &[]);
        }
    }
    // Samoa had no 30 December 2011: only that day's line is missing.
    for args in [&[][..], &["--x-grid", "DAY:1:DAY:2:DAY:3:0:%d"]] {
        assert_same_graph(
            &sides,
            "Pacific/Apia",
            (1_325_145_600, 1_327_145_600),
            400,
            args,
        );
    }
    // Hour and minute steps across such a day end after 4 and 122 times
    // in a row that do not exist; shorter runs are passed over.
    let across = (1_325_231_999, 1_325_431_999);
    for (zone, range, spec) in [
        ("Pacific/Apia", across, "HOUR:6:YEAR:100:YEAR:100:0:x"),
        ("Pacific/Apia", across, "HOUR:7:YEAR:100:YEAR:100:0:x"),
        (
            "Pacific/Apia",
            (1_325_066_400, 1_325_431_999),
            "HOUR:7:YEAR:100:YEAR:100:0:x",
        ),
        ("Pacific/Apia", across, "HOUR:1:YEAR:100:YEAR:100:0:x"),
        (
            "Pacific/Apia",
            (1_325_231_999, 1_325_251_999),
            "MINUTE:11:YEAR:100:YEAR:100:0:x",
        ),
        (
            "Pacific/Apia",
            (1_325_231_999, 1_325_251_999),
            "MINUTE:12:YEAR:100:YEAR:100:0:x",
        ),
        ("Pacific/Apia", across, "YEAR:100:YEAR:100:HOUR:6:0:%H"),
        // A major step that ends so ends the minor lines after it.
        ("Pacific/Apia", across, "MINUTE:30:HOUR:1:YEAR:100:0:x"),
        ("Pacific/Apia", across, "MINUTE:30:HOUR:8:YEAR:100:0:x"),
        ("Pacific/Apia", across, "MINUTE:20:HOUR:1:HOUR:8:0:%H"),
        ("Pacific/Apia", across, "MINUTE:10:MINUTE:30:YEAR:100:0:x"),
        ("Pacific/Apia", across, "HOUR:1:MINUTE:30:HOUR:1:0:%H"),
        (
            "Pacific/Kiritimati",
            (788_860_799, 789_060_799),
            "HOUR:6:YEAR:100:YEAR:100:0:x",
        ),
    ] {
        assert_same_graph(&sides, zone, range, 1200, &["--x-grid", spec]);
    }
    // The automatic grid across the skipped days.
    for (zone, range) in [
        ("Pacific/Kwajalein", (745_900_918, 746_014_101)),
        ("Pacific/Apia", (1_325_166_092, 1_325_238_092)),
        ("Pacific/Kiritimati", (788_848_274, 788_945_474)),
        ("Pacific/Kiritimati", (788_859_097, 788_952_697)),
        ("Pacific/Apia", (1_325_229_560, 1_325_452_677)),
        ("Pacific/Apia", (1_325_217_501, 1_325_509_411)),
    ] {
        assert_same_graph(&sides, zone, range, 1200, &[]);
    }
    // `--utc` counts in UTC whatever the zone.
    for span in [100_000, 2_000_000, 24_000_000] {
        assert_same_grid(&sides, NEW_YORK, span, 400, &["--utc"]);
    }
}

#[test]
fn week_format_replaces_the_format_of_the_week_row() {
    let Some(sides) = sides() else { return };
    let week = 2_000_000;
    for format in ["W%U", "", "%Y w%V"] {
        assert_same_grid(&sides, "UTC", week, 400, &["--week-fmt", format]);
    }
    assert_same_grid(
        &sides,
        "UTC",
        week,
        400,
        &["--week-fmt", "a", "--week-fmt", "%U."],
    );
    // Other rows and `--x-grid` specs keep their own format.
    assert_same_grid(&sides, "UTC", 320_000, 400, &["--week-fmt", "W%U"]);
    assert_same_grid(&sides, "UTC", 8_000_000, 400, &["--week-fmt", "W%U"]);
    assert_same_grid(
        &sides,
        "UTC",
        week,
        400,
        &[
            "--week-fmt",
            "W%U",
            "--x-grid",
            "DAY:1:WEEK:1:WEEK:1:604800:Week %V",
        ],
    );
}

#[test]
fn x_grid_specs_match() {
    let Some(sides) = sides() else { return };
    const YEAR: i64 = 365 * 86_400;
    let cases: &[(&str, i64, i64, &str)] = &[
        // Each unit, with steps that divide its parent unit and steps that
        // do not.
        ("UTC", 180, 300, "SECOND:7:SECOND:25:SECOND:45:0:%H.%M.%S"),
        ("UTC", 30_000, 1200, "MINUTE:45:HOUR:5:HOUR:7:3600:%d %H.%M"),
        ("UTC", 3_000_000, 1200, "DAY:3:DAY:5:DAY:7:86400:%m-%d %H"),
        ("UTC", 10_000_000, 1200, "WEEK:1:WEEK:2:WEEK:3:0:%m-%d %H"),
        ("UTC", 3 * YEAR, 1200, "MONTH:1:MONTH:3:MONTH:6:0:%Y-%m-%d"),
        ("UTC", 3 * YEAR, 1200, "MONTH:2:MONTH:5:MONTH:7:0:%Y-%m-%d"),
        (
            "UTC",
            3 * YEAR,
            1200,
            "MONTH:4:MONTH:9:MONTH:11:2592000:%Y-%m-%d",
        ),
        ("UTC", 3 * YEAR, 1200, "MONTH:13:MONTH:14:MONTH:25:0:%Y-%m"),
        ("UTC", 30 * YEAR, 1200, "YEAR:1:YEAR:3:YEAR:7:0:%Y-%m-%d"),
        ("UTC", 30 * YEAR, 1200, "YEAR:2:YEAR:5:YEAR:10:0:%Y"),
        ("UTC", 3 * YEAR, 733, "WEEK:5:MONTH:1:YEAR:1:31536000:%Y"),
        // Months, years, weeks and days after a change of the clock.
        (
            NEW_YORK,
            3 * YEAR,
            1200,
            "MONTH:1:MONTH:3:MONTH:6:0:%m-%d %H",
        ),
        (NEW_YORK, 30 * YEAR, 1200, "YEAR:1:YEAR:3:YEAR:7:0:%m-%d %H"),
        (NEW_YORK, 10_000_000, 1200, "DAY:1:WEEK:1:WEEK:3:0:%m-%d %H"),
        (LORD_HOWE, 10_000_000, 1200, "DAY:2:WEEK:1:DAY:5:0:%d %H.%M"),
        (
            LORD_HOWE,
            3 * YEAR,
            1200,
            "MONTH:1:MONTH:3:MONTH:6:0:%d %H.%M",
        ),
        // The label precision: negative, odd, and wider than 32 bits.
        ("UTC", 180, 300, "MINUTE:1:MINUTE:1:MINUTE:1:60:%M.%S"),
        ("UTC", 180, 300, "MINUTE:1:MINUTE:1:MINUTE:1:-60:%M.%S"),
        ("UTC", 180, 300, "MINUTE:1:MINUTE:1:MINUTE:1:61:%M.%S"),
        ("UTC", 180, 300, "MINUTE:1:MINUTE:1:MINUTE:1:-61:%M.%S"),
        (
            "UTC",
            180,
            300,
            "MINUTE:1:MINUTE:1:MINUTE:1:4294967356:%M.%S",
        ),
        ("UTC", 180, 300, "MINUTE:1:MINUTE:1:MINUTE:1:99999999999:%M"),
        (
            "UTC",
            180,
            300,
            "MINUTE:1:MINUTE:1:MINUTE:1:-99999999999:%M",
        ),
        (
            "UTC",
            180,
            300,
            "MINUTE:1:MINUTE:1:MINUTE:1:9223372036854775807:%M",
        ),
        // Steps that wrap around or pass the end at once.
        ("UTC", 180, 300, "MINUTE:4294967297:MINUTE:1:MINUTE:1:0:%M"),
        ("UTC", 180, 300, "SECOND:2147483647:MINUTE:1:MINUTE:1:0:%M"),
        ("UTC", 180, 300, "YEAR:2147483647:MINUTE:1:MINUTE:1:0:%M"),
        ("UTC", 180, 300, "MINUTE:1:MINUTE:1:MONTH:2147483647:0:%M"),
        // A major step whose first time cannot be made: no minor lines.
        ("UTC", 180, 300, "MINUTE:1:YEAR:2147483647:MINUTE:1:0:%M"),
        ("UTC", 180, 300, "MINUTE:1:YEAR:500:MINUTE:1:0:%M"),
        // Many lines on one pixel column.
        ("UTC", 86_400, 300, "SECOND:1:MINUTE:1:HOUR:1:0:%H"),
        // Label texts: empty, a percent sign, the zone.
        ("UTC", 180, 300, "MINUTE:1:MINUTE:1:MINUTE:1:0:"),
        ("UTC", 180, 300, "MINUTE:1:MINUTE:1:MINUTE:1:0:%M %%"),
        (NEW_YORK, 86_400, 600, "HOUR:1:HOUR:3:HOUR:6:0:%H %Z"),
    ];
    for &(zone, span, width, spec) in cases {
        assert_same_grid(&sides, zone, span, width, &["--x-grid", spec]);
    }
    assert_same_grid(
        &sides,
        NEW_YORK,
        86_400,
        600,
        &["--utc", "--x-grid", "HOUR:1:HOUR:3:HOUR:6:0:%H %Z"],
    );
    // The last spec counts; `none` hides the grid for good.
    let first = "MINUTE:1:MINUTE:1:MINUTE:1:0:%M";
    for second in ["MINUTE:1:MINUTE:3:MINUTE:2:0:%S", "none"] {
        assert_same_grid(
            &sides,
            "UTC",
            180,
            300,
            &["--x-grid", first, "--x-grid", second],
        );
    }
    assert_same_grid(
        &sides,
        "UTC",
        180,
        300,
        &["--x-grid", "none", "--x-grid", first],
    );
    // A label of 98 bytes fits its room of 99. What RRDtool draws of a
    // longer one is what the host's C library happens to leave there, and
    // only macOS leaves the same text every time.
    let lengths: &[usize] = if cfg!(target_os = "macos") {
        &[98, 99, 100, 150]
    } else {
        &[98]
    };
    for &length in lengths {
        let spec = format!("MINUTE:1:MINUTE:1:MINUTE:3:0:{}", "A".repeat(length));
        assert_same_grid(&sides, "UTC", 180, 3000, &["--x-grid", &spec]);
    }
}

#[test]
fn a_time_on_the_edge_of_a_pixel_falls_as_in_rrdtool() {
    let Some(sides) = sides() else { return };
    // 140000 seconds at 0.0006 pixels a second are 84 pixels, less a
    // rounding error: the rule is in column 83.
    let start = 1_003_000_000;
    assert_same_graph(
        &sides,
        "UTC",
        (start, start + 2_000_000),
        1200,
        &["VRULE:1003140000#00f"],
    );
    // 11 seconds at 1200/220 pixels a second, and 19 at 500/38, land on
    // their whole pixel.
    let start = 1_483_047_469;
    assert_same_graph(
        &sides,
        "UTC",
        (start, start + 220),
        1200,
        &["VRULE:1483047480#00f", "VRULE:1483047481#0f0"],
    );
    assert_same_graph(&sides, "UTC", (1_000_000_000, 1_000_000_038), 500, &[]);
}

#[test]
fn weeks_begin_on_the_first_weekday_of_the_locale() {
    let Some(sides) = sides() else { return };
    // With glibc a week begins on Monday in `de_DE` and on Sunday in the C
    // locale; elsewhere, and where the locale is not installed, on Sunday.
    // The labels are numbers, which no locale spells.
    for locale in ["de_DE.UTF-8", "C"] {
        for spec in [
            "DAY:1:WEEK:1:WEEK:1:0:%d.%m",
            "WEEK:1:WEEK:2:WEEK:3:86400:%d",
        ] {
            assert_same_in(
                &sides,
                &[("LC_ALL", locale)],
                (START, START + 3_000_000),
                400,
                &["--x-grid", spec],
            );
        }
        assert_same_in(
            &sides,
            &[("LC_ALL", locale)],
            (START, START + 2_000_000),
            400,
            &["--week-fmt", "%d.%m"],
        );
    }
}
