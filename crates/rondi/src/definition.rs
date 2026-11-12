//! Which native database definitions the store accepts, and the state a new
//! database starts in (`docs/compatibility/native-store.md` section 1).
#![forbid(unsafe_code)]

use crate::archive::created_accumulator;
use crate::format::{
    ArchiveState, Consolidation, DataSourceKind, DatabaseDefinition, DatabaseFile, FORMAT_VERSION,
    StepState,
};
use crate::storage::StoreError;

/// More data sources than any RRDtool workload uses; it bounds the size of
/// an update frame.
pub(crate) const MAX_DATA_SOURCES: usize = 1024;

/// The most archives a database may have; it bounds the work of every
/// update.
pub(crate) const MAX_ARCHIVES: usize = 64;

/// The start of the step that holds `time`, or `None` when it is before
/// the first representable step. Every native step boundary is computed
/// here, so a time near `i64::MIN` is an error rather than an overflow.
pub(crate) fn step_start(time: i64, step: u64) -> Option<i64> {
    let width = i64::try_from(step).ok().filter(|&width| width > 0)?;
    time.checked_sub(time.rem_euclid(width))
}

fn invalid(message: impl Into<String>) -> StoreError {
    StoreError::InvalidConfig(message.into())
}

/// Check `definition` against NS-1 to NS-4.
pub(crate) fn validate_definition(definition: &DatabaseDefinition) -> Result<(), StoreError> {
    if definition.step == 0 {
        return Err(invalid("step must be positive"));
    }
    i64::try_from(definition.step)
        .map_err(|_| invalid("step exceeds supported timestamp range"))?;
    // Later times have later step starts, so a valid start makes every
    // step boundary of the database representable.
    if step_start(definition.start, definition.step).is_none() {
        return Err(invalid("start is before the first representable step"));
    }
    let sources = &definition.data_sources;
    if sources.is_empty() || sources.len() > MAX_DATA_SOURCES {
        return Err(invalid(format!(
            "a database needs 1 to {MAX_DATA_SOURCES} data sources"
        )));
    }
    for (index, source) in sources.iter().enumerate() {
        let name = &source.name;
        if name.is_empty()
            || name.len() > 19
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err(invalid(format!(
                "data source name {name:?} must be 1 to 19 characters from [A-Za-z0-9_]"
            )));
        }
        if sources[..index].iter().any(|earlier| earlier.name == *name) {
            return Err(invalid(format!("duplicate data source name {name:?}")));
        }
        match source.kind {
            DataSourceKind::Gauge => {}
        }
        if source.heartbeat == 0 {
            return Err(invalid(format!(
                "data source {name:?} heartbeat must be positive"
            )));
        }
        if source.min.is_some_and(|bound| !bound.is_finite())
            || source.max.is_some_and(|bound| !bound.is_finite())
        {
            return Err(invalid(format!(
                "data source {name:?} bounds must be finite; omit a bound for none"
            )));
        }
        if let (Some(min), Some(max)) = (source.min, source.max)
            && min >= max
        {
            return Err(invalid(format!(
                "data source {name:?} minimum must be less than its maximum"
            )));
        }
    }
    let archives = &definition.archives;
    if archives.is_empty() || archives.len() > MAX_ARCHIVES {
        return Err(invalid(format!(
            "a database needs 1 to {MAX_ARCHIVES} archives"
        )));
    }
    for archive in archives {
        match archive.consolidation {
            Consolidation::Average => {}
        }
        if archive.steps_per_row == 0 {
            return Err(invalid("archive steps per row must be positive"));
        }
        // NS-4: the row length and the row holding the start must be
        // representable, so every later row boundary is too.
        let row_seconds = definition
            .step
            .checked_mul(archive.steps_per_row)
            .filter(|&seconds| i64::try_from(seconds).is_ok());
        if row_seconds.is_none_or(|seconds| step_start(definition.start, seconds).is_none()) {
            return Err(invalid(
                "archive row length exceeds supported timestamp range",
            ));
        }
        if archive.rows == 0 {
            return Err(invalid("archive rows must be positive"));
        }
        // Rejects NaN, which RRDtool stores (create.md CR-77).
        if !(0.0..1.0).contains(&archive.xff) {
            return Err(invalid("archive xff must be at least 0 and less than 1"));
        }
    }
    Ok(())
}

