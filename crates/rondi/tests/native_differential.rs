//! Differential tests of the native `.rondi` store against RRDtool 1.11.0
//! (`docs/compatibility/native-store.md`): the same definition and updates
//! must leave the same rows, accumulators and step state, as
//! `rrdtool dump` shows them, the same dump text (`dump.md`), info text
//! (`info.md`) and fetches (`fetch.md`).
#[macro_use]
mod common;

use rondi::{
    ArchiveDefinition, Consolidation, DataSourceDefinition, DataSourceKind, DatabaseDefinition,
    RrdDumpHeader, Store,
};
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
    let start = 1_700_000_000 + rng.below(step * 40) as i64;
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
                kind: rng.pick(&[
                    DataSourceKind::Gauge,
                    DataSourceKind::Counter,
                    DataSourceKind::Derive,
                    DataSourceKind::Absolute,
                ]),
                heartbeat: step * rng.pick(&[1, 2, 3]) + rng.pick(&[0, 1, step / 2]),
                min,
                max,
            }
        })
        .collect();
    let archives: Vec<ArchiveDefinition> = (0..1 + rng.below(4))
        .map(|_| ArchiveDefinition {
            consolidation: rng.pick(&[
                Consolidation::Average,
                Consolidation::Min,
                Consolidation::Max,
                Consolidation::Last,
            ]),
            steps_per_row: rng.pick(&[1, 1, 2, 3, 5, 12]),
            rows: rng.pick(&[3, 8, 25]),
            xff: rng.pick(&[0.0, 0.25, 0.5, 0.9]),
        })
        .collect();
    let longest = data_sources
        .iter()
        .map(|source| source.heartbeat)
        .max()
        .unwrap();
    let mut timestamp = start;
    let kinds: Vec<_> = data_sources.iter().map(|source| source.kind).collect();
    let mut counters = vec![0.0f64; sources];
    let updates = (0..1 + rng.below(60))
        .map(|_| {
            let gap = rng.pick(&[
                1,
                2,
                (step / 2).max(1),
                step,
                step,
                step + 1,
                2 * step,
                longest,
                longest + 1,
                5 * step + 3,
                // Long enough to cap the rows of a 3-row, 12-step archive.
                40 * step + 7,
            ]);
            timestamp += gap as i64;
            let readings = (0..sources)
                .map(|index| {
                    if rng.chance(15) {
                        return None;
                    }
                    let counter = &mut counters[index];
                    match kinds[index] {
                        DataSourceKind::Counter => {
                            *counter = match rng.below(20) {
                                // A wrap or reset, and jumps past 2^32 and 2^53.
                                0 => rng.below(50) as f64,
                                1 => *counter + (1u64 << 33) as f64,
                                2 => (1u64 << 53) as f64 + rng.below(1 << 20) as f64,
                                3 => 1.8e19 + rng.below(1 << 30) as f64 * 4096.0,
                                _ => *counter + rng.below(1_000) as f64,
                            };
                            Some(*counter)
                        }
                        DataSourceKind::Derive => {
                            *counter = match rng.below(15) {
                                0 => -*counter,
                                1 => 0.0,
                                _ => *counter + rng.below(1_000) as f64 - 500.0,
                            };
                            Some(*counter)
                        }
                        _ => {
                            let whole = rng.below(9_000) as f64 / 100.0 - 30.0;
                            Some(if rng.chance(30) { whole.round() } else { whole })
                        }
                    }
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
            archives,
        },
        updates,
    }
}

fn kind_name(kind: DataSourceKind) -> &'static str {
    match kind {
        DataSourceKind::Gauge => "GAUGE",
        DataSourceKind::Counter => "COUNTER",
        DataSourceKind::Derive => "DERIVE",
        DataSourceKind::Absolute => "ABSOLUTE",
        other => panic!("no RRDtool name for {other:?}"),
    }
}

fn cf(consolidation: Consolidation) -> &'static str {
    match consolidation {
        Consolidation::Average => "AVERAGE",
        Consolidation::Min => "MIN",
        Consolidation::Max => "MAX",
        Consolidation::Last => "LAST",
        other => panic!("no RRDtool name for {other:?}"),
    }
}

