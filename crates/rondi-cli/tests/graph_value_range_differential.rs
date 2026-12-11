#![cfg(unix)]
//! Differential tests for the rows the automatic value range takes in at
//! the end of the graph, against pinned RRDtool 1.11.0
//! (`docs/compatibility/graph.md` GR-74): `graphv` reports of graphs whose
//! end lies at, just before and just after the end of a row, at several
//! pixel widths in seconds, under the scaling options. The residual range
//! rules of GR-70 to GR-73 and the reduction of GR-47 follow at the end.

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

/// Fixtures of the residual rules: 60 s rows from 999999900 holding two
/// alternating values each, and a ramp 100 times the row number.
fn residual_sides() -> Option<Sides> {
    let create = |name: &'static str, start: &'static str| -> Vec<String> {
        [
            "create",
            name,
            "--start",
            start,
            "--step",
            "60",
            "DS:v:GAUGE:120:U:U",
            "RRA:AVERAGE:0.5:1:200",
        ]
        .map(String::from)
        .to_vec()
    };
    let alternating = |name: &str, first: &str, second: &str, start: i64, rows: i64| {
        let mut command = vec!["update".to_owned(), name.to_owned()];
        for row in 1..=rows {
            let value = if row % 2 == 1 { first } else { second };
            command.push(format!("{}:{value}", start + row * STEP));
        }
        command
    };
    let mut commands: Vec<Vec<String>> = Vec::new();
    for (name, first, second) in [
        ("low.rrd", "-1200", "100"),
        ("high.rrd", "-100", "1200"),
        ("log.rrd", "14", "199"),
        // Bounds a tenth of the power at 1e-9 (whose power is not exact in
        // a double), at 1e-6, and for base 1024.
        ("n9.rrd", "-1e-10", "1.2e-9"),
        ("p9.rrd", "-1.2e-9", "1e-10"),
        ("n6.rrd", "-1e-7", "1.2e-6"),
        ("p6.rrd", "-1.2e-6", "1e-7"),
        ("k.rrd", "-102.4", "1228.8"),
        ("wide.rrd", "-1e30", "1e30"),
    ] {
        commands.push(create(name, "999999900"));
        commands.push(alternating(name, first, second, 999_999_900, 40));
    }
    // Rows for the reduction cases, away from the others in time.
    commands.push(create("reduce.rrd", "1004350000"));
    commands.push(alternating("reduce.rrd", "1", "5", 1_004_350_000, 60));
    commands.push(create("r.rrd", "999999900"));
    let mut ramp = vec!["update".to_owned(), "r.rrd".to_owned()];
    ramp.extend((1..=40).map(|row| format!("{}:{}", 999_999_900 + row * STEP, 100 * row)));
    commands.push(ramp);
    let borrowed: Vec<Vec<&str>> = commands
        .iter()
        .map(|command| command.iter().map(String::as_str).collect())
        .collect();
    let slices: Vec<&[&str]> = borrowed.iter().map(Vec::as_slice).collect();
    Sides::new(&slices, &[])
}

fn assert_same_command(sides: &Sides, window: [&str; 4], options: &[&str], file: &str) {
    let [start, end, width, _] = window;
    let def = format!("DEF:x={file}:v:AVERAGE");
    let mut command = vec![
        "graphv",
        "/dev/null",
        "--start",
        start,
        "--end",
        end,
        "-w",
        width,
    ];
    command.extend_from_slice(options);
    command.extend_from_slice(&[def.as_str(), "LINE1:x#f00"]);
    sides.assert_same(&command);
}

#[test]
fn the_alt_autoscale_minimum_and_maximum_together_widen_only_the_minimum() {
    let Some(sides) = residual_sides() else {
        return;
    };
    let window = ["1000000082", "1000000802", "60", ""];
    let flags: [&[&str]; 5] = [
        &["-J", "-M"],
        &["-M", "-J"],
        &["-A", "-J", "-M"],
        &["-A", "-J"],
        &["-J"],
    ];
    let extra: [&[&str]; 6] = [
        &[],
        &["-l", "0", "-u", "3000"],
        &["-l", "500", "-u", "900"],
        &["-r", "--allow-shrink", "-l", "500", "-u", "900"],
        &["--base", "1024"],
        &["-y", "20:1"],
    ];
    for flag in flags {
        for more in extra {
            let options: Vec<&str> = flag.iter().chain(more).copied().collect();
            assert_same_command(&sides, window, &options, "r.rrd");
        }
    }
}

