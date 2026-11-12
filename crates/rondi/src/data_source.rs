//! How an update changes a native database's steps
//! (`docs/compatibility/native-store.md` section 2); `archive` turns the
//! completed steps into rows.
#![forbid(unsafe_code)]

use crate::archive::{Consolidated, Run, consolidate};
use crate::definition::step_start;
use crate::format::{DataSourceDefinition, DataSourceKind, DatabaseFile, StepState};
use crate::storage::StoreError;
use crate::update::amount::{DsKind, stored_text};

/// Apply one update with a reading per data source. On error the database
/// is unchanged.
pub(crate) fn apply_update(
    db: &mut DatabaseFile,
    timestamp: i64,
    readings: &[Option<f64>],
) -> Result<(), StoreError> {
    apply_update_with(db, timestamp, readings, &mut Scratch::default())
}

/// Working space for [`apply_update_with`], kept between updates so that
/// replaying a log does not allocate for each one.
#[derive(Default)]
pub(crate) struct Scratch {
    steps: Vec<StepState>,
    readings: Vec<Option<f64>>,
    first: Vec<Option<f64>>,
    rest: Vec<Option<f64>>,
    consolidated: Vec<Consolidated>,
}

/// [`apply_update`], reusing `scratch`.
pub(crate) fn apply_update_with(
    db: &mut DatabaseFile,
    timestamp: i64,
    readings: &[Option<f64>],
    scratch: &mut Scratch,
) -> Result<(), StoreError> {
    let sources = &db.definition.data_sources;
    if readings.len() != sources.len() {
        return Err(StoreError::InvalidConfig(format!(
            "update has {} values; the database has {} data sources",
            readings.len(),
            sources.len()
        )));
    }
    if timestamp <= db.last_update {
        return Err(StoreError::OutOfOrder {
            incoming: timestamp,
            last: db.last_update,
        });
    }
    if readings
        .iter()
        .flatten()
        .any(|reading| !reading.is_finite())
    {
        return Err(StoreError::InvalidValue);
    }
    let times = Times::new(db.last_update, timestamp, db.definition.step)?;
    let Scratch {
        steps,
        readings: kept,
        first,
        rest,
        consolidated,
    } = scratch;
    steps.clear();
    kept.clear();
    first.clear();
    rest.clear();
    for (((source, state), reading), previous) in sources
        .iter()
        .zip(&db.steps)
        .zip(readings)
        .zip(&db.readings)
    {
        let amount = amount(source, *reading, *previous, times.interval)?;
        kept.push(*reading);
        let outcome = times.advance(source.heartbeat, *state, amount)?;
        steps.push(outcome.state);
        first.push(outcome.first);
        rest.push(outcome.rest);
    }
    if times.completed > 0 {
        let step = db.definition.step;
        // NS-12: a split update is a run of its first step and a run of
        // the others; a whole update is one run.
        let split;
        let whole;
        let runs: &[Run] = if times.split() {
            let second = times
                .first_step
                .checked_add(step as i64)
                .ok_or(StoreError::InvalidValue)?;
            split = [
                Run {
                    start: times.first_step,
                    length: 1,
                    values: first,
                },
                Run {
                    start: second,
                    length: times.completed - 1,
                    values: rest,
                },
            ];
            &split
        } else {
            whole = [Run {
                start: times.first_step,
                length: times.completed,
                values: first,
            }];
            &whole
        };
        consolidated.clear();
        for (archive, state) in db.definition.archives.iter().zip(&db.archives) {
            consolidated.push(consolidate(archive, step, state, runs)?);
        }
        for ((archive, state), result) in db
            .definition
            .archives
            .iter()
            .zip(&mut db.archives)
            .zip(consolidated.drain(..))
        {
            result.commit(state, archive.rows, runs);
        }
    }
    // The replaced states become the next update's working space.
    std::mem::swap(&mut db.steps, steps);
    std::mem::swap(&mut db.readings, kept);
    db.last_update = timestamp;
    Ok(())
}

