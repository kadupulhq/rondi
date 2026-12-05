//! Native database fetches (`docs/compatibility/native-store.md` NS-16).
#![forbid(unsafe_code)]

use crate::definition::step_start;
use crate::format::{
    ArchiveFetch, ArchivePoint, Consolidation, DatabaseFile, FetchResult, FetchRow, RangeFetch,
};
use crate::storage::StoreError;

/// The most rows one range fetch returns (FE-6).
pub(crate) const MAX_FETCH_ROWS: u64 = 10_000_000;

/// The rows from `start` to `end` of the archive FE-2 to FE-4 choose for
/// `consolidation` and `resolution` seconds per row (FE-5).
pub(crate) fn fetch_range(
    name: &str,
    db: DatabaseFile,
    consolidation: Consolidation,
    start: i64,
    end: i64,
    resolution: u64,
) -> Result<RangeFetch, StoreError> {
    let invalid = |message: String| Err(StoreError::InvalidConfig(message));
    if resolution == 0 {
        return invalid("fetch resolution must be positive".into());
    }
    if start > end {
        return invalid(format!("start ({start}) should be less than end ({end})"));
    }
    let (start, end, last) = (
        i128::from(start),
        i128::from(end),
        i128::from(db.last_update),
    );
    let step = db.definition.step;
    // (index, seconds per row, overlap), for every candidate.
    let candidates = db
        .definition
        .archives
        .iter()
        .enumerate()
        .filter(|(_, archive)| archive.consolidation == consolidation || archive.steps_per_row == 1)
        .map(|(index, archive)| {
            // Validated to fit, with a representable row start (NS-4).
            let row = step * archive.steps_per_row;
            let last_row = step_start(db.last_update, row).expect("validated archive");
            let oldest = i128::from(last_row) - i128::from(row) * archive.rows as i128;
            (index, row, end.min(last) - start.max(oldest))
        });
    // FE-4: the largest overlap, which every archive that fully covers the
    // window shares, then the row length nearest the resolution, then the
    // archive defined first, which `min_by_key` keeps among equal keys.
    let chosen = candidates
        .min_by_key(|&(_, row, overlap)| (std::cmp::Reverse(overlap), row.abs_diff(resolution)));
    let Some((index, row, ..)) = chosen else {
        return invalid(format!(
            "database {name} has no archive matching the chosen consolidation function"
        ));
    };
    let width = i128::from(row);
    let first = start.div_euclid(width) * width + width;
    let last_stamp = end.div_euclid(width) * width + width;
    let count = (last_stamp - first) / width + 1;
    if count > i128::from(MAX_FETCH_ROWS) || i64::try_from(last_stamp).is_err() {
        return invalid(format!(
            "fetch of {count} rows of {row} seconds exceeds the range fetch limits"
        ));
    }
    let state = &db.archives[index];
    let sources = db.definition.data_sources.len();
    let mut held = state.rows().peekable();
    let rows = (0..count)
        .map(|offset| {
            let timestamp = (first + offset * width) as i64;
            // Held rows are aligned to the row length and increasing.
            while held.next_if(|&(held_at, _)| held_at < timestamp).is_some() {}
            let values = match held.next_if(|&(held_at, _)| held_at == timestamp) {
                Some((_, values)) => values.to_vec(),
                None => vec![None; sources],
            };
            FetchRow { timestamp, values }
        })
        .collect();
    Ok(RangeFetch {
        database: name.into(),
        archive: index,
        consolidation: db.definition.archives[index].consolidation,
        step: row,
        data_sources: db
            .definition
            .data_sources
            .into_iter()
            .map(|source| source.name)
            .collect(),
        rows,
    })
}

/// The retained rows of archive `index`, oldest first, with the data
/// source names.
pub(crate) fn fetch_archive(
    name: &str,
    db: DatabaseFile,
    index: usize,
) -> Result<ArchiveFetch, StoreError> {
    let (Some(archive), Some(state)) = (db.definition.archives.get(index), db.archives.get(index))
    else {
        return Err(StoreError::InvalidConfig(format!(
            "database {name} has no archive {index}"
        )));
    };
    Ok(ArchiveFetch {
        database: name.into(),
        step: db.definition.step * archive.steps_per_row,
        consolidation: archive.consolidation,
        steps_per_row: archive.steps_per_row,
        rows: state
            .rows()
            .map(|(timestamp, values)| FetchRow {
                timestamp,
                values: values.to_vec(),
            })
            .collect(),
        data_sources: db
            .definition
            .data_sources
            .into_iter()
            .map(|source| source.name)
            .collect(),
    })
}

