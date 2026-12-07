#![cfg(unix)]
//! Random `update` commands on files with Holt-Winters archives in other
//! archive orders (docs/compatibility/holt-winters.md HW-25), compared
//! with RRDtool 1.11.0. RRDtool creates each file, Rondi and RRDtool update
//! byte-identical copies, and the exit status, error text and file bytes
//! must match after every command. The files are not masked: both sides
//! start from the same bytes, so even the creation-time random rows and
//! smoothing indexes (HW-2) are shared. The generator is seeded, so a
//! failure reproduces. Skipped without an `rrdtool` on PATH unless
//! `RONDI_REQUIRE_ORACLE=1`.

mod common;

use std::path::Path;
use std::process::Command;

/// xorshift64*: small, deterministic and good enough to pick values.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn pick<T: Copy>(&mut self, pool: &[T]) -> T {
        pool[self.below(pool.len())]
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

/// One archive definition of a group, with the role of the archive its
/// rra-num names.
struct Member {
    role: char,
    text: String,
    link: Option<char>,
}

/// An explicit group: prediction `P`, `S`easonal, `D`evseasonal and
/// optionally de`V`predict and `F`ailures, with random parameters.
fn group(rng: &mut Rng) -> Vec<Member> {
    let period = rng.pick(&[3, 4, 5, 7, 10, 12]);
    let weight = |rng: &mut Rng| rng.pick(&["0.1", "0.3", "0.5", "0.7", "0.9"]);
    let window = |rng: &mut Rng| {
        if rng.chance(60) {
            format!(":smoothing-window={}", rng.pick(&["0", "0.2", "0.5", "1"]))
        } else {
            String::new()
        }
    };
    let cf = rng.pick(&["HWPREDICT", "MHWPREDICT"]);
    let rows = rng.pick(&[period, 2 * period, 3 * period + 1]);
    // `{link}` stands for the rra-num, filled in once the order is known.
    let mut members = vec![
        Member {
            role: 'P',
            text: format!(
                "RRA:{cf}:{rows}:{}:{}:{period}{{link}}",
                weight(rng),
                weight(rng)
            ),
            link: Some('S'),
        },
        Member {
            role: 'S',
            text: format!(
                "RRA:SEASONAL:{period}:{}{{link}}{}",
                weight(rng),
                window(rng)
            ),
            link: Some('P'),
        },
        Member {
            role: 'D',
            text: format!(
                "RRA:DEVSEASONAL:{period}:{}{{link}}{}",
                weight(rng),
                window(rng)
            ),
            link: Some('P'),
        },
    ];
    if rng.chance(85) {
        members.push(Member {
            role: 'V',
            text: format!("RRA:DEVPREDICT:{}{{link}}", rng.pick(&[5, 12, 30])),
            link: Some('D'),
        });
    }
    if rng.chance(85) {
        let window = 1 + rng.below(28);
        let threshold = 1 + rng.below(window);
        members.push(Member {
            role: 'F',
            text: format!(
                "RRA:FAILURES:{}:{threshold}:{window}{{link}}",
                rng.pick(&[5, 12, 30])
            ),
            link: Some('D'),
        });
    }
    members
}

/// The `create` definitions of one explicit group in a random archive
/// order, with a classic archive somewhere among them.
fn shuffled_group(rng: &mut Rng) -> Vec<String> {
    let mut archives: Vec<Option<Member>> = group(rng).into_iter().map(Some).collect();
    if rng.chance(70) {
        archives.push(None);
    }
    for i in (1..archives.len()).rev() {
        archives.swap(i, rng.below(i + 1));
    }
    let position = |role: char, archives: &[Option<Member>]| {
        archives
            .iter()
            .position(|member| member.as_ref().is_some_and(|member| member.role == role))
            .unwrap()
    };
    archives
        .iter()
        .map(|member| match member {
            None => format!(
                "RRA:{}:0.5:{}:10",
                rng.pick(&["AVERAGE", "MAX", "LAST"]),
                rng.pick(&[1, 3])
            ),
            Some(member) => {
                // rra-num counts from 1 (create.md CR-35).
                let link = member
                    .link
                    .map(|role| format!(":{}", position(role, &archives) + 1))
                    .unwrap_or_default();
                member.text.replace("{link}", &link)
            }
        })
        .collect()
}

