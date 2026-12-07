#![cfg(unix)]
//! RRDtool differentials: `update` on files where `tune` deletions left a
//! computed source referring to itself, to a later source or past the last
//! source (docs/compatibility/tune-modify.md TM-62 and TM-67). The files are
//! created and tuned by RRDtool once and copied to both sides; each scenario
//! then runs the same update commands on both and compares the resulting
//! file bytes and `fetch` output.

mod common;

/// Step 60; the last update of every file is the boundary `T`.
const T: i64 = 1_100_000_040;

/// `create` and `tune` commands for `name`: `sources` are created, then
/// `tune` applies `words` (with `T` as the start, so `T` is the last update).
fn made(name: &str, sources: &[&str], words: &[&str]) -> [Vec<String>; 2] {
    let mut create: Vec<String> = ["create", name, "--start", &T.to_string(), "--step", "60"]
        .map(String::from)
        .to_vec();
    create.extend(sources.iter().map(|source| (*source).to_owned()));
    create.extend([
        "RRA:LAST:0.5:1:20".to_owned(),
        "RRA:AVERAGE:0.5:2:10".to_owned(),
    ]);
    let mut tune = vec!["tune".to_owned(), name.to_owned()];
    tune.extend(words.iter().map(|word| (*word).to_owned()));
    [create, tune]
}

fn fixtures() -> Option<common::Sides> {
    let files = [
        // c = d,10,* with d after c (heartbeats 300 and 120).
        made(
            "forward300.rrd",
            &[
                "DS:a:GAUGE:300:U:U",
                "DS:b:GAUGE:300:U:U",
                "DS:c:COMPUTE:b,10,*",
            ],
            &["DEL:a", "DEL:b", "DS:d:GAUGE:300:U:U"],
        ),
        made(
            "forward120.rrd",
            &[
                "DS:a:GAUGE:120:U:U",
                "DS:b:GAUGE:120:U:U",
                "DS:c:COMPUTE:b,10,*",
            ],
            &["DEL:a", "DEL:b", "DS:d:GAUGE:120:U:U"],
        ),
        // c = c,1,ADDNAN: a reference to itself.
        made(
            "self.rrd",
            &[
                "DS:a:GAUGE:300:U:U",
                "DS:c:COMPUTE:a,1,ADDNAN",
                "DS:d:GAUGE:300:U:U",
            ],
            &["DEL:a"],
        ),
        // c = a,c,+: an earlier source and itself.
        made(
            "selfsum.rrd",
            &[
                "DS:a:GAUGE:300:U:U",
                "DS:b:GAUGE:300:U:U",
                "DS:c:COMPUTE:a,b,+",
            ],
            &["DEL:b"],
        ),
        // e = a,<index 2>,+ in a file of two sources: a dangling index.
        made(
            "dangling.rrd",
            &[
                "DS:a:GAUGE:300:U:U",
                "DS:b:GAUGE:300:U:U",
                "DS:c:GAUGE:300:U:U",
                "DS:e:COMPUTE:a,c,+",
            ],
            &["DEL:b", "DEL:c"],
        ),
        // A computed source read by an earlier one: f = g,2,* before
        // g = d,1,+.
        made(
            "chain.rrd",
            &[
                "DS:d:GAUGE:300:U:U",
                "DS:a:GAUGE:300:U:U",
                "DS:b:GAUGE:300:U:U",
                "DS:f:COMPUTE:b,2,*",
                "DS:g:COMPUTE:d,1,+",
            ],
            &["DEL:a", "DEL:b"],
        ),
    ];
    let setup: Vec<Vec<&str>> = files
        .iter()
        .flatten()
        .map(|command| command.iter().map(String::as_str).collect())
        .collect();
    let setup: Vec<&[&str]> = setup.iter().map(Vec::as_slice).collect();
    common::Sides::new(&setup, &[])
}

/// Copies `base` to a scenario file, runs each update command on both
/// sides, then compares the files and what `fetch` and `info` print.
fn assert_same_updates(sides: &common::Sides, base: &str, case: &str, commands: &[&[String]]) {
    let name = format!("case-{case}.rrd");
    for dir in [&sides.up, &sides.ro] {
        std::fs::copy(dir.join(base), dir.join(&name)).unwrap();
    }
    for arguments in commands {
        let mut command = vec!["update", name.as_str()];
        command.extend(arguments.iter().map(String::as_str));
        let (up, ro) = sides.both(&command, &[]);
        assert_eq!(up.status, Some(0), "{case}: {up:?}");
        assert_eq!(ro, up, "{case}: {command:?}");
    }
    sides.assert_same_file(&name);
    let (start, end) = ((T - 120).to_string(), (T + 1200).to_string());
    for cf in ["LAST", "AVERAGE"] {
        sides.assert_same(&["fetch", &name, cf, "-s", &start, "-e", &end]);
    }
    sides.assert_same(&["info", &name]);
}

