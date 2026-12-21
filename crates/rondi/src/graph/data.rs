//! Fetching, reducing, computing and exporting the series of a graph
//! (GR-47 to GR-49).

use super::{
    Cf, DaemonHook, DaemonRead, DaemonRequest, DefSpec, Element, Graph, Kind, Offset, Series,
    VdefValue,
};
use crate::ArgText;
use crate::StoreError;
use crate::rpn::{Evaluator, Row, Source};
use crate::rrd_binary::rrd_nan;
use crate::rrd_fetch::fetch_rrd_column;
use crate::vdef::evaluate_vdef;

/// The file name prefix the reference reserves for fetch callbacks.
const CALLBACK_PREFIX: &str = "cb//";

/// The exported series on one grid (GR-48). Row `n` is stamped
/// `start + (n + 1) * step`. The values are not copied: [`Export::row`]
/// reads them from the graph's series, so an export of many millions of
/// rows needs no memory beyond the series (RD-017).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Export {
    pub start: i64,
    pub end: i64,
    pub step: u64,
    pub legends: Vec<ArgText>,
    /// The number of rows.
    pub rows: usize,
    /// The element each column reads.
    pub sources: Vec<usize>,
}

impl Export {
    /// The values of row `row` of the export of `graph`, one per column.
    pub fn row<'g>(&'g self, graph: &'g Graph, row: usize) -> impl Iterator<Item = f64> + 'g {
        // Every row ends by `end`, so its stamp fits.
        let time = self.start + (row as i64 + 1) * self.step as i64;
        self.sources
            .iter()
            .map(move |&source| graph.value_at(source, time))
    }
}

fn gcd(mut left: u64, mut right: u64) -> u64 {
    while right != 0 {
        (left, right) = (right, left % right);
    }
    left
}

/// `ceil(value / step)` for a positive step.
fn ceil_div(value: i64, step: i64) -> i64 {
    value.div_euclid(step) + i64::from(value.rem_euclid(step) != 0)
}

/// The error for a time or a row count that does not fit, or rows that
/// cannot be allocated: what the reference reports when it cannot
/// allocate a fetch.
// Compatibility: a window too long to hold fails with this text.
// Provenance: black-box compatibility test (xport and graph -Z over
// windows of about 10^14 seconds at a 1 s step).
fn too_many_rows() -> StoreError {
    StoreError::Rrd("malloc fetch data area".into())
}

/// `count` unknown values, refused when they cannot be allocated.
fn unknown_values(count: usize) -> Result<Vec<f64>, StoreError> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(count)
        .map_err(|_| too_many_rows())?;
    values.resize(count, rrd_nan());
    Ok(values)
}

/// A step as a signed number of seconds.
fn signed_step(step: u64) -> Result<i64, StoreError> {
    i64::try_from(step.max(1)).map_err(|_| too_many_rows())
}

/// The number of `step` rows from `start` to `end`, none when `end` is
/// not after `start`.
fn row_count(start: i64, end: i64, step: u64) -> Result<usize, StoreError> {
    let rows = (i128::from(end) - i128::from(start)).max(0) / i128::from(step.max(1));
    usize::try_from(rows).map_err(|_| too_many_rows())
}

/// `value` rounded down to a multiple of `span`.
fn round_down(value: i64, span: i64) -> Result<i64, StoreError> {
    value
        .div_euclid(span)
        .checked_mul(span)
        .ok_or_else(too_many_rows)
}

/// `value` rounded up to a multiple of `span`.
fn round_up(value: i64, span: i64) -> Result<i64, StoreError> {
    ceil_div(value, span)
        .checked_mul(span)
        .ok_or_else(too_many_rows)
}

/// Why a DEF could not be read.
enum ReadError {
    /// The file could not be read: with `-Z` this also clears an earlier
    /// unreachable-daemon error.
    File(StoreError),
    /// The file has no such data source.
    DataSource(StoreError),
}

/// What makes a later DEF take an earlier DEF's result instead of reading
/// its file (GR-98).
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReuseKey {
    file: ArgText,
    cf: Cf,
    reduce: Cf,
    start: u32,
    end: u32,
    step: u64,
    daemon: Option<ArgText>,
}

impl ReuseKey {
    // Compatibility: the key is the file name as written, the CF, the
    // `reduce=` CF (AVERAGE when not given), the window's start and end in
    // their low 32 bits, the step and the daemon address; the data source
    // is not part of it. An earlier DEF is found by its reduced step, a
    // later one looks with the step it asks for.
    // Provenance: black-box compatibility test (graph_engine_parity fetch
    // reuse, probes of each part of the key).
    fn new(def: &DefSpec, step: u64, daemon: Option<&ArgText>) -> Self {
        Self {
            file: def.file.clone(),
            cf: def.cf,
            reduce: def.reduce_given.unwrap_or(Cf::Average),
            start: def.start as u32,
            end: def.end as u32,
            step,
            daemon: daemon.cloned(),
        }
    }

    /// Whether two keys differ at most in their step: a fetch for one may
    /// be reused for the other.
    fn same_fetch(&self, other: &Self) -> bool {
        Self {
            step: other.step,
            ..self.clone()
        } == *other
    }
}

/// Where a DEF's rows came from, kept for the DEFs that reuse them.
enum Origin {
    /// Its file was read.
    File,
    /// Its daemon sent these rows: the columns of the data sources asked
    /// for. An error when the daemon refused the fetch.
    Daemon(Result<Rows, String>),
}

/// The rows of a daemon fetch.
struct Rows {
    start: i64,
    step: u64,
    columns: Vec<(ArgText, Option<Vec<f64>>)>,
}

