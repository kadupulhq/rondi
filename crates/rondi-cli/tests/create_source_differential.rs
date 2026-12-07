#![cfg(unix)]
//! RRDtool differential for `rrdtool create --source` (prefill,
//! docs/compatibility/create.md section 12). Each case builds one to three
//! sources with RRDtool (random steps, data sources, archives,
//! Holt-Winters archives and updates; some patched to versions 0001, 0004
//! and 0005), then runs the same random `create` on both sides: several
//! sources, repeated sources, mappings with and without an index, mixed
//! types, `COMPUTE`, `--start` before, at and after the sources' last
//! update, `--template`, `-O` and an output equal to a source. A third of
//! the cases use 1- and 10-second sources and targets of 1 to 11 seconds
//! (see `Mode::Fine`). Created
//! files are compared in masked form (CR-60). The generator is seeded, so a
//! failure reproduces; `RONDI_CREATE_SOURCE_CASES` sets the case count.

mod common;

use std::path::Path;
use std::process::Command;

/// xorshift64*: small, deterministic and good enough to pick inputs.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    fn range(&mut self, low: i64, high: i64) -> i64 {
        low + self.below((high - low + 1) as u64) as i64
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    fn pick<T: Copy>(&mut self, pool: &[T]) -> T {
        pool[self.below(pool.len() as u64) as usize]
    }
}

const NAMES: &[&str] = &["a", "b", "c", "d"];
const TYPES: &[&str] = &["GAUGE", "GAUGE", "COUNTER", "DERIVE", "ABSOLUTE"];
const CFS: &[&str] = &["AVERAGE", "AVERAGE", "MIN", "MAX", "LAST"];
const XFFS: &[&str] = &["0.5", "0.5", "0", "0.25", "0.75", "0.99"];

/// Random archive definitions. For a source, `distinct` keeps one archive
/// per consolidation function and PDPs per row: RRDtool's order among such
/// archives is an open question (CR-96), pinned by vectors instead.
fn archives(rng: &mut Rng, max_rows: i64, distinct: bool) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut words: Vec<String> = Vec::new();
    for _ in 0..rng.range(1, 5) {
        let (cf, xff) = (rng.pick(CFS), rng.pick(XFFS));
        let (pdps, rows) = (rng.pick(&[1, 1, 1, 2, 3, 4, 6]), rng.range(1, max_rows));
        if distinct && !seen.insert((cf, pdps)) {
            continue;
        }
        words.push(format!("RRA:{cf}:{xff}:{pdps}:{rows}"));
    }
    if rng.chance(20) {
        words.push(format!(
            "RRA:{}:{}:{}:0.1:{}",
            rng.pick(&["HWPREDICT", "MHWPREDICT"]),
            rng.range(4, 20),
            rng.pick(&["0.1", "0.5"]),
            rng.range(2, 6)
        ));
    }
    words
}

fn rrdtool(dir: &Path, args: &[String]) -> std::process::Output {
    Command::new("rrdtool")
        .args(args)
        .current_dir(dir)
        .env("TZ", "UTC")
        .env("LC_ALL", "C")
        .env_remove("RRDCACHED_ADDRESS")
        .output()
        .unwrap()
}

struct SourceFile {
    name: String,
    last_update: i64,
}

/// How a case is drawn.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Up to three sources of any shape, steps of 10 seconds and more.
    Broad,
    /// One source with a 1- or 10-second step, irregular updates and a
    /// single 1-PDP archive, and targets with steps of 1 to 11 seconds:
    /// the one-second rules of CR-86 and the 1-second step of CR-91 and
    /// CR-92. One candidate per target archive keeps the cases out of the
    /// open CR-96 patterns that need a second candidate; the
    /// single-candidate pattern (an unknown first piece from a row that
    /// starts before the target row) did not show in 1,000 fine cases.
    Fine,
}

