//! How completed steps become archive rows
//! (`docs/compatibility/native-store.md` section 3).
#![forbid(unsafe_code)]

use crate::definition::step_start;
use crate::format::{Accumulator, ArchiveDefinition, ArchiveState, Consolidation};
use crate::storage::StoreError;

/// *m* completed steps of equal values, starting at `start` (NS-12).
pub(crate) struct Run<'a> {
    pub start: i64,
    pub length: u64,
    /// One value per data source.
    pub values: &'a [Option<f64>],
}

/// What a run writes to an archive: `written` rows ending at `first_end`
/// and every row length after it.
struct RunRows {
    first_end: i64,
    written: u64,
    /// The first row's values, when they differ from the run's.
    opening: Option<Vec<Option<f64>>>,
}

/// The outcome of consolidating an update's runs into an archive, computed
/// without changing it. Everything that can fail has been checked, so
/// [`Consolidated::commit`] cannot fail.
pub(crate) struct Consolidated {
    /// `None` when unchanged, as for one-step rows.
    accumulators: Option<Vec<Accumulator>>,
    /// One entry per run; an update has at most two (NS-12).
    rows: [Option<RunRows>; 2],
    row_seconds: i64,
}

/// The created accumulator of one data source (NS-11): the steps of the
/// first row before `start` count as unknown.
pub(crate) fn created_accumulator(start: i64, step: u64, steps_per_row: u64) -> Accumulator {
    let row = step.saturating_mul(steps_per_row);
    let first_step = step_start(start, step).expect("validated start");
    let first_row = step_start(start, row).expect("validated start");
    Accumulator {
        unknown_pdps: (first_step - first_row) as u64 / step,
        value: None,
    }
}

/// Consolidate `runs` into an archive (NS-13, NS-14).
pub(crate) fn consolidate(
    archive: &ArchiveDefinition,
    step: u64,
    state: &ArchiveState,
    runs: &[Run],
) -> Result<Consolidated, StoreError> {
    let per_row = archive.steps_per_row;
    let row_seconds = step
        .checked_mul(per_row)
        .and_then(|seconds| i64::try_from(seconds).ok())
        .ok_or(StoreError::InvalidValue)?;
    if runs.len() > 2 {
        return Err(StoreError::InvalidValue);
    }
    let mut out = Consolidated {
        // A one-step row is the step itself: every run completes its rows
        // and nothing is folded, so the accumulator keeps its created state.
        accumulators: (per_row > 1).then(|| state.accumulators.clone()),
        rows: [None, None],
        row_seconds,
    };
    let limit = archive.rows as u64;
    for (slot, run) in out.rows.iter_mut().zip(runs) {
        let row_start =
            step_start(run.start, row_seconds as u64).ok_or(StoreError::InvalidValue)?;
        // c, the run's position in its row.
        let position = (run.start - row_start) as u64 / step;
        let through = position
            .checked_add(run.length)
            .ok_or(StoreError::InvalidValue)?;
        let completed = through / per_row;
        let opening = match &mut out.accumulators {
            None => None,
            Some(accumulators) => {
                if completed == 0 {
                    for (accumulator, &value) in accumulators.iter_mut().zip(run.values) {
                        fold(archive.consolidation, accumulator, run.length, value)?;
                    }
                    continue;
                }
                let mut opening = Vec::with_capacity(run.values.len());
                for (accumulator, &value) in accumulators.iter_mut().zip(run.values) {
                    let mut row = *accumulator;
                    fold(archive.consolidation, &mut row, per_row - position, value)?;
                    opening.push(finish(archive, &row, value)?);
                    *accumulator = reset(archive.consolidation);
                    fold(archive.consolidation, accumulator, through % per_row, value)?;
                }
                Some(opening)
            }
        };
        let written = completed.min(limit);
        // The written rows are the last `written` of the `completed` slots;
        // the last ends no later than the update's step, which is
        // representable.
        let first_end =
            i128::from(row_start) + i128::from(row_seconds) * i128::from(completed - written + 1);
        let first_end = i64::try_from(first_end).map_err(|_| StoreError::InvalidValue)?;
        *slot = Some(RunRows {
            first_end,
            written,
            opening,
        });
    }
    Ok(out)
}

