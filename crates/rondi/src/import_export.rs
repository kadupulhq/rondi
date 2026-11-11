//! Snapshot serialization for Rondi's own versioned format.
//! This does not parse, emit, or rename RRDtool `.rrd` files.
#![forbid(unsafe_code)]

use crate::definition::{step_start, validate_definition};
use crate::format::{
    ArchivePoint, Consolidation, DataSourceKind, DatabaseConfig, DatabaseFile, FORMAT_VERSION,
    LEGACY_FORMAT_VERSION, LegacyDatabaseFile, StepState, StoredRow,
};
use crate::storage::StoreError;
use serde::Deserialize;

/// JSON for `db`: version 1 when the database has the single-data-source
/// shape earlier releases can import, version 2 otherwise (NS-14).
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
pub(crate) fn validate_snapshot(db: DatabaseFile) -> Result<DatabaseFile, StoreError> {
    if db.version != FORMAT_VERSION {
        return Err(StoreError::FormatVersion(db.version));
    }
    validate_definition(&db.definition)?;
    let step = db.definition.step;
    let width = i64::try_from(step).map_err(|_| invariants())?;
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
        || db.rows.len() > db.definition.archives[0].rows
    {
        return Err(invariants());
    }
    let mut previous = None;
    for row in &db.rows {
        if row.values.len() != sources
            || row.values.iter().flatten().any(|value| !value.is_finite())
            || row.timestamp.rem_euclid(width) != 0
            || row.timestamp > current
            || previous.is_some_and(|timestamp| timestamp >= row.timestamp)
        {
            return Err(StoreError::InvalidConfig(
                "snapshot archive points are invalid or out of order".into(),
            ));
        }
        previous = Some(row.timestamp);
    }
    Ok(db)
}

/// NS-14: a version 1 state as the same database in the current model.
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
    let rows = legacy
        .points
        .into_iter()
        .map(|point| StoredRow {
            timestamp: point.timestamp,
            values: vec![point.value],
        })
        .collect();
    validate_snapshot(DatabaseFile {
        version: FORMAT_VERSION,
        definition: legacy.config.into(),
        last_update: legacy.last_update,
        steps: vec![state],
        rows,
    })
}

/// The version 1 form of `db`, when it has exactly the shape a
/// [`DatabaseConfig`] creates (NS-6).
fn legacy_form(db: &DatabaseFile) -> Option<LegacyDatabaseFile> {
    let definition = &db.definition;
    let ([source], [archive], [state]) = (
        definition.data_sources.as_slice(),
        definition.archives.as_slice(),
        db.steps.as_slice(),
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
        points: db
            .rows
            .iter()
            .map(|row| ArchivePoint {
                timestamp: row.timestamp,
                value: row.values[0],
            })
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
    fn legacy_shaped_databases_export_version_1_and_read_back_unchanged() {
        let db = legacy_database();
        let json: serde_json::Value =
            serde_json::from_slice(&encode_snapshot(&db).unwrap()).unwrap();
        assert_eq!(json["version"], 1);
        assert_eq!(json["config"]["heartbeat"], 25);
        assert_eq!(decode_snapshot(&encode_snapshot(&db).unwrap()).unwrap(), db);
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
            archives: vec![ArchiveDefinition {
                consolidation: Consolidation::Average,
                steps_per_row: 1,
                rows: 4,
                xff: 0.25,
            }],
        });
        apply_update(&mut db, 1_700_000_012, &[Some(3.0), None]).unwrap();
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
        assert_eq!(db.rows[0].values, [Some(2.5)]);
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
        width.rows[0].values.push(None);
        cases.push(width);
        let mut order = db.clone();
        order.rows.swap(0, 1);
        cases.push(order);
        let mut aligned = db.clone();
        aligned.rows[0].timestamp += 1;
        cases.push(aligned);
        let mut future = db.clone();
        future.rows.last_mut().unwrap().timestamp = 1_700_000_050;
        cases.push(future);
        let mut rows = db.clone();
        rows.definition.archives[0].rows = rows.rows.len() - 1;
        cases.push(rows);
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