/// A new database for a validated `definition` (NS-5, NS-11): its step
/// starts at the creation time with every second before it unknown, and
/// each archive's row with the steps before it unknown.
pub(crate) fn new_database(definition: DatabaseDefinition) -> DatabaseFile {
    let step = i64::try_from(definition.step).expect("validated step");
    let state = StepState {
        unknown_seconds: definition.start.rem_euclid(step) as u64,
        value: None,
    };
    let sources = definition.data_sources.len();
    let archives = definition
        .archives
        .iter()
        .map(|archive| ArchiveState {
            accumulators: vec![
                created_accumulator(
                    definition.start,
                    definition.step,
                    archive.steps_per_row
                );
                sources
            ],
            timestamps: Vec::new(),
            values: Vec::new(),
        })
        .collect();
    DatabaseFile {
        version: FORMAT_VERSION,
        last_update: definition.start,
        steps: vec![state; sources],
        archives,
        definition,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{ArchiveDefinition, DataSourceDefinition};

    fn source(name: &str) -> DataSourceDefinition {
        DataSourceDefinition {
            name: name.into(),
            kind: DataSourceKind::Gauge,
            heartbeat: 20,
            min: None,
            max: None,
        }
    }

    fn definition(sources: Vec<DataSourceDefinition>) -> DatabaseDefinition {
        DatabaseDefinition {
            step: 10,
            start: 1_700_000_007,
            data_sources: sources,
            archives: vec![ArchiveDefinition {
                consolidation: Consolidation::Average,
                steps_per_row: 1,
                rows: 5,
                xff: 0.5,
            }],
        }
    }

    fn rejected(definition: &DatabaseDefinition) -> bool {
        matches!(
            validate_definition(definition),
            Err(StoreError::InvalidConfig(_))
        )
    }

    #[test]
    fn names_follow_the_documented_rule() {
        let nineteen = "abcdefghijklmnopqrs";
        assert!(validate_definition(&definition(vec![source(nineteen), source("in_1")])).is_ok());
        for name in ["", "abcdefghijklmnopqrst", "a-b", "a b", "é"] {
            assert!(rejected(&definition(vec![source(name)])), "{name:?}");
        }
        assert!(rejected(&definition(vec![source("a"), source("a")])));
    }

    #[test]
    fn heartbeat_and_bounds_follow_rrdtool() {
        let mut zero = source("a");
        zero.heartbeat = 0;
        assert!(rejected(&definition(vec![zero])));
        for (min, max, ok) in [
            (Some(0.0), Some(1.0), true),
            (None, Some(-5.0), true),
            (Some(5.0), None, true),
            (Some(5.0), Some(5.0), false),
            (Some(10.0), Some(5.0), false),
            (Some(f64::NEG_INFINITY), None, false),
            (None, Some(f64::NAN), false),
        ] {
            let mut bounded = source("a");
            bounded.min = min;
            bounded.max = max;
            assert_eq!(
                validate_definition(&definition(vec![bounded])).is_ok(),
                ok,
                "{min:?} {max:?}"
            );
        }
    }

    #[test]
    fn archives_follow_the_phase_limits() {
        let base = definition(vec![source("a")]);
        let mut several = base.clone();
        several.archives[0].steps_per_row = 6;
        several.archives.push(base.archives[0].clone());
        several.archives[1].xff = 0.0;
        assert!(validate_definition(&several).is_ok());
        let mut many = base.clone();
        many.archives = vec![base.archives[0].clone(); MAX_ARCHIVES + 1];
        assert!(rejected(&many));
        let mut none = base.clone();
        none.archives.clear();
        assert!(rejected(&none));
        let mut steps = base.clone();
        steps.archives[0].steps_per_row = 0;
        assert!(rejected(&steps));
        let mut long = base.clone();
        long.archives[0].steps_per_row = u64::MAX / 2;
        assert!(rejected(&long));
        let mut early = base.clone();
        early.start = i64::MIN + 8;
        assert!(validate_definition(&early).is_ok());
        // i64::MIN + 8 starts a 10-second step but not an 80-second row.
        early.archives[0].steps_per_row = 8;
        assert!(rejected(&early));
        early.archives[0].steps_per_row = 7;
        assert!(validate_definition(&early).is_ok());
        let mut rows = base.clone();
        rows.archives[0].rows = 0;
        assert!(rejected(&rows));
        for xff in [-0.1, 1.0, f64::NAN] {
            let mut bad = base.clone();
            bad.archives[0].xff = xff;
            assert!(rejected(&bad), "{xff}");
        }
        let mut none = base.clone();
        none.data_sources.clear();
        assert!(rejected(&none));
        let mut zero_step = base;
        zero_step.step = 0;
        assert!(rejected(&zero_step));
    }

    #[test]
    fn a_start_without_a_representable_step_is_rejected() {
        let mut early = definition(vec![source("a")]);
        // i64::MIN is 2 past a multiple of 10 that is below it, so the
        // first step that can be represented starts at i64::MIN + 8.
        early.start = i64::MIN;
        assert!(rejected(&early));
        early.start = i64::MIN + 7;
        assert!(rejected(&early));
        early.start = i64::MIN + 8;
        assert!(validate_definition(&early).is_ok());
        assert_eq!(step_start(i64::MIN + 9, 10), Some(i64::MIN + 8));
        assert_eq!(step_start(-1, 10), Some(-10));
        assert_eq!(step_start(5, 0), None);
    }

    #[test]
    fn a_new_database_starts_with_the_unknown_seconds_before_its_start() {
        let db = new_database(definition(vec![source("a"), source("b")]));
        assert_eq!(db.last_update, 1_700_000_007);
        assert_eq!(
            db.steps,
            vec![
                StepState {
                    unknown_seconds: 7,
                    value: None
                };
                2
            ]
        );
        assert!(db.archives[0].timestamps.is_empty());
    }

    #[test]
    fn each_archive_starts_with_its_own_unknown_steps() {
        let mut several = definition(vec![source("a"), source("b")]);
        several.start = 1_000_000_123;
        several.step = 7;
        several.archives[0].steps_per_row = 13;
        several.archives.push(several.archives[0].clone());
        several.archives[1].steps_per_row = 5;
        let db = new_database(several);
        let counts: Vec<Vec<u64>> = db
            .archives
            .iter()
            .map(|archive| {
                archive
                    .accumulators
                    .iter()
                    .map(|a| a.unknown_pdps)
                    .collect()
            })
            .collect();
        // create.md CR-45's example, confirmed with `rrdtool dump`.
        assert_eq!(counts, [[4, 4], [0, 0]]);
    }
}