/// Creates and updates one source in `dir`, or `None` if RRDtool refuses
/// the random definitions.
fn make_source(rng: &mut Rng, dir: &Path, name: &str, base: i64, mode: Mode) -> Option<SourceFile> {
    let step = match mode {
        Mode::Broad => rng.pick(&[10, 20, 30, 60, 60, 90, 120, 300]),
        Mode::Fine => rng.pick(&[1, 1, 1, 10]),
    };
    let start = base + rng.range(-3000, 3000);
    let mut names: Vec<&str> = NAMES.to_vec();
    let count = rng.range(1, 3) as usize;
    let mut chosen = Vec::new();
    for _ in 0..count {
        chosen.push(names.remove(rng.below(names.len() as u64) as usize));
    }
    let types: Vec<&str> = chosen.iter().map(|_| rng.pick(TYPES)).collect();
    let mut args: Vec<String> = [
        "create",
        name,
        "-b",
        &start.to_string(),
        "-s",
        &step.to_string(),
    ]
    .map(String::from)
    .to_vec();
    for (ds, kind) in chosen.iter().zip(&types) {
        args.push(format!(
            "DS:{ds}:{kind}:{}:U:U",
            step * rng.pick(&[2, 3, 10])
        ));
    }
    if mode == Mode::Fine {
        args.push(format!("RRA:AVERAGE:0.5:1:{}", rng.range(40, 300)));
    } else {
        if rng.chance(10) {
            args.push(format!("DS:cp:COMPUTE:{},2,*", chosen[0]));
        }
        args.extend(archives(rng, 30, true));
    }
    if !rrdtool(dir, &args).status.success() {
        return None;
    }
    let unknown = rng.below(40);
    let mut counters: Vec<i64> = types.iter().map(|_| rng.range(0, 1000)).collect();
    let mut time = start;
    let mut updates = vec!["update".to_owned(), name.to_owned()];
    let updates_wanted = match mode {
        Mode::Broad => rng.range(0, 80),
        Mode::Fine => rng.range(20, 200),
    };
    for _ in 0..updates_wanted {
        let irregular = rng.range(1, step * 4);
        time += rng.pick(&[
            step,
            step,
            step,
            (step / 2).max(1),
            step * 2,
            step * 3,
            irregular,
        ]);
        let values: Vec<String> = types
            .iter()
            .zip(&mut counters)
            .map(|(kind, counter)| {
                if rng.below(100) < unknown {
                    "U".to_owned()
                } else if matches!(*kind, "COUNTER" | "DERIVE") {
                    *counter += rng.range(0, 500);
                    counter.to_string()
                } else {
                    format!("{}.{}", rng.range(0, 99), rng.range(0, 999_999))
                }
            })
            .collect();
        updates.push(format!("{time}:{}", values.join(":")));
    }
    if updates.len() > 2 && !rrdtool(dir, &updates).status.success() {
        return None;
    }
    let path = dir.join(name);
    let mut bytes = std::fs::read(&path).unwrap();
    let word = |bytes: &[u8], at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let live = 128 + 120 * (word(&bytes, 24) + word(&bytes, 32)) as usize;
    let last_update = word(&bytes, live) as i64;
    match rng.below(100) {
        // CR-82: the 0001 layout has an 8-byte live head.
        0..7 => {
            bytes[4..8].copy_from_slice(b"0001");
            bytes.drain(live + 8..live + 16);
        }
        7..12 => bytes[4..8].copy_from_slice(rng.pick(&[b"0004", b"0005"])),
        _ => {}
    }
    std::fs::write(&path, bytes).unwrap();
    Some(SourceFile {
        name: name.to_owned(),
        last_update,
    })
}

/// Random archives for a target of a [`Mode::Fine`] case: several PDPs per
/// row and the xff values around (p − 1)/p where CR-91's 1-second rule
/// turns all-unknown PDPs into the empty fold.
fn fine_archives(rng: &mut Rng) -> Vec<String> {
    (0..rng.range(1, 4))
        .map(|_| {
            format!(
                "RRA:{}:{}:{}:{}",
                rng.pick(&["AVERAGE", "MIN", "MAX", "LAST"]),
                rng.pick(&[
                    "0.1", "0.5", "0.6", "0.7", "0.74", "0.76", "0.8", "0.9", "0.95"
                ]),
                rng.pick(&[1, 2, 3, 4, 5, 10]),
                rng.range(5, 60)
            )
        })
        .collect()
}

/// The random `create` arguments for `sources`.
fn command(rng: &mut Rng, sources: &[SourceFile], mode: Mode) -> Vec<String> {
    // A repeated 1-second source is a second candidate, which CR-96
    // leaves open; fine cases name their source once.
    let order: Vec<&SourceFile> = if mode == Mode::Broad && rng.chance(30) {
        (0..rng.range(1, 3))
            .map(|_| &sources[rng.below(sources.len() as u64) as usize])
            .collect()
    } else {
        sources.iter().collect()
    };
    let output = if rng.chance(8) {
        order[0].name.clone()
    } else {
        "o.rrd".to_owned()
    };
    let mut args = vec!["create".to_owned(), output];
    for source in &order {
        args.push(rng.pick(&["-r", "--source"]).to_owned());
        args.push(source.name.clone());
    }
    if rng.chance(5) {
        args.push("-O".to_owned());
    }
    let latest = sources
        .iter()
        .map(|source| source.last_update)
        .max()
        .unwrap();
    match rng.below(100) {
        0..15 => args.extend(["-b".to_owned(), latest.to_string()]),
        // In a fine case, a start past the sources leaves the newest PDPs
        // unknown (CR-92 with a 1-second step).
        15..45 => {
            let spread = if mode == Mode::Fine { 100 } else { 4000 };
            args.extend([
                "-b".to_owned(),
                (latest + rng.range(-spread, spread)).to_string(),
            ]);
        }
        _ => {}
    }
    let step = match mode {
        Mode::Broad => rng.pick(&[10, 20, 30, 60, 60, 60, 90, 120, 300]),
        Mode::Fine => rng.pick(&[1, 1, 1, 2, 3, 5, 9, 11]),
    }
    .to_string();
    let template = mode == Mode::Broad && rng.chance(8);
    if template {
        let name = sources[rng.below(sources.len() as u64) as usize]
            .name
            .clone();
        args.extend(["-t".to_owned(), name]);
        if rng.chance(50) {
            args.extend(["-s".to_owned(), step]);
        }
    } else {
        args.extend(["-s".to_owned(), step]);
    }
    let mut pool = vec!["a", "b", "c", "d", "e", "f"];
    let mut defined: Vec<&str> = Vec::new();
    let count = if template && rng.chance(50) {
        0
    } else {
        rng.range(1, 3)
    };
    for _ in 0..count {
        let name = pool.remove(rng.below(pool.len() as u64) as usize);
        let lookup = match rng.below(4) {
            0 | 1 => name.to_owned(),
            2 => format!("{name}={}", rng.pick(&["a", "b", "c", "d", "cp"])),
            _ => format!(
                "{name}={}[{}]",
                rng.pick(NAMES),
                rng.range(0, order.len() as i64 + 1)
            ),
        };
        if !defined.is_empty() && rng.chance(8) {
            args.push(format!("DS:{lookup}:COMPUTE:{},3,*", defined[0]));
        } else {
            args.push(format!("DS:{lookup}:{}:600:U:U", rng.pick(TYPES)));
        }
        defined.push(name);
    }
    if mode == Mode::Fine {
        args.extend(fine_archives(rng));
    } else if !template || rng.chance(50) {
        args.extend(archives(rng, 40, false));
    }
    args
}

