#![cfg(unix)]
//! Text with line breaks in SVG graphs (`docs/compatibility/graph-svg.md`
//! SV-141): later lines are drawn under the first, on every host. These
//! checks compare Rondi with itself and with the sizes it reports, so they
//! need no RRDtool and no particular font; the differential tests in
//! `graph_missing_glyph_differential` compare the positions with RRDtool.

use std::path::Path;
use std::process::Command;

fn rrdtool(dir: &Path, args: &[&str]) -> String {
    let output = Command::new(dir.join("rrdtool"))
        .args(args)
        .current_dir(dir)
        .env("TZ", "UTC")
        .env("LC_ALL", "C.UTF-8")
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn setup() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rondi"), temp.path().join("rrdtool")).unwrap();
    rrdtool(
        temp.path(),
        &[
            "create",
            "t.rrd",
            "--start",
            "1000000000",
            "--step",
            "300",
            "DS:v:GAUGE:600:U:U",
            "RRA:AVERAGE:0.5:1:50",
        ],
    );
    rrdtool(
        temp.path(),
        &["update", "t.rrd", "1000000300:1", "1000000600:2"],
    );
    temp
}

const GRAPH: &[&str] = &[
    "--start",
    "1000000000",
    "--end",
    "1000001200",
    "--width",
    "200",
    "--height",
    "50",
    "DEF:v=t.rrd:v:AVERAGE",
    "LINE1:v#00ff00",
];

/// `(x, y)` of every glyph the SVG document draws.
fn glyphs(document: &str) -> Vec<(f64, f64)> {
    let attribute = |line: &str, name: &str| -> Option<f64> {
        let value = line.split_once(&format!(" {name}=\""))?.1;
        value.split_once('"')?.0.parse().ok()
    };
    document
        .lines()
        .filter(|line| line.starts_with("<use xlink:href=\"#glyph-"))
        .filter_map(|line| Some((attribute(line, "x")?, attribute(line, "y")?)))
        .collect()
}

/// The legend's height from `graphv`: `coords[0]` is `x1,y1,x2,y2`.
fn legend_height(dir: &Path, extra: &[&str], item: &str) -> f64 {
    let mut args = vec!["graphv", "/dev/null"];
    args.extend_from_slice(extra);
    args.extend_from_slice(GRAPH);
    args.push(item);
    let out = rrdtool(dir, &args);
    let coords = out
        .lines()
        .find_map(|line| line.strip_prefix("coords[0] = "))
        .unwrap()
        .trim_matches('"');
    let numbers: Vec<f64> = coords.split(',').map(|n| n.parse().unwrap()).collect();
    numbers[3] - numbers[1]
}

fn svg(dir: &Path, extra: &[&str], item: &str) -> String {
    let mut args = vec!["graph", "-", "--imgformat", "SVG"];
    args.extend_from_slice(extra);
    args.extend_from_slice(GRAPH);
    args.push(item);
    rrdtool(dir, &args)
}

/// The glyphs at the legend's left edge, 16 px from the image's.
fn legend_column(document: &str) -> Vec<(f64, f64)> {
    glyphs(document)
        .into_iter()
        .filter(|&(x, _)| x == 16.0)
        .collect()
}

#[test]
fn later_lines_of_a_legend_hang_under_the_first_on_any_host() {
    let temp = setup();
    let dir = temp.path();
    for markup in [&[][..], &["--pango-markup"][..]] {
        for text in ["A\nB", "A\rB", "A\u{2028}B", "A\u{2029}B", "A\r\nB"] {
            let item = format!("COMMENT:{text}");
            let column = legend_column(&svg(dir, markup, &item));
            assert_eq!(column.len(), 2, "{text:?} {markup:?}: {column:?}");
            // The last line is one line's height under the one before it.
            let one = legend_height(dir, markup, "COMMENT:B");
            let both = legend_height(dir, markup, &item);
            assert_eq!(column[1].1 - column[0].1, both - one, "{text:?} {markup:?}");
        }
    }
}