impl Rows {
    fn series(&self, def: &DefSpec) -> Result<Series, ReadError> {
        let values = self
            .columns
            .iter()
            .find(|(name, _)| *name == def.ds)
            .and_then(|(_, values)| values.clone());
        fetched(def, self.start, self.step, values)
    }
}

pub(super) fn fetch(graph: &mut Graph, daemon: DaemonHook<'_>) -> Result<(), StoreError> {
    let address_of = |def: &DefSpec| {
        def.daemon
            .clone()
            .or_else(|| graph.daemon.clone())
            .filter(|address| !address.is_empty())
    };
    let keys: Vec<Option<ReuseKey>> = graph
        .elements
        .iter()
        .map(|element| {
            let def = element.def.as_ref()?;
            Some(ReuseKey::new(def, def.fetch_step, address_of(def).as_ref()))
        })
        .collect();
    let mut done: Vec<(ReuseKey, DefSpec, Origin)> = Vec::new();
    for index in 0..graph.elements.len() {
        let Some(def) = graph.elements[index].def.clone() else {
            continue;
        };
        let address = address_of(&def);
        let Some(wanted) = keys[index].clone() else {
            continue;
        };
        // A reused fetch is the earlier DEF's, reduced as it was, with this
        // DEF's own data source taken from it; no new request is made.
        let reused = done
            .iter()
            .find(|(key, _, _)| *key == wanted)
            .map(|(_, earlier, source)| {
                let mut spec = earlier.clone();
                spec.ds.clone_from(&def.ds);
                (spec, source)
            });
        let (spec, outcome, source) = match reused {
            Some((spec, Origin::File)) => {
                let outcome = read(&spec, &mut graph.pending_error);
                (spec, outcome, None)
            }
            Some((spec, Origin::Daemon(rows))) => {
                let outcome = match rows {
                    Ok(rows) => rows.series(&spec),
                    Err(message) => Err(ReadError::File(StoreError::Rrd(message.clone()))),
                };
                (spec, outcome, None)
            }
            None => match &address {
                Some(address) if !def.file.parse_str().starts_with(CALLBACK_PREFIX) => {
                    // The data sources of the later DEFs that may reuse this
                    // fetch are kept from the same reply.
                    let mut names = vec![def.ds.clone()];
                    for (later, key) in graph.elements[index + 1..].iter().zip(&keys[index + 1..]) {
                        if let (Some(later), Some(key)) = (&later.def, key)
                            && key.same_fetch(&wanted)
                            && !names.contains(&later.ds)
                        {
                            names.push(later.ds.clone());
                        }
                    }
                    let wanted_ds: Vec<&ArgText> = names.iter().collect();
                    let request = DaemonRequest {
                        address,
                        file: &def.file,
                        cf: def.cf.name(),
                        start: def.start,
                        end: def.end,
                        ds: &wanted_ds,
                    };
                    match daemon(&request) {
                        Ok(DaemonRead::Fetched {
                            start,
                            step,
                            columns,
                        }) => {
                            // Compatibility: a DEF its daemon answers clears
                            // an earlier unreachable-daemon error.
                            // Provenance: black-box; docs/compatibility/graph.md GR-37.
                            graph.pending_error = None;
                            let rows = Rows {
                                start,
                                step,
                                columns: wanted_ds
                                    .iter()
                                    .map(|name| (*name).to_owned())
                                    .zip(columns)
                                    .collect(),
                            };
                            let outcome = rows.series(&def);
                            (def.clone(), outcome, Some(Origin::Daemon(Ok(rows))))
                        }
                        Ok(DaemonRead::Unreachable(message)) => {
                            graph.pending_error = Some(message);
                            let outcome = read(&def, &mut graph.pending_error);
                            (def.clone(), outcome, Some(Origin::File))
                        }
                        Err(error) => {
                            let source = Origin::Daemon(Err(error.to_string()));
                            (def.clone(), Err(ReadError::File(error)), Some(source))
                        }
                    }
                }
                _ => {
                    let outcome = read(&def, &mut graph.pending_error);
                    (def.clone(), outcome, Some(Origin::File))
                }
            },
        };
        let series = match outcome {
            Ok(series) => series,
            // Compatibility: with -Z a file or data source that cannot be
            // read gives unknown values over the DEF's window, and a file
            // that cannot be read clears an earlier daemon connection error.
            // The fetch size limit is not lifted.
            // Provenance: black-box compatibility test (def-072,
            // graph_engine_parity unreachable daemon, probes with -Z).
            Err(ReadError::File(error)) if missing_allowed(graph, &error) => {
                graph.pending_error = None;
                unknown_series(&spec)?
            }
            // Compatibility: under -Z a data source the fetch does not hold
            // reads outside the data in RRDtool, whose values are undefined;
            // Rondi reads unknown values, as for a missing file.
            // Provenance: black-box; docs/compatibility/graph.md GR-124.
            Err(ReadError::DataSource(error)) if missing_allowed(graph, &error) => {
                unknown_series(&spec)?
            }
            Err(ReadError::File(error) | ReadError::DataSource(error)) => return Err(error),
        };
        let series = reduce(series, spec.step, spec.reduce)?;
        if let Some(source) = source {
            done.push((
                ReuseKey::new(&def, series.step, address.as_ref()),
                def,
                source,
            ));
        }
        graph.elements[index].series = series;
    }
    Ok(())
}

fn missing_allowed(graph: &Graph, error: &StoreError) -> bool {
    graph.allow_missing_ds && !matches!(error, StoreError::RrdUnsupported(_))
}

