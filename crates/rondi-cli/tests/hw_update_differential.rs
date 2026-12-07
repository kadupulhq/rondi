#![cfg(unix)]
//! Random `update` commands on files with Holt-Winters archives in other
//! archive orders, in several groups, with several PDPs per row and with
//! links to the wrong type (docs/compatibility/holt-winters.md HW-22,
//! HW-24 to HW-26), compared with RRDtool 1.11.0. RRDtool creates each
//! file, Rondi and RRDtool update byte-identical copies, and the exit
//! status, error text and file bytes must match after every command. Rondi
//! refuses a pinned number of the files with wrong links. The files
//! are not masked: both sides start from the same bytes, so even the
//! creation-time random rows and smoothing indexes (HW-2) are shared. The
//! generator is seeded, so a failure reproduces. Skipped without an
//! `rrdtool` on PATH unless `RONDI_REQUIRE_ORACLE=1`.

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

/// What the rra-num of an archive definition names.
#[derive(Clone, Copy)]
enum Link {
    /// The archive of this role in the same group.
    Role(char),
    /// Any archive of the file, picked once the order is known.
    Any,
}

/// One archive definition of an explicit group, `{link}` standing for its
/// rra-num until the archive order is known.
struct Member {
    group: usize,
    role: char,
    text: String,
    link: Link,
}

/// What a file of [`definitions`] holds.
#[derive(Clone, Copy)]
struct Shape {
    /// Explicit or implicit groups.
    groups: usize,
    /// Whether a group may have a second DEVPREDICT and FAILURES archive.
    extra_leaves: bool,
    /// Whether DEVPREDICT and FAILURES may link to any archive.
    wild_leaves: bool,
    /// Whether every archive may link to any archive.
    wild_links: bool,
}

/// An explicit group numbered `group`: prediction `P`, `S`easonal,
/// `D`evseasonal and usually de`V`predict and `F`ailures, with random
/// parameters.
fn group(rng: &mut Rng, group: usize, shape: Shape) -> Vec<Member> {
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
    let member = |role, text, link| Member {
        group,
        role,
        text,
        link,
    };
    let mut members = vec![
        member(
            'P',
            format!(
                "RRA:{cf}:{rows}:{}:{}:{period}{{link}}",
                weight(rng),
                weight(rng)
            ),
            Link::Role('S'),
        ),
        member(
            'S',
            format!(
                "RRA:SEASONAL:{period}:{}{{link}}{}",
                weight(rng),
                window(rng)
            ),
            Link::Role('P'),
        ),
        member(
            'D',
            format!(
                "RRA:DEVSEASONAL:{period}:{}{{link}}{}",
                weight(rng),
                window(rng)
            ),
            Link::Role('P'),
        ),
    ];
    let leaves = if shape.extra_leaves && rng.chance(30) {
        2
    } else {
        1
    };
    for _ in 0..leaves {
        let link = |rng: &mut Rng| {
            if shape.wild_leaves && rng.chance(30) {
                Link::Any
            } else {
                Link::Role(rng.pick(&['D', 'D', 'D', 'S', 'P']))
            }
        };
        if rng.chance(85) {
            let text = format!("RRA:DEVPREDICT:{}{{link}}", rng.pick(&[5, 12, 30]));
            let link = link(rng);
            members.push(member('V', text, link));
        }
        if rng.chance(85) {
            let window = 1 + rng.below(28);
            let threshold = 1 + rng.below(window);
            let rows = rng.pick(&[5, 12, 30]);
            let text = format!("RRA:FAILURES:{rows}:{threshold}:{window}{{link}}");
            let link = link(rng);
            members.push(member('F', text, link));
        }
    }
    members
}