/// A snapshot accumulator value: a number, null, or a spelled infinity.
fn snapshot_number(value: &serde_json::Value) -> Option<f64> {
    match value.as_str() {
        Some("inf") => Some(f64::INFINITY),
        Some("-inf") => Some(f64::NEG_INFINITY),
        Some(other) => panic!("unexpected snapshot value {other:?}"),
        None => value.as_f64(),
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

/// What `rrdtool dump` shows of one archive.
#[derive(Default)]
struct DumpedArchive {
    /// (unknown PDPs, value) per data source.
    accumulators: Vec<(u64, Option<f64>)>,
    /// (end time, values) for every row position, oldest first.
    rows: Vec<(i64, Vec<Option<f64>>)>,
}

/// What `rrdtool dump` shows of a database.
struct Dumped {
    /// (unknown seconds, value) per data source.
    steps: Vec<(u64, Option<f64>)>,
    /// The stored text of each data source's last reading.
    last_readings: Vec<String>,
    archives: Vec<DumpedArchive>,
}

fn tag<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = line.find(&open)? + open.len();
    let end = line[start..].find(&close)? + start;
    Some(line[start..end].trim())
}

fn dumped_number(text: &str) -> Option<f64> {
    text.parse::<f64>().ok().filter(|value| !value.is_nan())
}

fn parse_dump(xml: &str) -> Dumped {
    let mut dumped = Dumped {
        steps: Vec::new(),
        last_readings: Vec::new(),
        archives: Vec::new(),
    };
    let mut step_value = None;
    let mut accumulator_value = None;
    for line in xml.lines() {
        if line.contains("<rra>") {
            dumped.archives.push(DumpedArchive::default());
            continue;
        }
        let Some(archive) = dumped.archives.last_mut() else {
            if let Some(text) = tag(line, "last_ds") {
                dumped.last_readings.push(text.to_owned());
            } else if let Some(value) = tag(line, "value") {
                step_value = Some(dumped_number(value));
            } else if let Some(seconds) = tag(line, "unknown_sec") {
                dumped
                    .steps
                    .push((seconds.parse().unwrap(), step_value.take().unwrap()));
            }
            continue;
        };
        if let Some(value) = tag(line, "value") {
            accumulator_value = Some(dumped_number(value));
        } else if let Some(count) = tag(line, "unknown_datapoints") {
            archive
                .accumulators
                .push((count.parse().unwrap(), accumulator_value.take().unwrap()));
        } else if let Some((_, row)) = line.split_once(" / ") {
            let (timestamp, cells) = row.split_once(" -->").unwrap();
            let values = cells
                .split("<v>")
                .skip(1)
                .map(|cell| dumped_number(cell.split("</v>").next().unwrap()))
                .collect();
            archive
                .rows
                .push((timestamp.trim().parse().unwrap(), values));
        }
    }
    dumped
}

/// RRDtool's state after the case's updates, and its dump text.
fn rrdtool_state(case: &Case, dir: &Path) -> (Dumped, String) {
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
            "DS:{}:{}:{}:{}:{}",
            source.name,
            kind_name(source.kind),
            source.heartbeat,
            number(source.min),
            number(source.max)
        ));
    }
    for archive in &definition.archives {
        create.push(format!(
            "RRA:{}:{}:{}:{}",
            cf(archive.consolidation),
            archive.xff,
            archive.steps_per_row,
            archive.rows
        ));
    }
    rrdtool(&create);
    rrdtool_update(&file, &case.updates);
    let xml = rrdtool(&["dump".into(), file]);
    (parse_dump(&xml), xml)
}

fn rrdtool_update(file: &str, updates: &[(i64, Vec<Option<f64>>)]) {
    if updates.is_empty() {
        return;
    }
    let mut update = vec!["update".into(), file.to_owned()];
    for (timestamp, readings) in updates {
        let values: Vec<String> = readings.iter().map(|&value| number(value)).collect();
        update.push(format!("{timestamp}:{}", values.join(":")));
    }
    rrdtool(&update);
}