/// The DEF's data source as fetched, at the archive step. A file read
/// leaves an unknown archive function name of the file in `pending`.
// Compatibility: a file with an archive function name RRDtool does not
// know is still read; the error for the last such name stays set and is
// reported once the output is written. A DEF that reuses the fetch sets
// it again; a later DEF whose file cannot be read under -Z clears it.
// Provenance: black-box; docs/compatibility/graph.md GR-123.
fn read(def: &DefSpec, pending: &mut Option<Vec<u8>>) -> Result<Series, ReadError> {
    if def.file.parse_str().starts_with(CALLBACK_PREFIX) {
        // Compatibility: such names are never opened or sent to a daemon.
        // Provenance: black-box compatibility test (graph_data_differential
        // print formatters, probes with --daemon).
        return Err(ReadError::File(StoreError::Rrd(
            "use rrd_fetch_cb_register to register your callback prior to calling \
             rrd_fetch_fn_cb"
                .into(),
        )));
    }
    // A zero image step (a window shorter than the width) asks for 1 s.
    let fetched = fetch_rrd_column(
        &def.file,
        def.cf.name(),
        def.start,
        def.end,
        def.fetch_step.max(1),
        &def.ds.to_bytes(),
    )
    .map_err(ReadError::File)?;
    if let Some(message) = fetched.consolidation_name_error {
        *pending = Some(message);
    }
    let values = fetched.values.ok_or_else(|| {
        ReadError::DataSource(StoreError::Rrd(format!(
            "No DS called '{}' in '{}'",
            def.ds.parse_str(),
            def.file.parse_str()
        )))
    })?;
    Ok(Series {
        start: fetched.start,
        step: fetched.step.max(1),
        values,
        beyond: 0.0,
    })
}

/// The DEF's data source as its daemon sent it (GR-37).
fn fetched(
    def: &DefSpec,
    start: i64,
    step: u64,
    values: Option<Vec<f64>>,
) -> Result<Series, ReadError> {
    let mut values = values.ok_or_else(|| {
        ReadError::DataSource(StoreError::Rrd(format!(
            "No DS called '{}' in '{}'",
            def.ds.parse_str(),
            def.file.parse_str()
        )))
    })?;
    // Every unknown value reads as the one NaN the graph code uses.
    for value in &mut values {
        if value.is_nan() {
            *value = rrd_nan();
        }
    }
    // A start that is not a multiple of the step, which only a daemon can
    // send, is kept for reduce().
    Ok(Series {
        start,
        step: step.max(1),
        values,
        beyond: 0.0,
    })
}

/// Unknown values over the DEF's window, at its wanted step.
fn unknown_series(def: &DefSpec) -> Result<Series, StoreError> {
    let step = def.step.max(1);
    let span = signed_step(step)?;
    let start = round_down(def.start, span)?;
    let end = round_up(def.end, span)?;
    Ok(Series {
        start,
        step,
        values: unknown_values(row_count(start, end, step)?)?,
        beyond: 0.0,
    })
}

/// Combines rows when the archive step is finer than the wanted step
/// (GR-47).
// Compatibility: rows whose start is not a multiple of their step (a
// daemon reply's Start) are kept as they are without reduction. With
// reduction they are combined from the multiple before that start, the
// bucket that holds the given start is unknown, and the buckets run to
// the given end rounded up to the new step.
// Provenance: black-box; docs/compatibility/graph.md GR-115.
fn reduce(mut series: Series, wanted: u64, cf: Cf) -> Result<Series, StoreError> {
    let step = series.step.max(1);
    let archive_step = signed_step(step)?;
    if wanted <= step {
        return Ok(series);
    }
    let base = round_down(series.start, archive_step)?;
    // Compatibility: a factor beyond the largest 32-bit signed number is
    // used, counted and reported as that number.
    // Provenance: black-box; docs/compatibility/graph.md GR-47 (`step=` of
    // 1.3e11 and more over 60 s rows).
    let uncapped = wanted.div_ceil(step);
    let factor = uncapped.min(i32::MAX as u64);
    // Compatibility: on x86-64 a factor beyond that number is counted and
    // reported as the smallest 32-bit signed number when the window is
    // shorter than one new step.
    // Provenance: black-box; docs/compatibility/graph.md GR-47 (the same
    // `step=` values in the amd64 oracle).
    let reported = if uncapped > factor && cfg!(not(target_arch = "aarch64")) {
        i64::from(i32::MIN)
    } else {
        factor as i64
    };
    let new_step = factor.checked_mul(step).ok_or_else(too_many_rows)?;
    let span = signed_step(new_step)?;
    let first = series.start;
    let given_end = series.end();
    series.start = base;
    let last = series.end();
    let full = last.div_euclid(span) - ceil_div(first, span);
    if full < 0 {
        // Compatibility: the row count is printed as an unsigned number,
        // so a window shorter than one new step shows a huge count. The
        // check fails only when that count is not a whole number of
        // rows per bucket, which a power of two always divides; then the
        // result is a single unknown bucket.
        // Provenance: black-box compatibility test (prep-015, num-097);
        // docs/compatibility/graph.md GR-47.
        let rows = full.wrapping_mul(reported) as u64;
        if !rows.is_multiple_of(reported as u64) {
            return Err(StoreError::Rrd(format!(
                "SANITY CHECK: {rows} rows cannot be reduced by {reported} \n"
            )));
        }
    }
    let start = round_down(first, span)?;
    let end = round_up(given_end, span)?;
    let buckets = row_count(start, end, new_step)?;
    let per_bucket = usize::try_from(factor).unwrap_or(usize::MAX);
    // Compatibility: after the last combined row the PREDICT family reads
    // the archive row with that row's number, counted from the first row
    // read.
    // Provenance: black-box; docs/compatibility/rpn.md "PREDICT,
    // PREDICTSIGMA, PREDICTPERC".
    let beyond = series.values.get(buckets).copied().unwrap_or(0.0);
    let values = (0..buckets)
        .map(|bucket| {
            // Every bucket ends by `end`, so its start fits.
            let bucket_start = start + bucket as i64 * span;
            if bucket_start < first || last.saturating_sub(span) < bucket_start {
                return rrd_nan();
            }
            let from = usize::try_from((bucket_start - base) / archive_step).unwrap_or(0);
            let rows = series.values.iter().skip(from).take(per_bucket);
            cf.apply(rows.copied())
        })
        .collect();
    Ok(Series {
        start,
        step: new_step,
        values,
        beyond,
    })
}