/// The first archive's retained rows of a single-data-source database as
/// points.
pub(crate) fn fetch_retained(name: &str, db: DatabaseFile) -> Result<FetchResult, StoreError> {
    let sources = db.definition.data_sources.len();
    if sources != 1 {
        return Err(StoreError::InvalidConfig(format!(
            "database {name} has {sources} data sources; fetch its archive instead"
        )));
    }
    let archive = &db.archives[0];
    Ok(FetchResult {
        database: name.into(),
        step: db.definition.step * db.definition.archives[0].steps_per_row,
        points: archive
            .timestamps
            .iter()
            .zip(&archive.values)
            .map(|(&timestamp, &value)| ArchivePoint { timestamp, value })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_source::apply_update;
    use crate::definition::new_database;
    use crate::format::{
        ArchiveDefinition, DataSourceDefinition, DataSourceKind, DatabaseDefinition,
    };

    const START: i64 = 1_000_000_000;

    /// Step 10 and the given archives, updated every step for `steps`.
    fn database(archives: &[(Consolidation, u64, usize)], steps: i64) -> DatabaseFile {
        let mut db = new_database(DatabaseDefinition {
            step: 10,
            start: START,
            data_sources: vec![DataSourceDefinition {
                name: "v".into(),
                kind: DataSourceKind::Gauge,
                heartbeat: 20,
                min: None,
                max: None,
            }],
            archives: archives
                .iter()
                .map(|&(consolidation, steps_per_row, rows)| ArchiveDefinition {
                    consolidation,
                    steps_per_row,
                    rows,
                    xff: 0.5,
                })
                .collect(),
        });
        for index in 1..=steps {
            apply_update(&mut db, START + 10 * index, &[Some(index as f64)]).unwrap();
        }
        db
    }

    fn fetch(
        db: &DatabaseFile,
        consolidation: Consolidation,
        start: i64,
        end: i64,
        resolution: u64,
    ) -> Result<RangeFetch, StoreError> {
        fetch_range("db", db.clone(), consolidation, start, end, resolution)
    }

    #[test]
    fn windows_and_resolutions_are_checked() {
        let db = database(&[(Consolidation::Average, 1, 10)], 5);
        assert!(fetch(&db, Consolidation::Average, START, START + 50, 0).is_err());
        let reversed = fetch(&db, Consolidation::Average, START + 1, START, 10);
        assert!(matches!(reversed, Err(StoreError::InvalidConfig(message))
                if message == format!("start ({}) should be less than end ({START})", START + 1)));
        // An empty window is one row.
        let one = fetch(&db, Consolidation::Average, START + 20, START + 20, 10).unwrap();
        assert_eq!(one.rows.len(), 1);
        assert_eq!(one.rows[0].timestamp, START + 30);
    }

    #[test]
    fn one_step_archives_serve_every_function() {
        let db = database(
            &[
                (Consolidation::Average, 3, 10),
                (Consolidation::Average, 1, 10),
            ],
            6,
        );
        let fetched = fetch(&db, Consolidation::Max, START, START + 20, 300).unwrap();
        assert_eq!(fetched.archive, 1);
        assert_eq!(fetched.consolidation, Consolidation::Average);
        let values: Vec<_> = fetched.rows.iter().map(|row| row.values[0]).collect();
        assert_eq!(values, [Some(1.0), Some(2.0), Some(3.0)]);
        let averages = database(&[(Consolidation::Average, 3, 10)], 6);
        assert!(fetch(&averages, Consolidation::Max, START, START + 20, 30).is_err());
    }

    #[test]
    fn rows_outside_the_archive_are_unknown() {
        // Four rows held, ending 30 to 60; the window runs from before them
        // to after the last update.
        let db = database(&[(Consolidation::Average, 1, 4)], 6);
        let fetched = fetch(&db, Consolidation::Average, START, START + 75, 10).unwrap();
        let rows: Vec<_> = fetched
            .rows
            .iter()
            .map(|row| (row.timestamp - START, row.values[0]))
            .collect();
        assert_eq!(
            rows,
            [
                (10, None),
                (20, None),
                (30, Some(3.0)),
                (40, Some(4.0)),
                (50, Some(5.0)),
                (60, Some(6.0)),
                (70, None),
                (80, None)
            ]
        );
    }

    #[test]
    fn equal_choices_go_to_the_archive_defined_first() {
        let archives = [
            (Consolidation::Average, 6, 100),
            (Consolidation::Average, 3, 100),
        ];
        let db = database(&archives, 300);
        let window = (START + 1800, START + 2400);
        let first = fetch(&db, Consolidation::Average, window.0, window.1, 45).unwrap();
        assert_eq!(first.step, 60);
        let swapped = database(&[archives[1], archives[0]], 300);
        let first = fetch(&swapped, Consolidation::Average, window.0, window.1, 45).unwrap();
        assert_eq!(first.step, 30);
    }

    #[test]
    fn oversized_results_are_refused() {
        let db = database(&[(Consolidation::Average, 1, 10)], 1);
        let rows = MAX_FETCH_ROWS as i64;
        assert!(
            fetch(
                &db,
                Consolidation::Average,
                START,
                START + 10 * (rows - 1),
                10
            )
            .is_ok()
        );
        assert!(fetch(&db, Consolidation::Average, START, START + 10 * rows, 10).is_err());
        assert!(fetch(&db, Consolidation::Average, i64::MAX - 5, i64::MAX, 10).is_err());
    }
}
