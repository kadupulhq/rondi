#![cfg(unix)]
//! Differential tests for the left y axis of the automatic grid against
//! pinned RRDtool 1.11.0 (`docs/compatibility/graph-svg.md` SV-102, SV-103,
//! SV-143 and SV-144): the labels and their rows, and the horizontal grid
//! lines, of graphs whose range comes from data (the default autoscale),
//! limits and the options that change the units.
//!
//! The data alternate between two constants the case names, through
//! `CDEF`, so a range is exactly what the case says. Grid lines are
//! compared by row and style (their length depends on the label width,
//! which depends on the host's fonts); label text is compared only where
//! the fonts are known (`known_fonts`), as the label rows alone elsewhere.

#[macro_use]
mod common;

use common::Sides;

/// Two minutes a row; the rows alternate between 1 and 0.
fn sides() -> Option<Sides> {
    let updates: Vec<String> = (1..=140)
        .map(|row| format!("{}:{}", 999_999_900 + row * 60, row % 2))
        .collect();
    let mut update = vec!["update", "f.rrd"];
    update.extend(updates.iter().map(String::as_str));
    Sides::new(
        &[
            &[
                "create",
                "f.rrd",
                "--start",
                "999999900",
                "--step",
                "60",
                "DS:f:GAUGE:120:U:U",
                "RRA:AVERAGE:0.5:1:500",
            ],
            &update,
        ],
        &[],
    )
}

/// Whether this host has the fonts the cases were probed with: the pinned
/// image, which sets `RONDI_REQUIRE_ORACLE`, or macOS with its stock fonts.
fn known_fonts() -> bool {
    cfg!(target_os = "macos") || std::env::var_os("RONDI_REQUIRE_ORACLE").is_some()
}

/// Every character a label can hold, in the order the calibration writes it.
const ALPHABET: &str = "0123456789.-kmMGTunpf";

/// What a document draws on the left axis.
#[derive(Debug, PartialEq)]
struct Axis {
    /// The baseline row of each label, with its text where the fonts are
    /// known.
    labels: Vec<(String, String)>,
    /// The row and style of each horizontal line at least 100 pixels long.
    lines: Vec<String>,
}

fn attribute<'a>(element: &'a str, name: &str) -> Option<&'a str> {
    let value = element.split_once(&format!(" {name}=\""))?.1;
    Some(value.split_once('"')?.0)
}

/// The left edge of the graph area, from its white background.
fn graph_left(document: &str) -> f64 {
    let background = document
        .lines()
        .find(|line| line.contains("fill=\"rgb(100%, 100%, 100%)\" fill-opacity=\"1\" d=\"M "))
        .expect("the graph background");
    let d = attribute(background, "d").unwrap();
    d.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// The outline of each glyph definition, by its identifier.
fn outlines(document: &str) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let mut lines = document.lines();
    while let Some(line) = lines.next() {
        if let Some(id) = line.strip_prefix("<g id=\"glyph-") {
            let id = id.trim_end_matches("\">").to_owned();
            if let Some(path) = lines.next().and_then(|path| attribute(path, "d")) {
                out.insert(id, path.to_owned());
            }
        }
    }
    out
}

/// The glyph uses of a document: identifier, x and y.
fn glyph_uses(document: &str) -> Vec<(String, f64, String)> {
    document
        .lines()
        .filter_map(|line| {
            let line = line.strip_prefix("<use xlink:href=\"#glyph-")?;
            let id = line.split_once('"')?.0.to_owned();
            let x = attribute(line, "x")?.parse().ok()?;
            Some((id, x, attribute(line, "y")?.to_owned()))
        })
        .collect()
}

/// The character each outline draws on this side, read from a graph whose
/// x labels are the alphabet.
fn calibration(sides: &Sides, rondi: bool) -> Table {
    let format = format!("SECOND:1:SECOND:1:SECOND:1:0:{ALPHABET}");
    let args = [
        "graph",
        "-",
        "--imgformat",
        "SVG",
        "--start",
        "1000000000",
        "--end",
        "1000000003",
        "--x-grid",
        &format,
        "DEF:f=f.rrd:f:AVERAGE",
        "LINE1:f#f00",
    ];
    let (up, ro) = sides.both(&args, &[]);
    let document = if rondi { ro.stdout } else { up.stdout };
    let (outlines, uses) = (outlines(&document), glyph_uses(&document));
    let lowest = uses
        .iter()
        .map(|(_, _, y)| y.parse::<f64>().unwrap())
        .fold(f64::MIN, f64::max);
    uses.iter()
        .filter(|(_, _, y)| y.parse::<f64>().unwrap() == lowest)
        .zip(ALPHABET.chars())
        .map(|((id, _, _), ch)| (outlines[id].clone(), ch))
        .collect()
}