pub(super) fn compute(graph: &mut Graph) -> Result<(), StoreError> {
    for index in 0..graph.elements.len() {
        match graph.elements[index].kind {
            Kind::Cdef => {
                let series = cdef(graph, index)?;
                graph.elements[index].series = series;
            }
            Kind::Vdef => {
                let value = vdef(graph, index)?;
                graph.elements[index].vdef = value;
            }
            Kind::Shift => shift(graph, index),
            _ => {}
        }
    }
    Ok(())
}

/// Evaluates a CDEF over the common window of its series (GR-48).
fn cdef(graph: &Graph, index: usize) -> Result<Series, StoreError> {
    let element = &graph.elements[index];
    let Some(expression) = element.cdef.as_ref() else {
        return Ok(Series::default());
    };
    let series: Vec<&Series> = expression
        .variables()
        .filter(|&variable| variable != index && graph.elements[variable].kind != Kind::Vdef)
        .map(|variable| &graph.elements[variable].series)
        .collect();
    let step = series.iter().fold(0, |step, series| gcd(step, series.step));
    if step == 0 {
        return Ok(Series::default());
    }
    let start = series.iter().map(|series| series.start).max().unwrap_or(0);
    let end = series
        .iter()
        .map(|series| series.end())
        .min()
        .unwrap_or(start);
    if start > end {
        // Compatibility: series without a common window fail.
        // Provenance: black-box compatibility test (graph_engine_parity
        // disjoint windows, probes of the window edges).
        return Err(StoreError::Rrd("malloc im->gdes[gdi].data".into()));
    }
    let rows = row_count(start, end, step)?;
    let span = signed_step(step)?;
    let first_time = i128::from(start) + i128::from(span);
    let mut evaluator = Evaluator::new(expression, |variable| {
        let source = &graph.elements[variable];
        if variable == index {
            return Source::Series {
                values: &[],
                beyond: 0.0,
                step,
                first: 0,
            };
        }
        if source.kind == Kind::Vdef {
            return Source::Constant(source.vdef.value);
        }
        let own = &source.series;
        let own_step = i128::from(own.step.max(1));
        let offset = first_time - i128::from(own.start);
        let first = usize::try_from(
            offset.div_euclid(own_step) + i128::from(offset.rem_euclid(own_step) != 0) - 1,
        )
        .unwrap_or(0);
        Source::Series {
            values: &own.values,
            beyond: own.beyond,
            step: own.step,
            first,
        }
    });
    let mut values = Vec::new();
    // A CDEF over a window too long to hold fails as one over no common
    // window does.
    values
        .try_reserve_exact(rows)
        .map_err(|_| StoreError::Rrd("malloc im->gdes[gdi].data".into()))?;
    let mut previous = rrd_nan();
    for row in 0..rows {
        // Every row ends by `end`, so its time fits.
        let time = start + (row as i64 + 1) * span;
        previous = evaluator
            .evaluate(&Row {
                time,
                index: row,
                step,
                previous,
            })
            .map_err(|error| StoreError::RrdExpression(error.to_string()))?;
        values.push(previous);
    }
    Ok(Series {
        start,
        step,
        values,
        beyond: 0.0,
    })
}

/// A VDEF over every row of its series (GR-46, GR-49).
fn vdef(graph: &Graph, index: usize) -> Result<VdefValue, StoreError> {
    let element = &graph.elements[index];
    let (Some(spec), Some(source)) = (element.vdef_spec, element.source) else {
        return Ok(VdefValue::default());
    };
    let series = &graph.elements[source].series;
    if series.values.is_empty() {
        return Ok(VdefValue::default());
    }
    let result = evaluate_vdef(
        spec.function,
        spec.parameter,
        &series.values,
        series.start,
        series.step,
    )
    .map_err(|error| StoreError::RrdExpression(error.to_string()))?;
    Ok(VdefValue {
        value: result.value,
        time: result.timestamp,
    })
}

/// Moves a series by whole steps (GR-38, GR-49, GR-55).
fn shift(graph: &mut Graph, index: usize) {
    let element = &graph.elements[index];
    let (Some(source), Some(offset)) = (element.source, element.offset) else {
        return;
    };
    let seconds = match offset {
        Offset::Seconds(seconds) => seconds,
        // Compatibility: the VDEF value converts as a C cast does on the
        // target, so an unknown or out-of-range value shifts by nothing on
        // aarch64 but by the most negative time on x86_64.
        // Provenance: black-box compatibility test (shift-035 on the pinned
        // macOS and Linux x86_64 oracles).
        Offset::Vdef(vdef) => crate::numeric_cast::c_long(graph.elements[vdef].vdef.value),
    };
    let target = &mut graph.elements[source];
    let step = i64::try_from(target.series.step.max(1)).unwrap_or(i64::MAX);
    // Compatibility: the offset is truncated toward zero to whole steps and
    // replaces the one an earlier SHIFT of the series gave; the start wraps
    // as a 64-bit time does.
    // Provenance: black-box compatibility test (prep-063 to -079, shift-038
    // to -043, graph_xport_parity huge offsets).
    let whole = seconds / step * step;
    target.series.start = target
        .series
        .start
        .wrapping_sub(target.shifted)
        .wrapping_add(whole);
    target.shifted = whole;
}

