#![cfg(unix)]
//! Differential tests for drawing outside the image against pinned RRDtool
//! 1.11.0 (`docs/compatibility/graph-svg.md` SV-142): `--only-graph` data
//! far above or below the range, and a narrow `--full-size-mode` image
//! whose one-pixel graph lies past its right edge.

#[macro_use]
mod common;

use common::Sides;

fn sides() -> Option<Sides> {
    let mut update = vec!["update".to_owned(), "m.rrd".to_owned()];
    for row in 0..40 {
        let value = 10 + (row * 7) % 23;
        update.push(format!("{}:{value}", 1_000_000_020 + 60 * row));
    }
    let create = [
        "create",
        "m.rrd",
        "--start",
        "999999960",
        "--step",
        "60",
        "DS:v:GAUGE:120:U:U",
        "RRA:AVERAGE:0.5:1:60",
    ];
    let update: Vec<&str> = update.iter().map(String::as_str).collect();
    Sides::new(&[&create, &update], &[])
}

/// The document without glyph outlines and without the empty masked
/// images macOS RRDtool adds (SV-142 open items).
fn drawn(document: &str) -> String {
    let mut out = Vec::new();
    for line in document.lines() {
        if line.starts_with("<path d=")
            || line.starts_with("<mask ")
            || line == "</mask>"
            || line.starts_with("<use xlink:href=\"#source-")
            || (line.starts_with("<image ") && line.contains("width=\"0\""))
            || (line.starts_with("<rect ") && line.contains("mask=\"url(#mask-"))
        {
            continue;
        }
        out.push(line);
    }
    out.join("\n")
}

fn assert_same(sides: &Sides, command: &[&str]) {
    let (up, ro) = sides.both(command, &[("TZ", "UTC")]);
    assert_eq!(up.status, Some(0), "{command:?}: {}", up.stderr);
    assert_eq!(ro.status, up.status, "{command:?}: {}", ro.stderr);
    assert_eq!(drawn(&ro.stdout), drawn(&up.stdout), "{command:?}");
}

/// The strokes, fills, gradients and clips of a document, without its
/// text: which text RRDtool leaves out of a narrow image is not settled
/// (SV-142).
fn graphics(document: &str) -> String {
    drawn(document)
        .lines()
        .filter(|line| {
            !(line.starts_with("<use xlink:href=\"#glyph-")
                || line.starts_with("<g id=\"glyph-")
                || line.starts_with("<g fill=")
                || *line == "<g>"
                || *line == "</g>")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_same_graphics(sides: &Sides, command: &[&str]) {
    let (up, ro) = sides.both(command, &[("TZ", "UTC")]);
    assert_eq!(up.status, Some(0), "{command:?}: {}", up.stderr);
    assert_eq!(ro.status, up.status, "{command:?}: {}", ro.stderr);
    assert_eq!(graphics(&ro.stdout), graphics(&up.stdout), "{command:?}");
}

const HEAD: [&str; 4] = ["graph", "-", "--imgformat", "SVG"];

/// SV-142: an element whose ink box does not overlap the image is not
/// written, and one that touches it only along an edge is not either.
#[test]
fn only_graph_elements_off_the_image_are_not_written() {
    let Some(sides) = sides() else { return };
    let elements: [&[&str]; 6] = [
        &["LINE1:c#f00"],
        &["LINE4:c#f00:dashes"],
        &["AREA:c#f00"],
        &["AREA:c#f00#00f"],
        &["TICK:c#f00:0.5"],
        &["AREA:c#f00", "AREA:d#00f::STACK"],
    ];
    // Positions from well off the bottom to well off the top of a 60 px
    // graph, around both edges in quarter pixels.
    let positions = [
        "-40", "-3", "-0.75", "-0.5", "-0.25", "0", "30", "59.75", "60", "60.25", "60.5", "61",
        "100",
    ];
    for element in elements {
        for position in positions {
            for slope in [false, true] {
                let c = format!("c=x,0,*,{position},+");
                let mut command = HEAD.to_vec();
                command.extend([
                    "--start",
                    "1000000020",
                    "--end",
                    "1000002400",
                    "-w",
                    "40",
                    "-h",
                    "60",
                    "--only-graph",
                    "--rigid",
                    "-l",
                    "0",
                    "-u",
                    "60",
                    "DEF:x=m.rrd:v:AVERAGE",
                ]);
                command.push(Box::leak(format!("CDEF:{c}").into_boxed_str()));
                command.push("CDEF:d=c,5,/");
                command.extend_from_slice(element);
                if slope {
                    command.push("--slope-mode");
                }
                assert_same(&sides, &command);
            }
        }
    }
}

/// SV-142: gradient quads wholly off the image are left out.
#[test]
fn gradient_quads_off_the_image_are_not_written() {
    let Some(sides) = sides() else { return };
    for limits in [["200", "300"], ["0", "5"], ["15", "20"], ["30", "40"]] {
        for slope in [false, true] {
            let mut command = HEAD.to_vec();
            command.extend([
                "--start",
                "1000000020",
                "--end",
                "1000002400",
                "-w",
                "40",
                "-h",
                "60",
                "--only-graph",
                "--rigid",
                "-l",
                limits[0],
                "-u",
                limits[1],
                "DEF:x=m.rrd:v:AVERAGE",
                "AREA:x#f00#00f",
            ]);
            if slope {
                command.push("--slope-mode");
            }
            assert_same(&sides, &command);
        }
    }
}

/// SV-142: in a `--full-size-mode` image narrower than the graph's left
/// edge, what lies past the right edge is not written: the graph, its grid
/// and axis.
#[test]
fn narrow_full_size_images_draw_only_what_reaches_them() {
    let Some(sides) = sides() else { return };
    for width in ["10", "20", "50", "51", "52", "53", "55", "60", "70", "90"] {
        for extra in [
            &[][..],
            &["--only-graph"],
            &["-t", "T"],
            &["--legend-position", "east"],
            &["--legend-position", "west"],
            &["--right-axis", "1:0"],
        ] {
            let mut command = HEAD.to_vec();
            command.extend([
                "--start",
                "1000000020",
                "--end",
                "1000002400",
                "-w",
                width,
                "-h",
                "60",
                "--full-size-mode",
            ]);
            command.extend_from_slice(extra);
            command.extend([
                "DEF:x=m.rrd:v:AVERAGE",
                "AREA:x#f00#00f",
                "LINE2:x#0f0",
                "GPRINT:x:LAST:%5.2lf",
                "COMMENT:hi",
            ]);
            assert_same_graphics(&sides, &command);
        }
    }
}
