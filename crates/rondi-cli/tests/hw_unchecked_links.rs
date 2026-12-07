#![cfg(unix)]
//! Holt-Winters definitions that `create` and `tune` accept unchecked
//! (docs/compatibility/create.md CR-35): links outside the archive list,
//! a seasonal period of 0 (archives of 0 rows), and extra fields. Rondi
//! creates the files as RRDtool 1.11.0 does, and every later command on
//! them stays safe: it matches RRDtool where RRDtool's result is
//! deterministic and in bounds, and otherwise fails cleanly with the file
//! unchanged (holt-winters.md HW-27 and HW-28). The comparisons with
//! RRDtool are skipped without an `rrdtool` on PATH unless
//! `RONDI_REQUIRE_ORACLE=1`; the safety checks always run.

mod common;
#[path = "spec_vectors/mod.rs"]
mod spec_vectors;

use std::path::{Path, PathBuf};
use std::process::Command;

const BASE: [&str; 6] = [
    "-b",
    "1000000000",
    "-s",
    "10",
    "DS:x:GAUGE:20:U:U",
    "RRA:AVERAGE:0.5:1:5",
];

/// The crafted files: name, the `RRA:` words after [`BASE`], and whether
/// the file holds an archive of 0 rows.
const FILES: &[(&str, &[&str], bool)] = &[
    ("past", &["RRA:HWPREDICT:20:0.1:0.01:5:9"], false),
    ("zero", &["RRA:HWPREDICT:20:0.1:0.01:5:0"], false),
    ("neg", &["RRA:MHWPREDICT:20:0.1:0.01:5:-3"], false),
    ("huge", &["RRA:HWPREDICT:20:0.1:0.01:5:2147483647"], false),
    (
        "seaspast",
        &["RRA:HWPREDICT:20:0.1:0.01:5:3", "RRA:SEASONAL:5:0.1:9"],
        false,
    ),
    (
        "seaszero",
        &["RRA:HWPREDICT:20:0.1:0.01:5:3", "RRA:SEASONAL:5:0.1:0"],
        false,
    ),
    (
        "devppast",
        &[
            "RRA:HWPREDICT:20:0.1:0.01:5:3",
            "RRA:SEASONAL:5:0.1:2",
            "RRA:DEVSEASONAL:5:0.1:2",
            "RRA:DEVPREDICT:20:99",
        ],
        false,
    ),
    (
        "failzero",
        &[
            "RRA:HWPREDICT:20:0.1:0.01:5:3",
            "RRA:SEASONAL:5:0.1:2",
            "RRA:DEVSEASONAL:5:0.1:2",
            "RRA:FAILURES:20:7:9:0",
        ],
        false,
    ),
    (
        "xperiod0",
        &["RRA:HWPREDICT:20:0.1:0.01:0:3", "RRA:SEASONAL:5:0.1:2"],
        false,
    ),
    ("period0", &["RRA:HWPREDICT:20:0.1:0.01:0"], true),
    ("mperiod0", &["RRA:MHWPREDICT:20:0.1:0.01:0"], true),
];

/// Whether Rondi matches RRDtool or refuses the command.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Expect {
    Same,
    /// RRDtool reads or writes outside the file, crashes or does not
    /// finish; Rondi exits 1 with an `ERROR:` line and changes nothing.
    Refused,
}

/// Which files a command is refused on.
#[derive(Clone, Copy)]
enum Refuse {
    Never,
    /// Every file but `xperiod0`, whose links are all in range: an
    /// `update` argument that completes a PDP (HW-26 to HW-28).
    UnlessLinked,
    /// Files with an archive of 0 rows (HW-28).
    ZeroRows,
}