type Table = std::collections::HashMap<String, char>;

/// The two sides and, where the fonts are known, what each draws for a
/// character.
struct Rig {
    sides: Sides,
    tables: Option<(Table, Table)>,
}

fn rig() -> Option<Rig> {
    let sides = sides()?;
    let tables = known_fonts().then(|| (calibration(&sides, false), calibration(&sides, true)));
    Some(Rig { sides, tables })
}

fn axis_of(document: &str, table: Option<&Table>) -> Axis {
    let left = graph_left(document);
    let outlines = outlines(document);
    let mut rows: Vec<(String, Vec<(f64, String)>)> = Vec::new();
    for (id, x, y) in glyph_uses(document) {
        if x >= left {
            continue;
        }
        // A blank glyph has no outline.
        let text = match outlines.get(&id) {
            None => " ".to_owned(),
            Some(outline) => table
                .and_then(|table| table.get(outline))
                .map_or_else(|| "?".to_owned(), char::to_string),
        };
        match rows.iter_mut().find(|(row, _)| *row == y) {
            Some((_, glyphs)) => glyphs.push((x, text)),
            None => rows.push((y, vec![(x, text)])),
        }
    }
    let labels = rows
        .into_iter()
        .map(|(y, mut glyphs)| {
            glyphs.sort_by(|a, b| a.0.total_cmp(&b.0));
            let text: String = glyphs.into_iter().map(|(_, text)| text).collect();
            (y, if table.is_some() { text } else { String::new() })
        })
        .collect();
    let lines = document
        .lines()
        .filter(|line| line.starts_with("<path fill=\"none\""))
        .filter_map(|line| {
            let d: Vec<&str> = attribute(line, "d")?.split_whitespace().collect();
            let [_, x1, y1, _, x2, y2] = d[..] else {
                return None;
            };
            let long = (x2.parse::<f64>().ok()? - x1.parse::<f64>().ok()?).abs() > 100.0;
            (y1 == y2 && long).then(|| {
                let style = |name| attribute(line, name).unwrap_or("").to_owned();
                format!(
                    "{y1} {} {} {}",
                    style("stroke-width"),
                    style("stroke"),
                    style("stroke-dasharray")
                )
            })
        })
        .collect();
    Axis { labels, lines }
}

/// The range of the data is `low` to `high` exactly: two constants chosen
/// by the row.
fn two(low: &str, high: &str) -> Vec<String> {
    vec![
        format!("CDEF:v=f,0,GT,{high},{low},IF"),
        "LINE2:v#ff0000:x".to_owned(),
    ]
}

/// Asserts that RRDtool and Rondi draw the same left axis for a graph
/// `height` pixels high with `options` before the data and `elements`
/// after the definition.
fn assert_same(rig: &Rig, height: u32, options: &[&str], elements: &[String]) {
    let height = height.to_string();
    let mut args: Vec<&str> = vec![
        "graph",
        "-",
        "--imgformat",
        "SVG",
        "--start",
        "1000000000",
        "--end",
        "1000007200",
        "--height",
        &height,
    ];
    args.extend_from_slice(options);
    args.push("DEF:f=f.rrd:f:AVERAGE");
    args.extend(elements.iter().map(String::as_str));
    let (up, ro) = rig.sides.both(&args, &[]);
    let case = format!("{height} {options:?} {elements:?}");
    assert_eq!(up.status, Some(0), "{case}: {}", up.stderr);
    assert_eq!(ro.status, up.status, "{case}: {}", ro.stderr);
    let tables = rig.tables.as_ref();
    let (want, got) = (
        axis_of(&up.stdout, tables.map(|tables| &tables.0)),
        axis_of(&ro.stdout, tables.map(|tables| &tables.1)),
    );
    assert!(!want.labels.is_empty(), "{case}");
    assert_eq!(got, want, "{case}");
}

fn check(cases: &[(&str, &str, u32, &[&str])]) {
    let Some(rig) = rig() else { return };
    for &(low, high, height, options) in cases {
        assert_same(&rig, height, options, &two(low, high));
    }
}

