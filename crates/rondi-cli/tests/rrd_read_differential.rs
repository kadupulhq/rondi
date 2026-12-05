#![cfg(unix)]
//! Seeded differential test of the `.rrd` read commands: random databases
//! are created and updated by the pinned RRDtool, then `fetch`, `first`,
//! `last`, `lastupdate`, `info` and `dump` must print the same bytes and
//! exit status from RRDtool and from Rondi. The rules are in
//! docs/compatibility/open.md, fetch.md, dump.md and cli.md; this test
//! samples them on databases that the frozen vectors do not cover.
//! `RONDI_READ_SEEDS` sets the number of databases (default 40).

mod common;

use common::Sides;

/// SplitMix64, so a failing seed can be rerun on its own.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u64) as usize]
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

struct Database {
    setup: Vec<Vec<String>>,
    step: i64,
    start: i64,
    last: i64,
    archives: usize,
    cfs: Vec<&'static str>,
}

fn random_database(rng: &mut Rng) -> Database {
    let step = rng.pick(&[1_i64, 5, 10, 60, 300]);
    let start = 1_000_000_000 + rng.below(1000) as i64;
    let mut create = vec![
        "create".to_owned(),
        "db.rrd".to_owned(),
        "-b".to_owned(),
        start.to_string(),
        "-s".to_owned(),
        step.to_string(),
    ];
    let sources = 1 + rng.below(3) as usize;
    for index in 0..sources {
        let kind = rng.pick(&["GAUGE", "COUNTER", "DERIVE", "ABSOLUTE"]);
        let heartbeat = step * (2 + rng.below(4) as i64);
        let min = if rng.chance(50) { "U" } else { "0" };
        let max = if rng.chance(70) { "U" } else { "1000000" };
        create.push(format!("DS:s{index}:{kind}:{heartbeat}:{min}:{max}"));
    }
    let archives = 1 + rng.below(4) as usize;
    let mut cfs = Vec::new();
    for _ in 0..archives {
        let cf = rng.pick(&["AVERAGE", "MIN", "MAX", "LAST"]);
        let xff = rng.pick(&["0", "0.5", "0.9"]);
        let per_row = rng.pick(&[1, 2, 3, 6, 12]);
        let rows = 1 + rng.below(60);
        create.push(format!("RRA:{cf}:{xff}:{per_row}:{rows}"));
        cfs.push(cf);
    }
    let mut setup = vec![create];
    let mut time = start;
    let mut batch = vec!["update".to_owned(), "db.rrd".to_owned()];
    for _ in 0..rng.below(300) {
        time += if rng.chance(5) {
            step * (5 + rng.below(30) as i64)
        } else {
            1 + rng.below(3 * step as u64) as i64
        };
        let values: Vec<String> = (0..sources)
            .map(|_| {
                if rng.chance(10) {
                    "U".to_owned()
                } else {
                    rng.below(5000).to_string()
                }
            })
            .collect();
        batch.push(format!("{time}:{}", values.join(":")));
        if batch.len() == 52 {
            setup.push(std::mem::replace(
                &mut batch,
                vec!["update".to_owned(), "db.rrd".to_owned()],
            ));
        }
    }
    if batch.len() > 2 {
        setup.push(batch);
    }
    Database {
        setup,
        step,
        start,
        last: time,
        archives,
        cfs,
    }
}

/// Read commands for one database: every archive index for `first` (and one
/// past the end), the whole-file commands, and random `fetch` windows.
fn queries(rng: &mut Rng, db: &Database) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = vec![
        vec!["last".into(), "db.rrd".into()],
        vec!["lastupdate".into(), "db.rrd".into()],
        vec!["info".into(), "db.rrd".into()],
        vec!["dump".into(), "db.rrd".into()],
    ];
    for index in 0..=db.archives {
        out.push(vec![
            "first".into(),
            "--rraindex".into(),
            index.to_string(),
            "db.rrd".into(),
        ]);
    }
    let (low, high) = (db.start - 20 * db.step, db.last + 20 * db.step);
    for _ in 0..10 {
        let cf = if rng.chance(90) {
            rng.pick(&db.cfs)
        } else {
            rng.pick(&["AVERAGE", "MIN", "MAX", "LAST"])
        };
        let span = (high - low).max(1) as u64;
        let mut start = low + rng.below(span) as i64;
        let mut end = low + rng.below(span) as i64;
        if start > end && rng.chance(80) {
            std::mem::swap(&mut start, &mut end);
        }
        let mut query = vec![
            "fetch".into(),
            "db.rrd".into(),
            cf.to_owned(),
            "-s".into(),
            start.to_string(),
            "-e".into(),
            end.to_string(),
        ];
        if rng.chance(50) {
            let resolution = if rng.chance(50) {
                db.step * rng.pick(&[1, 2, 3, 6, 12, 24])
            } else {
                1 + rng.below(4 * db.step as u64) as i64
            };
            query.extend(["-r".into(), resolution.to_string()]);
        }
        if rng.chance(25) {
            query.push("-a".into());
        }
        out.push(query);
    }
    out
}

#[test]
fn random_databases_read_the_same_as_rrdtool() {
    let seeds: u64 = std::env::var("RONDI_READ_SEEDS")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(40);
    let mut failures = Vec::new();
    let mut compared = 0;
    let mut succeeded = 0;
    for seed in 0..seeds {
        let mut rng = Rng(seed);
        let db = random_database(&mut rng);
        let setup: Vec<Vec<&str>> = db
            .setup
            .iter()
            .map(|args| args.iter().map(String::as_str).collect())
            .collect();
        let setup: Vec<&[&str]> = setup.iter().map(Vec::as_slice).collect();
        let Some(sides) = Sides::new(&setup, &[]) else {
            return;
        };
        for query in queries(&mut rng, &db) {
            let args: Vec<&str> = query.iter().map(String::as_str).collect();
            let (upstream, rondi) = sides.both(&args, &[]);
            compared += 1;
            succeeded += usize::from(upstream.status == Some(0));
            if upstream != rondi {
                failures.push(format!(
                    "seed {seed} {args:?}\n  rrdtool {upstream:?}\n  rondi   {rondi:?}"
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {compared} reads differ:\n{}",
        failures.len(),
        failures
            .iter()
            .take(10)
            .map(|failure| failure.chars().take(1500).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    );
    // Most reads must succeed, or the comparison only covers error paths.
    assert!(
        compared == 0 || succeeded * 4 >= compared * 3,
        "only {succeeded} of {compared} reads succeeded"
    );
}
