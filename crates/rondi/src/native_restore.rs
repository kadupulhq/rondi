//! An `rrdtool dump` XML document as a `.rondi` database.
//!
//! The document is read by the restore walk (`rrd_restore`, restore.md),
//! so it is accepted or refused, and its numbers are converted, exactly as
//! `rrdtool restore` does. The model it fills is then taken as a `.rondi`
//! state by the rules in docs/compatibility/dump.md (DU-8 to DU-12).
//!
//! Provenance: specification (docs/compatibility/dump.md and
//! docs/compatibility/restore.md) and black-box compatibility tests.

use crate::format::{
    Accumulator, ArchiveDefinition, ArchiveState, Consolidation, DataSourceDefinition,
    DataSourceKind, DatabaseDefinition, DatabaseFile, FORMAT_VERSION, StepState,
};
use crate::import_export::validate_snapshot;
use crate::rrd_restore::{Dump, read_dump, slot_f64};
use crate::storage::StoreError;

/// The `.rondi` state of the dump `xml`; `range_check` is restore's `-r`
/// (RS-23).
pub(crate) fn database_from_xml(xml: &[u8], range_check: bool) -> Result<DatabaseFile, StoreError> {
    let dump = read_dump(xml, range_check).map_err(|error| StoreError::Rrd(error.to_string()))?;
    database_from_dump(&dump)
}

fn unsupported(what: &str) -> StoreError {
    StoreError::RrdUnsupported(format!("{what} in a .rondi database"))
}

/// A dumped double as a `.rondi` value: NaN is unknown.
fn known(value: f64) -> Option<f64> {
    (!value.is_nan()).then_some(value)
}

fn slot_u64(slots: &[u8; 80], slot: usize) -> u64 {
    slot_f64(slots, slot).to_bits()
}

fn database_from_dump(dump: &Dump) -> Result<DatabaseFile, StoreError> {
    let mut data_sources = Vec::with_capacity(dump.sources.len());
    let mut steps = Vec::with_capacity(dump.sources.len());
    let mut readings = Vec::with_capacity(dump.sources.len());
    for source in &dump.sources {
        let kind = match source.kind.as_slice() {
            b"GAUGE" => DataSourceKind::Gauge,
            b"COUNTER" => DataSourceKind::Counter,
            b"DERIVE" => DataSourceKind::Derive,
            b"ABSOLUTE" => DataSourceKind::Absolute,
            _ => return Err(unsupported("a COMPUTE data source")),
        };
        let name = String::from_utf8(source.name.clone())
            .map_err(|_| StoreError::InvalidConfig("data source name is not UTF-8".into()))?;
        data_sources.push(DataSourceDefinition {
            name,
            kind,
            heartbeat: slot_u64(&source.params, 0),
            min: known(slot_f64(&source.params, 1)),
            max: known(slot_f64(&source.params, 2)),
        });
        steps.push(StepState {
            unknown_seconds: source.unknown_sec,
            value: known(source.pdp_value),
        });
        readings.push(reading(&source.last_ds));
    }
    let mut archives = Vec::with_capacity(dump.archives.len());
    let mut states = Vec::with_capacity(dump.archives.len());
    let width = dump.sources.len();
    for archive in &dump.archives {
        let consolidation = match archive.cf.as_slice() {
            b"AVERAGE" => Consolidation::Average,
            b"MIN" => Consolidation::Min,
            b"MAX" => Consolidation::Max,
            b"LAST" => Consolidation::Last,
            _ => return Err(unsupported("a Holt-Winters archive")),
        };
        let rows = usize::try_from(archive.rows)
            .map_err(|_| StoreError::RrdUnsupported("too many rows".into()))?;
        let definition = ArchiveDefinition {
            consolidation,
            steps_per_row: archive.pdp_per_row,
            rows,
            xff: slot_f64(&archive.params, 0),
        };
        // DU-10: a missing `<cdp_prep>` entry is all zero, as RRDtool
        // stores it (RS-24).
        let accumulators = (0..width)
            .map(|index| {
                let slots = archive.cdp.get(index).copied().unwrap_or([0; 80]);
                Accumulator {
                    unknown_pdps: slot_u64(&slots, 1),
                    value: known(slot_f64(&slots, 0)),
                }
            })
            .collect();
        states.push(held_rows(
            dump,
            archive.pdp_per_row,
            rows,
            &archive.values,
            width,
            accumulators,
        )?);
        archives.push(definition);
    }
    let db = DatabaseFile {
        version: FORMAT_VERSION,
        definition: DatabaseDefinition {
            step: dump.step,
            // DU-9: the dump has no creation time, so the database starts
            // at its last update.
            start: dump.last_update,
            data_sources,
            archives,
        },
        last_update: dump.last_update,
        steps,
        readings,
        archives: states,
    };
    validate_snapshot(db)
}