/// Each command, `{f}` standing for the file, and when it is refused.
const COMMANDS: &[(&str, Refuse)] = &[
    (
        "update {f} 1000000010:1 1000000020:2 1000000030:3 1000000040:4 1000000050:5",
        Refuse::UnlessLinked,
    ),
    ("update {f} 1000000010:1", Refuse::UnlessLinked),
    ("update {f} 1000000200:5", Refuse::UnlessLinked),
    // Arguments that complete no PDP, and the errors that come before one,
    // behave as on any other file (HW-27, HW-28).
    ("update {f} 1000000001:1 1000000005:2", Refuse::Never),
    ("updatev {f} 1000000001:1 1000000009:2", Refuse::Never),
    ("update {f} 999999990:1", Refuse::Never),
    ("update {f} 1000000000:1", Refuse::Never),
    ("update {f} 1000000001:1 1000000001:2", Refuse::Never),
    ("update {f} 1000000015:abc", Refuse::Never),
    (
        "update --skip-past-updates {f} 999999990:1 1000000003:4",
        Refuse::Never,
    ),
    (
        "updatev {f} 1000000010:1 1000000020:2",
        Refuse::UnlessLinked,
    ),
    (
        "fetch {f} AVERAGE -s 999999900 -e 1000000000",
        Refuse::Never,
    ),
    (
        "fetch {f} HWPREDICT -s 999999900 -e 1000000000",
        Refuse::Never,
    ),
    (
        "fetch {f} MHWPREDICT -s 999999900 -e 1000000000",
        Refuse::Never,
    ),
    (
        "fetch {f} SEASONAL -s 999999900 -e 1000000000",
        Refuse::ZeroRows,
    ),
    (
        "fetch {f} FAILURES -s 999999900 -e 1000000000",
        Refuse::ZeroRows,
    ),
    ("dump {f}", Refuse::Never),
    ("info {f}", Refuse::Never),
    ("first --rraindex 2 {f}", Refuse::Never),
    ("last {f}", Refuse::Never),
    ("lastupdate {f}", Refuse::Never),
    (
        "xport -s 999999900 -e 1000000000 DEF:a={f}:x:AVERAGE XPORT:a",
        Refuse::Never,
    ),
    (
        "graph /dev/null -s 999999900 -e 1000000000 DEF:a={f}:x:AVERAGE LINE:a#f00 PRINT:a:AVERAGE:%lf",
        Refuse::Never,
    ),
    ("tune {f} --alpha 0.2", Refuse::Never),
    ("tune {f} --gamma 0.2", Refuse::Never),
    ("tune {f} --smoothing-window 0.2", Refuse::Never),
    ("tune {f} --window-length 5", Refuse::Never),
    ("tune {f} --aberrant-reset x", Refuse::Never),
    ("tune {f} RRA#1:+3", Refuse::ZeroRows),
    ("tune {f} DELRRA:0", Refuse::ZeroRows),
    ("tune {f} RRA:AVERAGE:0.5:1:3", Refuse::ZeroRows),
    ("tune {f} --step 5 RRA:AVERAGE:0.5:1:3", Refuse::ZeroRows),
    ("tune {f} RRA:HWPREDICT:20:0.1:0.01:0", Refuse::ZeroRows),
    ("resize {f} 1 GROW 3", Refuse::Never),
    ("resize {f} 2 GROW 3", Refuse::ZeroRows),
    ("resize {f} 2 SHRINK 1", Refuse::Never),
];

fn expectation(refuse: Refuse, file: &str, zero_rows: bool) -> Expect {
    let refused = match refuse {
        Refuse::Never => false,
        Refuse::UnlessLinked => file != "xperiod0",
        Refuse::ZeroRows => zero_rows,
    };
    if refused {
        Expect::Refused
    } else {
        Expect::Same
    }
}

struct Run {
    status: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn run(program: &Path, dir: &Path, args: &[String]) -> Run {
    let output = Command::new(program)
        .args(args)
        .current_dir(dir)
        .env("TZ", "UTC")
        .env("LC_ALL", "C")
        .env_remove("RRDCACHED_ADDRESS")
        .output()
        .unwrap();
    Run {
        status: output.status.code(),
        stdout: output.stdout,
        stderr: output.stderr,
    }
}

fn words(text: &str, file: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|word| word.replace("{f}", file))
        .collect()
}

/// A directory with the Rondi binary under the `rrdtool` name and the
/// crafted files, all created by Rondi.
struct Bench {
    _temp: tempfile::TempDir,
    root: PathBuf,
    rondi: PathBuf,
}

