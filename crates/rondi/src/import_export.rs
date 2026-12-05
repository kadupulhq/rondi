//! Snapshot serialization for Rondi's own versioned format.
//! This does not parse, emit, or rename RRDtool `.rrd` files.
#![forbid(unsafe_code)]

use crate::archive::{created_accumulator, valid_accumulator};
use crate::definition::{step_start, validate_definition};
use crate::format::{
    ArchivePoint, ArchiveState, Consolidation, DataSourceKind, DatabaseConfig, DatabaseFile,
    FORMAT_VERSION, LEGACY_FORMAT_VERSION, LegacyDatabaseFile, StepState,
};
use crate::storage::StoreError;
use serde::Deserialize;

/// JSON for `db`: version 1 when the database has the single-data-source
/// shape earlier releases can import, version 2 otherwise (NS-17).
pub(crate) fn encode_snapshot(db: &DatabaseFile) -> Result<Vec<u8>, StoreError> {
    match legacy_form(db) {
        Some(legacy) => Ok(serde_json::to_vec(&legacy)?),
        None => Ok(serde_json::to_vec(db)?),
    }
}

pub(crate) fn decode_snapshot(bytes: &[u8]) -> Result<DatabaseFile, StoreError> {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    match serde_json::from_slice::<Version>(bytes)?.version {
        LEGACY_FORMAT_VERSION => from_legacy(serde_json::from_slice(bytes)?),
        FORMAT_VERSION => validate_snapshot(serde_json::from_slice(bytes)?),
        other => Err(StoreError::FormatVersion(other)),
    }
}

fn invariants() -> StoreError {
    StoreError::InvalidConfig("snapshot state violates Rondi format invariants".into())
}

/// Check the invariants every stored or imported database state must hold,
/// whichever encoding it was read from.
pub(crate) fn validate_snapshot(mut db: DatabaseFile) -> Result<DatabaseFile, StoreError> {
    if db.version != FORMAT_VERSION {
        return Err(StoreError::FormatVersion(db.version));
    }
    validate_definition(&db.definition)?;
    // Snapshots from before COUNTER and DERIVE have no last readings.
    if db.readings.is_empty() {
        db.readings = vec![None; db.definition.data_sources.len()];
    }
    if db.readings.len() != db.definition.data_sources.len()
        || db.readings.iter().flatten().any(|value| !value.is_finite())
    {
        return Err(invariants());
    }
    let step = db.definition.step;
    let current = step_start(db.last_update, step).ok_or_else(invariants)?;
    let into_step = (db.last_update - current) as u64;
    let sources = db.definition.data_sources.len();
    // Every second of the current step before the last update is either
    // unknown or part of the known value.
    if db.last_update < db.definition.start
        || db.steps.len() != sources
        || db.steps.iter().any(|state| {
            state.unknown_seconds > into_step || state.value.is_some_and(|value| !value.is_finite())
        })
        || db.archives.len() != db.definition.archives.len()
    {
        return Err(invariants());
    }
    for (archive, state) in db.definition.archives.iter().zip(&db.archives) {
        // Validated to fit, with a representable row start.
        let row_seconds = step * archive.steps_per_row;
        let row = step_start(db.last_update, row_seconds).ok_or_else(invariants)?;
        // The steps already folded into the row in progress.
        let folded = (current - row) as u64 / step;
        if state.accumulators.len() != sources
            || state.accumulators.iter().any(|accumulator| {
                accumulator.unknown_pdps > folded
                    || accumulator
                        .value
                        .is_some_and(|value| !valid_accumulator(archive.consolidation, value))
            })
            || state.timestamps.len() > archive.rows
            || Some(state.values.len()) != state.timestamps.len().checked_mul(sources)
        {
            return Err(invariants());
        }
        let width = row_seconds as i64;
        let mut previous = None;
        for (timestamp, values) in state.rows() {
            if values.iter().flatten().any(|value| !value.is_finite())
                || timestamp.rem_euclid(width) != 0
                || timestamp > row
                || previous.is_some_and(|earlier| earlier >= timestamp)
            {
                return Err(StoreError::InvalidConfig(
                    "snapshot archive points are invalid or out of order".into(),
                ));
            }
            previous = Some(timestamp);
        }
    }
    Ok(db)
}

