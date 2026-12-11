#![cfg(unix)]
//! Differential tests for gradient areas (`AREA:v#color#color2`) against
//! pinned RRDtool 1.11.0 (`docs/compatibility/graph-svg.md` SV-125): the
//! quads cut from the outline of the same area without a second color,
//! under `--slope-mode` with the row in front of the graph known and
//! unknown, below the base, stacked, over heights written alike, and the
//! unscaled gradient ends of `--zoom`.

#[macro_use]
mod common;

use common::Sides;

fn sides() -> Option<Sides> {
    let mut main = vec!["update".to_owned(), "m.rrd".to_owned()];
    let values = [
        "1", "3", "2", "4", "U", "U", "5", "1", "2", "3", "4", "5", "5", "2", "7", "1", "U", "3",
        "6", "9", "9", "4", "2", "8", "5", "5", "5", "1", "9", "2", "3", "3", "4", "7", "6", "1",
        "2", "8", "4", "3",
    ];
    for (row, value) in values.iter().enumerate() {
        main.push(format!("{}:{value}", 1_000_000_020 + 60 * row));
    }
    // Heights above the base of 0.0035 to 0.0058 of a pixel at 1 pixel to
    // the unit are written as 1/256 of a pixel; those below 0.002 are
    // written on the base. Neighbours differ by 0.0005 or more.
    let tiny = [
        "0.001", "0.0035", "0.0030", "0.0001", "0.0045", "0.0058", "0.0036", "0.001", "0.0052",
        "0.0035", "0.0040", "0.0030", "0.0001", "0.0045", "0.0035", "0.0058", "0.0001", "0.0036",
        "0.0052", "0.0030", "0.0045", "0.0035", "0.0001", "0.0058", "0.0040", "0.0030", "0.0052",
        "0.0035", "0.0045", "0.0001", "0.0036", "0.0058", "0.0030", "0.0040", "0.0035", "0.0052",
        "0.0001", "0.0045", "0.0030", "0.0058",
    ];
    let mut small = vec!["update".to_owned(), "t.rrd".to_owned()];
    for (row, value) in tiny.iter().enumerate() {
        small.push(format!("{}:{value}", 1_000_000_020 + 60 * row));
    }
    let create = |name: &'static str| -> Vec<&'static str> {
        vec![
            "create",
            name,
            "--start",
            "999999960",
            "--step",
            "60",
            "DS:v:GAUGE:120:U:U",
            "RRA:AVERAGE:0.5:1:60",
        ]
    };
    let (create_m, create_t) = (create("m.rrd"), create("t.rrd"));
    let main: Vec<&str> = main.iter().map(String::as_str).collect();
    let small: Vec<&str> = small.iter().map(String::as_str).collect();
    Sides::new(&[&create_m, &main, &create_t, &small], &[])
}

/// The path data and gradient definitions an SVG document draws, glyph
/// outlines apart, in document order, and the number of its clip groups.
fn drawn(document: &str) -> (Vec<String>, Vec<String>, usize) {
    let paths = document
        .lines()
        .filter(|line| line.starts_with("<path ") && !line.starts_with("<path d="))
        .filter_map(|line| Some(line.split_once(" d=\"")?.1.split_once('"')?.0.to_owned()))
        .collect();
    let gradients = document
        .lines()
        .filter(|line| line.starts_with("<linearGradient "))
        .map(str::to_owned)
        .collect();
    (paths, gradients, document.matches("<g clip-path").count())
}

fn assert_same(sides: &Sides, command: &[&str]) {
    let (up, ro) = sides.both(command, &[("TZ", "UTC")]);
    assert_eq!(up.status, Some(0), "{command:?}: {}", up.stderr);
    assert_eq!(ro.status, up.status, "{command:?}: {}", ro.stderr);
    assert_eq!(drawn(&ro.stdout), drawn(&up.stdout), "{command:?}");
}

const HEAD: [&str; 4] = ["graph", "-", "--imgformat", "SVG"];

/// SV-32, SV-125: under `--slope-mode` the outline starts on the column in
/// front of the graph when it is known, and the first slope after it makes
/// no quad; the outline's end does not return to its start.
#[test]
fn slope_mode_starts_from_the_column_in_front_of_the_graph() {
    let Some(sides) = sides() else { return };
    let elements: [&[&str]; 5] = [
        &["AREA:x#f00#00f"],
        &["AREA:x#f00#00f:gradheight=20"],
        &["AREA:x#f00#00f:gradheight=-10"],
        &["AREA:z#f00#00f"],
        &["AREA:x#0f0", "AREA:y#f00#00f:STACK"],
    ];
    // Starts before the first value, on a row, inside one, in front of a
    // gap and inside it; 60, 30 and 120 seconds to a pixel.
    let windows = [
        (999_999_900, 60),
        (1_000_000_020, 60),
        (1_000_000_080, 60),
        (1_000_000_097, 30),
        (1_000_000_320, 60),
        (1_000_000_320, 120),
        (1_000_000_380, 60),
    ];
    for (start, spp) in windows {
        for element in elements {
            for slope in [true, false] {
                let (start, end) = (start.to_string(), (start + 40 * spp).to_string());
                let mut command = HEAD.to_vec();
                command.extend([
                    "--start",
                    &start,
                    "--end",
                    &end,
                    "-w",
                    "40",
                    "-h",
                    "60",
                    "DEF:x=m.rrd:v:AVERAGE",
                    "CDEF:y=x,2,/",
                    "CDEF:z=x,-1,*",
                ]);
                command.extend_from_slice(element);
                if slope {
                    command.push("--slope-mode");
                }
                assert_same(&sides, &command);
            }
        }
    }
}

/// SV-125: a quad whose height is written on the reference height of its
/// area is left out, however the heights differ before they are written.
#[test]
fn heights_written_on_the_reference_make_no_quad() {
    let Some(sides) = sides() else { return };
    for (start, spp) in [
        (1_000_000_020, 60),
        (1_000_000_090, 60),
        (1_000_000_020, 30),
    ] {
        for slope in [false, true] {
            let (start, end) = (start.to_string(), (start + 40 * spp).to_string());
            let mut command = HEAD.to_vec();
            command.extend([
                "--start",
                &start,
                "--end",
                &end,
                "-w",
                "40",
                "-h",
                "100",
                "--rigid",
                "-l",
                "0",
                "-u",
                "100",
                "DEF:x=t.rrd:v:AVERAGE",
                "AREA:x#f00#00f:gradheight=0",
            ]);
            if slope {
                command.push("--slope-mode");
            }
            assert_same(&sides, &command);
        }
    }
}

/// SV-125: the ends of a gradient are written unscaled, with the zoom as
/// the gradient's transform.
#[test]
fn zoomed_gradients_keep_their_ends_unscaled() {
    let Some(sides) = sides() else { return };
    for zoom in ["1.5", "2", "0.75"] {
        for slope in [false, true] {
            let mut command = HEAD.to_vec();
            command.extend([
                "--start",
                "1000000020",
                "--end",
                "1000002420",
                "-w",
                "40",
                "-h",
                "60",
                "--zoom",
                zoom,
                "DEF:x=m.rrd:v:AVERAGE",
                "AREA:x#f00#00f:gradheight=20",
            ]);
            if slope {
                command.push("--slope-mode");
            }
            assert_same(&sides, &command);
        }
    }
}