/// NS-8: the amount a reading contributes over the interval, or `None`.
/// A finite reading whose amount overflows is rejected (NS-7), so every
/// amount, and every carry made from one, is finite.
fn amount(
    source: &DataSourceDefinition,
    reading: Option<f64>,
    previous: Option<f64>,
    interval: u64,
) -> Result<Option<f64>, StoreError> {
    let counter = match source.kind {
        DataSourceKind::Counter => Some(DsKind::Counter),
        DataSourceKind::Derive => Some(DsKind::Derive),
        DataSourceKind::Gauge | DataSourceKind::Absolute => None,
    };
    if let Some(kind) = counter {
        return difference(kind, source, reading, previous, interval);
    }
    let Some(reading) = reading else {
        return Ok(None);
    };
    // NS-8: a GAUGE amount is the reading over the interval and its bounds
    // apply to the reading; an ABSOLUTE amount is the reading itself and
    // its bounds apply to the rate, the reading per second.
    let (amount, rate) = match source.kind {
        DataSourceKind::Absolute => (reading, reading / interval as f64),
        _ => (reading * interval as f64, reading),
    };
    let out_of_range =
        source.min.is_some_and(|min| rate < min) || source.max.is_some_and(|max| rate > max);
    if interval > source.heartbeat || out_of_range {
        return Ok(None);
    }
    if amount.is_finite() {
        Ok(Some(amount))
    } else {
        Err(StoreError::InvalidValue)
    }
}

/// NS-19: a COUNTER or DERIVE amount, the reading's difference from the
/// previous reading. Both are taken as the decimal text Rust prints for
/// them, and the previous one is cut to the stored text RRDtool keeps, so
/// the `.rrd` update rules (update.md UP-10, UP-12, UP-16, UP-18) apply
/// unchanged. A reading those rules reject is an invalid value.
fn difference(
    kind: DsKind,
    source: &DataSourceDefinition,
    reading: Option<f64>,
    previous: Option<f64>,
    interval: u64,
) -> Result<Option<f64>, StoreError> {
    let Some(reading) = reading else {
        return Ok(None);
    };
    let stored = stored_text(&previous.map_or_else(|| "U".to_owned(), |value| value.to_string()));
    crate::update::amount::amount(
        kind,
        &reading.to_string(),
        &stored,
        interval as f64,
        source.heartbeat,
        source.min,
        source.max,
    )
    .map_err(|_| StoreError::InvalidValue)
}

/// The times of one update, shared by every data source.
struct Times {
    step: u64,
    /// *i*, seconds since the last update.
    interval: u64,
    /// *T0*, the start of the step that holds the last update.
    first_step: i64,
    /// *n*, the steps the update completes.
    completed: u64,
    /// *W*, seconds from the last update to the start of the new step.
    to_new_step: u64,
    /// *lead1*, seconds from the last update to the first boundary crossed.
    lead: u64,
    /// Seconds from the start of the new step to the update.
    tail: u64,
}

impl Times {
    fn new(last: i64, now: i64, step: u64) -> Result<Self, StoreError> {
        let span = |from: i64, to: i64| {
            to.checked_sub(from)
                .and_then(|seconds| u64::try_from(seconds).ok())
                .ok_or(StoreError::InvalidValue)
        };
        let first_step = step_start(last, step).ok_or(StoreError::InvalidValue)?;
        let new_step = step_start(now, step).ok_or(StoreError::InvalidValue)?;
        let completed = span(first_step, new_step)? / step;
        // An update inside the last update's step starts no new step, so
        // these spans only exist when it completes one.
        let to_new_step = if completed == 0 {
            0
        } else {
            span(last, new_step)?
        };
        Ok(Self {
            step,
            interval: span(last, now)?,
            first_step,
            completed,
            to_new_step,
            lead: to_new_step % step,
            tail: span(new_step, now)?,
        })
    }

    /// UP-20: the update is split when it completes two or more steps and
    /// the last update was not on a boundary.
    fn split(&self) -> bool {
        self.completed >= 2 && self.lead >= 1
    }