/// NS-17: a version 1 state as the same database in the current model.
fn from_legacy(legacy: LegacyDatabaseFile) -> Result<DatabaseFile, StoreError> {
    let config = &legacy.config;
    if config.step == 0 || config.heartbeat == 0 || config.rows == 0 {
        return Err(StoreError::InvalidConfig(
            "snapshot step, heartbeat, and rows must be positive".into(),
        ));
    }
    i64::try_from(config.step)
        .map_err(|_| StoreError::InvalidConfig("snapshot step exceeds timestamp range".into()))?;
    let current = step_start(legacy.last_update, config.step).ok_or_else(invariants)?;
    let into_step = (legacy.last_update - current) as u64;
    if legacy.bucket_start != current
        || legacy.known_seconds > into_step
        || !legacy.weighted_sum.is_finite()
    {
        return Err(invariants());
    }
    let state = StepState {
        unknown_seconds: into_step - legacy.known_seconds,
        value: (legacy.known_seconds > 0).then_some(legacy.weighted_sum),
    };
    let definition: crate::format::DatabaseDefinition = legacy.config.into();
    validate_definition(&definition)?;
    let archive = ArchiveState {
        accumulators: vec![created_accumulator(definition.start, definition.step, 1)],
        timestamps: legacy.points.iter().map(|point| point.timestamp).collect(),
        values: legacy.points.iter().map(|point| point.value).collect(),
    };
    validate_snapshot(DatabaseFile {
        version: FORMAT_VERSION,
        definition,
        last_update: legacy.last_update,
        steps: vec![state],
        readings: vec![None],
        archives: vec![archive],
    })
}