/// The grid that exported and drawn series share (GR-48): the greatest
/// common step of their series, from the image start rounded down to it to
/// the image end rounded up to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grid {
    pub start: i64,
    pub end: i64,
    pub step: u64,
    pub rows: usize,
}

impl Grid {
    /// The stamp of row `row`: the end of its step.
    pub fn time(&self, row: usize) -> i64 {
        // Every row ends by `end`, so its stamp fits.
        self.start + (row as i64 + 1) * self.step as i64
    }
}

/// The grid of the series `sources` (VDEFs have none). Its rows are not
/// allocated, so their number is not limited.
pub(super) fn grid<'g>(
    graph: &Graph,
    sources: impl IntoIterator<Item = &'g Element>,
) -> Result<Grid, StoreError> {
    let step = sources
        .into_iter()
        .filter(|source| source.kind != Kind::Vdef)
        .fold(0, |step, source| gcd(step, source.series.step));
    let step = if step == 0 { graph.step.max(1) } else { step };
    let span = signed_step(step)?;
    let start = graph
        .start
        .div_euclid(span)
        .checked_mul(span)
        .ok_or_else(too_many_rows)?;
    let end = round_up(graph.end, span)?;
    Ok(Grid {
        start,
        end,
        step,
        rows: row_count(start, end, step)?,
    })
}

/// Upper bound on materialized rows returned by [`export`]. Drawn graphs use
/// [`grid`] directly without materializing every grid row (`GR-92`), while
/// `xport` and graph data exports materialize `grid.rows` values per column
/// (`graph-limit-025` exercises `10_000_002` rows).
const MAX_EXPORT_ROWS: usize = 1 << 25;