impl Bench {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let bin = root.join("bin");
        std::fs::create_dir(&bin).unwrap();
        let rondi = bin.join("rrdtool");
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rondi"), &rondi).unwrap();
        let inputs = root.join("inputs");
        std::fs::create_dir(&inputs).unwrap();
        for (name, rras, _) in FILES {
            let mut args = vec!["create".to_owned(), format!("{name}.rrd")];
            args.extend(
                BASE.iter()
                    .chain(rras.iter())
                    .map(|word| (*word).to_owned()),
            );
            let created = run(&rondi, &inputs, &args);
            assert_eq!(created.status, Some(0), "{name}: {:?}", created.stderr);
        }
        Self {
            _temp: temp,
            root,
            rondi,
        }
    }

    fn input(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.root.join("inputs").join(format!("{name}.rrd"))).unwrap()
    }

    /// A fresh directory holding `f.rrd` with the bytes of `input`.
    fn workdir(&self, label: &str, input: &[u8]) -> PathBuf {
        let dir = self.root.join(label);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("f.rrd"), input).unwrap();
        dir
    }
}

/// The files a command leaves, in comparison form.
fn results(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let bytes = std::fs::read(dir.join(&name)).unwrap();
            let folded = spec_vectors::folded(&vec![(format!("file:{name}"), bytes)]);
            let body = spec_vectors::masked(&folded[0].1);
            (name, body)
        })
        .collect()
}

fn assert_refused(label: &str, result: &Run, dir: &Path, input: &[u8]) {
    assert_eq!(
        result.status,
        Some(1),
        "{label}: {:?}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        result.stderr.starts_with(b"ERROR: "),
        "{label}: {:?}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        std::fs::read(dir.join("f.rrd")).unwrap(),
        input,
        "{label}: file changed"
    );
    assert!(
        !dir.join("resize.rrd").exists(),
        "{label}: wrote resize.rrd"
    );
}

/// Every command on every crafted file Rondi creates ends with status 0
/// or 1, never a signal, and the refused ones change nothing.
#[test]
fn crafted_files_stay_safe() {
    let bench = Bench::new();
    for (name, _, zero_rows) in FILES {
        let input = bench.input(name);
        for (command, refuse) in COMMANDS {
            let label = format!("{name}: {command}");
            let dir = bench.workdir("safe", &input);
            let result = run(&bench.rondi, &dir, &words(command, "f.rrd"));
            match expectation(*refuse, name, *zero_rows) {
                Expect::Refused => assert_refused(&label, &result, &dir, &input),
                Expect::Same => {
                    assert!(
                        matches!(result.status, Some(0 | 1)),
                        "{label}: {:?}",
                        result.status
                    );
                    if result.status == Some(1) {
                        assert!(result.stderr.starts_with(b"ERROR: "), "{label}");
                    }
                }
            }
        }
        // The arguments before the one that completes a PDP are kept, as
        // for any argument that fails (update.md UP-34).
        if *name != "xperiod0" {
            let label = format!("{name}: partial update");
            let dir = bench.workdir("safe", &input);
            let first = run(
                &bench.rondi,
                &dir,
                &words("update f.rrd 1000000001:1 1000000005:2", ""),
            );
            assert_eq!(first.status, Some(0), "{label}");
            let kept = std::fs::read(dir.join("f.rrd")).unwrap();
            let dir = bench.workdir("safe", &input);
            let result = run(
                &bench.rondi,
                &dir,
                &words("update f.rrd 1000000001:1 1000000005:2 1000000015:3", ""),
            );
            assert_refused(&label, &result, &dir, &kept);
        }
        // `restore` of the file's dump: RRDtool refuses a database of no
        // rows (restore.md RS-63), so a file with an archive of 0 rows does
        // not round-trip.
        let dir = bench.workdir("safe", &input);
        let dumped = run(&bench.rondi, &dir, &words("dump f.rrd", ""));
        assert_eq!(dumped.status, Some(0), "{name}: dump");
        std::fs::write(dir.join("f.xml"), &dumped.stdout).unwrap();
        let restored = run(&bench.rondi, &dir, &words("restore f.xml r.rrd", ""));
        if *zero_rows {
            assert_eq!(restored.status, Some(1), "{name}: restore");
            assert!(restored.stderr.starts_with(b"ERROR: "), "{name}: restore");
            assert!(!dir.join("r.rrd").exists());
        } else {
            assert_eq!(restored.status, Some(0), "{name}: restore");
        }
    }
}