/// The `create` definitions of `shape.groups` groups, the explicit ones
/// in a random archive order with a classic archive somewhere among them
/// and implicit ones (five archives each) after them.
fn definitions(rng: &mut Rng, shape: Shape) -> Vec<String> {
    let mut archives: Vec<Option<Member>> = Vec::new();
    let mut implicit = Vec::new();
    for number in 0..shape.groups {
        if shape.groups > 1 && rng.chance(30) {
            let period = rng.pick(&[3, 4, 5, 10]);
            implicit.push(format!(
                "RRA:{}:{}:{}:{}:{period}",
                rng.pick(&["HWPREDICT", "MHWPREDICT"]),
                rng.pick(&[period, 12, 30]),
                rng.pick(&["0.1", "0.5"]),
                rng.pick(&["0.1", "0.5"]),
            ));
        } else {
            archives.extend(group(rng, number, shape).into_iter().map(Some));
        }
    }
    if rng.chance(70) {
        archives.push(None);
    }
    for i in (1..archives.len()).rev() {
        archives.swap(i, rng.below(i + 1));
    }
    let position = |group: usize, role: char| {
        archives
            .iter()
            .position(|member| {
                member
                    .as_ref()
                    .is_some_and(|member| (member.group, member.role) == (group, role))
            })
            .unwrap()
    };
    let mut out: Vec<String> = archives
        .iter()
        .map(|member| match member {
            None => format!(
                "RRA:{}:0.5:{}:10",
                rng.pick(&["AVERAGE", "MAX", "LAST"]),
                rng.pick(&[1, 3])
            ),
            Some(member) => {
                let target = match member.link {
                    Link::Role(_) if shape.wild_links && rng.chance(35) => {
                        rng.below(archives.len())
                    }
                    Link::Role(role) => position(member.group, role),
                    Link::Any => rng.below(archives.len()),
                };
                // rra-num counts from 1 (create.md CR-35).
                member.text.replace("{link}", &format!(":{}", target + 1))
            }
        })
        .collect();
    out.extend(implicit);
    out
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

/// How [`differ`] prepares each file after `create`.
#[derive(Clone, Copy, PartialEq)]
enum Setup {
    /// As created.
    Fresh,
    /// Created at a step of 20, 30 or 40 seconds, given some updates and
    /// then set to a step of 10 by `tune`, so every archive takes two to
    /// four times as many PDPs per row (tune-modify.md TM-74).
    Stretched,
    /// Some of the classic archives before the first Holt-Winters archive,
    /// and sometimes one archive of the first group, deleted by `tune
    /// DELRRA`, which leaves the links of the archives after them naming
    /// the archive after the one they named (TM-68), and sometimes a
    /// smoothing window set by `tune --smoothing-window`.
    Deleted,
}

/// What [`differ`] found: the files that differ, and how many Rondi
/// refused (only counted when the caller allows refusals).
struct Outcome {
    failures: Vec<String>,
    refused: usize,
}

/// Creates `count` files from `definitions` with RRDtool, prepares them as
/// `setup` says and updates a copy with each program. With `refusals`, a
/// file Rondi refuses to update is counted rather than failed.
fn differ(
    seed: u64,
    count: usize,
    setup: Setup,
    refusals: bool,
    definitions: impl Fn(&mut Rng) -> Vec<String>,
) -> Outcome {
    let temp = tempfile::tempdir().unwrap();
    let rondi = temp.path().join("rrdtool");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rondi"), &rondi).unwrap();
    let oracle = Path::new("rrdtool");
    let mut rng = Rng(seed);
    let mut failures = Vec::new();
    let mut refused = 0;
    for case in 0..count {
        let sources = rng.pick(&[1, 1, 2]);
        let definitions = definitions(&mut rng);
        let source = temp.path().join("source.rrd");
        let step: u64 = if setup == Setup::Stretched {
            rng.pick(&[20, 30, 40])
        } else {
            10
        };
        let mut create = vec![
            "create".to_owned(),
            source.display().to_string(),
            "-b".into(),
            "1000000000".into(),
            "-s".into(),
            step.to_string(),
        ];
        for ds in 0..sources {
            let heartbeat = rng.pick(&[20, 40, 1000]);
            create.push(format!("DS:x{ds}:GAUGE:{heartbeat}:U:U"));
        }
        create.extend(definitions.iter().cloned());
        let args: Vec<&str> = create.iter().map(String::as_str).collect();
        let (status, stderr) = run(oracle, &args);
        assert_eq!(status, Some(0), "{args:?}: {stderr}");
        let mut time = 1_000_000_000;
        if setup == Setup::Deleted {
            let source = source.display().to_string();
            let classic = definitions
                .iter()
                .take_while(|definition| !definition.contains("PREDICT"))
                .count();
            let mut tunes = Vec::new();
            if rng.chance(50) {
                let window = rng.pick(&["0", "0.3", "1"]);
                tunes.push(vec!["--smoothing-window".to_owned(), window.into()]);
            }
            // Sometimes one Holt-Winters archive of the first implicit
            // group (five archives), the prediction archive most often;
            // then classic archives, highest first, so each index names the
            // archive it did.
            if rng.chance(40) {
                let member = if rng.chance(50) { 0 } else { rng.below(5) };
                tunes.push(vec![format!("DELRRA:{}", classic + member)]);
            }
            for index in (0..classic).rev() {
                if rng.chance(60) {
                    tunes.push(vec![format!("DELRRA:{index}")]);
                }
            }
            for tune in tunes {
                let mut args = vec!["tune", source.as_str()];
                args.extend(tune.iter().map(String::as_str));
                let (status, stderr) = run(oracle, &args);
                assert_eq!(status, Some(0), "{args:?}: {stderr}");
            }
        }
        if setup == Setup::Stretched {
            let source = source.display().to_string();
            let mut update = vec!["update".to_owned(), source.clone()];
            for i in 0..rng.below(40) as u64 {
                time += step;
                let values: Vec<String> = (0..sources).map(|_| reading(&mut rng, i)).collect();
                update.push(format!("{time}:{}", values.join(":")));
            }
            for args in [
                update,
                vec![
                    "tune".into(),
                    source,
                    "--step".into(),
                    "10".into(),
                    "RRA#0:+0".into(),
                ],
            ] {
                if args.len() > 2 {
                    let args: Vec<&str> = args.iter().map(String::as_str).collect();
                    let (status, stderr) = run(oracle, &args);
                    assert_eq!(status, Some(0), "{args:?}: {stderr}");
                }
            }
        }
        let commands = commands(&mut rng, time, sources);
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
            if refusals && results[1].1.contains("not supported by Rondi") {
                refused += 1;
                break;
            }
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
    Outcome { failures, refused }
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

/// Fails on any differing file, and unless Rondi refused exactly
/// `refused` files: the generator is seeded, so a change in what Rondi
/// refuses shows here.
fn report(outcome: &Outcome, refused: usize) {
    let failures = &outcome.failures;
    assert_eq!(outcome.refused, refused, "files Rondi refused");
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

/// HW-25: one explicit group in a random archive order, whose DEVPREDICT
/// and FAILURES archives may link to any archive.
#[test]
fn reordered_groups_update_like_rrdtool() {
    if !oracle_available() {
        return;
    }
    let shape = Shape {
        groups: 1,
        extra_leaves: false,
        wild_leaves: true,
        wild_links: false,
    };
    let outcome = differ(0x5eed_4425_0000_0001, 40, Setup::Fresh, false, |rng| {
        definitions(rng, shape)
    });
    report(&outcome, 0);
}

/// HW-24: two or three groups, explicit in a random order or implicit,
/// some with a second DEVPREDICT or FAILURES archive.
#[test]
fn several_groups_update_like_rrdtool() {
    if !oracle_available() {
        return;
    }
    let outcome = differ(0x5eed_4424_0000_0001, 40, Setup::Fresh, false, |rng| {
        let shape = Shape {
            groups: 2 + rng.below(2),
            extra_leaves: true,
            wild_leaves: false,
            wild_links: false,
        };
        definitions(rng, shape)
    });
    report(&outcome, 0);
}

/// HW-22: one or two groups, every archive stretched to two to four PDPs
/// per row by `tune --step`.
#[test]
fn stretched_groups_update_like_rrdtool() {
    if !oracle_available() {
        return;
    }
    let outcome = differ(0x5eed_4422_0000_0001, 40, Setup::Stretched, false, |rng| {
        let shape = Shape {
            groups: 1 + rng.below(2),
            extra_leaves: false,
            wild_leaves: false,
            wild_links: false,
        };
        definitions(rng, shape)
    });
    report(&outcome, 0);
}

/// HW-26: explicit groups whose archives may link to any archive, of
/// which Rondi refuses the shapes it does not model.
#[test]
fn wrong_links_update_like_rrdtool() {
    if !oracle_available() {
        return;
    }
    let outcome = differ(0x5eed_4426_0000_0001, 60, Setup::Fresh, true, |rng| {
        let shape = Shape {
            groups: 1 + rng.below(2),
            extra_leaves: false,
            wild_leaves: true,
            wild_links: true,
        };
        definitions(rng, shape)
    });
    report(&outcome, 26);
}

/// HW-26: implicit groups after classic archives that `tune DELRRA`
/// deletes, shifting their links, sometimes with the first group's
/// prediction archive or another of its archives deleted too. Rondi refuses
/// the files where that leaves a link past the last archive.
#[test]
fn shifted_links_update_like_rrdtool() {
    if !oracle_available() {
        return;
    }
    let outcome = differ(0x5eed_4426_0000_0002, 40, Setup::Deleted, true, |rng| {
        let mut out: Vec<String> = (0..1 + rng.below(3))
            .map(|_| {
                format!(
                    "RRA:{}:0.5:{}:10",
                    rng.pick(&["AVERAGE", "MAX", "LAST"]),
                    rng.pick(&[1, 3])
                )
            })
            .collect();
        for _ in 0..1 + rng.below(2) {
            let period = rng.pick(&[3, 4, 5, 10]);
            out.push(format!(
                "RRA:{}:{}:0.5:0.1:{period}",
                rng.pick(&["HWPREDICT", "MHWPREDICT"]),
                rng.pick(&[period, 12, 30]),
            ));
        }
        out
    });
    report(&outcome, 9);
}

/// Seconds Rondi takes for 30 single-PDP updates in one command on a file
/// with `groups` implicit Holt-Winters groups (five archives each), the
/// best of two runs.
fn time_groups(dir: &Path, rondi: &Path, groups: usize) -> f64 {
    let path = dir.join(format!("groups{groups}.rrd"));
    let path = path.display().to_string();
    let mut create = vec![
        "create".to_owned(),
        path.clone(),
        "-b".into(),
        "1000000000".into(),
        "-s".into(),
        "10".into(),
        "DS:x:GAUGE:40:U:U".into(),
    ];
    create.extend((0..groups).map(|_| "RRA:HWPREDICT:12:0.1:0.01:4".to_owned()));
    let args: Vec<&str> = create.iter().map(String::as_str).collect();
    let (status, stderr) = run(rondi, &args);
    assert_eq!(status, Some(0), "{stderr}");
    let pristine = std::fs::read(&path).unwrap();
    let readings: Vec<String> = (1..=30)
        .map(|i| format!("{}:{}", 1_000_000_000 + 10 * i, i % 4 * 10 + 5))
        .collect();
    let mut best = f64::INFINITY;
    for _ in 0..2 {
        std::fs::write(&path, &pristine).unwrap();
        let mut args = vec!["update", path.as_str()];
        args.extend(readings.iter().map(String::as_str));
        let start = std::time::Instant::now();
        let (status, stderr) = run(rondi, &args);
        best = best.min(start.elapsed().as_secs_f64());
        assert_eq!(status, Some(0), "{stderr}");
    }
    best
}

/// The work per PDP grows linearly with the number of groups: four times
/// the groups may take at most eight times as long, where work quadratic
/// in the archive count would take sixteen. Needs no oracle.
#[test]
fn many_groups_update_in_linear_time() {
    let temp = tempfile::tempdir().unwrap();
    let rondi = temp.path().join("rrdtool");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_rondi"), &rondi).unwrap();
    let small = time_groups(temp.path(), &rondi, 500);
    let large = time_groups(temp.path(), &rondi, 2000);
    assert!(
        large < 8.0 * small.max(0.05),
        "500 groups took {small:.3}s, 2000 groups {large:.3}s"
    );
}