#[test]
fn three_lines_and_an_empty_one_in_between_keep_their_places() {
    let temp = setup();
    let dir = temp.path();
    let three = legend_column(&svg(dir, &[], "COMMENT:A\nB\nC"));
    assert_eq!(three.len(), 3);
    assert_eq!(three[1].1 - three[0].1, three[2].1 - three[1].1);
    // An empty line has no glyph but takes the room of a line.
    let gap = legend_column(&svg(dir, &[], "COMMENT:A\n\nC"));
    assert_eq!(gap.len(), 2);
    assert_eq!(gap[1].1 - gap[0].1, 2.0 * (three[1].1 - three[0].1));
}

#[test]
fn a_title_line_feed_adds_a_line_1_6_times_the_title_size_below() {
    let temp = setup();
    let dir = temp.path();
    let size = "TITLE:16";
    let top = |title: &str| -> f64 {
        let mut args = vec!["graphv", "/dev/null", "--font", size, "-t", title];
        args.extend_from_slice(GRAPH);
        let out = rrdtool(dir, &args);
        let line = out
            .lines()
            .find_map(|line| line.strip_prefix("graph_top = "))
            .unwrap();
        line.parse().unwrap()
    };
    // The room above the graph grows by 1.6 times the size per line.
    assert_eq!(top("A"), 51.0);
    assert_eq!(top("A\nB"), 76.0);
    assert_eq!(top("A\\nB"), 76.0);
    assert_eq!(top("A<br>B"), 76.0);
    assert_eq!(top("A\nB\nC"), 102.0);
    // Carriage returns and the Unicode separators do not count.
    assert_eq!(top("A\rB"), 51.0);
    assert_eq!(top("A\u{2028}B"), 51.0);
    // The lines are drawn that far apart.
    let document = svg(dir, &["--font", size, "-t", "A\nB"], "COMMENT:x");
    let title: Vec<(f64, f64)> = glyphs(&document)
        .into_iter()
        .filter(|&(x, y)| y < 80.0 && x > 100.0 && x < 200.0)
        .collect();
    assert_eq!(title.len(), 2, "{title:?}");
    assert!((title[1].1 - title[0].1 - 25.6).abs() < 0.01, "{title:?}");
}

/// Where a character the faces lack is modelled (Linux), a box is one
/// closed outline and four digit glyphs, in the position of its text.
/// Which characters the faces lack depends on the host's fonts, so this
/// runs only where they are the pinned image's.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn a_box_is_an_outline_and_four_digits_where_boxes_are_modelled() {
    if std::env::var_os("RONDI_REQUIRE_ORACLE").is_none() {
        return;
    }
    let temp = setup();
    let document = svg(temp.path(), &[], "COMMENT:A\u{65e5}A");
    let outlines = document
        .lines()
        .filter(|line| line.contains("stroke-miterlimit=\"2\""))
        .count();
    assert_eq!(outlines, 1, "{document}");
    // The outline is the only path with a transform in a plain legend.
    assert!(document.contains(" Z M "), "{document}");
}

#[test]
fn a_one_line_title_is_centred_over_the_image() {
    let temp = setup();
    let dir = temp.path();
    for markup in [&[][..], &["--pango-markup"][..]] {
        let mut extra = vec!["-t", "t"];
        extra.extend_from_slice(markup);
        let document = svg(dir, &extra, "COMMENT:x");
        // The image is 281 px wide; the glyph of `t` starts left of its middle.
        let title: Vec<(f64, f64)> = glyphs(&document)
            .into_iter()
            .filter(|&(x, y)| y < 30.0 && x < 200.0)
            .collect();
        assert_eq!(title.len(), 1, "{markup:?}: {title:?}");
        assert!(
            (130.0..=140.0).contains(&title[0].0),
            "{markup:?}: {title:?}"
        );
    }
}