/// Dump a `.rondi` database part way through the case, restore the text
/// into Rondi and into RRDtool, and apply the rest of the updates to both:
/// the two must dump the same (dump.md DU-8 to DU-12). Returns the number
/// of dump lines compared.
fn compare_restores(seed: u64, case: &Case, store: &Store, dir: &Path) -> usize {
    let split = (seed as usize * 7) % (case.updates.len() + 1);
    let (before, after) = case.updates.split_at(split);
    store
        .create_database("half", case.definition.clone())
        .unwrap();
    for (timestamp, readings) in before {
        store.update_values("half", *timestamp, readings).unwrap();
    }
    let xml = store.dump("half", RrdDumpHeader::Dtd).unwrap();
    store.restore("back", xml.as_bytes(), false).unwrap();
    // Restoring and dumping again gives the same text.
    compare_dumps(seed, &store.dump("back", RrdDumpHeader::Dtd).unwrap(), &xml);
    let source = dir.join("half.xml");
    std::fs::write(&source, &xml).unwrap();
    let file = dir.join("back.rrd").to_str().unwrap().to_owned();
    rrdtool(&[
        "restore".into(),
        source.to_str().unwrap().to_owned(),
        file.clone(),
    ]);
    for (timestamp, readings) in after {
        store.update_values("back", *timestamp, readings).unwrap();
    }
    rrdtool_update(&file, after);
    let theirs = rrdtool(&["dump".into(), file]);
    compare_dumps(
        seed,
        &store.dump("back", RrdDumpHeader::Dtd).unwrap(),
        &theirs,
    );
    theirs.lines().count()
}

/// `rrdtool fetch`'s rows: (stamp, values).
fn rrdtool_fetch(
    file: &Path,
    consolidation: Consolidation,
    start: i64,
    end: i64,
    resolution: u64,
) -> Vec<(i64, Vec<Option<f64>>)> {
    let out = rrdtool(&[
        "fetch".into(),
        file.to_str().unwrap().into(),
        cf(consolidation).into(),
        "-s".into(),
        start.to_string(),
        "-e".into(),
        end.to_string(),
        "-r".into(),
        resolution.to_string(),
    ]);
    out.lines()
        .filter_map(|line| line.split_once(": "))
        .map(|(stamp, values)| {
            (
                stamp.trim().parse().unwrap(),
                values.split_whitespace().map(dumped_number).collect(),
            )
        })
        .collect()
}

/// Fetch random windows from both stores and compare them (fetch.md).
fn compare_fetches(seed: u64, case: &Case, store: &Store, file: &Path) -> usize {
    let mut rng = Rng(seed ^ 0x5bd1_e995);
    let definition = &case.definition;
    let step = definition.step as i64;
    let last = case
        .updates
        .last()
        .map_or(definition.start, |update| update.0);
    let mut compared = 0;
    for _ in 0..5 {
        let span = step * rng.pick(&[1, 10, 50, 200, 2000]);
        let end = last + rng.below(span as u64 + 1) as i64 - span / 2 * 2 + rng.below(3) as i64;
        let start = end - rng.below(span as u64 + 1) as i64;
        let resolution = rng.pick(&[1, 2, 5, 12, 30, 100, 700]) * definition.step
            + rng.pick(&[0, 0, 1, definition.step / 2]);
        let consolidation = rng.pick(&[
            Consolidation::Average,
            Consolidation::Min,
            Consolidation::Max,
            Consolidation::Last,
        ]);
        let label = format!("seed {seed}: fetch {consolidation:?} {start} {end} {resolution}");
        let ours = store.fetch_range("case", consolidation, start, end, resolution);
        let has_candidate = definition
            .archives
            .iter()
            .any(|archive| archive.consolidation == consolidation || archive.steps_per_row == 1);
        let Ok(ours) = ours else {
            assert!(!has_candidate, "{label}: {ours:?}");
            continue;
        };
        let theirs = rrdtool_fetch(file, consolidation, start, end, resolution);
        let stamps: Vec<_> = ours.rows.iter().map(|row| row.timestamp).collect();
        let their_stamps: Vec<_> = theirs.iter().map(|row| row.0).collect();
        assert_eq!(stamps, their_stamps, "{label}: archive {}", ours.archive);
        for (row, (stamp, values)) in ours.rows.iter().zip(&theirs) {
            for (source, (&got, &want)) in row.values.iter().zip(values).enumerate() {
                assert!(
                    same(got, want),
                    "{label}: row {stamp} ds {source}: Rondi {got:?}, RRDtool {want:?}"
                );
                compared += 1;
            }
        }
    }
    compared
}