/// SV-143: the labels are written in the unit of the data's magnitude, not
/// of the range they are rounded to.
#[test]
fn labels_follow_the_magnitude_of_the_data() {
    check(&[
        ("0", "999", 100, &[]),
        ("0", "999", 30, &[]),
        ("0", "9990", 100, &[]),
        ("0", "999000", 100, &[]),
        ("0", "0.999", 100, &[]),
        ("0", "0.0999", 100, &[]),
        ("0", "99.9", 100, &[]),
        ("0", "999000000", 300, &[]),
        ("0", "999999", 600, &[]),
        ("0", "1000", 100, &[]),
        ("0", "1200", 100, &[]),
        ("900", "999", 100, &[]),
        ("900", "1100", 100, &[]),
        ("-999", "500", 100, &[]),
        ("-999", "-100", 100, &[]),
        ("-1200", "500", 100, &[]),
        ("0.0001", "0.00099", 60, &[]),
        ("0", "0.000999", 150, &[]),
        ("0", "999000000000", 100, &[]),
        ("0", "0.00000099", 100, &[]),
    ]);
}

/// SV-143: a limit counts as data; a rigid range is its limits.
#[test]
fn limits_and_options_take_the_unrounded_range() {
    check(&[
        ("0", "500", 100, &["-u", "1000"]),
        ("0", "500", 100, &["-u", "999"]),
        ("0", "5", 100, &["-r", "-l", "0", "-u", "999"]),
        ("0", "5", 100, &["-r", "-l", "0", "-u", "1000"]),
        ("0", "999", 100, &["--alt-autoscale"]),
        ("0", "999", 100, &["--alt-autoscale-max"]),
        ("0", "999", 100, &["--units-exponent", "0"]),
        ("0", "999", 100, &["--units-exponent", "3"]),
        ("0", "999", 100, &["--units=si"]),
        ("0", "999", 100, &["--alt-y-grid"]),
        ("0", "0.00001", 50, &["--alt-y-grid"]),
        ("0.000001", "0.00001", 200, &["--alt-y-grid"]),
        ("0", "0.0001", 200, &["--alt-y-grid"]),
        ("0.00001", "0.0001", 50, &["--alt-y-grid"]),
        ("0", "999", 100, &["--alt-y-grid", "--units-exponent", "0"]),
        ("0", "999", 100, &["--y-grid", "100:2"]),
        ("0", "999", 100, &["--right-axis", "2:0"]),
        ("0", "999", 100, &["--units-length", "3"]),
        ("0", "999", 100, &["--zoom", "2"]),
        ("0", "999", 100, &["-n", "AXIS:9"]),
        ("1", "999", 100, &["--logarithmic"]),
    ]);
}

/// SV-143: `--base 1024` counts in powers of 1024.
#[test]
fn base_1024_counts_in_its_own_units() {
    check(&[
        ("0", "0.4", 100, &["--base", "1024"]),
        ("0", "3000", 100, &["--base", "1024"]),
        ("0", "1000", 100, &["--base", "1024"]),
        ("0", "1023", 100, &["--base", "1024"]),
        ("0", "96900716", 100, &["--base", "1024"]),
        ("0", "5000000", 200, &["--base", "1024"]),
        ("500000000", "8500000000", 100, &["--base", "1024"]),
        ("0", "0.000001", 50, &["--base", "1024"]),
        ("-3000", "3000", 100, &["--base", "1024"]),
        ("0", "3000", 100, &["--base", "1024", "--alt-y-grid"]),
        ("0", "3000", 100, &["--base", "1024", "--right-axis", "1:0"]),
    ]);
}

/// SV-144: a decimal where the label step is below a unit or the top
/// line is below ten units, counted from the line below the range's top.
#[test]
fn labels_get_a_decimal_when_a_unit_is_too_coarse() {
    check(&[
        ("-600", "-0.001", 100, &["-r", "-l", "-600", "-u", "-0.001"]),
        ("-600", "-5", 100, &["-r", "-l", "-600", "-u", "-5"]),
        ("-600", "-50", 100, &["-r", "-l", "-600", "-u", "-50"]),
        ("-600", "0", 100, &["-r", "-l", "-600", "-u", "0"]),
        ("-30", "-10", 100, &["-r", "-l", "-30", "-u", "-10"]),
        ("14", "14.5", 100, &["-r", "-l", "14", "-u", "14.5"]),
        ("14", "14.01", 50, &["-r", "-l", "14", "-u", "14.01"]),
        ("100", "105", 200, &["-r", "-l", "100", "-u", "105"]),
        ("100", "105", 400, &["-r", "-l", "100", "-u", "105"]),
        ("50000", "53000", 200, &["-r", "-l", "50000", "-u", "53000"]),
        ("0.3", "0.301", 400, &["-r", "-l", "0.3", "-u", "0.301"]),
        ("10000", "10100", 400, &["-r", "-l", "10000", "-u", "10100"]),
        ("60", "61", 400, &["-r", "-l", "60", "-u", "61"]),
        ("0", "8", 30, &["-r", "-l", "0", "-u", "8"]),
        ("0", "8", 100, &["-r", "-l", "0", "-u", "8"]),
        ("24.65", "24.9", 400, &[]),
    ]);
}