/// A reading near a seasonal wave, sometimes unknown or far off.
fn reading(rng: &mut Rng, i: u64) -> String {
    if rng.chance(8) {
        return "U".into();
    }
    if rng.chance(5) {
        return rng.pick(&["500", "-50", "0"]).into();
    }
    let wave = [10, 20, 40, 20][(i % 4) as usize] + i / 4;
    (wave as i64 + rng.pick(&[0, 0, 1, -1])).to_string()
}

/// Up to eight `update` commands of up to 30 arguments from `time` on,
/// mostly one step apart, with split, irregular and long gaps.
fn commands(rng: &mut Rng, mut time: u64, sources: usize) -> Vec<Vec<String>> {
    let mut i = 0;
    (0..1 + rng.below(8))
        .map(|_| {
            (0..1 + rng.below(30))
                .map(|_| {
                    time +=
                        rng.pick(&[10, 10, 10, 10, 10, 10, 10, 10, 5, 7, 13, 20, 30, 50, 200, 3]);
                    i += 1;
                    let values: Vec<String> = (0..sources).map(|_| reading(rng, i)).collect();
                    format!("{time}:{}", values.join(":"))
                })
                .collect()
        })
        .collect()
}

fn run(program: &Path, args: &[&str]) -> (Option<i32>, String) {
    let output = Command::new(program)
        .args(args)
        .env("TZ", "UTC")
        .env("LC_ALL", "C")
        .env_remove("RRDCACHED_ADDRESS")
        .output()
        .unwrap();
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// Creates `count` files from `definitions` with RRDtool and updates a
/// copy with each program; returns the failures.
fn differ(seed: u64, count: usize, definitions: impl Fn(&mut Rng) -> Vec<String>) -> Vec<String> {
    let temp = tempfile::tempdir().unwrap();
    let rondi = temp.path().join("rrdtool");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rondi"), &rondi).unwrap();
    let oracle = Path::new("rrdtool");
    let mut rng = Rng(seed);
    let mut failures = Vec::new();
    for case in 0..count {
        let sources = rng.pick(&[1, 1, 2]);
        let definitions = definitions(&mut rng);
        let source = temp.path().join("source.rrd");
        let mut create = vec![
            "create".to_owned(),
            source.display().to_string(),
            "-b".into(),
            "1000000000".into(),
            "-s".into(),
            "10".into(),
        ];
        for ds in 0..sources {
            let heartbeat = rng.pick(&[20, 40, 1000]);
            create.push(format!("DS:x{ds}:GAUGE:{heartbeat}:U:U"));
        }
        create.extend(definitions.iter().cloned());
        let args: Vec<&str> = create.iter().map(String::as_str).collect();
        let (status, stderr) = run(oracle, &args);
        assert_eq!(status, Some(0), "{args:?}: {stderr}");
        let commands = commands(&mut rng, 1_000_000_000, sources);
        let copies = [temp.path().join("up.rrd"), temp.path().join("ro.rrd")];
        for copy in &copies {
            std::fs::copy(&source, copy).unwrap();
        }
        for (number, arguments) in commands.iter().enumerate() {
            let results: Vec<_> = [oracle, rondi.as_path()]
                .iter()
                .zip(&copies)
                .map(|(program, path)| {
                    let path = path.display().to_string();
                    let mut args = vec!["update", path.as_str()];
                    args.extend(arguments.iter().map(String::as_str));
                    let (status, stderr) = run(program, &args);
                    (
                        status,
                        stderr.replace(&path, "FILE"),
                        std::fs::read(&path).unwrap(),
                    )
                })
                .collect();
            if results[0] != results[1] {
                failures.push(format!(
                    "case {case}, command {number}: {definitions:?}\n  commands {commands:?}\n  \
                     rrdtool {:?} {:?}, rondi {:?} {:?}, bytes {}",
                    results[0].0,
                    results[0].1,
                    results[1].0,
                    results[1].1,
                    if results[0].2 == results[1].2 {
                        "same"
                    } else {
                        "differ"
                    }
                ));
                break;
            }
        }
    }
    failures
}

fn oracle_available() -> bool {
    if Command::new("rrdtool").arg("--version").output().is_err() {
        common::skipped(
            "skipping Holt-Winters update differential: rrdtool is not installed".into(),
        );
        return false;
    }
    common::require_oracle();
    true
}

fn report(failures: &[String]) {
    assert!(
        failures.is_empty(),
        "{} files differ:\n{}",
        failures.len(),
        failures
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// HW-25: one explicit group in a random archive order.
#[test]
fn reordered_groups_update_like_rrdtool() {
    if !oracle_available() {
        return;
    }
    report(&differ(0x5eed_4425_0000_0001, 40, shuffled_group));
}