    /// One data source's completed values and new step state (UP-19 to
    /// UP-25, NS-9).
    fn advance(
        &self,
        heartbeat: u64,
        state: StepState,
        amount: Option<f64>,
    ) -> Result<Outcome, StoreError> {
        let StepState {
            unknown_seconds: unknown,
            value,
        } = state;
        if self.completed == 0 {
            let state = match amount {
                None => StepState {
                    unknown_seconds: unknown
                        .checked_add(self.interval)
                        .ok_or(StoreError::InvalidValue)?,
                    value,
                },
                Some(amount) => {
                    let total = value.map_or(amount, |value| value + amount);
                    if !total.is_finite() {
                        return Err(StoreError::InvalidValue);
                    }
                    StepState {
                        unknown_seconds: unknown,
                        value: Some(total),
                    }
                }
            };
            return Ok(Outcome {
                state,
                first: None,
                rest: None,
            });
        }
        // UP-24: the unknown-seconds limit uses the u stored before this
        // update; exactly half a step unknown still gives a value.
        let too_unknown = unknown.saturating_mul(2) > self.step;
        let base = value.unwrap_or(0.0);
        let interval = self.interval as f64;
        let to_new_step = self.to_new_step as f64;
        let seconds = |steps: u64| {
            steps
                .checked_mul(self.step)
                .map(|seconds| seconds as f64)
                .ok_or(StoreError::InvalidValue)
        };
        let (first, rest, carry) = if self.split() {
            let lead = self.lead as f64;
            let (total, unknown_total, rest, carry) = match amount {
                Some(amount) => {
                    let share = (amount * lead) / interval;
                    let total = (share / lead).mul_add(lead, base);
                    let rate = (amount - share) / (self.interval - self.lead) as f64;
                    let rest = (rate * (to_new_step - lead)) / seconds(self.completed - 1)?;
                    (
                        Some(total),
                        unknown,
                        Some(rest),
                        Some(rate * self.tail as f64),
                    )
                }
                None => (value, unknown + self.lead, None, None),
            };
            let first = if too_unknown || self.lead > heartbeat {
                None
            } else {
                total.map(|total| total / (self.step as f64 - unknown_total as f64))
            };
            (first, rest, carry)
        } else {
            let (total, excluded, carry) = match amount {
                Some(amount) => {
                    let rate = amount / interval;
                    (
                        Some(rate.mul_add(to_new_step, base)),
                        0.0,
                        Some(rate * self.tail as f64),
                    )
                }
                None => (value, to_new_step, None),
            };
            let whole = if too_unknown || self.interval > heartbeat {
                None
            } else {
                // Subtract u first and the excluded seconds second (UP-21).
                let divisor = (seconds(self.completed)? - unknown as f64) - excluded;
                total.map(|total| total / divisor)
            };
            (whole, whole, carry)
        };
        // UP-25 treats a NaN carry as unknown; a finite amount never gives
        // one here.
        let state = match carry {
            Some(carry) => StepState {
                unknown_seconds: 0,
                value: Some(carry),
            },
            None => StepState {
                unknown_seconds: self.tail,
                value: None,
            },
        };
        Ok(Outcome {
            state,
            first: known(first)?,
            rest: known(rest)?,
        })
    }
}

/// A completed value as stored: NaN, which a zero divisor can give, is
/// unknown; an infinite value cannot be stored (NS-7).
fn known(value: Option<f64>) -> Result<Option<f64>, StoreError> {
    match value {
        Some(value) if value.is_nan() => Ok(None),
        Some(value) if value.is_infinite() => Err(StoreError::InvalidValue),
        value => Ok(value),
    }
}

struct Outcome {
    state: StepState,
    /// The step that holds the last update.
    first: Option<f64>,
    /// Every later completed step.
    rest: Option<f64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definition::new_database;
    use crate::format::{ArchiveDefinition, Consolidation, DataSourceKind, DatabaseDefinition};

    fn database(step: u64, start: i64, heartbeats: &[u64]) -> DatabaseFile {
        new_database(DatabaseDefinition {
            step,
            start,
            data_sources: heartbeats
                .iter()
                .enumerate()
                .map(|(index, &heartbeat)| DataSourceDefinition {
                    name: format!("ds{index}"),
                    kind: DataSourceKind::Gauge,
                    heartbeat,
                    min: None,
                    max: None,
                })
                .collect(),
            archives: vec![ArchiveDefinition {
                consolidation: Consolidation::Average,
                steps_per_row: 1,
                rows: 10,
                xff: 0.5,
            }],
        })
    }

    fn rows(db: &DatabaseFile) -> Vec<(i64, Vec<Option<f64>>)> {
        db.archives[0]
            .rows()
            .map(|(timestamp, values)| (timestamp, values.to_vec()))
            .collect()
    }

    fn of_kind(kind: DataSourceKind, heartbeat: u64, max: Option<f64>) -> DatabaseFile {
        let mut db = database(10, 1_700_000_000, &[heartbeat]);
        db.definition.data_sources[0].kind = kind;
        db.definition.data_sources[0].max = max;
        db
    }

    /// The step values of `readings` at 10-second updates. The expectations
    /// of the tests using it were confirmed with `rrdtool fetch` on the same
    /// definition and updates.
    fn step_values(mut db: DatabaseFile, readings: &[Option<f64>]) -> Vec<Option<f64>> {
        for (index, &reading) in readings.iter().enumerate() {
            apply_update(&mut db, 1_700_000_010 + 10 * index as i64, &[reading]).unwrap();
        }
        rows(&db).into_iter().map(|(_, values)| values[0]).collect()
    }