/// The version 1 form of `db`, when it has exactly the shape a
/// [`DatabaseConfig`] creates (NS-6).
fn legacy_form(db: &DatabaseFile) -> Option<LegacyDatabaseFile> {
    let definition = &db.definition;
    let ([source], [archive], [state], [archive_state]) = (
        definition.data_sources.as_slice(),
        definition.archives.as_slice(),
        db.steps.as_slice(),
        db.archives.as_slice(),
    ) else {
        return None;
    };
    let legacy_shape = source.name == "value"
        && source.kind == DataSourceKind::Gauge
        && source.min.is_none()
        && source.max.is_none()
        && archive.consolidation == Consolidation::Average
        && archive.steps_per_row == 1
        && archive.xff == 0.5;
    if !legacy_shape {
        return None;
    }
    let current = step_start(db.last_update, definition.step)?;
    let into_step = (db.last_update - current) as u64;
    Some(LegacyDatabaseFile {
        version: LEGACY_FORMAT_VERSION,
        config: DatabaseConfig {
            step: definition.step,
            heartbeat: source.heartbeat,
            rows: archive.rows,
            start: definition.start,
        },
        last_update: db.last_update,
        points: archive_state
            .timestamps
            .iter()
            .zip(&archive_state.values)
            .map(|(&timestamp, &value)| ArchivePoint { timestamp, value })
            .collect(),
        bucket_start: current,
        known_seconds: into_step - state.unknown_seconds,
        weighted_sum: state.value.unwrap_or(0.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_source::apply_update;
    use crate::definition::new_database;
    use crate::format::{ArchiveDefinition, DataSourceDefinition, DatabaseDefinition};

    fn legacy_database() -> DatabaseFile {
        let mut db = new_database(
            DatabaseConfig {
                step: 10,
                heartbeat: 25,
                rows: 6,
                start: 1_700_000_003,
            }
            .into(),
        );
        for (offset, value) in [(9, Some(2.0)), (24, None), (31, Some(5.0)), (44, Some(1.5))] {
            apply_update(&mut db, 1_700_000_000 + offset, &[value]).unwrap();
        }
        db
    }

    #[test]
    fn legacy_shaped_databases_export_version_1_and_read_back() {
        let mut db = legacy_database();
        let json: serde_json::Value =
            serde_json::from_slice(&encode_snapshot(&db).unwrap()).unwrap();
        assert_eq!(json["version"], 1);
        assert_eq!(json["config"]["heartbeat"], 25);
        let read = decode_snapshot(&encode_snapshot(&db).unwrap()).unwrap();
        // Version 1 has no kept reading, so the gauge's is dropped (NS-17).
        assert_eq!(db.readings, [Some(1.5)]);
        db.readings = vec![None];
        assert_eq!(read, db);
    }

    #[test]
    fn other_databases_export_version_2_and_read_back_unchanged() {
        let mut db = new_database(DatabaseDefinition {
            step: 10,
            start: 1_700_000_000,
            data_sources: vec![
                DataSourceDefinition {
                    name: "in".into(),
                    kind: DataSourceKind::Gauge,
                    heartbeat: 20,
                    min: Some(0.0),
                    max: None,
                },
                DataSourceDefinition {
                    name: "out".into(),
                    kind: DataSourceKind::Gauge,
                    heartbeat: 20,
                    min: None,
                    max: Some(1e9),
                },
            ],
            archives: vec![
                ArchiveDefinition {
                    consolidation: Consolidation::Average,
                    steps_per_row: 1,
                    rows: 4,
                    xff: 0.25,
                },
                ArchiveDefinition {
                    consolidation: Consolidation::Average,
                    steps_per_row: 3,
                    rows: 2,
                    xff: 0.5,
                },
            ],
        });
        for (offset, readings) in [(12, [Some(3.0), None]), (47, [Some(1.0), Some(2.0)])] {
            apply_update(&mut db, 1_700_000_000 + offset, &readings).unwrap();
        }
        assert!(!db.archives[1].timestamps.is_empty());
        assert_ne!(db.archives[1].accumulators[0].value, None);
        let bytes = encode_snapshot(&db).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["version"], 2);
        // The single-value shape with any other xff keeps it in version 2.
        let mut xff = legacy_database();
        xff.definition.archives[0].xff = 0.25;
        let xff_bytes = encode_snapshot(&xff).unwrap();
        let xff_json: serde_json::Value = serde_json::from_slice(&xff_bytes).unwrap();
        assert_eq!(xff_json["version"], 2);
        assert_eq!(decode_snapshot(&xff_bytes).unwrap(), xff);
        assert_eq!(json["definition"]["data_sources"][0]["kind"], "GAUGE");
        assert_eq!(decode_snapshot(&bytes).unwrap(), db);
    }

    /// A database whose MIN and MAX archives have just written a row, so
    /// their accumulators hold the reset infinities.
    fn extreme_database() -> DatabaseFile {
        let archive = |consolidation| ArchiveDefinition {
            consolidation,
            steps_per_row: 2,
            rows: 3,
            xff: 0.5,
        };
        let mut db = new_database(DatabaseDefinition {
            step: 10,
            start: 1_700_000_000,
            data_sources: vec![DataSourceDefinition {
                name: "value".into(),
                kind: DataSourceKind::Gauge,
                heartbeat: 20,
                min: None,
                max: None,
            }],
            archives: vec![
                archive(Consolidation::Min),
                archive(Consolidation::Max),
                archive(Consolidation::Last),
            ],
        });
        for (offset, value) in [(10, 4.0), (20, 2.0)] {
            apply_update(&mut db, 1_700_000_000 + offset, &[Some(value)]).unwrap();
        }
        db
    }

    #[test]
    fn last_readings_are_checked_and_may_be_absent() {
        let mut db = legacy_database();
        db.definition.data_sources[0].kind = DataSourceKind::Counter;
        db.readings = vec![Some(12.0)];
        let valid = validate_snapshot(db.clone()).unwrap();
        assert_eq!(valid.readings, [Some(12.0)]);
        // A snapshot from before these kinds has none: every source starts
        // without a previous reading.
        let mut absent = db.clone();
        absent.readings.clear();
        assert_eq!(validate_snapshot(absent).unwrap().readings, [None]);
        for readings in [vec![Some(f64::INFINITY)], vec![None, None]] {
            let mut bad = db.clone();
            bad.readings = readings;
            assert!(validate_snapshot(bad).is_err());
        }
        // Every kind keeps its reading (NS-19).
        let mut gauge = legacy_database();
        gauge.readings = vec![Some(1.0)];
        assert_eq!(validate_snapshot(gauge).unwrap().readings, [Some(1.0)]);
    }

    #[test]
    fn json_snapshots_read_back_every_value_exactly() {
        let mut db = legacy_database();
        // Values whose shortest decimal form a fast parser misreads by one
        // unit in the last place.
        for value in [
            1.800_000_208_564_741_7e19,
            2.225_073_858_507_201e-308,
            0.1 + 0.2,
        ] {
            db.archives[0].values[0] = Some(value);
            let read = decode_snapshot(&encode_snapshot(&db).unwrap()).unwrap();
            assert_eq!(
                read.archives[0].values[0].map(f64::to_bits),
                Some(value.to_bits())
            );
        }
    }

    #[test]
    fn reset_infinities_round_trip_through_json() {
        let db = extreme_database();
        let values: Vec<_> = db
            .archives
            .iter()
            .map(|state| state.accumulators[0].value)
            .collect();
        assert_eq!(values, [Some(f64::INFINITY), Some(f64::NEG_INFINITY), None]);
        let bytes = encode_snapshot(&db).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["archives"][0]["accumulators"][0]["value"], "inf");
        assert_eq!(json["archives"][1]["accumulators"][0]["value"], "-inf");
        assert_eq!(decode_snapshot(&bytes).unwrap(), db);
    }

    #[test]
    fn only_the_reset_infinity_of_each_function_is_accepted() {
        let accepts = |index: usize, value: f64| {
            let mut db = extreme_database();
            db.archives[index].accumulators[0].value = Some(value);
            validate_snapshot(db).is_ok()
        };
        assert!(accepts(0, f64::INFINITY) && accepts(0, 3.0));
        assert!(!accepts(0, f64::NEG_INFINITY));
        assert!(accepts(1, f64::NEG_INFINITY));
        assert!(!accepts(1, f64::INFINITY));
        assert!(!accepts(2, f64::INFINITY) && !accepts(2, f64::NAN));
        let json = String::from_utf8(encode_snapshot(&extreme_database()).unwrap()).unwrap();
        let spelled = json.replacen("\"-inf\"", "\"infinity\"", 1);
        assert_ne!(spelled, json);
        assert!(decode_snapshot(spelled.as_bytes()).is_err());
    }

    #[test]
    fn version_1_state_converts_to_unknown_seconds() {
        // 7 seconds into the step at 1700000040, 4 of them known with sum 6.
        let legacy = serde_json::json!({
            "version": 1,
            "config": {"step": 10, "heartbeat": 25, "rows": 6, "start": 1700000000},
            "last_update": 1700000047,
            "points": [{"timestamp": 1700000040, "value": 2.5}],
            "bucket_start": 1700000040,
            "known_seconds": 4,
            "weighted_sum": 6.0
        });
        let db = decode_snapshot(&serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert_eq!(
            db.steps,
            [StepState {
                unknown_seconds: 3,
                value: Some(6.0)
            }]
        );
        assert_eq!(db.archives[0].timestamps, [1_700_000_040]);
        assert_eq!(db.archives[0].values, [Some(2.5)]);
        let mut none_known = legacy.clone();
        none_known["known_seconds"] = 0.into();
        none_known["weighted_sum"] = 0.0.into();
        let db = decode_snapshot(&serde_json::to_vec(&none_known).unwrap()).unwrap();
        assert_eq!(db.steps[0].value, None);
        assert_eq!(db.steps[0].unknown_seconds, 7);
        for (field, value) in [
            ("bucket_start", serde_json::json!(1700000030)),
            ("known_seconds", serde_json::json!(8)),
            ("version", serde_json::json!(3)),
            // No representable step holds this time.
            ("last_update", serde_json::json!(i64::MIN)),
        ] {
            let mut bad = legacy.clone();
            bad[field] = value;
            assert!(
                decode_snapshot(&serde_json::to_vec(&bad).unwrap()).is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn version_2_invariants_are_checked() {
        let db = legacy_database();
        let mut cases: Vec<DatabaseFile> = Vec::new();
        let mut steps = db.clone();
        steps.steps.push(steps.steps[0]);
        cases.push(steps);
        let mut unknown = db.clone();
        unknown.steps[0].unknown_seconds = 10;
        cases.push(unknown);
        let mut width = db.clone();
        width.archives[0].values.push(None);
        cases.push(width);
        let mut order = db.clone();
        order.archives[0].timestamps.swap(0, 1);
        cases.push(order);
        let mut aligned = db.clone();
        aligned.archives[0].timestamps[0] += 1;
        cases.push(aligned);
        let mut future = db.clone();
        *future.archives[0].timestamps.last_mut().unwrap() = 1_700_000_050;
        cases.push(future);
        let mut rows = db.clone();
        rows.definition.archives[0].rows = rows.archives[0].timestamps.len() - 1;
        cases.push(rows);
        let mut archives = db.clone();
        archives.archives.push(archives.archives[0].clone());
        cases.push(archives);
        // A one-step row never folds, so it holds no unknown steps.
        let mut folded = db.clone();
        folded.archives[0].accumulators[0].unknown_pdps = 1;
        cases.push(folded);
        let mut accumulators = db.clone();
        accumulators.archives[0].accumulators.clear();
        cases.push(accumulators);
        let mut early = db.clone();
        early.definition.start = i64::MIN;
        early.last_update = i64::MIN;
        cases.push(early);
        let mut name = db.clone();
        name.definition.data_sources[0].name = "bad name".into();
        cases.push(name);
        for (index, case) in cases.into_iter().enumerate() {
            let bytes = serde_json::to_vec(&case).unwrap();
            assert!(decode_snapshot(&bytes).is_err(), "case {index}");
        }
    }
}
