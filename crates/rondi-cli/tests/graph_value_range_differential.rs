#![cfg(unix)]
//! Differential tests for the rows the automatic value range takes in at
//! the end of the graph, against pinned RRDtool 1.11.0
//! (`docs/compatibility/graph.md` GR-74): `graphv` reports of graphs whose
//! end lies at, just before and just after the end of a row, at several
//! pixel widths in seconds, under the scaling options.

#[macro_use]
mod common;

use common::Sides;

const START: i64 = 1_000_000_082;
/// Rows of the fixture end at multiples of this step.
const STEP: i64 = 60;

fn sides() -> Option<Sides> {
    // One distinct value per row, rising, so that the last row a graph
    // takes in decides `value_max`.
    let updates: Vec<String> = (1..=40)
        .map(|row| format!("{}:{}", 999_999_900 + row * STEP, 100 * row))
        .collect();
    let mut update = vec!["update", "r.rrd"];
    update.extend(updates.iter().map(String::as_str));
    Sides::new(
        &[
            &[
                "create",
                "r.rrd",
                "--start",
                "999999900",
                "--step",
                "60",
                "DS:v:GAUGE:120:U:U",
                "RRA:AVERAGE:0.5:1:60",
            ],
            &update,
        ],
        &[],
    )
}

/// The report `graphv` writes, which holds `value_min` and `value_max`.
fn assert_same_report(sides: &Sides, end: i64, width: i64, options: &[&str]) {
    assert_same_elements(
        sides,
        end,
        width,
        options,
        &["DEF:x=r.rrd:v:AVERAGE", "LINE1:x#f00"],
    );
}

fn assert_same_elements(sides: &Sides, end: i64, width: i64, options: &[&str], elements: &[&str]) {
    let (start, end, width) = (START.to_string(), end.to_string(), width.to_string());
    let mut command = vec![
        "graphv",
        "/dev/null",
        "--start",
        &start,
        "--end",
        &end,
        "--width",
        &width,
    ];
    command.extend_from_slice(options);
    command.extend_from_slice(elements);
    let (up, ro) = sides.both(&command, &[]);
    assert_eq!(up.status, Some(0), "{command:?}: {}", up.stderr);
    assert_eq!(ro, up, "{command:?}");
}

#[test]
fn the_last_row_follows_the_last_pixel_column() {
    let Some(sides) = sides() else { return };
    // Rows end at multiples of 60 s; every end from just before one to
    // well after it, for pixels of under a second, of a few seconds and
    // of about a minute.
    for width in [20, 60, 120, 700] {
        for row_end in [1_000_000_140, 1_000_000_380] {
            for end in row_end - 3..row_end + 8 {
                assert_same_report(&sides, end, width, &[]);
            }
        }
    }
}

#[test]
fn the_last_row_is_found_under_the_scaling_options() {
    let Some(sides) = sides() else { return };
    let variants: [&[&str]; 6] = [
        &["--logarithmic"],
        &["--slope-mode"],
        &["--alt-autoscale-max"],
        &["--lower-limit", "50", "--upper-limit", "300"],
        &["--upper-limit", "300", "--rigid"],
        &["--step", "90"],
    ];
    for options in variants {
        for end in [1_000_000_201, 1_000_000_202, 1_000_000_263, 1_000_000_264] {
            assert_same_report(&sides, end, 60, options);
        }
    }
}

#[test]
fn the_last_row_is_found_for_a_step_a_cdef_and_a_vdef() {
    let Some(sides) = sides() else { return };
    let cases: [&[&str]; 3] = [
        // Rows of 120 s over the 60 s file.
        &["DEF:x=r.rrd:v:AVERAGE:step=120", "LINE1:x#f00"],
        &["DEF:y=r.rrd:v:AVERAGE", "CDEF:x=y,2,*", "AREA:x#f00"],
        // A VDEF has one value in every column, so the range is unchanged.
        &[
            "DEF:y=r.rrd:v:AVERAGE",
            "VDEF:x=y,MAXIMUM",
            "LINE1:y#00f",
            "LINE1:x#f00",
        ],
    ];
    for elements in cases {
        for end in [1_000_000_141, 1_000_000_202, 1_000_000_264, 1_000_000_325] {
            assert_same_elements(&sides, end, 60, &[], elements);
        }
    }
}