#[test]
fn a_bound_on_a_tenth_of_the_power_moves_to_two_tenths() {
    let Some(sides) = residual_sides() else {
        return;
    };
    let window = ["1000000082", "1000000802", "60", ""];
    // Data 100..1500: a lower limit of -100 is 0.1 of the power 1000.
    for limit in [
        "-100",
        "-100.00000000000001",
        "-99.99999999999999",
        "-99",
        "-101",
        "-300",
    ] {
        assert_same_command(&sides, window, &["-l", limit], "r.rrd");
    }
    // The same on the upper end, and on both with the data on the tenth.
    for file in [
        "low.rrd", "high.rrd", "n9.rrd", "p9.rrd", "n6.rrd", "p6.rrd",
    ] {
        assert_same_command(&sides, window, &[], file);
    }
    // Base 1024, where the tenth of the power 1024 is exact.
    assert_same_command(&sides, window, &["--base", "1024"], "k.rrd");
    assert_same_command(&sides, window, &["--base", "1024", "-l", "-102.4"], "r.rrd");
    // A literal tenth of each power from 1e-12 to 1e18, as a limit under
    // --rigid --allow-shrink against wide data, and one double either side.
    for exponent in (-12..=18).step_by(3) {
        let tenth: f64 = format!("1e{}", exponent - 1).parse().unwrap();
        for bound in [
            tenth,
            f64::from_bits(tenth.to_bits() - 1),
            f64::from_bits(tenth.to_bits() + 1),
        ] {
            let lower = format!("-{bound:e}");
            let upper = format!("{:e}", 5.0 * 10f64.powi(exponent));
            let options = [
                "-r",
                "--allow-shrink",
                "-l",
                lower.as_str(),
                "-u",
                upper.as_str(),
            ];
            assert_same_command(&sides, window, &options, "wide.rrd");
        }
    }
    for limit in ["-0.1", "-0.09999999999999999", "-0.0999"] {
        assert_same_command(
            &sides,
            window,
            &["-r", "--allow-shrink", "-l", limit, "-u", "5"],
            "high.rrd",
        );
    }
}

#[test]
fn a_logarithmic_range_shrinks_only_to_limits_that_cut_into_the_data() {
    let Some(sides) = residual_sides() else {
        return;
    };
    let window = ["1000000082", "1000000802", "60", ""];
    let lowers = ["1", "7", "10", "13", "14", "15", "100", "500"];
    let uppers = ["1", "100", "198", "199", "200", "398", "400", "1000"];
    for lower in lowers {
        let options = ["-o", "-r", "--allow-shrink", "-l", lower];
        assert_same_command(&sides, window, &options, "log.rrd");
    }
    for upper in uppers {
        let options = ["-o", "-r", "--allow-shrink", "-u", upper];
        assert_same_command(&sides, window, &options, "log.rrd");
    }
    for (lower, upper) in [("10", "50"), ("14", "199"), ("100", "10"), ("5", "5")] {
        let options = ["-o", "-r", "--allow-shrink", "-l", lower, "-u", upper];
        assert_same_command(&sides, window, &options, "log.rrd");
    }
    // Without --rigid a limit equal to the smallest positive value is used.
    for limit in ["13", "14", "15"] {
        assert_same_command(&sides, window, &["-o", "-l", limit], "log.rrd");
    }
    assert_same_command(&sides, window, &["-o", "-u", "199"], "log.rrd");
    // --allow-shrink without --rigid changes nothing.
    for (option, limit) in [("-l", "7"), ("-l", "100"), ("-u", "100"), ("-u", "1000")] {
        let options = ["-o", "--allow-shrink", option, limit];
        assert_same_command(&sides, window, &options, "log.rrd");
    }
}

#[test]
fn a_def_step_over_a_window_shorter_than_its_reduced_step_fails_only_for_some_factors() {
    let Some(sides) = residual_sides() else {
        return;
    };
    // Rows of 60 s: factors 3, 4, 5, 8, 16 and 17 over windows that hold
    // no whole reduced step, and some that hold one.
    let windows = [
        ("1004352332", "1004352375"),
        ("1004352332", "1004352600"),
        ("1004350900", "1004352375"),
        ("1004351900", "1004351910"),
        ("1004352080", "1004352120"),
    ];
    for step in [
        "60",
        "120",
        "180",
        "240",
        "241",
        "300",
        "480",
        "960",
        "1000",
        "86400",
        "1000000000000",
        "99999999999999999999999",
        "240x",
        "x240",
    ] {
        let def = format!("DEF:x=reduce.rrd:v:AVERAGE:step={step}");
        for (start, end) in windows {
            let command = [
                "graphv",
                "/dev/null",
                "--start",
                start,
                "--end",
                end,
                "-w",
                "25",
                &def,
                "LINE1:x#f00",
            ];
            sides.assert_same(&command);
        }
    }
}