/// Rondi's `tune` adds a group with a period of 0 as RRDtool does: the
/// archives of 0 rows get current row 2^64 - 1 (TM-27, TM-71), and the
/// file then behaves as one `create` made (HW-28).
#[test]
fn tune_added_zero_period_group_stays_safe() {
    let bench = Bench::new();
    let dir = bench.workdir("tuned", &bench.input("past"));
    let plain = run(
        &bench.rondi,
        &dir,
        &words(
            "create t.rrd -b 1000000000 -s 10 DS:x:GAUGE:20:U:U RRA:AVERAGE:0.5:1:5",
            "",
        ),
    );
    assert_eq!(plain.status, Some(0));
    let tuned = run(
        &bench.rondi,
        &dir,
        &words("tune t.rrd RRA:HWPREDICT:20:0.1:0.01:0", ""),
    );
    assert_eq!(
        tuned.status,
        Some(0),
        "{:?}",
        String::from_utf8_lossy(&tuned.stderr)
    );
    let info = run(&bench.rondi, &dir, &words("info t.rrd", ""));
    let info = String::from_utf8(info.stdout).unwrap();
    for (index, rows, cur_row) in [
        (1, 20, "19"),
        (2, 0, "18446744073709551615"),
        (3, 0, "18446744073709551615"),
        (4, 20, "19"),
        (5, 0, "18446744073709551615"),
    ] {
        assert!(
            info.contains(&format!("rra[{index}].rows = {rows}\n")),
            "{info}"
        );
        assert!(
            info.contains(&format!("rra[{index}].cur_row = {cur_row}\n")),
            "{info}"
        );
    }
    let input = std::fs::read(dir.join("t.rrd")).unwrap();
    for (command, refuse) in COMMANDS {
        let label = format!("tuned: {command}");
        let dir = bench.workdir("tuned-run", &input);
        let result = run(&bench.rondi, &dir, &words(command, "f.rrd"));
        match expectation(*refuse, "tuned", true) {
            Expect::Refused => assert_refused(&label, &result, &dir, &input),
            Expect::Same => assert!(matches!(result.status, Some(0 | 1)), "{label}"),
        }
    }
}

fn oracle() -> bool {
    if Command::new("rrdtool").arg("--version").output().is_err() {
        common::skipped("skipping CR-35 differential: rrdtool is not installed".into());
        return false;
    }
    common::require_oracle();
    true
}

/// RRDtool on x86_64 divides by the row count of an archive of 0 rows and
/// dies from SIGFPE in `create`, `tune`, `fetch` and `restore`
/// (holt-winters.md HW-28), so those comparisons run on the other builds.
const DIVIDES_BY_ZERO_TRAPS: bool = cfg!(target_arch = "x86_64");

