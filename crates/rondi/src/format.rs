use serde::{Deserialize, Serialize};

/// The current snapshot format version. Version 1 snapshots, which hold a
/// single unnamed data source, are still read (`docs/compatibility/native-store.md`
/// NS-14).
pub const FORMAT_VERSION: u32 = 2;
/// The single-data-source snapshot version that earlier releases write.
pub(crate) const LEGACY_FORMAT_VERSION: u32 = 1;

/// A single-data-source definition: one `GAUGE` source named `value` and
/// one `AVERAGE` archive (NS-6). [`DatabaseDefinition`] describes more.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DatabaseConfig {
    pub step: u64,
    pub heartbeat: u64,
    pub rows: usize,
    pub start: i64,
}

/// A database's data sources and archives (`docs/compatibility/native-store.md`
/// section 1). Definitions the current store cannot keep exactly are
/// rejected when the database is created.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DatabaseDefinition {
    pub step: u64,
    pub start: i64,
    pub data_sources: Vec<DataSourceDefinition>,
    pub archives: Vec<ArchiveDefinition>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DataSourceDefinition {
    pub name: String,
    pub kind: DataSourceKind,
    pub heartbeat: u64,
    /// Readings below this are stored as unknown.
    #[serde(default)]
    pub min: Option<f64>,
    /// Readings above this are stored as unknown.
    #[serde(default)]
    pub max: Option<f64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum DataSourceKind {
    Gauge,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArchiveDefinition {
    pub consolidation: Consolidation,
    pub steps_per_row: u64,
    pub rows: usize,
    /// The largest fraction of a row's steps that may be unknown for the
    /// row to be known.
    pub xff: f64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[non_exhaustive]
pub enum Consolidation {
    Average,
}

impl From<DatabaseConfig> for DatabaseDefinition {
    fn from(config: DatabaseConfig) -> Self {
        Self {
            step: config.step,
            start: config.start,
            data_sources: vec![DataSourceDefinition {
                name: "value".into(),
                kind: DataSourceKind::Gauge,
                heartbeat: config.heartbeat,
                min: None,
                max: None,
            }],
            archives: vec![ArchiveDefinition {
                consolidation: Consolidation::Average,
                steps_per_row: 1,
                rows: config.rows,
                xff: 0.5,
            }],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArchivePoint {
    pub timestamp: i64,
    pub value: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Update {
    pub timestamp: i64,
    pub value: Option<f64>,
}

/// A database's stored state: its definition, the time of its last update,
/// each data source's progress through the current step, and the retained
/// rows of its archive.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct DatabaseFile {
    pub version: u32,
    pub definition: DatabaseDefinition,
    pub last_update: i64,
    /// One entry per data source, in definition order.
    pub steps: Vec<StepState>,
    /// The archive's retained rows, oldest first.
    pub rows: Vec<StoredRow>,
}

/// A data source's current step: the seconds known to be unknown (*u*) and
/// the sum of its known amounts (*v*, `None` while unknown).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub(crate) struct StepState {
    pub unknown_seconds: u64,
    pub value: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct StoredRow {
    pub timestamp: i64,
    pub values: Vec<Option<f64>>,
}

/// The single-data-source state that version 1 snapshots and `.rondi`
/// files hold.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct LegacyDatabaseFile {
    pub version: u32,
    pub config: DatabaseConfig,
    pub last_update: i64,
    pub points: Vec<ArchivePoint>,
    pub bucket_start: i64,
    pub known_seconds: u64,
    pub weighted_sum: f64,
}

/// The retained rows of a database's archive, with its data source names.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArchiveFetch {
    pub database: String,
    pub step: u64,
    pub data_sources: Vec<String>,
    pub rows: Vec<FetchRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FetchRow {
    pub timestamp: i64,
    pub values: Vec<Option<f64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FetchResult {
    pub database: String,
    pub step: u64,
    pub points: Vec<ArchivePoint>,
}

/// Values fetched from an existing RRDtool archive. `start` and `end` are
/// the aligned request boundaries returned by RRDtool; each row is timestamped
/// at the end of its consolidation interval.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RrdFetchResult {
    pub start: i64,
    pub end: i64,
    pub step: u64,
    pub data_sources: Vec<String>,
    pub rows: Vec<RrdFetchRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RrdFetchRow {
    pub timestamp: i64,
    pub values: Vec<Option<f64>>,
}