/// `rrdtool dump` prints 11 significant digits.
fn same(rondi: Option<f64>, rrdtool: Option<f64>) -> bool {
    match (rondi, rrdtool) {
        (None, None) => true,
        (Some(rondi), Some(rrdtool)) => {
            rondi == rrdtool || (rondi - rrdtool).abs() <= 1e-9 * rrdtool.abs().max(1.0)
        }
        _ => false,
    }
}

/// Rondi's info must be RRDtool's line for line, except for the row
/// positions, which RRDtool picks at random on create (info.md IN-5).
/// Returns the number of lines compared.
fn compare_infos(seed: u64, store: &Store, file: &Path) -> usize {
    let path = file.to_str().unwrap().to_owned();
    let theirs = rrdtool(&["info".into(), path.clone()]);
    let ours = store.info("case", &path).unwrap();
    let kept = |text: &str| -> Vec<String> {
        text.lines()
            .filter(|line| !line.contains(".cur_row = "))
            .map(str::to_owned)
            .collect()
    };
    let (ours, theirs) = (kept(&ours), kept(&theirs));
    for (index, (mine, rrd)) in ours.iter().zip(&theirs).enumerate() {
        assert_eq!(mine, rrd, "seed {seed}: info line {}", index + 1);
    }
    assert_eq!(ours.len(), theirs.len(), "seed {seed}: info length");
    theirs.len()
}

/// Rondi's dump must be RRDtool's line for line, except for the primary and
/// secondary values Rondi does not keep (dump.md DU-6).
fn compare_dumps(seed: u64, ours: &str, theirs: &str) {
    let kept = |text: &str| -> Vec<String> {
        text.lines()
            .filter(|line| !line.contains("<primary_value>") && !line.contains("<secondary_value>"))
            .map(str::to_owned)
            .collect()
    };
    let (ours, theirs) = (kept(ours), kept(theirs));
    for (index, (mine, rrd)) in ours.iter().zip(&theirs).enumerate() {
        assert_eq!(mine, rrd, "seed {seed}: dump line {}", index + 1);
    }
    assert_eq!(ours.len(), theirs.len(), "seed {seed}: dump length");
}