/// Every command whose result RRDtool defines, on byte-identical copies
/// of the crafted files: same status, output and resulting files.
#[test]
fn crafted_files_like_rrdtool() {
    if !oracle() {
        return;
    }
    let bench = Bench::new();
    let upstream = PathBuf::from("rrdtool");
    let mut failures = Vec::new();
    for (name, _, zero_rows) in FILES {
        let input = bench.input(name);
        let mut commands: Vec<String> = COMMANDS
            .iter()
            .filter(|(_, refuse)| expectation(*refuse, name, *zero_rows) == Expect::Same)
            .filter(|(command, _)| !(DIVIDES_BY_ZERO_TRAPS && command.ends_with(":0.01:0")))
            .map(|(command, _)| (*command).to_owned())
            .collect();
        if !*zero_rows || !DIVIDES_BY_ZERO_TRAPS {
            commands.push("RESTORE".to_owned());
        }
        for command in commands {
            let mut observed = Vec::new();
            for (side, program) in [("up", &upstream), ("ro", &bench.rondi)] {
                let dir = bench.workdir(side, &input);
                let result = if command == "RESTORE" {
                    let dumped = run(program, &dir, &words("dump f.rrd", ""));
                    std::fs::write(dir.join("f.xml"), dumped.stdout).unwrap();
                    run(program, &dir, &words("restore f.xml r.rrd", ""))
                } else {
                    run(program, &dir, &words(&command, "f.rrd"))
                };
                observed.push((result.status, result.stdout, result.stderr, results(&dir)));
            }
            if observed[0] != observed[1] {
                failures.push(format!(
                    "{name}: {command}: rrdtool {:?} {:?}, rondi {:?} {:?}{}",
                    observed[0].0,
                    String::from_utf8_lossy(&observed[0].2),
                    observed[1].0,
                    String::from_utf8_lossy(&observed[1].2),
                    if observed[0].3 != observed[1].3 {
                        " (files differ)"
                    } else if observed[0].1 != observed[1].1 {
                        " (output differs)"
                    } else {
                        ""
                    }
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `create` and `tune` with the CR-35 words, with and without templates
/// and sources, against RRDtool: same status and error text, and the same
/// file once current rows and smoothing indexes are masked.
#[test]
fn cr35_words_create_like_rrdtool() {
    if !oracle() {
        return;
    }
    let bench = Bench::new();
    let upstream = PathBuf::from("rrdtool");
    let words_cases: &[&str] = &[
        "RRA:HWPREDICT:20:0.1:0.01:5:9",
        "RRA:HWPREDICT:20:0.1:0.01:5:0",
        "RRA:MHWPREDICT:20:0.1:0.01:5:-3",
        "RRA:HWPREDICT:20:0.1:0.01:0:2",
        "RRA:SEASONAL:5:0.1:x",
        "RRA:DEVPREDICT:20:2147483648",
        "RRA:DEVPREDICT:20:-2147483649",
        "RRA:FAILURES:20:7:9:99999999999",
        "RRA:HWPREDICT:20:0.1:0.01:5:2:3",
        "RRA:HWPREDICT:20:1.1:0.01:5:2:3",
        "RRA:HWPREDICT:20:0.1:0.01:50:2:3",
        "RRA:HWPREDICT:20:0.1:0.01:0:2:3",
        "RRA:HWPREDICT:20:0.1:0.01:5:2::3",
        "RRA:SEASONAL:5:0.1:2:smoothing-window=0.3:3",
        "RRA:SEASONAL:5:0.1:2:smoothing-window=0.3:junk",
        "RRA:DEVSEASONAL:5:0.1:2:smoothing-window:3",
        "RRA:SEASONAL:5:0.1:2:smoothing-window=0.3:3:4",
        "RRA:SEASONAL:5:0.1:2:junk:3:4",
        "RRA:SEASONAL:5:0.1:2:smoothing-window=2:3:4",
        "RRA:FAILURES:20:7:9:2:3",
        "RRA:FAILURES:20:7:9:2:smoothing-window=0.3",
        "RRA:FAILURES:20:0:9:2:junk:more",
        "RRA:FAILURES:20:7:9:2:3:4",
        "RRA:DEVPREDICT:20:1:junk",
        "RRA:DEVPREDICT:x:1:junk",
        "RRA:HWPREDICT:20:0.1:0.01:0",
        "RRA:MHWPREDICT:20:0.1:0.01:0 RRA:SEASONAL:5:0.1:4",
    ];
    let mut cases: Vec<(String, bool)> = Vec::new();
    for words_case in words_cases {
        let zero = words_case.contains(":0.01:0") && !words_case.contains(":0.01:0:");
        cases.push((
            format!("create o.rrd {} {}", BASE.join(" "), words_case),
            zero,
        ));
        cases.push((format!("tune v.rrd {words_case}"), zero));
    }
    // Templates copy the definitions as stored (CR-49, CR-52); sources fill
    // the new archives from theirs (CR-55).
    for (extra, zero) in [
        ("-t f.rrd", true),
        ("-t f.rrd RRA:AVERAGE:0.5:1:3", true),
        ("-r f.rrd", false),
        ("-r f.rrd RRA:HWPREDICT:20:0.1:0.01:5", false),
        ("-r f.rrd RRA:HWPREDICT:20:0.1:0.01:0", true),
    ] {
        cases.push((format!("create o.rrd -b 1000000000 -s 10 {extra}"), zero));
        cases.push((
            format!(
                "create o.rrd -b 1000000000 {}",
                extra.replace("f.rrd", "p.rrd")
            ),
            extra.ends_with(":0.01:0"),
        ));
    }
    // Inputs made once by Rondi, so both sides start from the same bytes:
    // `f.rrd` holds archives of 0 rows, `p.rrd` a link past the end, and
    // `v.rrd` values for `tune` to fold into added archives (TM-73).
    let fixtures = bench.workdir("fixtures", &bench.input("period0"));
    for command in [
        "create p.rrd -b 1000000000 -s 10 DS:x:GAUGE:20:U:U RRA:AVERAGE:0.5:1:5 \
         RRA:HWPREDICT:20:0.1:0.01:5:3 RRA:SEASONAL:5:0.1:9",
        "create v.rrd -b 1000000000 -s 10 DS:x:GAUGE:20:U:U RRA:AVERAGE:0.5:1:5 RRA:MAX:0.5:2:5",
        "update v.rrd 1000000010:1 1000000020:2 1000000030:3 1000000045:4",
    ] {
        let words: Vec<String> = command.split_whitespace().map(str::to_owned).collect();
        assert_eq!(
            run(&bench.rondi, &fixtures, &words).status,
            Some(0),
            "{command}"
        );
    }
    let inputs: Vec<(String, Vec<u8>)> = ["f.rrd", "p.rrd", "v.rrd"]
        .iter()
        .map(|name| {
            (
                (*name).to_owned(),
                std::fs::read(fixtures.join(name)).unwrap(),
            )
        })
        .collect();
    let mut failures = Vec::new();
    for (command, zero) in &cases {
        if *zero && DIVIDES_BY_ZERO_TRAPS {
            continue;
        }
        let mut observed = Vec::new();
        for (side, program) in [("up", &upstream), ("ro", &bench.rondi)] {
            let dir = bench.workdir(side, &inputs[0].1);
            for (name, bytes) in &inputs {
                std::fs::write(dir.join(name), bytes).unwrap();
            }
            let result = run(program, &dir, &words(command, ""));
            observed.push((result.status, result.stderr, results(&dir)));
        }
        if observed[0] != observed[1] {
            failures.push(format!(
                "{command}: rrdtool {:?} {:?}, rondi {:?} {:?}{}",
                observed[0].0,
                String::from_utf8_lossy(&observed[0].1),
                observed[1].0,
                String::from_utf8_lossy(&observed[1].1),
                if observed[0].2 != observed[1].2 {
                    " (files differ)"
                } else {
                    ""
                }
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A file for [`cf_and_ds_errors_precede_the_refusal`]: name, RRA words,
/// what to rename (archive or DS, and its index), template, whether the
/// file bytes are compared, and which error is expected.
type ErrorCase = (
    &'static str,
    &'static [&'static str],
    (bool, usize),
    &'static str,
    bool,
    &'static str,
);

/// Renames archive `index`'s consolidation function, or data source
/// `index`'s type, in a 64-bit little-endian file.
fn renamed(bytes: &[u8], archive: bool, index: usize, name: &str) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let sources = u64::from_le_bytes(out[24..32].try_into().unwrap()) as usize;
    let at = if archive {
        128 + 120 * sources + 120 * index
    } else {
        128 + 120 * index + 20
    };
    out[at..at + 20].fill(0);
    out[at..at + name.len()].copy_from_slice(name.as_bytes());
    out
}

/// An unknown consolidation function or a pending DS type error
/// (update.md UP-40, UP-41) is reported before the refusal of HW-27 and
/// HW-28, since RRDtool reports it before it reaches an archive of 0 rows
/// or a link outside the list. Rondi's error is checked always, and
/// compared with RRDtool's (with the resulting file, where no
/// Holt-Winters archive precedes the unknown function, UP-41) when the
/// oracle is present.
#[test]
fn cf_and_ds_errors_precede_the_refusal() {
    const ZERO: &str = "RRA:HWPREDICT:5:0.1:0.0035:0";
    const LINK: &str = "RRA:HWPREDICT:5:0.1:0.0035:5:9";
    let cases: &[ErrorCase] = &[
        (
            "cf0-zero",
            &["RRA:AVERAGE:0.5:1:5", ZERO],
            (true, 0),
            "",
            true,
            "cf",
        ),
        (
            "cf1-zero",
            &["RRA:MAX:0.5:1:5", "RRA:AVERAGE:0.5:1:5", ZERO],
            (true, 1),
            "",
            true,
            "cf",
        ),
        (
            "cf-after-zero",
            &["RRA:AVERAGE:0.5:1:5", ZERO, "RRA:MAX:0.5:1:5"],
            (true, 6),
            "",
            false,
            "cf",
        ),
        (
            "cf-after-link",
            &["RRA:AVERAGE:0.5:1:5", LINK, "RRA:MAX:0.5:1:5"],
            (true, 2),
            "",
            false,
            "cf",
        ),
        (
            "cf-before-link",
            &["RRA:AVERAGE:0.5:1:5", "RRA:MAX:0.5:1:5", LINK],
            (true, 1),
            "",
            true,
            "cf",
        ),
        (
            "ds-zero",
            &["RRA:AVERAGE:0.5:1:5", ZERO],
            (false, 1),
            "x",
            true,
            "ds",
        ),
        (
            "ds-link",
            &["RRA:AVERAGE:0.5:1:5", "RRA:HWPREDICT:5:0.1:0.0035:4:9"],
            (false, 1),
            "x",
            true,
            "ds",
        ),
    ];
    let bench = Bench::new();
    let live = oracle();
    let upstream = PathBuf::from("rrdtool");
    let mut failures = Vec::new();
    for (name, rras, (archive, index), template, bytes, error) in cases {
        let dir = bench.workdir("cfds", b"");
        let mut args: Vec<String> = ["create", "f.rrd", "-b", "1000000000", "-s", "10"]
            .iter()
            .map(|word| (*word).to_owned())
            .collect();
        args.push("DS:x:GAUGE:20:U:U".into());
        if !*archive {
            args.push("DS:y:GAUGE:20:U:U".into());
        }
        args.extend(rras.iter().map(|word| (*word).to_owned()));
        assert_eq!(run(&bench.rondi, &dir, &args).status, Some(0), "{name}");
        let input = renamed(
            &std::fs::read(dir.join("f.rrd")).unwrap(),
            *archive,
            *index,
            if *archive { "BOGUSXX" } else { "BOGUS" },
        );
        let expected = match *error {
            "cf" => "ERROR: f.rrd: unknown consolidation function 'BOGUSXX'\n",
            _ => "ERROR: f.rrd: unknown data acquisition function 'BOGUS'\n",
        };
        for updates in [
            "1000000005:1 1000000015:2 1000000025:3",
            "1000000015:2",
            "1000000005:1 1000000035:2",
        ] {
            let mut words = vec!["update".to_owned()];
            if !template.is_empty() {
                words.extend(["-t".to_owned(), (*template).to_owned()]);
            }
            words.push("f.rrd".into());
            words.extend(updates.split(' ').map(str::to_owned));
            let label = format!("{name}: {updates}");
            let mut observed = Vec::new();
            let sides: &[(&str, &PathBuf)] = if live {
                &[("ro", &bench.rondi), ("up", &upstream)]
            } else {
                &[("ro", &bench.rondi)]
            };
            for (side, program) in sides {
                let dir = bench.workdir(side, &input);
                let result = run(program, &dir, &words);
                observed.push((
                    result.status,
                    String::from_utf8_lossy(&result.stderr).into_owned(),
                    std::fs::read(dir.join("f.rrd")).unwrap(),
                ));
            }
            let (status, stderr, _) = &observed[0];
            if *status != Some(1) || stderr != expected {
                failures.push(format!("{label}: rondi {status:?} {stderr:?}"));
            }
            if let [rondi, reference] = observed.as_slice()
                && (rondi.0 != reference.0
                    || rondi.1 != reference.1
                    || (*bytes && rondi.2 != reference.2))
            {
                failures.push(format!(
                    "{label}: rrdtool {:?} {:?}, rondi {:?} {:?}{}",
                    reference.0,
                    reference.1,
                    rondi.0,
                    rondi.1,
                    if rondi.2 != reference.2 {
                        " (files differ)"
                    } else {
                        ""
                    }
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