    #[test]
    fn counters_count_from_the_previous_reading_and_wrap() {
        let db = of_kind(DataSourceKind::Counter, 20, None);
        // No previous reading, then +50, then a decrease taken as a wrap
        // past 2^32 - 1 (update.md UP-16), then an unknown reading, after
        // which there is again no previous one.
        let values = step_values(
            db,
            &[Some(100.0), Some(150.0), Some(140.0), None, Some(5.0)],
        );
        assert_eq!(values, [None, Some(5.0), Some(429_496_728.5), None, None]);
    }

    #[test]
    fn derives_may_decrease() {
        let db = of_kind(DataSourceKind::Derive, 20, None);
        let values = step_values(db, &[Some(-5.0), Some(-25.0), Some(15.0)]);
        // From -25 to 15 one text is negative and the other not: unknown.
        assert_eq!(values, [None, Some(-2.0), None]);
    }

    #[test]
    fn absolute_readings_are_amounts_and_bounded_as_rates() {
        let db = of_kind(DataSourceKind::Absolute, 20, Some(1.0));
        // 10 over 10 seconds is a rate of 1; 15 over 10 is above it.
        assert_eq!(
            step_values(db, &[Some(10.0), Some(15.0)]),
            [Some(1.0), None]
        );
    }

    #[test]
    fn counter_readings_are_kept_past_the_heartbeat_and_checked_within_it() {
        let mut db = of_kind(DataSourceKind::Counter, 5, None);
        // Past the heartbeat the reading is not examined, but it is kept.
        apply_update(&mut db, 1_700_000_010, &[Some(1.5)]).unwrap();
        assert_eq!(db.readings, [Some(1.5)]);
        // Within it, a reading that is not an unsigned integer is rejected
        // and the database is unchanged.
        let before = db.clone();
        for reading in [1.5, -3.0, -0.0] {
            assert!(apply_update(&mut db, 1_700_000_013, &[Some(reading)]).is_err());
            assert_eq!(db, before);
        }
        // A gauge keeps its reading too, for dump's last_ds (NS-19).
        let mut gauge = database(10, 1_700_000_000, &[20]);
        apply_update(&mut gauge, 1_700_000_010, &[Some(3.0)]).unwrap();
        assert_eq!(gauge.readings, [Some(3.0)]);
        apply_update(&mut gauge, 1_700_000_020, &[None]).unwrap();
        assert_eq!(gauge.readings, [None]);
    }

    // The expected rows below were read from RRDtool 1.11.0 with the same
    // definition and updates (`rrdtool fetch ... AVERAGE`).

    #[test]
    fn a_long_interval_keeps_the_known_part_of_a_split_step() {
        // Step 60, heartbeat 61; the 120-second interval exceeds the
        // heartbeat, but the step holding the last update keeps the
        // 38 seconds the first update made known.
        let mut db = database(60, 1_700_000_017, &[61]);
        apply_update(&mut db, 1_700_000_078, &[Some(81.337)]).unwrap();
        apply_update(&mut db, 1_700_000_198, &[Some(76.0)]).unwrap();
        assert_eq!(
            rows(&db),
            [
                (1_700_000_040, vec![None]),
                (1_700_000_100, vec![Some(81.337)]),
                (1_700_000_160, vec![None]),
            ]
        );
    }

    #[test]
    fn the_unknown_limit_uses_seconds_stored_before_the_update() {
        // Start 1700000007 leaves 7 unknown seconds in the first step, more
        // than half of 10, so that step is unknown although the rest of it
        // is known; the next step is known.
        let mut db = database(10, 1_700_000_007, &[100]);
        apply_update(&mut db, 1_700_000_016, &[Some(4.0)]).unwrap();
        apply_update(&mut db, 1_700_000_020, &[Some(4.0)]).unwrap();
        assert_eq!(
            rows(&db),
            [
                (1_700_000_010, vec![None]),
                (1_700_000_020, vec![Some(4.0)])
            ]
        );
    }

    #[test]
    fn updates_inside_one_step_accumulate() {
        // UP-19: an unknown amount adds its seconds to u, a known one adds
        // to the step's value; the first known amount replaces the unknown
        // value, keeping a negative zero.
        let mut db = database(10, 1_700_000_003, &[100, 100]);
        apply_update(&mut db, 1_700_000_005, &[Some(-0.0), None]).unwrap();
        apply_update(&mut db, 1_700_000_008, &[Some(2.0), Some(1.0)]).unwrap();
        assert!(db.archives[0].timestamps.is_empty());
        assert_eq!(db.steps[0].unknown_seconds, 3);
        assert_eq!(db.steps[0].value, Some(6.0));
        assert_eq!(db.steps[1].unknown_seconds, 5);
        assert_eq!(db.steps[1].value, Some(3.0));
        let mut zero = database(10, 1_700_000_003, &[100]);
        apply_update(&mut zero, 1_700_000_005, &[Some(-0.0)]).unwrap();
        assert!(zero.steps[0].value.unwrap().is_sign_negative());
    }

