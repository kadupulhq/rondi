//! Native database fetches (`docs/compatibility/native-store.md` NS-16).
#![forbid(unsafe_code)]

use crate::format::{ArchiveFetch, ArchivePoint, DatabaseFile, FetchResult, FetchRow};
use crate::storage::StoreError;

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