pub(super) fn export(graph: &Graph, with_drawn: bool) -> Result<Export, StoreError> {
    let columns: Vec<(&Element, &Element)> = graph
        .elements
        .iter()
        .filter(|element| {
            element.kind == Kind::Xport
                || (with_drawn && matches!(element.kind, Kind::Line | Kind::Area))
        })
        .filter_map(|element| {
            element
                .source
                .map(|source| (element, &graph.elements[source]))
        })
        .collect();
    if columns.is_empty() {
        return Err(StoreError::Rrd("no XPORT found, nothing to do".into()));
    }
    let grid = grid(graph, columns.iter().map(|(_, source)| *source))?;
    if grid.rows > MAX_EXPORT_ROWS {
        return Err(too_many_rows());
    }
    Ok(Export {
        start: grid.start,
        end: grid.end,
        step: grid.step,
        legends: columns
            .iter()
            .map(|(element, _)| element.legend.clone())
            .collect(),
        rows: grid.rows,
        sources: columns
            .iter()
            .filter_map(|(element, _)| element.source)
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(start: i64, step: u64, values: &[f64]) -> Series {
        Series {
            start,
            step,
            values: values.to_vec(),
            beyond: 0.0,
        }
    }

    #[test]
    fn reduction_buckets_align_to_the_new_step() {
        // Rows of 300 s from 3600; three to a bucket ending at multiples of
        // 900, the last one only partly fetched.
        let fetched = series(3600, 300, &[1.0, 2.0, 3.0, 4.0, f64::NAN, 6.0, 7.0]);
        let reduced = reduce(fetched.clone(), 900, Cf::Average).unwrap();
        assert_eq!((reduced.start, reduced.step), (3600, 900));
        assert_eq!(reduced.values.len(), 3);
        assert_eq!(reduced.values[0], 2.0);
        assert_eq!(reduced.values[1], 5.0);
        assert!(reduced.values[2].is_nan());
        let maximum = reduce(fetched.clone(), 900, Cf::Maximum).unwrap();
        assert_eq!(maximum.values[1], 6.0);
        // A step that is not a multiple rounds up to one.
        assert_eq!(
            reduce(fetched.clone(), 1000, Cf::Average).unwrap().step,
            1200
        );
        assert_eq!(
            reduce(fetched.clone(), 300, Cf::Average)
                .unwrap()
                .values
                .len(),
            7
        );
        // A window with no whole new step fails only when the factor is
        // not a power of two; otherwise it is one unknown bucket.
        let short = series(1_004_352_300, 60, &[1.0, 2.0]);
        let one = reduce(short.clone(), 240, Cf::Average).unwrap();
        assert_eq!(
            (one.start, one.step, one.values.len()),
            (1_004_352_240, 240, 1)
        );
        assert!(one.values[0].is_nan());
        assert_eq!(
            reduce(short.clone(), 960, Cf::Average)
                .unwrap()
                .values
                .len(),
            1
        );
        let error = reduce(series(1_004_352_360, 60, &[1.0]), 180, Cf::Average).unwrap_err();
        assert_eq!(
            error.to_string(),
            "SANITY CHECK: 18446744073709551613 rows cannot be reduced by 3 \n"
        );
        let error = reduce(series(3500, 300, &[1.0]), 86400, Cf::Average).unwrap_err();
        assert_eq!(
            error.to_string(),
            "SANITY CHECK: 18446744073709551328 rows cannot be reduced by 288 \n"
        );
    }

    #[test]
    fn helpers() {
        assert_eq!(gcd(300, 1800), 300);
        assert_eq!(gcd(0, 60), 60);
        assert_eq!(ceil_div(7, 3), 3);
        assert_eq!(ceil_div(-7, 3), -2);
        assert_eq!(ceil_div(6, 3), 2);
    }

    /// A window start on a multiple of 600 after 1980.
    const T: i64 = 1_000_000_200;

    fn times(
        start: Option<&ArgText>,
        end: Option<&ArgText>,
        image_start: i64,
        image_end: i64,
    ) -> Result<(i64, i64), ArgText> {
        let parse = |text: Option<&ArgText>, default| {
            text.map_or(Ok(default), |text| {
                text.parse_str().parse().map_err(|_| text.clone())
            })
        };
        Ok((parse(start, image_start)?, parse(end, image_end)?))
    }

    fn graph(elements: &[&str]) -> Graph {
        let mut graph = Graph::new(T, T + 1200, 300);
        let args: Vec<ArgText> = elements
            .iter()
            .map(|text| ArgText::from_text(text))
            .collect();
        graph.parse_elements(&args, &times).unwrap();
        graph
    }

    fn no_daemon(_: &DaemonRequest<'_>) -> Result<DaemonRead, StoreError> {
        unreachable!("no DEF reads through a daemon")
    }

    #[test]
    fn row_counts_are_not_limited() {
        assert_eq!(row_count(0, 10_000_001, 1).unwrap(), 10_000_001);
        assert_eq!(row_count(5, 0, 1).unwrap(), 0);
        #[cfg(target_pointer_width = "64")]
        assert_eq!(row_count(i64::MIN, i64::MAX, 1).unwrap(), usize::MAX);
        assert!(unknown_values(usize::MAX).is_err());
        assert!(signed_step(u64::MAX).is_err());
        assert!(round_up(i64::MAX - 1, 1000).is_err());
    }

    #[test]
    fn reduction_steps_are_checked() {
        // The factor is limited to the largest 32-bit signed number, so
        // that a step of any size reads as at most that many rows.
        let wide = reduce(series(0, 2, &[1.0]), u64::MAX, Cf::Average).unwrap();
        assert_eq!(wide.step, 2 * i32::MAX as u64);
        // A window shorter than one such step reports the factor as the
        // platform's RRDtool does.
        let short = reduce(series(T, 60, &[1.0]), u64::MAX, Cf::Average).unwrap_err();
        let expected = if cfg!(target_arch = "aarch64") {
            "SANITY CHECK: 18446744071562067969 rows cannot be reduced by 2147483647 \n"
        } else {
            "SANITY CHECK: 2147483648 rows cannot be reduced by -2147483648 \n"
        };
        assert_eq!(short.to_string(), expected);
        // A bucket step that does not fit as a time is still refused.
        assert!(reduce(series(0, u64::MAX / 2, &[1.0]), u64::MAX, Cf::Average).is_err());
        // A zero archive step is read as one second.
        let reduced = reduce(series(T, 0, &[1.0, 3.0]), 2, Cf::Average).unwrap();
        assert_eq!((reduced.step, reduced.values), (2, vec![2.0]));
    }

    #[test]
    fn unknown_series_and_exports_are_not_limited() {
        let mut def = graph(&["DEF:a=missing.rrd:x:AVERAGE"]).elements[0]
            .def
            .clone()
            .unwrap();
        assert_eq!(unknown_series(&def).unwrap().values.len(), 4);
        def.step = 1;
        def.end = def.start + 10_000_001;
        assert_eq!(unknown_series(&def).unwrap().values.len(), 10_000_001);
        def.end = i64::MAX;
        assert_eq!(
            unknown_series(&def).unwrap_err().to_string(),
            too_many_rows().to_string()
        );
        let mut wide = graph(&["DEF:a=missing.rrd:x:AVERAGE", "XPORT:a"]);
        assert_eq!(wide.export(false).unwrap().rows, 4);
        (wide.step, wide.end) = (1, T + 10_000_001);
        let export = wide.export(false).unwrap();
        assert_eq!(export.rows, 10_000_001);
        assert!(export.row(&wide, 0).all(|value| value.is_nan()));
    }

    #[test]
    fn grids_of_coprime_steps_are_not_limited() {
        let mut graph = graph(&["DEF:a=f.rrd:x:AVERAGE", "DEF:b=f.rrd:x:AVERAGE"]);
        graph.elements[0].series = series(T, 1800, &[1.0]);
        graph.elements[1].series = series(T, 1801, &[1.0]);
        let shared = graph.grid(&[0, 1]).unwrap();
        assert_eq!((shared.step, shared.rows), (1, 1200));
        assert_eq!(shared.time(0), T + 1);
        graph.end = T + 20_000_000;
        assert_eq!(graph.grid(&[0, 1]).unwrap().rows, 20_000_000);
        // A start near the bottom of the time range does not overflow.
        graph.start = i64::MIN;
        assert!(graph.grid(&[0, 1]).unwrap().rows > 1 << 62);
    }

    #[test]
    fn each_def_starts_after_1980() {
        let mut graph = Graph::new(T, T + 1200, 300);
        let early = [ArgText::from_text("DEF:a=f.rrd:x:AVERAGE:start=315359999")];
        assert_eq!(
            graph.parse_elements(&early, &times).unwrap_err().0,
            "the first entry to fetch should be after 1980 (315359999)"
        );
        let earliest = [ArgText::from_text("DEF:a=f.rrd:x:AVERAGE:start=315360000")];
        assert!(graph.parse_elements(&earliest, &times).is_ok());
    }

    #[test]
    fn cdef_windows_over_mixed_steps() {
        let mut graph = graph(&[
            "DEF:a=f.rrd:x:AVERAGE",
            "DEF:b=f.rrd:x:AVERAGE",
            "CDEF:c=a,b,+",
        ]);
        graph.elements[0].series = series(T, 300, &[1.0, 2.0, 3.0, 4.0]);
        graph.elements[1].series = series(T + 600, 200, &[10.0, 20.0, 30.0]);
        graph.compute().unwrap();
        let c = &graph.elements[2].series;
        // The common window from the latest start to the earliest end, on
        // the greatest common step.
        assert_eq!((c.start, c.step), (T + 600, 100));
        assert_eq!(c.values, [13.0, 13.0, 23.0, 24.0, 34.0, 34.0]);
    }

    #[test]
    fn cdef_windows_are_checked() {
        let mut graph = graph(&[
            "DEF:a=f.rrd:x:AVERAGE",
            "DEF:b=f.rrd:x:AVERAGE",
            "CDEF:c=a,b,+",
        ]);
        // Steps of 2^61 s and 2^61 + 1 s share a one-second step, so the
        // common window holds more rows than can be allocated.
        graph.elements[0].series = series(T, 1 << 61, &[1.0]);
        graph.elements[1].series = series(T, (1 << 61) + 1, &[1.0]);
        assert_eq!(
            graph.compute().unwrap_err().to_string(),
            "malloc im->gdes[gdi].data"
        );
        // Windows that do not meet.
        graph.elements[0].series = series(T, 300, &[1.0]);
        graph.elements[1].series = series(T + 600, 300, &[1.0]);
        assert_eq!(
            graph.compute().unwrap_err().to_string(),
            "malloc im->gdes[gdi].data"
        );
        // Windows that only touch give no rows.
        graph.elements[1].series = series(T + 300, 300, &[1.0]);
        graph.compute().unwrap();
        assert!(graph.elements[2].series.values.is_empty());
    }

    #[test]
    fn a_refused_daemon_fetch_stops_the_fetch() {
        let mut graph = graph(&["DEF:a=missing.rrd:x:AVERAGE", "DEF:b=other.rrd:x:AVERAGE"]);
        graph.daemon = Some("unix:/nowhere".into());
        let mut calls = Vec::new();
        let mut hook = |request: &DaemonRequest<'_>| {
            calls.push((request.address.clone(), request.file.clone()));
            Err(StoreError::Rrd("fetch refused".into()))
        };
        assert_eq!(
            graph.fetch(&mut hook).unwrap_err().to_string(),
            "fetch refused"
        );
        assert_eq!(calls, [("unix:/nowhere".into(), "missing.rrd".into())]);
        assert!(graph.elements[0].series.values.is_empty());
    }

    #[test]
    fn daemon_fetches_give_the_reply_rows() {
        let mut graph = graph(&[
            "DEF:a=f.rrd:x:AVERAGE",
            "DEF:b=f.rrd:y:AVERAGE",
            "DEF:c=g.rrd:x:MAX:daemon=/other",
            "DEF:d=gone.rrd:x:AVERAGE",
        ]);
        graph.daemon = Some("unix:/d".into());
        graph.allow_missing_ds = true;
        let mut requests = Vec::new();
        let mut hook = |request: &DaemonRequest<'_>| {
            requests.push(format!(
                "{} {} {} {} {} {}",
                request.address.parse_str(),
                request.file.parse_str(),
                request.cf,
                request.start,
                request.end,
                request
                    .ds
                    .iter()
                    .map(|name| name.parse_str())
                    .collect::<Vec<_>>()
                    .join(",")
            ));
            match request.file.parse_str() {
                "gone.rrd" => Err(StoreError::Rrd("rrdcached@unix:/d: gone".into())),
                _ => Ok(DaemonRead::Fetched {
                    start: T - 60,
                    step: 60,
                    columns: request
                        .ds
                        .iter()
                        .map(|ds| (*ds == "x").then(|| vec![-f64::NAN; 6]))
                        .collect(),
                }),
            }
        };
        graph.fetch(&mut hook).unwrap();
        assert_eq!(
            requests,
            [
                // b reuses a's fetch (GR-98): its data source is asked for
                // with a's, and it sends no request of its own.
                format!("unix:/d f.rrd AVERAGE {T} {} x,y", T + 1200),
                format!("/other g.rrd MAX {T} {} x", T + 1200),
                format!("unix:/d gone.rrd AVERAGE {T} {} x", T + 1200),
            ]
        );
        // The 60 s rows are reduced to the 300 s image step, and unknown
        // values read as the graph's own NaN.
        let a = &graph.elements[0].series;
        assert_eq!((a.start, a.step, a.values.len()), (T - 300, 300, 2));
        assert!(a.values.iter().all(|v| v.to_bits() == rrd_nan().to_bits()));
        let c = &graph.elements[2].series;
        assert_eq!((c.start, c.step), (T - 300, 300));
        // -Z: a missing data source and a refused fetch read as unknown.
        assert!(graph.elements[1].series.values.iter().all(|v| v.is_nan()));
        assert!(graph.elements[3].series.values.iter().all(|v| v.is_nan()));
        assert_eq!(graph.pending_error, None);
    }

    #[test]
    fn reduced_rows_keep_the_sample_after_their_end() {
        // rpn.md, PREDICT: rows 381 to 391 of a 300 s archive, as probed.
        let rows = Series {
            start: 1_699_999_800 + 300 * 380,
            step: 300,
            values: (381..=391).map(f64::from).collect(),
            beyond: 0.0,
        };
        let by_two = reduce(rows.clone(), 600, Cf::Average).unwrap();
        assert_eq!(by_two.values.len(), 6);
        assert_eq!(by_two.beyond, 387.0);
        let by_three = reduce(rows.clone(), 900, Cf::Average).unwrap();
        assert_eq!(by_three.values.len(), 4);
        assert_eq!(by_three.beyond, 385.0);
        // Rows that are not combined have nothing after them.
        assert_eq!(reduce(rows, 300, Cf::Average).unwrap().beyond, 0.0);
    }

    #[test]
    fn unaligned_daemon_rows() {
        // GR-115: without reduction the rows keep the given start.
        let rows = Series {
            start: T + 10,
            step: 60,
            values: vec![1.0, 2.0],
            beyond: 0.0,
        };
        let kept = reduce(rows.clone(), 60, Cf::Average).unwrap();
        assert_eq!((kept.start, kept.values), (T + 10, vec![1.0, 2.0]));
        // With reduction the bucket holding the start is unknown, and the
        // buckets run to the given end rounded up.
        let reduced = reduce(rows, 120, Cf::Average).unwrap();
        assert_eq!(reduced.start, T);
        assert!(reduced.values[0].is_nan());
        assert_eq!(reduced.end(), T + 240);
        // Starts at the ends of the time range fail or pass without overflow.
        for start in [i64::MIN + 1, i64::MAX - 1] {
            let rows = Series {
                start,
                step: 60,
                values: vec![1.0; 4],
                beyond: 0.0,
            };
            let _ = reduce(rows.clone(), 60, Cf::Average);
            let _ = reduce(rows, 600, Cf::Average);
        }
    }

    #[test]
    fn an_unreachable_daemon_reads_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = rrd_file(dir.path());
        let mut graph = graph(&[&format!("DEF:a={file}:x:AVERAGE")]);
        graph.daemon = Some("unix:/nowhere".into());
        let mut hook =
            |_: &DaemonRequest<'_>| Ok(DaemonRead::Unreachable(b"Unable to connect".to_vec()));
        graph.fetch(&mut hook).unwrap();
        assert!(!graph.elements[0].series.values.is_empty());
        assert_eq!(
            graph.pending_error.as_deref(),
            Some(&b"Unable to connect"[..])
        );
    }

    #[test]
    fn shifts_truncate_toward_zero_and_replace() {
        let mut graph = graph(&["DEF:a=f.rrd:x:AVERAGE", "SHIFT:a:-450"]);
        graph.elements[0].series = series(T, 300, &[1.0]);
        graph.compute().unwrap();
        assert_eq!(graph.elements[0].series.start, T - 300);
        let mut graph = graph_with_shifts();
        graph.compute().unwrap();
        // The second SHIFT replaces the first instead of adding to it.
        assert_eq!(graph.elements[0].series.start, T + 600);
    }

    fn graph_with_shifts() -> Graph {
        let mut graph = graph(&["DEF:a=f.rrd:x:AVERAGE", "SHIFT:a:-450", "SHIFT:a:700"]);
        graph.elements[0].series = series(T, 300, &[1.0]);
        graph
    }

    fn rrd_file(dir: &std::path::Path) -> String {
        let path = dir.join("f.rrd");
        crate::rrd_binary::create_rrd_file(
            &path,
            T - 3000,
            1,
            &["DS:x:GAUGE:600:U:U".to_owned()],
            &["RRA:AVERAGE:0.5:1:100".to_owned()],
            false,
        )
        .unwrap();
        path.to_str().unwrap().to_owned()
    }

    #[test]
    fn missing_data_sources_and_long_windows() {
        let dir = tempfile::tempdir().unwrap();
        let file = rrd_file(dir.path());
        let missing = format!("DEF:a={file}:nope:AVERAGE");
        let mut strict = graph(&[&missing]);
        assert_eq!(
            strict.fetch(&mut no_daemon).unwrap_err().to_string(),
            format!("No DS called 'nope' in '{file}'")
        );
        // GR-124: with -Z a data source the fetch does not hold reads as
        // unknown values (def-073, -087, -088).
        for elements in [
            vec![missing.clone()],
            vec![
                "DEF:a=missing.rrd:x:AVERAGE".to_owned(),
                "DEF:b=missing.rrd:y:AVERAGE".to_owned(),
            ],
            vec![
                format!("DEF:a={file}:x:AVERAGE"),
                format!("DEF:b={file}:nope:AVERAGE"),
            ],
        ] {
            let elements: Vec<&str> = elements.iter().map(String::as_str).collect();
            let mut lenient = graph(&elements);
            lenient.allow_missing_ds = true;
            lenient.fetch(&mut no_daemon).unwrap();
            let values = &lenient.elements.last().unwrap().series.values;
            assert!(!values.is_empty() && values.iter().all(|value| value.is_nan()));
        }
        // A window of more than 10 million rows is read in full.
        let wide = format!("DEF:a={file}:x:AVERAGE:step=1:end={}", T + 10_000_001);
        let mut wide = graph(&[&wide]);
        wide.fetch(&mut no_daemon).unwrap();
        // Reduced to the image step of 300 s.
        assert_eq!(wide.elements[0].series.values.len(), 33_334);
        // One too long to allocate fails as the reference's fetch does, also
        // with -Z. 2^62 rows of eight bytes do not fit the address space, so
        // the allocation is refused without touching memory on any host.
        let huge = format!("DEF:a={file}:x:AVERAGE:step=1:end={}", T + (1_i64 << 62));
        for allow_missing_ds in [false, true] {
            let mut huge = graph(&[&huge]);
            huge.allow_missing_ds = allow_missing_ds;
            let message = huge.fetch(&mut no_daemon).unwrap_err().to_string();
            assert!(message.contains("malloc fetch data area"), "{message}");
        }
    }

    #[test]
    fn export_rejects_unbounded_coprime_step_row_explosion() {
        let mut g = graph(&[
            "DEF:a=f.rrd:x:AVERAGE:step=21:start=1000000000:end=1000000080",
            "DEF:b=f.rrd:x:AVERAGE:step=22:start=1000000000:end=1000000080",
            "XPORT:a",
            "XPORT:b",
        ]);
        g.end = T + 1_000_000_000;
        g.elements[0].series = series(T, 21, &[1.0, 2.0, 3.0, 4.0]);
        g.elements[1].series = series(T, 22, &[1.0, 2.0, 3.0, 4.0]);
        let err = export(&g, false).unwrap_err().to_string();
        assert!(err.contains("malloc fetch data area"), "{err}");
    }
}
