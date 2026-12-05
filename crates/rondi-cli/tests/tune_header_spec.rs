#![cfg(unix)]
//! Frozen vectors for the `rrdtool tune` data source header options
//! (`-h`, `-i`, `-a`, `-d`, `-r`). The behavior is specified in
//! docs/compatibility/tune-header.md; the vectors under
//! tests/data/tune_header were recorded from RRDtool 1.11.0 by
//! scripts/gen-tune-header-vectors.py, in the format of the `tune_modify`
//! vectors.
//!
//! Each case copies a frozen input file, runs `tune` on it and compares the
//! exit status, output, resulting file bytes and the `info` and `dump` text
//! of the result. With an RRDtool 1.11.0 oracle on PATH, or always under
//! RONDI_REQUIRE_ORACLE=1, the cases also run live against it.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

const DATA: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/tune_header");

/// What Rondi must do for a case, relative to the recorded RRDtool result.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Expect {
    /// Reproduce the vector: status, output, bytes, `info` and `dump`.
    Same,
    /// RRDtool damages a `COMPUTE` formula (TH-11). Rondi fails with its own
    /// message and leaves the bytes the earlier options wrote.
    RefuseOwn,
}

struct Case {
    id: String,
    input: String,
    expect: Expect,
    args: Vec<String>,
}

#[derive(Debug, PartialEq)]
struct Outcome {
    /// Exit code, or None when the process died from a signal.
    status: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

struct Vector {
    outcome: Outcome,
    /// Resulting file; None when the tune left the input untouched.
    file: Option<Vec<u8>>,
    info: Option<Vec<u8>>,
    dump: Option<Vec<u8>>,
    /// For `RefuseOwn`: the file after only the options before the refused
    /// one.
    prefix: Option<Vec<u8>>,
}

fn load_cases() -> Vec<Case> {
    let manifest = std::fs::read_to_string(Path::new(DATA).join("cases.tsv")).unwrap();
    manifest
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let mut fields = line.split('\t');
            let id = fields.next().unwrap().to_owned();
            let input = fields.next().unwrap().to_owned();
            let expect = match fields.next().unwrap() {
                "same" => Expect::Same,
                "refuse-own" => Expect::RefuseOwn,
                other => panic!("{id}: unknown expectation {other}"),
            };
            Case {
                id,
                input,
                expect,
                args: fields.map(str::to_owned).collect(),
            }
        })
        .collect()
}

/// Splits `@@ <id> <section> <length>` framed vectors by case and section.
fn parse_vectors(bytes: &[u8], into: &mut BTreeMap<String, BTreeMap<String, Vec<u8>>>) {
    let mut rest = bytes;
    while !rest.is_empty() {
        let newline = rest.iter().position(|b| *b == b'\n').unwrap();
        let header = std::str::from_utf8(&rest[..newline]).unwrap();
        let mut words = header.split(' ');
        assert_eq!(words.next(), Some("@@"), "bad section header {header:?}");
        let id = words.next().unwrap().to_owned();
        let name = words.next().unwrap().to_owned();
        let length: usize = words.next().unwrap().parse().unwrap();
        let body = &rest[newline + 1..newline + 1 + length];
        into.entry(id).or_default().insert(name, body.to_vec());
        rest = &rest[newline + 1 + length + 1..];
    }
}

/// The recorded results by case id: `expected/<input>.vectors`, with
/// `expected/<input>.linux-<arch>.vectors` replacing cases on Linux for that
/// architecture.
fn load_vectors() -> BTreeMap<String, Vector> {
    let dir = Path::new(DATA).join("expected");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let mut raw = BTreeMap::new();
    for name in names.iter().filter(|name| name.matches('.').count() == 1) {
        parse_vectors(&std::fs::read(dir.join(name)).unwrap(), &mut raw);
    }
    if cfg!(target_os = "linux") {
        let suffix = format!(".linux-{}.vectors", std::env::consts::ARCH);
        for name in names.iter().filter(|name| name.ends_with(&suffix)) {
            let mut overrides = BTreeMap::new();
            parse_vectors(&std::fs::read(dir.join(name)).unwrap(), &mut overrides);
            raw.extend(overrides);
        }
    }
    raw.into_iter()
        .map(|(id, mut parts)| {
            let status = match parts.remove("status").unwrap().as_slice() {
                b"signal" => None,
                code => Some(std::str::from_utf8(code).unwrap().parse().unwrap()),
            };
            let vector = Vector {
                outcome: Outcome {
                    status,
                    stdout: parts.remove("stdout").unwrap(),
                    stderr: parts.remove("stderr").unwrap(),
                },
                file: parts.remove("file"),
                info: parts.remove("info"),
                dump: parts.remove("dump"),
                prefix: parts.remove("prefix"),
            };
            (id, vector)
        })
        .collect()
}

