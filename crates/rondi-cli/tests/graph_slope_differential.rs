#![cfg(unix)]
//! Differential tests for the outlines of `--slope-mode` against pinned
//! RRDtool 1.11.0 (`docs/compatibility/graph-svg.md` SV-32, SV-35): lines,
//! areas and ticks whose first known value lies in front of the graph, in
//! its first column, in a later column and after a gap, on graphs with
//! several pixels to a row, one, and several rows to a pixel.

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
                "RRA:AVERAGE:0.5:1:30",
            ],
            &[
                "update",
                "m.rrd",
                "1000000000:1",
                "1000000060:3",
                "1000000120:2",
                "1000000180:4",
                "1000000240:U",
                "1000000300:U",
                "1000000360:5",
                "1000000420:1",
                "1000000480:2",
                "1000000540:3",
                "1000000600:4",
                "1000000660:5",
                "1000000720:5",
                "1000000780:2",
                "1000000840:7",
                "1000000900:1",
                "1000000960:U",
                "1000001020:3",
                "1000001080:6",
                "1000001140:9",
                "1000001200:9",
                "1000001260:4",
                "1000001320:2",
                "1000001380:8",
            ],
        ],
        &[],
    )
}

/// The path data an SVG document draws, glyph outlines apart, in document
/// order, and the number of its clip groups.
fn drawn(document: &str) -> (Vec<String>, usize) {
    let paths = document
        .lines()
        .filter(|line| line.starts_with("<path ") && !line.starts_with("<path d="))
        .filter_map(|line| Some(line.split_once(" d=\"")?.1.split_once('"')?.0.to_owned()))
        .collect();
    (paths, document.matches("<g clip-path").count())
}

#[test]
fn runs_start_as_in_rrdtool() {
    let Some(sides) = sides() else { return };
    let elements: [&[&str]; 6] = [
        &["LINE1:x#f00"],
        &["LINE3:x#f00:dashes=3"],
        &["AREA:x#0f0"],
        &["AREA:x#0f08", "LINE2:y#00f"],
        &["AREA:x#0f0", "AREA:y#00f::STACK"],
        &["LINE1:x#f00", "TICK:x#00f:0.5"],
    ];
    // Starts before the first value, on it, between two rows and inside
    // the gap, at 2, 60 and 120 seconds to a pixel (rows are 60 s).
    let ranges = [
        (999_999_700, 1_000_000_180),
        (1_000_000_000, 1_000_000_480),
        (1_000_000_059, 1_000_000_539),
        (1_000_000_090, 1_000_000_570),
        (1_000_000_240, 1_000_000_720),
        (999_999_900, 1_000_014_300),
        (1_000_000_045, 1_000_014_445),
        (999_999_000, 1_000_027_800),
    ];
    for (start, end) in ranges {
        for element in elements {
            for slope in [true, false] {
                let (start, end) = (start.to_string(), end.to_string());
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
                    "240",
                    "--height",
                    "60",
                    "DEF:x=m.rrd:ab:AVERAGE",
                    "CDEF:y=x,2,/",
                ];
                command.extend_from_slice(element);
                if slope {
                    command.push("--slope-mode");
                }
                let (up, ro) = sides.both(&command, &[("TZ", "UTC")]);
                assert_eq!(up.status, Some(0), "{command:?}: {}", up.stderr);
                assert_eq!(ro.status, up.status, "{command:?}: {}", ro.stderr);
                assert_eq!(drawn(&ro.stdout), drawn(&up.stdout), "{command:?}");
            }
        }
    }
}
