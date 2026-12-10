#![cfg(unix)]
//! Differential tests for axis labels under `--pango-markup`
//! (`docs/compatibility/graph-svg.md` SV-140) against pinned RRDtool
//! 1.11.0: the x labels (`--x-grid`, `--week-fmt`), the left y labels
//! under `--left-axis-format` and the right ones under
//! `--right-axis-format`, laid out as markup, and the text drawn in place
//! of a label that does not parse.
//!
//! RRDtool also prints a warning from its markup parser for each such
//! label on standard error. Rondi prints none, so standard error is not
//! compared. No case names a font: both sides use the host's default.

#[macro_use]
mod common;

use common::Sides;

fn sides() -> Option<Sides> {
    Sides::new(
        &[
            &[
                "create",
                "m.rrd",
                "--start",
                "999999940",
                "--step",
                "60",
                "DS:ab:GAUGE:120:U:U",
                "RRA:AVERAGE:0.5:1:10",
            ],
            &[
                "update",
                "m.rrd",
                "1000000000:1",
                "1000000060:3",
                "1000000120:2",
                "1000000180:4",
            ],
        ],
        &[],
    )
}

/// The glyphs an SVG document draws, in document order, each with the
/// fill of its group, its number within its font and its position, and
/// the bars drawn under or through text.
fn drawn(document: &str) -> Vec<String> {
    let attribute = |element: &str, name: &str| {
        let value = element.split_once(&format!(" {name}=\""))?.1;
        Some(value.split_once('"')?.0.to_owned())
    };
    let mut fill = String::new();
    let mut out = Vec::new();
    for line in document.lines() {
        if line.starts_with("<g fill=\"") {
            fill = line.to_owned();
        } else if let Some(glyph) = line.strip_prefix("<use xlink:href=\"#glyph-") {
            let id = glyph.split_once('"').map(|(id, _)| id);
            let (x, y) = (attribute(line, "x"), attribute(line, "y"));
            out.push(format!("{fill} {id:?} {x:?} {y:?}"));
        } else if line.starts_with("<path fill-rule") {
            out.push(line.to_owned());
        }
    }
    out
}

/// Whether this host has the fonts the cases were probed with: the pinned
/// image, which sets `RONDI_REQUIRE_ORACLE`, or macOS with its stock fonts.
/// Elsewhere (GitHub's hosted runners) RRDtool takes bold, italic and
/// monospace runs from whatever fonts are installed and Rondi reads none.
fn known_fonts() -> bool {
    cfg!(target_os = "macos") || std::env::var_os("RONDI_REQUIRE_ORACLE").is_some()
}

/// Whether markup in `word` selects another face than the axis font's.
fn changes_face(word: &str) -> bool {
    ["<b>", "<i>", "<tt>", "font", "weight", "style"]
        .iter()
        .any(|mark| word.contains(mark))
}

/// The value of `--x-grid` that labels every minute with `format`.
fn minutes(format: &str) -> String {
    format!("MINUTE:1:MINUTE:1:MINUTE:1:0:{format}")
}

/// Asserts that RRDtool and Rondi draw the same glyphs for a graph of
/// three minutes (`--x-grid` set to `x_grid` unless it is empty) with
/// `args` after it.
fn assert_same_axis(sides: &Sides, x_grid: &str, args: &[&str]) {
    let mut command = vec![
        "graph",
        "-",
        "--imgformat",
        "SVG",
        "--pango-markup",
        "--start",
        "1000000000",
        "--end",
        "1000000180",
        "--width",
        "300",
        "--height",
        "60",
        "DEF:x=m.rrd:ab:AVERAGE",
        "LINE1:x#f00",
    ];
    if !x_grid.is_empty() {
        command.extend(["--x-grid", x_grid]);
    }
    command.extend_from_slice(args);
    if !known_fonts() && command.iter().any(|word| changes_face(word)) {
        return;
    }
    let (up, ro) = sides.both(&command, &[]);
    let case = format!("{x_grid:?} {args:?}");
    assert_eq!(up.status, Some(0), "{case}: {}", up.stderr);
    assert_eq!(ro.status, up.status, "{case}: {}", ro.stderr);
    let (up, ro) = (drawn(&up.stdout), drawn(&ro.stdout));
    assert!(!up.is_empty(), "{case}");
    assert_eq!(ro, up, "{case}");
}

/// The x labels of each case are `--x-grid` formats.
#[test]
fn x_labels_are_laid_out_as_markup() {
    let Some(sides) = sides() else { return };
    for format in [
        "%H<b>%M</b>",
        "<b>%H:%M</b>",
        "<span size=\"x-large\">%M</span>",
        "<big>%M:</big>",
        "<small>%M</small>",
        "%M<sub>%S</sub>",
        "%M<sup>%S</sup>",
        "<span rise=\"5000\">%M</span>",
        "<span foreground=\"red\">%M</span>",
        "<b>%M</b>\t%S",
        "<b> </b>%M",
        "<u>%M</u>%S",
    ] {
        assert_same_axis(&sides, &minutes(format), &[]);
    }
}

/// Entities, comments and `%%` are resolved in the order the text is
/// formatted and then read.
#[test]
fn x_labels_are_formatted_before_they_are_read() {
    let Some(sides) = sides() else { return };
    for format in [
        "&amp;%M",
        "&lt;%M&gt;",
        "&#65;%M",
        "%%M<i>%S</i>",
        "<!-- c -->%M",
        "<b></b>",
        "",
    ] {
        assert_same_axis(&sides, &minutes(format), &[]);
    }
}

