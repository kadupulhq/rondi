//! `rrdtool info` text for a `.rondi` database.
//!
//! The items, their order and their formatting are those `rrdtool info`
//! prints for an `.rrd` file with the same definition and updates, so the
//! two can be compared line by line. The rules are in
//! docs/compatibility/info.md (IN-n).
//!
//! Provenance: black-box compatibility tests and the specification in
//! docs/compatibility/info.md, written from rrdinfo(1), cli.md CLI-68 and
//! `rrdtool info` output.

use std::fmt::Write;

use crate::format::DatabaseFile;
use crate::format_value::printf_number;
use crate::native_dump::last_ds_text;

// IN-4: the sizes of the parts of an `.rrd` file before its rows
// (restore.md RS-50).
const HEADER: u64 = 128;
const DS_DEFINITION: u64 = 120;
const ARCHIVE_DEFINITION: u64 = 120;
const LAST_UPDATE: u64 = 16;
const PDP_STATE: u64 = 112;
const CDP_STATE: u64 = 80;
const ROW_POINTER: u64 = 8;

/// The info text of `db`, whose file is `filename` (IN-1).
pub(crate) fn info(db: &DatabaseFile, filename: &str) -> String {
    let definition = &db.definition;
    let sources = definition.data_sources.len() as u64;
    let archives = definition.archives.len() as u64;
    let header_size = HEADER
        + sources * (DS_DEFINITION + PDP_STATE)
        + archives * (ARCHIVE_DEFINITION + ROW_POINTER)
        + LAST_UPDATE
        + sources * archives * CDP_STATE;
    let mut out = String::with_capacity(1024);
    // Writing to a String cannot fail, so the results are ignored.
    let _ = write!(
        out,
        "filename = \"{filename}\"\n\
         rrd_version = \"0003\"\n\
         step = {}\n\
         last_update = {}\n\
         header_size = {header_size}\n",
        definition.step, db.last_update
    );
    for (index, ((source, step), reading)) in definition
        .data_sources
        .iter()
        .zip(&db.steps)
        .zip(&db.readings)
        .enumerate()
    {
        // IN-3: the kept reading's text as dump shows it.
        let last = last_ds_text(*reading);
        let name = &source.name;
        let _ = write!(
            out,
            "ds[{name}].index = {index}\n\
             ds[{name}].type = \"{}\"\n\
             ds[{name}].minimal_heartbeat = {}\n\
             ds[{name}].min = {}\n\
             ds[{name}].max = {}\n\
             ds[{name}].last_ds = \"{last}\"\n\
             ds[{name}].value = {}\n\
             ds[{name}].unknown_sec = {}\n",
            source.kind.rrd_name(),
            source.heartbeat,
            value(source.min),
            value(source.max),
            value(step.value),
            step.unknown_seconds,
        );
    }
    for (index, (archive, state)) in definition.archives.iter().zip(&db.archives).enumerate() {
        let _ = write!(
            out,
            "rra[{index}].cf = \"{}\"\n\
             rra[{index}].rows = {}\n\
             rra[{index}].cur_row = {}\n\
             rra[{index}].pdp_per_row = {}\n\
             rra[{index}].xff = {}\n",
            archive.consolidation.rrd_name(),
            archive.rows,
            current_row(db, archive.steps_per_row, archive.rows),
            archive.steps_per_row,
            value(Some(archive.xff)),
        );
        for (source, accumulator) in state.accumulators.iter().enumerate() {
            let _ = write!(
                out,
                "rra[{index}].cdp_prep[{source}].value = {}\n\
                 rra[{index}].cdp_prep[{source}].unknown_datapoints = {}\n",
                value(accumulator.value),
                accumulator.unknown_pdps,
            );
        }
    }
    out
}