/// `T+offset:values` arguments.
fn at(samples: &[(i64, &str)]) -> Vec<String> {
    samples
        .iter()
        .map(|(offset, values)| format!("{}:{values}", T + offset))
        .collect()
}

/// A case name, the file it starts from and its update commands, each a
/// list of `(offset from T, values)` arguments.
type Scenario<'a> = (&'a str, &'a str, &'a [&'a [(i64, &'a str)]]);

fn run_scenarios(sides: &common::Sides, cases: &[Scenario]) {
    for (case, base, commands) in cases {
        let commands: Vec<Vec<String>> = commands.iter().map(|samples| at(samples)).collect();
        let commands: Vec<&[String]> = commands.iter().map(Vec::as_slice).collect();
        assert_same_updates(sides, base, case, &commands);
    }
}

#[test]
fn forward_references_read_the_previous_pass() {
    let Some(sides) = fixtures() else {
        return;
    };
    // d is the only input source of the forward files.
    let cases: &[Scenario] = &[
        // One command: the second step reads the first's d.
        ("one-command", "forward300.rrd", &[&[(60, "2"), (120, "4")]]),
        // Separate commands start again from 0.0.
        (
            "two-commands",
            "forward300.rrd",
            &[&[(60, "2")], &[(120, "4")]],
        ),
        // After an unaligned update, a split update makes two passes.
        ("unaligned", "forward300.rrd", &[&[(30, "2"), (250, "4")]]),
        // After an aligned update, one pass covers every step.
        ("aligned", "forward300.rrd", &[&[(60, "2"), (250, "4")]]),
        // Unknown inputs carry into the next pass.
        (
            "heartbeat",
            "forward120.rrd",
            &[&[(60, "2"), (240, "4"), (300, "5")]],
        ),
        // Arguments completing no step change nothing.
        (
            "no-step",
            "forward300.rrd",
            &[&[(20, "1"), (40, "3"), (60, "2"), (90, "7"), (130, "4")]],
        ),
        // Several single-step arguments and a long gap in one command.
        (
            "many",
            "forward300.rrd",
            &[&[
                (60, "1"),
                (120, "2"),
                (180, "3"),
                (247, "U"),
                (300, "5"),
                (600, "6"),
                (607, "7"),
            ]],
        ),
    ];
    run_scenarios(&sides, cases);
    // A last update under a second before a boundary leaves the next
    // update whole (update.md UP-20), so it makes one pass; one a whole
    // second or more before it splits the update.
    let sub_second = [format!("{}.5:2", T + 59), format!("{}:4", T + 250)];
    assert_same_updates(&sides, "forward300.rrd", "sub-second", &[&sub_second]);
    let fractions = [
        format!("{}:2", T + 60),
        format!("{}.9:3", T + 119),
        format!("{}.25:4", T + 250),
        format!("{}:5", T + 420),
    ];
    assert_same_updates(&sides, "forward300.rrd", "fractions", &[&fractions]);
}

#[test]
fn self_and_dangling_references() {
    let Some(sides) = fixtures() else {
        return;
    };
    let cases: &[Scenario] = &[
        // c = c,1,ADDNAN with d the only input.
        ("self", "self.rrd", &[&[(60, "2"), (120, "4"), (250, "5")]]),
        // c = a,c,+ with a the only input.
        (
            "selfsum",
            "selfsum.rrd",
            &[&[(60, "2"), (130, "4")], &[(250, "5")]],
        ),
        // e = a,<past the end>,+ with a the only input.
        (
            "dangling",
            "dangling.rrd",
            &[&[(60, "2"), (130, "4"), (250, "U"), (300, "6")]],
        ),
        // f = g,2,* and g = d,1,+ with d the only input.
        (
            "chain",
            "chain.rrd",
            &[&[(60, "2"), (130, "4"), (250, "6")], &[(400, "8")]],
        ),
    ];
    run_scenarios(&sides, cases);
}