/// A created file in comparison form (CR-60): [`common::masked_rrd`], and
/// the `seasonal_smooth_idx` of seasonal archives zeroed, since RRDtool
/// derives it from the file name (HW-2, CR-div-smooth-idx).
fn masked(bytes: &[u8]) -> Vec<u8> {
    let mut out = common::masked_rrd(bytes);
    let word = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()) as usize;
    let (ds, rra) = (word(24), word(32));
    for index in 0..rra {
        let record = 128 + 120 * ds + 120 * index;
        let cf = &bytes[record..record + 20];
        if cf.starts_with(b"SEASONAL\0") || cf.starts_with(b"DEVSEASONAL\0") {
            out[record + 72..record + 80].fill(0);
        }
    }
    out
}

/// The status, standard error and every file of a directory, the created
/// file in masked form.
type Outcome = (Option<i32>, String, Vec<(String, Vec<u8>)>);

/// The [`Outcome`] of running `args` in `dir`.
fn outcome(program: &Path, dir: &Path, args: &[String]) -> Outcome {
    let output = Command::new(program)
        .args(args)
        .current_dir(dir)
        .env("TZ", "UTC")
        .env("LC_ALL", "C")
        .env_remove("RRDCACHED_ADDRESS")
        .output()
        .unwrap();
    let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let bytes = std::fs::read(entry.path()).unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            // Only the file just created is in the 64-bit layout that
            // masking expects; sources stay as they are.
            let created = output.status.success() && name == args[1];
            (name, if created { masked(&bytes) } else { bytes })
        })
        .collect();
    files.sort();
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        files,
    )
}

#[test]
fn create_source_matches_rrdtool_on_random_commands() {
    let Some(sides) = common::Sides::new(&[], &[]) else {
        return;
    };
    let cases: u64 = std::env::var("RONDI_CREATE_SOURCE_CASES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(60);
    let mut rng = Rng(0x5eed_c0de_2026_1206);
    let work = tempfile::tempdir().unwrap();
    let mut compared = 0;
    for case in 0..cases {
        let seed = work.path().join(format!("seed{case}"));
        std::fs::create_dir(&seed).unwrap();
        let base = 1_000_000_000 + rng.range(0, 1_000_000);
        let (mode, count) = if rng.chance(35) {
            (Mode::Fine, 1)
        } else {
            (Mode::Broad, rng.range(1, 3))
        };
        let sources: Vec<SourceFile> = (0..count)
            .filter_map(|index| make_source(&mut rng, &seed, &format!("s{index}.rrd"), base, mode))
            .collect();
        if sources.is_empty() {
            continue;
        }
        let args = command(&mut rng, &sources, mode);
        let mut results = Vec::new();
        for (side, program) in [("up", Path::new("rrdtool")), ("ro", sides.rondi())] {
            let dir = work.path().join(format!("{side}{case}"));
            std::fs::create_dir(&dir).unwrap();
            for source in &sources {
                std::fs::copy(seed.join(&source.name), dir.join(&source.name)).unwrap();
            }
            results.push(outcome(program, &dir, &args));
        }
        assert!(
            results[1] == results[0],
            "case {case}: {args:?}\nrrdtool: {:?} {}\nrondi: {:?} {}",
            results[0].0,
            results[0].1,
            results[1].0,
            results[1].1
        );
        compared += 1;
    }
    assert!(compared * 2 > cases, "only {compared} of {cases} cases ran");
}
