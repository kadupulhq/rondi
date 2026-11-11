//! Differential tests of the native `.rondi` store against RRDtool 1.11.0
//! (`docs/compatibility/native-store.md`): the same definition and updates
//! must leave the same rows.
#[macro_use]
mod common;

use rondi::{
    ArchiveDefinition, Consolidation, DataSourceDefinition, DataSourceKind, DatabaseDefinition,
    Store,
};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

/// A small deterministic generator, so a failure names a reproducible seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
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

struct Case {
    definition: DatabaseDefinition,
    updates: Vec<(i64, Vec<Option<f64>>)>,
}

fn random_case(seed: u64) -> Case {
    let mut rng = Rng(seed);
    let step = rng.pick(&[1, 5, 10, 60, 300]);
    let start = 1_700_000_000 + rng.below(step * 3) as i64;
    let sources = 1 + rng.below(4) as usize;
    let data_sources: Vec<DataSourceDefinition> = (0..sources)
        .map(|index| {
            let (min, max) = match rng.below(4) {
                0 => (Some(-10.0), Some(50.0)),
                1 => (Some(0.0), None),
                2 => (None, Some(20.5)),
                _ => (None, None),
            };
            DataSourceDefinition {
                name: format!("ds_{index}"),
                kind: DataSourceKind::Gauge,
                heartbeat: step * rng.pick(&[1, 2, 3]) + rng.pick(&[0, 1, step / 2]),
                min,
                max,
            }
        })
        .collect();
    let rows = rng.pick(&[3, 8, 25]);
    let longest = data_sources
        .iter()
        .map(|source| source.heartbeat)
        .max()
        .unwrap();
    let mut timestamp = start;
    let updates = (0..1 + rng.below(40))
        .map(|_| {
            let gap = rng.pick(&[
                1,
                2,
                (step / 2).max(1),
                step,
                step + 1,
                2 * step,
                longest,
                longest + 1,
                5 * step + 3,
            ]);
            timestamp += gap as i64;
            let readings = (0..sources)
                .map(|_| {
                    if rng.chance(15) {
                        return None;
                    }
                    let whole = rng.below(9_000) as f64 / 100.0 - 30.0;
                    Some(if rng.chance(30) { whole.round() } else { whole })
                })
                .collect();
            (timestamp, readings)
        })
        .collect();
    Case {
        definition: DatabaseDefinition {
            step,
            start,
            data_sources,
            archives: vec![ArchiveDefinition {
                consolidation: Consolidation::Average,
                steps_per_row: 1,
                rows,
                xff: 0.5,
            }],
        },
        updates,
    }
}

fn number(value: Option<f64>) -> String {
    value.map_or_else(|| "U".into(), |value| value.to_string())
}

fn rrdtool(args: &[String]) -> String {
    let output = Command::new("rrdtool").args(args).output().unwrap();
    assert!(
        output.status.success(),
        "rrdtool {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// RRDtool's rows for `case`, by timestamp.
fn rrdtool_rows(case: &Case, dir: &Path) -> BTreeMap<i64, Vec<Option<f64>>> {
    let file = dir.join("oracle.rrd").to_str().unwrap().to_owned();
    let definition = &case.definition;
    let mut create = vec![
        "create".into(),
        file.clone(),
        "--start".into(),
        definition.start.to_string(),
        "--step".into(),
        definition.step.to_string(),
    ];
    for source in &definition.data_sources {
        create.push(format!(
            "DS:{}:GAUGE:{}:{}:{}",
            source.name,
            source.heartbeat,
            number(source.min),
            number(source.max)
        ));
    }
    let archive = &definition.archives[0];
    create.push(format!("RRA:AVERAGE:{}:1:{}", archive.xff, archive.rows));
    rrdtool(&create);
    let mut update = vec!["update".into(), file.clone()];
    for (timestamp, readings) in &case.updates {
        let values: Vec<String> = readings.iter().map(|&value| number(value)).collect();
        update.push(format!("{timestamp}:{}", values.join(":")));
    }
    rrdtool(&update);
    let last = case.updates.last().unwrap().0;
    let span = (archive.rows as i64 + 2) * definition.step as i64;
    let fetched = rrdtool(&[
        "fetch".into(),
        file,
        "AVERAGE".into(),
        "--start".into(),
        (last - span).to_string(),
        "--end".into(),
        last.to_string(),
    ]);
    fetched
        .lines()
        .filter_map(|line| {
            let (timestamp, values) = line.split_once(':')?;
            let timestamp = timestamp.trim().parse().ok()?;
            let values = values
                .split_whitespace()
                .map(|value| value.parse::<f64>().ok().filter(|value| !value.is_nan()))
                .collect();
            Some((timestamp, values))
        })
        .collect()
}

fn close(rondi: f64, rrdtool: f64) -> bool {
    // `rrdtool fetch` prints 11 significant digits.
    (rondi - rrdtool).abs() <= 1e-9 * rrdtool.abs().max(1.0)
}

#[test]
fn random_gauge_databases_match_rrdtool() {
    if Command::new("rrdtool").arg("--version").output().is_err() {
        oracle_skip!("skipping native differential test: rrdtool is not installed");
        return;
    }
    common::require_oracle();
    let mut compared = 0;
    for seed in 0..250 {
        let case = random_case(seed);
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("store")).unwrap();
        store
            .create_database("case", case.definition.clone())
            .unwrap();
        for (timestamp, readings) in &case.updates {
            store.update_values("case", *timestamp, readings).unwrap();
        }
        let ours = store.fetch_archive("case").unwrap();
        let theirs = rrdtool_rows(&case, dir.path());
        let Some(first) = ours.rows.first() else {
            continue;
        };
        let last = ours.rows.last().unwrap().timestamp;
        let window: Vec<_> = theirs
            .range(first.timestamp..=last)
            .map(|(timestamp, _)| *timestamp)
            .collect();
        let mine: Vec<_> = ours.rows.iter().map(|row| row.timestamp).collect();
        assert_eq!(mine, window, "seed {seed}: row timestamps");
        for row in &ours.rows {
            let expected = &theirs[&row.timestamp];
            for (index, (&got, &want)) in row.values.iter().zip(expected).enumerate() {
                let same = match (got, want) {
                    (None, None) => true,
                    (Some(got), Some(want)) => close(got, want),
                    _ => false,
                };
                assert!(
                    same,
                    "seed {seed}: row {} ds {index}: Rondi {got:?}, RRDtool {want:?}",
                    row.timestamp
                );
                compared += 1;
            }
        }
    }
    assert!(compared > 2_000, "only {compared} values compared");
}