/// Fold `copies` steps of `value` into an accumulator (UP-26).
fn fold(
    consolidation: Consolidation,
    accumulator: &mut Accumulator,
    copies: u64,
    value: Option<f64>,
) -> Result<(), StoreError> {
    if copies == 0 {
        return Ok(());
    }
    let Some(value) = value else {
        accumulator.unknown_pdps = accumulator
            .unknown_pdps
            .checked_add(copies)
            .ok_or(StoreError::InvalidValue)?;
        return Ok(());
    };
    let folded = match (consolidation, accumulator.value) {
        // One fused operation for all copies, as RRDtool computes it.
        (Consolidation::Average, None) => value * copies as f64,
        (Consolidation::Average, Some(sum)) => value.mul_add(copies as f64, sum),
        // Strict comparisons, so of -0 and +0 the first one folded stays.
        (Consolidation::Min, Some(least)) if least <= value => least,
        (Consolidation::Max, Some(most)) if most >= value => most,
        (Consolidation::Min | Consolidation::Max | Consolidation::Last, _) => value,
    };
    if !folded.is_finite() {
        return Err(StoreError::InvalidValue);
    }
    accumulator.value = Some(folded);
    Ok(())
}

/// A row's value from its accumulator (UP-27), where `last` is the step
/// folded last: a row is only finished right after folding the run that
/// completes it.
fn finish(
    archive: &ArchiveDefinition,
    accumulator: &Accumulator,
    last: Option<f64>,
) -> Result<Option<f64>, StoreError> {
    let per_row = archive.steps_per_row;
    if accumulator.unknown_pdps as f64 > archive.xff * per_row as f64 {
        return Ok(None);
    }
    // At least one step is known here, since xff < 1, so a MIN or MAX row
    // never keeps its reset infinity.
    let value = match archive.consolidation {
        Consolidation::Average => accumulator
            .value
            .map(|sum| sum / (per_row - accumulator.unknown_pdps) as f64),
        Consolidation::Min | Consolidation::Max => accumulator.value,
        Consolidation::Last => last.and(accumulator.value),
    };
    match value {
        Some(value) if !value.is_finite() => Err(StoreError::InvalidValue),
        value => Ok(value),
    }
}

/// The accumulator of a row that has just been written.
fn reset(consolidation: Consolidation) -> Accumulator {
    Accumulator {
        unknown_pdps: 0,
        value: match consolidation {
            Consolidation::Average => Some(0.0),
            Consolidation::Min => Some(f64::INFINITY),
            Consolidation::Max => Some(f64::NEG_INFINITY),
            Consolidation::Last => None,
        },
    }
}

/// Whether `value` can be a stored accumulator value: finite, or the reset
/// infinity of a MIN or MAX archive.
pub(crate) fn valid_accumulator(consolidation: Consolidation, value: f64) -> bool {
    value.is_finite()
        || match consolidation {
            Consolidation::Min => value == f64::INFINITY,
            Consolidation::Max => value == f64::NEG_INFINITY,
            Consolidation::Average | Consolidation::Last => false,
        }
}