/// DU-11: the kept reading of a `<last_ds>` text: unknown for `U` and for
/// any text that is not a finite decimal number.
fn reading(text: &[u8]) -> Option<f64> {
    std::str::from_utf8(text)
        .ok()
        .filter(|text| *text != "U")
        .and_then(|text| text.parse::<f64>().ok())
        .filter(|value| value.is_finite())
}

/// DU-12: the dump's rows, oldest first, stamped back from the newest row
/// end; the leading rows with no known value are not held.
fn held_rows(
    dump: &Dump,
    steps_per_row: u64,
    rows: usize,
    values: &[f64],
    width: usize,
    accumulators: Vec<Accumulator>,
) -> Result<ArchiveState, StoreError> {
    let invalid =
        || StoreError::InvalidConfig("archive rows do not fit the timestamp range".into());
    let row_seconds = dump
        .step
        .checked_mul(steps_per_row)
        .and_then(|seconds| i64::try_from(seconds).ok())
        .filter(|&seconds| seconds > 0)
        .ok_or_else(invalid)?;
    if Some(values.len()) != rows.checked_mul(width) {
        return Err(invalid());
    }
    let newest = dump
        .last_update
        .div_euclid(row_seconds)
        .checked_mul(row_seconds)
        .ok_or_else(invalid)?;
    let cells: Vec<Option<f64>> = values.iter().map(|&value| known(value)).collect();
    let first = cells
        .chunks_exact(width.max(1))
        .position(|row| row.iter().any(Option::is_some))
        .unwrap_or(rows);
    let mut timestamps = Vec::with_capacity(rows - first);
    for position in first..rows {
        let back = i64::try_from(rows - 1 - position).map_err(|_| invalid())?;
        let stamp = back
            .checked_mul(row_seconds)
            .and_then(|span| newest.checked_sub(span))
            .ok_or_else(invalid)?;
        timestamps.push(stamp);
    }
    Ok(ArchiveState {
        accumulators,
        timestamps,
        values: cells[first * width..].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_source::apply_update;
    use crate::definition::new_database;
    use crate::native_dump::dump;
    use crate::rrd_binary::RrdDumpHeader;

    fn database() -> DatabaseFile {
        let mut db = new_database(DatabaseDefinition {
            step: 10,
            start: 1_000_000_000,
            data_sources: vec![
                DataSourceDefinition {
                    name: "a".into(),
                    kind: DataSourceKind::Gauge,
                    heartbeat: 20,
                    min: Some(0.0),
                    max: Some(100.0),
                },
                DataSourceDefinition {
                    name: "b".into(),
                    kind: DataSourceKind::Counter,
                    heartbeat: 20,
                    min: None,
                    max: None,
                },
            ],
            archives: vec![
                ArchiveDefinition {
                    consolidation: Consolidation::Average,
                    steps_per_row: 1,
                    rows: 5,
                    xff: 0.5,
                },
                ArchiveDefinition {
                    consolidation: Consolidation::Max,
                    steps_per_row: 3,
                    rows: 2,
                    xff: 0.5,
                },
            ],
        });
        for (offset, readings) in [
            (12, [Some(5.0), Some(100.0)]),
            (25, [Some(7.0), Some(200.0)]),
            (31, [None, Some(250.0)]),
        ] {
            apply_update(&mut db, 1_000_000_000 + offset, &readings).unwrap();
        }
        db
    }

    fn xml(db: &DatabaseFile) -> String {
        dump(db, RrdDumpHeader::Dtd)
    }

    #[test]
    fn a_dump_restores_to_the_same_state() {
        let db = database();
        let restored = database_from_xml(xml(&db).as_bytes(), false).unwrap();
        // DU-9: the restored database starts at its last update.
        assert_eq!(restored.definition.start, db.last_update);
        assert_eq!(restored.readings, db.readings);
        // Dump keeps 11 significant digits, so values are as dump shows
        // them and the restored database dumps the same text.
        assert_eq!(restored.steps[1].value, Some(8.333_333_333_3));
        let mut expected = db.clone();
        expected.definition.start = db.last_update;
        expected.steps[1].value = restored.steps[1].value;
        assert_eq!(restored.definition, expected.definition);
        assert_eq!(restored.steps, expected.steps);
        assert_eq!(xml(&restored), xml(&db));
    }

    #[test]
    fn last_ds_texts_become_readings() {
        assert_eq!(reading(b"U"), None);
        assert_eq!(reading(b"250"), Some(250.0));
        assert_eq!(reading(b"1.25e3"), Some(1250.0));
        assert_eq!(reading(b"abc"), None);
        assert_eq!(reading(b"inf"), None);
        assert_eq!(reading(b""), None);
    }

    #[test]
    fn leading_unknown_rows_are_not_held() {
        let db = database();
        let state = &db.archives[0];
        assert_eq!(state.timestamps.len(), 3);
        let text = xml(&db);
        let restored = database_from_xml(text.as_bytes(), false).unwrap();
        assert_eq!(restored.archives[0].timestamps, state.timestamps);
        // An unknown row after a known one is held.
        assert_eq!(restored.archives[1].timestamps, [999_999_990 + 30]);
        assert_eq!(restored.archives[1].values, [Some(6.6), None]);
    }

    #[test]
    fn range_check_makes_rows_outside_the_bounds_unknown() {
        let text = xml(&database()).replace(
            "<row><v>7.0000000000e+00</v>",
            "<row><v>1.0000000000e+03</v>",
        );
        let kept = database_from_xml(text.as_bytes(), false).unwrap();
        let checked = database_from_xml(text.as_bytes(), true).unwrap();
        let last = |db: &DatabaseFile| db.archives[0].values[4];
        assert_eq!(last(&kept), Some(1000.0));
        assert_eq!(last(&checked), None);
    }

    #[test]
    fn rrdtool_errors_keep_their_text() {
        // Only macOS rejects a step with no digits; Linux reads it as 0
        // (restore.md RS-36).
        if cfg!(target_os = "macos") {
            let text = xml(&database()).replace("<step>10</step>", "<step>x</step>");
            let Err(StoreError::Rrd(message)) = database_from_xml(text.as_bytes(), false) else {
                panic!("a bad step must fail");
            };
            // RRDtool's text, with its `ling` (restore.md RS-43).
            assert_eq!(message, "ling 19: get_xml_ulong from 'x' Invalid argument");
        }
        let text = xml(&database()).replace("<type> COUNTER </type>", "<type> BOGUS </type>");
        assert!(matches!(
            database_from_xml(text.as_bytes(), false),
            Err(StoreError::Rrd(_))
        ));
    }

    #[test]
    fn archives_and_sources_rondi_lacks_are_refused() {
        let text = xml(&database()).replace("<cf>MAX</cf>", "<cf>HWPREDICT</cf>");
        let error = database_from_xml(text.as_bytes(), false).unwrap_err();
        assert!(matches!(error, StoreError::RrdUnsupported(_)), "{error}");
    }

    #[test]
    fn states_rondi_cannot_hold_are_refused() {
        // More unknown seconds than the step has had.
        let text = xml(&database()).replace(
            "<unknown_sec> 1 </unknown_sec>",
            "<unknown_sec> 9 </unknown_sec>",
        );
        assert!(database_from_xml(text.as_bytes(), false).is_err());
    }
}