/// SV-144: `--left-axis-format` applies to the automatic grid too, to the
/// value in units.
#[test]
fn left_axis_format_follows_the_units() {
    check(&[
        ("0", "5000", 100, &["--left-axis-format", "%.2lf"]),
        (
            "0",
            "5000",
            100,
            &["--left-axis-format", "%.2lf", "--alt-y-grid"],
        ),
        ("0", "0.5", 100, &["--left-axis-format", "%.2lf"]),
        (
            "0",
            "0.5",
            100,
            &["--left-axis-format", "%.2lf", "--alt-y-grid"],
        ),
        ("0", "10", 100, &["--left-axis-format", "%.2lf"]),
        ("0", "316596700114", 100, &["--left-axis-format", "%.2lf"]),
        (
            "0",
            "5000",
            100,
            &["--left-axis-format", "%.0lf", "--units-exponent", "0"],
        ),
        (
            "0",
            "5000",
            100,
            &["--left-axis-format", "%.0lf", "--units-exponent", "3"],
        ),
        (
            "0",
            "5000",
            100,
            &["--left-axis-format", "%.1lf", "--base", "1024"],
        ),
    ]);
}

/// SV-102: a step exactly 5 pixels apart is drawn or not by the rounding
/// of the units it is counted in.
#[test]
fn a_step_at_five_pixels_follows_the_units() {
    check(&[
        ("0", "0.000908", 50, &[]),
        ("0", "0.00099", 100, &[]),
        ("0", "0.00000099", 100, &[]),
        ("0", "0.001", 50, &[]),
        ("0", "0.001", 50, &["-r", "-l", "0", "-u", "0.001"]),
        ("0", "0.000001", 100, &["-r", "-l", "0", "-u", "0.000001"]),
        ("0", "0.000002", 100, &["-r", "-l", "0", "-u", "0.000002"]),
    ]);
}

/// SV-102: when the tenths rule leaves every second line of a 5·10^n step,
/// labels need one pixel less than twice the font size.
#[test]
fn labels_follow_the_halved_threshold() {
    check(&[
        ("0", "1150000", 150, &["-r", "-l", "0", "-u", "1150000"]),
        ("0", "1153000", 150, &["-r", "-l", "0", "-u", "1153000"]),
        ("0", "1154000", 150, &["-r", "-l", "0", "-u", "1154000"]),
        ("0", "1160000", 150, &["-r", "-l", "0", "-u", "1160000"]),
        ("0", "1500000", 200, &[]),
        ("0", "1500000", 600, &[]),
        ("100000000", "1200000000", 150, &[]),
        (
            "0",
            "1800000",
            300,
            &["-n", "AXIS:8", "-r", "-l", "0", "-u", "1800000"],
        ),
        (
            "0",
            "1950000",
            300,
            &["-n", "AXIS:8", "-r", "-l", "0", "-u", "1950000"],
        ),
        (
            "0",
            "2050000",
            300,
            &["-n", "AXIS:8", "-r", "-l", "0", "-u", "2050000"],
        ),
        ("0", "0.000908", 50, &["-r", "-l", "0", "-u", "0.0009"]),
    ]);
}

/// A graph of stacked data takes the magnitude of the stack, not of any
/// one series.
#[test]
fn stacked_data_take_the_magnitude_of_the_stack() {
    let Some(rig) = rig() else { return };
    let stack = |a: &str, b: &str, c: &str| {
        vec![
            format!("CDEF:v1=f,0,GT,{a},0,IF"),
            format!("CDEF:v2=f,0,GT,{b},0,IF"),
            format!("CDEF:v3=f,0,GT,{c},0,IF"),
            "AREA:v1#EA8F00:one".to_owned(),
            "STACK:v2#00CF00:two".to_owned(),
            "STACK:v3#0022FF:three".to_owned(),
        ]
    };
    for (a, b, c, height) in [
        ("350", "300", "340", 100),
        ("500", "300", "199", 150),
        ("500", "300", "200", 150),
        ("5930.19", "6519.51", "4379.81", 150),
        ("0.4", "0.3", "0.299", 100),
        ("330000", "330000", "330000", 300),
    ] {
        assert_same(&rig, height, &["--title", "T"], &stack(a, b, c));
    }
}