fn input_bytes(case: &Case) -> Vec<u8> {
    std::fs::read(
        Path::new(DATA)
            .join("inputs")
            .join(format!("{}.rrd", case.input)),
    )
    .unwrap()
}

/// The comparison form of a file: on x86_64 the negative quiet NaN the
/// reference writes there is folded into the positive one the recording
/// platform writes.
fn comparable(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    if cfg!(target_arch = "x86_64") {
        let (words, _) = out.as_chunks_mut::<8>();
        for word in words {
            if *word == 0xfff8_0000_0000_0000_u64.to_le_bytes() {
                *word = 0x7ff8_0000_0000_0000_u64.to_le_bytes();
            }
        }
    }
    out
}

fn run(program: &Path, dir: &Path, args: &[&str]) -> Outcome {
    let output = Command::new(program)
        .args(args)
        .current_dir(dir)
        .env("TZ", "UTC")
        .env("LC_ALL", "C")
        .env_remove("RRDCACHED_ADDRESS")
        .output()
        .unwrap();
    Outcome {
        status: output.status.code(),
        stdout: output.stdout,
        stderr: output.stderr,
    }
}

/// A scratch directory and the Rondi binary under the `rrdtool` name.
struct Bench {
    _temp: tempfile::TempDir,
    work: PathBuf,
    rondi: PathBuf,
}

impl Bench {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let work = temp.path().join("work");
        let bin = temp.path().join("bin");
        std::fs::create_dir(&work).unwrap();
        std::fs::create_dir(&bin).unwrap();
        let rondi = bin.join("rrdtool");
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rondi"), &rondi).unwrap();
        Self {
            _temp: temp,
            work,
            rondi,
        }
    }
}

/// Everything one implementation did for one case.
struct Observed {
    outcome: Outcome,
    file: Vec<u8>,
    info: Outcome,
    dump: Outcome,
    leftovers: Vec<String>,
}

fn observe(program: &Path, work: &Path, case: &Case) -> Observed {
    let dir = work.join(&case.id);
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("case.rrd"), input_bytes(case)).unwrap();
    let mut command = vec!["tune", "case.rrd"];
    command.extend(case.args.iter().map(String::as_str));
    let outcome = run(program, &dir, &command);
    let info = run(program, &dir, &["info", "case.rrd"]);
    let dump = run(program, &dir, &["dump", "case.rrd"]);
    let leftovers = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name != "case.rrd")
        .collect();
    Observed {
        outcome,
        file: std::fs::read(dir.join("case.rrd")).unwrap(),
        info,
        dump,
        leftovers,
    }
}

fn show(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    if text.len() > 400 {
        format!("{}...", &text[..400])
    } else {
        text.into_owned()
    }
}

/// First differing offset, for failure messages.
fn first_difference(a: &[u8], b: &[u8]) -> String {
    match a.iter().zip(b).position(|(x, y)| x != y) {
        Some(offset) => format!("first difference at byte {offset} (0x{offset:x})"),
        None => format!("lengths {} and {}", a.len(), b.len()),
    }
}