#[test]
fn week_labels_are_laid_out_as_markup() {
    let Some(sides) = sides() else { return };
    for format in ["W<b>%V</b>", "<big>W%V</big>", "W<foo>%V"] {
        if !known_fonts() && changes_face(format) {
            continue;
        }
        let (up, ro) = sides.both(
            &[
                "graph",
                "-",
                "--imgformat",
                "SVG",
                "--pango-markup",
                "--start",
                "1000000000",
                "--end",
                "1004000000",
                "--width",
                "800",
                "--height",
                "60",
                "--y-grid",
                "none",
                "--week-fmt",
                format,
                "DEF:x=m.rrd:ab:AVERAGE",
                "LINE1:x#f00",
            ],
            &[],
        );
        assert_eq!(up.status, Some(0), "{format}: {}", up.stderr);
        assert_eq!(ro.status, up.status, "{format}: {}", ro.stderr);
        assert!(!drawn(&up.stdout).is_empty(), "{format}");
        assert_eq!(drawn(&ro.stdout), drawn(&up.stdout), "{format}");
    }
}

#[test]
fn left_labels_are_laid_out_as_markup() {
    let Some(sides) = sides() else { return };
    for format in [
        "<b>%.1lf</b>",
        "<big>%.1lf</big>",
        "<span size=\"x-large\">%.1lf</span>",
        "<span foreground=\"red\">%.1lf</span>",
        "%.1lf<sup>u</sup>",
        "%.1lf<sub>u</sub>",
        "<span rise=\"6000\">%.1lf</span>",
        "<span rise=\"-6000\">%.1lf</span>",
        "%.1lf%%",
        "&amp;%.1lf",
    ] {
        assert_same_axis(
            &sides,
            "none",
            &["--alt-y-grid", "--left-axis-format", format],
        );
    }
}

#[test]
fn right_labels_are_laid_out_as_markup() {
    let Some(sides) = sides() else { return };
    for format in [
        "<b>%.1lf</b>",
        "<big>%.1lf</big>",
        "%.1lf<sup>u</sup>",
        "<span foreground=\"red\">%.1lf</span>",
        "&amp;%.1lf",
        "%.1lf\tu",
    ] {
        assert_same_axis(
            &sides,
            "none",
            &["--right-axis", "2:0", "--right-axis-format", format],
        );
    }
}

/// A logarithmic grid takes no format, so its labels are as they were.
#[test]
fn logarithmic_labels_take_no_format() {
    let Some(sides) = sides() else { return };
    assert_same_axis(
        &sides,
        "none",
        &[
            "-o",
            "-l",
            "1",
            "-u",
            "10000",
            "--left-axis-format",
            "<b>%.0le</b>",
        ],
    );
}

/// A label that does not parse is drawn as the text laid out before it.
#[test]
fn a_label_that_does_not_parse_is_the_text_laid_out_before_it() {
    let Some(sides) = sides() else { return };
    let bad_x = minutes("%M<foo>");
    let cases: &[(&str, &[&str])] = &[
        // The `0` that sizes the left room, or nothing without one.
        (&bad_x, &[]),
        (&bad_x, &["--y-grid", "none"]),
        (&bad_x, &["--y-grid", "none", "--units-length", "3"]),
        (&minutes("%M&"), &[]),
        // The last x label, the `0`, or an empty text.
        ("", &["--alt-y-grid", "--left-axis-format", "%.1lf<foo>"]),
        (
            "none",
            &["--alt-y-grid", "--left-axis-format", "%.1lf<foo>"],
        ),
        (
            &minutes("<b></b>"),
            &["--alt-y-grid", "--left-axis-format", "%.1lf<foo>"],
        ),
        // The text laid out just before the right label.
        (
            "none",
            &["--right-axis", "2:0", "--right-axis-format", "%.1lf<foo>"],
        ),
        (
            "",
            &["--right-axis", "2:0", "--right-axis-format", "%.1lf<foo>"],
        ),
        // The label after an axis label, which draws it in its own font.
        (
            &minutes("<b>%M</b>"),
            &["--y-grid", "none", "--vertical-label", "<foo>"],
        ),
        (
            "none",
            &["--right-axis", "2:0", "--right-axis-label", "<foo>"],
        ),
        (
            &minutes("%M"),
            &[
                "--alt-y-grid",
                "--left-axis-format",
                "<b>%.1lf</b>",
                "-t",
                "<foo>",
            ],
        ),
        // The title that follows the labels resets the text, so a legend
        // after them is as it is without them.
        (
            &bad_x,
            &["--disable-rrdtool-tag", "COMMENT:<foo>", "COMMENT:Abc"],
        ),
    ];
    for (x_grid, args) in cases {
        assert_same_axis(&sides, x_grid, args);
    }
}

/// With a formatter the format is not a printf format, and the label has
/// no markup characters to read.
#[test]
fn a_formatted_right_axis_is_laid_out_like_any_other() {
    let Some(sides) = sides() else { return };
    assert_same_axis(
        &sides,
        "none",
        &[
            "--right-axis",
            "2:0",
            "--right-axis-formatter",
            "timestamp",
            "--right-axis-format",
            "<b>%.1lf</b>",
        ],
    );
}

/// A grid line between two pixel rows puts the label's top on a row the
/// way a path point is, and the runs of a subscript are placed from it.
#[test]
fn labels_on_a_line_between_two_pixel_rows() {
    let Some(sides) = sides() else { return };
    let tall = ["--height", "77"];
    for (left, right) in [
        ("%.1lf<sub>u</sub>", "<big>%.1lf</big><sup>u</sup>"),
        ("<span rise=\"-6000\">%.1lf</span>", "<b>%.1lf</b>"),
    ] {
        let mut args = tall.to_vec();
        args.extend([
            "--alt-y-grid",
            "--left-axis-format",
            left,
            "--right-axis",
            "2:0",
            "--right-axis-format",
            right,
        ]);
        assert_same_axis(&sides, "none", &args);
    }
}