impl Consolidated {
    /// Store the result for the same `runs`, keeping the newest `limit`
    /// rows.
    pub(crate) fn commit(self, state: &mut ArchiveState, limit: usize, runs: &[Run]) {
        let width = state.accumulators.len();
        if let Some(accumulators) = self.accumulators {
            state.accumulators = accumulators;
        }
        let new: u64 = self.rows.iter().flatten().map(|rows| rows.written).sum();
        let limit = limit as u64;
        // Drop the old rows the new ones push out, then skip the new rows
        // that would not be kept themselves.
        let kept_old = (limit - new.min(limit)) as usize;
        let dropped = state.timestamps.len().saturating_sub(kept_old);
        state.timestamps.drain(..dropped);
        state.values.drain(..dropped * width);
        let mut skip = new.saturating_sub(limit);
        for (rows, run) in self.rows.iter().zip(runs) {
            let Some(rows) = rows else {
                continue;
            };
            let skipped = skip.min(rows.written);
            skip -= skipped;
            for index in skipped..rows.written {
                state
                    .timestamps
                    .push(rows.first_end + self.row_seconds * index as i64);
                let values = match &rows.opening {
                    Some(opening) if index == 0 => opening,
                    _ => run.values,
                };
                state.values.extend_from_slice(values);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(steps_per_row: u64, rows: usize, xff: f64) -> ArchiveDefinition {
        ArchiveDefinition {
            consolidation: Consolidation::Average,
            steps_per_row,
            rows,
            xff,
        }
    }

    fn state(accumulator: Accumulator) -> ArchiveState {
        ArchiveState {
            accumulators: vec![accumulator],
            timestamps: Vec::new(),
            values: Vec::new(),
        }
    }

    /// The archive after consolidating and committing `runs`.
    fn applied(definition: &ArchiveDefinition, start: &ArchiveState, runs: &[Run]) -> ArchiveState {
        let mut out = start.clone();
        consolidate(definition, 10, start, runs)
            .unwrap()
            .commit(&mut out, definition.rows, runs);
        out
    }

    fn run(start: i64, length: u64, value: &[Option<f64>]) -> Run<'_> {
        Run {
            start,
            length,
            values: value,
        }
    }

    #[test]
    fn created_accumulators_count_the_steps_before_the_start() {
        // create.md CR-45's example, confirmed with `rrdtool dump`.
        assert_eq!(created_accumulator(1_000_000_123, 7, 13).unknown_pdps, 4);
        assert_eq!(created_accumulator(1_000_000_123, 7, 5).unknown_pdps, 0);
        assert_eq!(created_accumulator(1_000_000_123, 7, 1).unknown_pdps, 0);
    }

    #[test]
    fn a_run_inside_a_row_only_folds() {
        let definition = archive(4, 5, 0.5);
        let start = state(Accumulator {
            unknown_pdps: 1,
            value: None,
        });
        let out = applied(&definition, &start, &[run(10, 2, &[Some(3.0)])]);
        assert!(out.timestamps.is_empty());
        assert_eq!(
            out.accumulators,
            [Accumulator {
                unknown_pdps: 1,
                value: Some(6.0)
            }]
        );
    }

    #[test]
    fn a_row_is_finished_from_its_known_steps_and_xff() {
        // 4 steps per row starting at 0; one unknown step already folded.
        let definition = archive(4, 5, 0.25);
        let start = state(Accumulator {
            unknown_pdps: 1,
            value: Some(2.0),
        });
        let mut out = applied(&definition, &start, &[run(20, 2, &[Some(5.0)])]);
        assert_eq!(out.timestamps, [40]);
        assert_eq!(out.values, [Some(4.0)]);
        // A second unknown step exceeds xff = 0.25 of 4.
        let start = state(Accumulator {
            unknown_pdps: 2,
            value: Some(2.0),
        });
        out = applied(&definition, &start, &[run(20, 2, &[Some(5.0)])]);
        assert_eq!(out.values, [None]);
        assert_eq!(out.accumulators, [reset(Consolidation::Average)]);
    }

    #[test]
    fn a_capped_run_writes_its_opening_row_first() {
        // A run of 9 steps from position 1 completes rows ending 20, 40,
        // 60, 80 and 100 (2 steps per row); 3 rows are kept, and the
        // oldest of them holds the opening row.
        let definition = archive(2, 3, 0.5);
        let start = state(Accumulator {
            unknown_pdps: 0,
            value: Some(4.0),
        });
        let out = applied(&definition, &start, &[run(10, 9, &[Some(1.0)])]);
        assert_eq!(out.timestamps, [60, 80, 100]);
        assert_eq!(out.values, [Some(2.5), Some(1.0), Some(1.0)]);
        assert_eq!(out.accumulators[0].value, Some(0.0));
    }

    #[test]
    fn one_step_rows_leave_the_accumulator_alone() {
        let definition = archive(1, 3, 0.5);
        let created = state(created_accumulator(7, 10, 1));
        let out = applied(&definition, &created, &[run(0, 2, &[None])]);
        assert_eq!(out.accumulators, created.accumulators);
        assert_eq!(out.timestamps, [10, 20]);
        assert_eq!(out.values, [None, None]);
    }

    #[test]
    fn commit_keeps_the_newest_rows() {
        let definition = archive(1, 3, 0.5);
        let mut kept = state(created_accumulator(0, 10, 1));
        for (start, value) in [(0, 1.0), (10, 2.0), (20, 3.0), (30, 4.0)] {
            kept = applied(&definition, &kept, &[run(start, 1, &[Some(value)])]);
        }
        assert_eq!(kept.timestamps, [20, 30, 40]);
        assert_eq!(kept.values, [Some(2.0), Some(3.0), Some(4.0)]);
    }

    fn with(consolidation: Consolidation, steps_per_row: u64) -> ArchiveDefinition {
        ArchiveDefinition {
            consolidation,
            ..archive(steps_per_row, 5, 0.5)
        }
    }

    #[test]
    fn min_and_max_keep_the_extreme_and_reset_to_infinity() {
        for (consolidation, extreme, infinity) in [
            (Consolidation::Min, -2.0, f64::INFINITY),
            (Consolidation::Max, 7.0, f64::NEG_INFINITY),
        ] {
            let definition = with(consolidation, 3);
            let mut out = state(reset(consolidation));
            for (start, value) in [(0, 3.0), (10, -2.0), (20, 7.0)] {
                out = applied(&definition, &out, &[run(start, 1, &[Some(value)])]);
            }
            assert_eq!(out.values, [Some(extreme)], "{consolidation:?}");
            assert_eq!(out.accumulators[0].value, Some(infinity));
        }
    }

    #[test]
    fn min_and_max_keep_the_first_of_equal_zeros() {
        for consolidation in [Consolidation::Min, Consolidation::Max] {
            let mut accumulator = reset(consolidation);
            fold(consolidation, &mut accumulator, 1, Some(-0.0)).unwrap();
            fold(consolidation, &mut accumulator, 1, Some(0.0)).unwrap();
            assert!(
                accumulator.value.unwrap().is_sign_negative(),
                "{consolidation:?}"
            );
        }
    }

    #[test]
    fn last_is_unknown_when_its_final_step_is() {
        let definition = with(Consolidation::Last, 3);
        let start = state(reset(Consolidation::Last));
        let known = applied(&definition, &start, &[run(0, 2, &[Some(5.0)])]);
        // The unknown step keeps the value but finishes the row unknown,
        // even though one unknown step of three is within xff.
        let out = applied(&definition, &known, &[run(20, 1, &[None])]);
        assert_eq!(out.values, [None]);
        let partial = applied(&definition, &start, &[run(0, 1, &[None])]);
        let out = applied(&definition, &partial, &[run(10, 2, &[Some(5.0)])]);
        assert_eq!(out.values, [Some(5.0)]);
    }

    #[test]
    fn overflowing_folds_are_rejected() {
        let definition = archive(4, 3, 0.5);
        let start = state(Accumulator {
            unknown_pdps: 0,
            value: Some(f64::MAX),
        });
        assert!(matches!(
            consolidate(&definition, 10, &start, &[run(10, 1, &[Some(f64::MAX)])]),
            Err(StoreError::InvalidValue)
        ));
    }
}