/// Checks `seen` against the vector. `refuse` applies the case's
/// expectation; without it every case must reproduce the vector, as the
/// live reference does.
fn check(case: &Case, vector: &Vector, seen: &Observed, who: &str, refuse: bool) -> Vec<String> {
    let mut failures = Vec::new();
    let mut fail =
        |what: String| failures.push(format!("{} [{who}] {:?}: {what}", case.id, case.args));
    let input = input_bytes(case);
    if !seen.leftovers.is_empty() {
        fail(format!("left files behind: {:?}", seen.leftovers));
    }
    if refuse && case.expect == Expect::RefuseOwn {
        let stderr = String::from_utf8_lossy(&seen.outcome.stderr);
        let refused = stderr.starts_with("ERROR: cannot change ") && stderr.contains("COMPUTE");
        if seen.outcome.status != Some(1) || !refused || !seen.outcome.stdout.is_empty() {
            fail(format!(
                "expected the TH-11 refusal, got {:?}",
                seen.outcome
            ));
        }
        let want = vector.prefix.as_deref().unwrap_or(&input);
        if comparable(&seen.file) != comparable(want) {
            fail(format!(
                "file differs from the earlier options' result: {}",
                first_difference(&seen.file, want)
            ));
        }
        return failures;
    }
    if seen.outcome != vector.outcome {
        fail(format!(
            "outcome {:?} / {} / {}, expected {:?} / {} / {}",
            seen.outcome.status,
            show(&seen.outcome.stdout),
            show(&seen.outcome.stderr),
            vector.outcome.status,
            show(&vector.outcome.stdout),
            show(&vector.outcome.stderr)
        ));
    }
    let want = vector.file.as_deref().unwrap_or(&input);
    if comparable(&seen.file) != comparable(want) {
        fail(format!(
            "file differs: {}",
            first_difference(&seen.file, want)
        ));
    }
    for (name, recorded, observed) in [
        ("info", &vector.info, &seen.info),
        ("dump", &vector.dump, &seen.dump),
    ] {
        if let Some(recorded) = recorded
            && (observed.status != Some(0) || &observed.stdout != recorded)
        {
            fail(format!(
                "{name} differs: {}",
                first_difference(&observed.stdout, recorded)
            ));
        }
    }
    failures
}

fn report(failures: &[String]) {
    assert!(
        failures.is_empty(),
        "{} failing checks:\n{}",
        failures.len(),
        failures
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// The vector set pins every option, the long forms, the error texts and
/// the TH-11 refusals.
#[test]
fn tune_header_vectors_cover_the_specification() {
    let cases = load_cases();
    assert!(cases.len() >= 150, "only {} cases", cases.len());
    let joined: Vec<String> = cases.iter().map(|case| case.args.join(" ")).collect();
    for needle in [
        "-h ",
        "-i ",
        "-a ",
        "-d ",
        "-r ",
        "--heartbeat",
        "--minimum",
        "--maximum",
        "--data-source-type",
        "--data-source-rename",
    ] {
        assert!(
            joined.iter().any(|args| args.contains(needle)),
            "no case uses {needle}"
        );
    }
    let vectors = load_vectors();
    let mut ids = std::collections::BTreeSet::new();
    for case in &cases {
        assert!(ids.insert(&case.id), "duplicate id {}", case.id);
        let vector = &vectors[&case.id];
        assert_eq!(
            vector.prefix.is_some(),
            case.expect == Expect::RefuseOwn,
            "{}: prefix section",
            case.id
        );
    }
    assert_eq!(vectors.len(), cases.len(), "vectors without a case");
    let errors = vectors
        .values()
        .filter(|vector| vector.outcome.status != Some(0))
        .count();
    assert!(errors >= 40, "only {errors} error cases");
    assert!(
        cases
            .iter()
            .filter(|case| case.expect == Expect::RefuseOwn)
            .count()
            >= 6,
        "too few TH-11 cases"
    );
}

/// Rondi reproduces every frozen vector.
#[test]
fn rondi_matches_frozen_tune_header_vectors() {
    let bench = Bench::new();
    let vectors = load_vectors();
    let mut failures = Vec::new();
    for case in load_cases() {
        let seen = observe(&bench.rondi, &bench.work, &case);
        failures.extend(check(&case, &vectors[&case.id], &seen, "rondi", true));
    }
    report(&failures);
}

/// The pinned RRDtool still produces the frozen vectors on this platform.
#[test]
fn rrdtool_reproduces_tune_header_vectors() {
    if Command::new("rrdtool").arg("--version").output().is_err() {
        common::skipped("skipping live tune header vectors: rrdtool is not installed".into());
        return;
    }
    common::require_oracle();
    let bench = Bench::new();
    let oracle = PathBuf::from("rrdtool");
    let vectors = load_vectors();
    let mut failures = Vec::new();
    for case in load_cases() {
        let seen = observe(&oracle, &bench.work, &case);
        let vector = &vectors[&case.id];
        if case.expect == Expect::RefuseOwn {
            // Only the outcome and bytes: RRDtool's own info and dump crash
            // on some of the files TH-11 refuses.
            let want = vector.file.as_deref().unwrap_or(&[]);
            if seen.outcome != vector.outcome || comparable(&seen.file) != comparable(want) {
                failures.push(format!(
                    "{} [rrdtool] {:?}: outcome {:?} or file differs",
                    case.id, case.args, seen.outcome
                ));
            }
            continue;
        }
        failures.extend(check(&case, vector, &seen, "rrdtool", false));
    }
    report(&failures);
}
