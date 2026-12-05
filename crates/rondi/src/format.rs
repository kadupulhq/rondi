use serde::{Deserialize, Serialize};

/// The current snapshot format version. Version 1 snapshots, which hold a
/// single unnamed data source, are still read (`docs/compatibility/native-store.md`
/// NS-17).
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
    Counter,
    Derive,
    Absolute,
}

impl DataSourceKind {
    /// The name RRDtool gives the kind (`GAUGE`).
    pub(crate) fn rrd_name(self) -> &'static str {
        match self {
            Self::Gauge => "GAUGE",
            Self::Counter => "COUNTER",
            Self::Derive => "DERIVE",
            Self::Absolute => "ABSOLUTE",
        }
    }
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
    Min,
    Max,
    Last,
}

impl Consolidation {
    /// The name RRDtool gives the function (`AVERAGE`).
    pub(crate) fn rrd_name(self) -> &'static str {
        match self {
            Self::Average => "AVERAGE",
            Self::Min => "MIN",
            Self::Max => "MAX",
            Self::Last => "LAST",
        }
    }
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
/// each data source's progress through the current step, and each
/// archive's state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct DatabaseFile {
    pub version: u32,
    pub definition: DatabaseDefinition,
    pub last_update: i64,
    /// One entry per data source, in definition order.
    pub steps: Vec<StepState>,
    /// The last reading of each source, in definition order (NS-19):
    /// `None` before the first reading and after an unknown one. Snapshots
    /// written before COUNTER and DERIVE existed omit it, and those written
    /// before dump kept it only for those kinds.
    #[serde(default)]
    pub readings: Vec<Option<f64>>,
    /// One entry per archive, in definition order.
    pub archives: Vec<ArchiveState>,
}

/// An archive's row in progress and its retained rows (NS-11), oldest
/// first. Rows are stored flat, so reading and replaying a database
/// allocates per archive rather than per row.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(crate) struct ArchiveState {
    /// One entry per data source, in definition order.
    pub accumulators: Vec<Accumulator>,
    /// The end time of each retained row.
    pub timestamps: Vec<i64>,
    /// The retained rows' values, row by row, one per data source.
    pub values: Vec<Option<f64>>,
}

impl ArchiveState {
    /// The retained rows as (end time, one value per data source).
    pub(crate) fn rows(&self) -> impl Iterator<Item = (i64, &[Option<f64>])> {
        let width = self.accumulators.len().max(1);
        self.timestamps
            .iter()
            .copied()
            .zip(self.values.chunks_exact(width))
    }
}

/// A data source's row in progress: the unknown PDPs folded into it (*cu*)
/// and the consolidated value of the known ones (*cv*, `None` while
/// unknown).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub(crate) struct Accumulator {
    pub unknown_pdps: u64,
    // `with` drops serde's missing-field-as-None rule for options; restore it.
    #[serde(default, with = "accumulator_value")]
    pub value: Option<f64>,
}

/// JSON has no infinities, and a reset MIN or MAX accumulator holds one, so
/// snapshots spell them `"inf"` and `"-inf"`; finite values stay numbers.
mod accumulator_value {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    enum Json<'a> {
        Number(f64),
        Text(&'a str),
    }

    pub fn serialize<S: Serializer>(value: &Option<f64>, out: S) -> Result<S::Ok, S::Error> {
        match *value {
            Some(f64::INFINITY) => Some(Json::Text("inf")),
            Some(f64::NEG_INFINITY) => Some(Json::Text("-inf")),
            Some(number) => Some(Json::Number(number)),
            None => None,
        }
        .serialize(out)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Option<f64>, D::Error> {
        Ok(match Option::<Json>::deserialize(input)? {
            None => None,
            Some(Json::Number(number)) => Some(number),
            Some(Json::Text("inf")) => Some(f64::INFINITY),
            Some(Json::Text("-inf")) => Some(f64::NEG_INFINITY),
            Some(Json::Text(other)) => {
                return Err(D::Error::custom(format!(
                    "invalid accumulator value {other:?}"
                )));
            }
        })
    }
}

/// A data source's current step: the seconds known to be unknown (*u*) and
/// the sum of its known amounts (*v*, `None` while unknown).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub(crate) struct StepState {
    pub unknown_seconds: u64,
    pub value: Option<f64>,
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

/// The retained rows of one archive, with its data source names.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArchiveFetch {
    pub database: String,
    /// Seconds per row: the database step times the archive's steps per
    /// row.
    pub step: u64,
    pub consolidation: Consolidation,
    pub steps_per_row: u64,
    pub data_sources: Vec<String>,
    pub rows: Vec<FetchRow>,
}

/// The rows of a window, read from the archive `rrdtool fetch` would read
/// (`docs/compatibility/fetch.md`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RangeFetch {
    pub database: String,
    /// The index of the archive read, in definition order.
    pub archive: usize,
    pub consolidation: Consolidation,
    /// Seconds per row of the archive read.
    pub step: u64,
    pub data_sources: Vec<String>,
    /// Every row of the window, stamped at its end, oldest first; values
    /// the archive does not hold are unknown.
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

#[cfg(test)]
mod tests {
    use super::Accumulator;

    #[test]
    fn accumulator_without_a_value_reads_as_unknown() {
        let read: Accumulator = serde_json::from_str(r#"{"unknown_pdps":3}"#).unwrap();
        assert_eq!(read.unknown_pdps, 3);
        assert_eq!(read.value, None);
        let read: Accumulator =
            serde_json::from_str(r#"{"unknown_pdps":0,"value":"-inf"}"#).unwrap();
        assert_eq!(read.value, Some(f64::NEG_INFINITY));
    }
}