/// IN-5: the newest row's position in a ring of `rows` positions that
/// advances by one per row end since the epoch.
fn current_row(db: &DatabaseFile, steps_per_row: u64, rows: usize) -> u64 {
    let row_seconds = db.definition.step.saturating_mul(steps_per_row).max(1);
    let rows = (rows as u64).max(1);
    let row_ends = db
        .last_update
        .div_euclid(i64::try_from(row_seconds).unwrap_or(i64::MAX));
    row_ends.rem_euclid(i64::try_from(rows).unwrap_or(i64::MAX)) as u64
}

/// IN-2: `NaN` when unknown, `inf` and `-inf`, and otherwise `%0.10e` as
/// the C library prints it.
fn value(value: Option<f64>) -> String {
    match value {
        None => "NaN".to_owned(),
        Some(number) if number.is_nan() => "NaN".to_owned(),
        Some(f64::INFINITY) => "inf".to_owned(),
        Some(f64::NEG_INFINITY) => "-inf".to_owned(),
        Some(number) => printf_number("%0.10e", number, "."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_source::apply_update;
    use crate::definition::new_database;
    use crate::format::{
        ArchiveDefinition, Consolidation, DataSourceDefinition, DataSourceKind, DatabaseDefinition,
    };

    fn database(rows: usize) -> DatabaseFile {
        let source = |name: &str| DataSourceDefinition {
            name: name.into(),
            kind: DataSourceKind::Gauge,
            heartbeat: 20,
            min: None,
            max: None,
        };
        let archive = |consolidation, steps_per_row| ArchiveDefinition {
            consolidation,
            steps_per_row,
            rows,
            xff: 0.5,
        };
        new_database(DatabaseDefinition {
            step: 10,
            start: 1_000_000_000,
            data_sources: vec![source("a"), source("b")],
            archives: vec![
                archive(Consolidation::Average, 1),
                archive(Consolidation::Max, 3),
            ],
        })
    }

    // `rrdtool info` of the same definition just created shows
    // header_size = 1184 and ends with these lines.
    #[test]
    fn header_size_is_the_rrd_layout_before_the_rows() {
        let text = info(&database(3), "a.rrd");
        assert!(text.starts_with(
            "filename = \"a.rrd\"\nrrd_version = \"0003\"\nstep = 10\n\
             last_update = 1000000000\nheader_size = 1184\nds[a].index = 0\n"
        ));
        assert!(text.ends_with(
            "rra[1].cdp_prep[1].value = NaN\nrra[1].cdp_prep[1].unknown_datapoints = 1\n"
        ));
    }

    // RRDtool prints info values with the C library, unlike dump: -0
    // keeps its sign and a subnormal is normalized.
    #[test]
    fn values_print_as_the_c_library_does() {
        assert_eq!(value(Some(-0.0)), "-0.0000000000e+00");
        assert_eq!(value(Some(1e-310)), "1.0000000000e-310");
        assert_eq!(value(Some(0.5)), "5.0000000000e-01");
        assert_eq!(value(Some(f64::INFINITY)), "inf");
        assert_eq!(value(Some(f64::NEG_INFINITY)), "-inf");
        assert_eq!(value(None), "NaN");
    }

    #[test]
    fn the_row_position_advances_one_per_row() {
        let mut db = database(4);
        let position = |db: &DatabaseFile, archive: usize| {
            let definition = &db.definition.archives[archive];
            current_row(db, definition.steps_per_row, definition.rows)
        };
        // 1000000000 / 10 = 10^8 row ends, a multiple of 4.
        assert_eq!(position(&db, 0), 0);
        apply_update(&mut db, 1_000_000_035, &[Some(1.0), None]).unwrap();
        assert_eq!(position(&db, 0), 3);
        // 1000000035 / 30 = 33333334 row ends, 2 more than a multiple of 4.
        assert_eq!(position(&db, 1), 2);
        apply_update(&mut db, 1_000_000_040, &[Some(1.0), None]).unwrap();
        assert_eq!(position(&db, 0), 0);
    }
}