    #[test]
    fn data_sources_keep_separate_heartbeats_and_state() {
        let mut db = database(10, 1_700_000_000, &[15, 100]);
        apply_update(&mut db, 1_700_000_010, &[Some(1.0), Some(10.0)]).unwrap();
        apply_update(&mut db, 1_700_000_030, &[Some(2.0), None]).unwrap();
        apply_update(&mut db, 1_700_000_040, &[None, Some(30.0)]).unwrap();
        assert_eq!(
            rows(&db),
            [
                (1_700_000_010, vec![Some(1.0), Some(10.0)]),
                (1_700_000_020, vec![None, None]),
                (1_700_000_030, vec![None, None]),
                (1_700_000_040, vec![None, Some(30.0)]),
            ]
        );
    }

    #[test]
    fn readings_outside_the_bounds_are_unknown() {
        let mut db = database(10, 1_700_000_000, &[100, 100]);
        db.definition.data_sources[0].min = Some(0.0);
        db.definition.data_sources[0].max = Some(100.0);
        for (timestamp, reading) in [(10, 100.0), (20, 100.5), (30, -0.5), (40, 0.0)] {
            apply_update(
                &mut db,
                1_700_000_000 + timestamp,
                &[Some(reading), Some(reading)],
            )
            .unwrap();
        }
        let first: Vec<_> = rows(&db).iter().map(|(_, values)| values[0]).collect();
        let second: Vec<_> = rows(&db).iter().map(|(_, values)| values[1]).collect();
        assert_eq!(first, [Some(100.0), None, None, Some(0.0)]);
        assert_eq!(second, [Some(100.0), Some(100.5), Some(-0.5), Some(0.0)]);
    }

    #[test]
    fn rejected_updates_leave_the_database_unchanged() {
        let mut db = database(10, 1_700_000_000, &[100, 100]);
        apply_update(&mut db, 1_700_000_005, &[Some(1.0), Some(2.0)]).unwrap();
        let before = db.clone();
        for (timestamp, readings) in [
            (1_700_000_005, vec![Some(1.0), Some(1.0)]),
            (1_700_000_004, vec![Some(1.0), Some(1.0)]),
            (1_700_000_020, vec![Some(1.0)]),
            (1_700_000_020, vec![Some(1.0), Some(1.0), Some(1.0)]),
            (1_700_000_020, vec![Some(f64::NAN), Some(1.0)]),
            (1_700_000_020, vec![Some(1.0), Some(f64::INFINITY)]),
            (1_700_000_020, vec![Some(f64::MAX), Some(1.0)]),
            // Inside the current step, where no row would catch it.
            (1_700_000_007, vec![Some(f64::MAX), Some(1.0)]),
        ] {
            assert!(apply_update(&mut db, timestamp, &readings).is_err());
            assert_eq!(db, before);
        }
    }

    #[test]
    fn a_step_value_that_would_overflow_is_rejected() {
        let mut db = database(10, 1_700_000_000, &[100]);
        apply_update(&mut db, 1_700_000_001, &[Some(f64::MAX / 1.5)]).unwrap();
        let before = db.clone();
        assert!(matches!(
            apply_update(&mut db, 1_700_000_002, &[Some(f64::MAX / 1.5)]),
            Err(StoreError::InvalidValue)
        ));
        assert_eq!(db, before);
        apply_update(&mut db, 1_700_000_010, &[Some(1.0)]).unwrap();
        assert!(db.archives[0].values[0].is_some_and(f64::is_finite));
        // A split update whose first step is too unknown to have a value
        // would otherwise turn the overflow into unknown rows.
        let mut split = database(10, 1_700_000_007, &[100]);
        let before = split.clone();
        assert!(matches!(
            apply_update(&mut split, 1_700_000_025, &[Some(f64::MAX)]),
            Err(StoreError::InvalidValue)
        ));
        assert_eq!(split, before);
    }

    #[test]
    fn a_long_gap_materializes_only_the_retained_rows() {
        let mut db = database(1, 1_700_000_000, &[u64::MAX / 4]);
        apply_update(&mut db, 1_700_000_000 + (1 << 40), &[Some(3.0)]).unwrap();
        let rows = rows(&db);
        assert_eq!(rows.len(), 10);
        assert_eq!(rows.last().unwrap().0, 1_700_000_000 + (1 << 40));
        assert!(rows.iter().all(|(_, values)| *values == [Some(3.0)]));
    }
}
