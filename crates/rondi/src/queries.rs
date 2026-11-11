//! Native database fetches (`docs/compatibility/native-store.md` NS-13).
#![forbid(unsafe_code)]

use crate::format::{ArchiveFetch, ArchivePoint, DatabaseFile, FetchResult, FetchRow};
use crate::storage::StoreError;

/// The retained rows of every data source, oldest first.
pub(crate) fn fetch_archive(name: &str, db: DatabaseFile) -> ArchiveFetch {
    ArchiveFetch {
        database: name.into(),
        step: db.definition.step,
        data_sources: db
            .definition
            .data_sources
            .into_iter()
            .map(|source| source.name)
            .collect(),
        rows: db
            .rows
            .into_iter()
            .map(|row| FetchRow {
                timestamp: row.timestamp,
                values: row.values,
            })
            .collect(),
    }
}

/// The retained rows of a single-data-source database as points.
pub(crate) fn fetch_retained(name: &str, db: DatabaseFile) -> Result<FetchResult, StoreError> {
    let sources = db.definition.data_sources.len();
    if sources != 1 {
        return Err(StoreError::InvalidConfig(format!(
            "database {name} has {sources} data sources; fetch its archive instead"
        )));
    }
    Ok(FetchResult {
        database: name.into(),
        step: db.definition.step,
        points: db
            .rows
            .into_iter()
            .map(|row| ArchivePoint {
                timestamp: row.timestamp,
                value: row.values[0],
            })
            .collect(),
    })
}