#[test]
fn random_gauge_databases_match_rrdtool() {
    if Command::new("rrdtool").arg("--version").output().is_err() {
        oracle_skip!("skipping native differential test: rrdtool is not installed");
        return;
    }
    common::require_oracle();
    let mut compared = 0;
    let mut capped = 0;
    let mut kept_readings = 0;
    let mut fetched = 0;
    let mut dumped_lines = 0;
    let mut restored_lines = 0;
    let mut info_lines = 0;
    let mut infinite = 0;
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
        let (theirs, their_dump) = rrdtool_state(&case, dir.path());
        compare_dumps(
            seed,
            &store.dump("case", RrdDumpHeader::Dtd).unwrap(),
            &their_dump,
        );
        dumped_lines += their_dump.lines().count();
        restored_lines += compare_restores(seed, &case, &store, dir.path());
        info_lines += compare_infos(seed, &store, &dir.path().join("oracle.rrd"));
        infinite += their_dump.matches("<value>inf</value>").count()
            + their_dump.matches("<value>-inf</value>").count();
        fetched += compare_fetches(seed, &case, &store, &dir.path().join("oracle.rrd"));
        let snapshot: serde_json::Value =
            serde_json::from_slice(&store.export_snapshot("case").unwrap()).unwrap();
        let steps = snapshot["steps"].as_array().unwrap();
        assert_eq!(steps.len(), theirs.steps.len(), "seed {seed}");
        for (index, (state, &(unknown, value))) in steps.iter().zip(&theirs.steps).enumerate() {
            assert_eq!(state["unknown_seconds"], unknown, "seed {seed} ds {index}");
            assert!(
                same(state["value"].as_f64(), value),
                "seed {seed} ds {index}: step value {} against {value:?}",
                state["value"]
            );
        }
        // Both keep every source's last reading (NS-19).
        let readings = snapshot["readings"].as_array().unwrap();
        for (index, reading) in readings.iter().enumerate() {
            let text = reading
                .as_f64()
                .map_or_else(|| "U".to_owned(), |value| value.to_string());
            let stored: String = text.chars().take(29).collect();
            assert_eq!(
                stored, theirs.last_readings[index],
                "seed {seed} ds {index}"
            );
            kept_readings += 1;
        }
        assert_eq!(
            case.definition.archives.len(),
            theirs.archives.len(),
            "seed {seed}"
        );
        for (index, dumped) in theirs.archives.iter().enumerate() {
            let label = format!("seed {seed} archive {index}");
            let state = &snapshot["archives"][index];
            for (source, (ours, &(unknown, value))) in state["accumulators"]
                .as_array()
                .unwrap()
                .iter()
                .zip(&dumped.accumulators)
                .enumerate()
            {
                assert_eq!(ours["unknown_pdps"], unknown, "{label} ds {source}");
                assert!(
                    same(snapshot_number(&ours["value"]), value),
                    "{label} ds {source}: accumulator {} against {value:?}",
                    ours["value"]
                );
            }
            let ours = store.fetch_archive("case", index).unwrap();
            let definition = &case.definition.archives[index];
            assert_eq!(
                ours.step,
                case.definition.step * definition.steps_per_row,
                "{label}"
            );
            if ours.rows.len() == definition.rows {
                capped += 1;
            }
            // RRDtool shows every row position; the ones Rondi has not
            // written, older than its rows, must be unknown there.
            let first = ours.rows.first().map_or(i64::MAX, |row| row.timestamp);
            let (older, retained): (Vec<_>, Vec<_>) = dumped
                .rows
                .iter()
                .partition(|(timestamp, _)| *timestamp < first);
            assert!(
                older
                    .iter()
                    .all(|(_, values)| values.iter().all(Option::is_none)),
                "{label}: RRDtool has rows Rondi lacks"
            );
            let times: Vec<_> = retained.iter().map(|(timestamp, _)| *timestamp).collect();
            let mine: Vec<_> = ours.rows.iter().map(|row| row.timestamp).collect();
            assert_eq!(mine, times, "{label}: row times");
            for (row, (timestamp, values)) in ours.rows.iter().zip(&retained) {
                for (source, (&got, &want)) in row.values.iter().zip(values).enumerate() {
                    assert!(
                        same(got, want),
                        "{label}: row {timestamp} ds {source}: Rondi {got:?}, RRDtool {want:?}"
                    );
                    compared += 1;
                }
            }
        }
    }
    // The generator must reach the cases the rules distinguish.
    assert!(compared > 10_000, "only {compared} values compared");
    assert!(capped > 50, "only {capped} archives filled their rows");
    assert!(
        kept_readings > 100,
        "only {kept_readings} counter readings compared"
    );
    assert!(fetched > 20_000, "only {fetched} fetched values compared");
    assert!(
        dumped_lines > 30_000,
        "only {dumped_lines} dump lines compared"
    );
    assert!(
        restored_lines > 30_000,
        "only {restored_lines} restored dump lines compared"
    );
    assert!(info_lines > 5_000, "only {info_lines} info lines compared");
    assert!(
        infinite > 20,
        "only {infinite} reset MIN or MAX accumulators dumped"
    );
}
