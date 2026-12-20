//! Holt-Winters archives in `update`: the six archive types learn together,
//! one PDP or run at a time, and a smoothing pass may follow the command
//! (docs/compatibility/holt-winters.md HW-10 to HW-21, and HW-22 to HW-26
//! for other files).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

use super::consolidate::{ArchiveKind, Cf, RowQueue, advance_rows, consolidate_run, next_row};
use super::pdp::Run;
use crate::holt_winters::{MAX_WINDOW_LEN, Role, cdp, param};
use crate::rrd_binary::{RrdArchiveInfo, RrdCdpPrepInfo, RrdInfo, VALUE_LEN, rrd_mul_add, rrd_nan};
use crate::storage::StoreError;

/// One Holt-Winters group of a file, by archive index: a prediction
/// archive, the season archives linked to it, the DEVPREDICT and FAILURES
/// archives that read them, and season archives whose links name no
/// prediction archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Group {
    /// The prediction archive; none in the one group of a file that has
    /// Holt-Winters archives but no prediction archive (HW-26).
    pub prediction: Option<usize>,
    /// The archive the prediction archive's link names, whose words 2 and 3
    /// the prediction uses as its coefficient: the SEASONAL archive, or
    /// another archive of the group (HW-26).
    pub source: Option<usize>,
    pub seasonal: Option<usize>,
    pub dev_seasonal: Option<usize>,
    pub dev_predict: Vec<usize>,
    pub failures: Vec<usize>,
    /// SEASONAL and DEVSEASONAL archives whose links name no prediction
    /// archive (HW-26).
    pub detached: Vec<usize>,
    pub multiplicative: bool,
    /// Whether the prediction archive takes more than one PDP per row; the
    /// group is then updated as HW-22 says.
    pub stretched: bool,
}

impl Group {
    /// The groups of a file, in the order of their prediction archives, or
    /// `None` when its Holt-Winters archives do not form groups Rondi
    /// updates. An empty list means the file has no Holt-Winters archive.
    // Compatibility: every prediction archive starts a group, which reads
    // no other group's archives. Its SEASONAL is the archive its
    // link names when that links back to it; its DEVSEASONAL is the one
    // linking to it. A DEVPREDICT or FAILURES archive belongs to the group
    // holding the archive its link names; in a file with one group it
    // belongs to that group whatever its link names.
    // Provenance: black-box; docs/compatibility/holt-winters.md HW-24.
    // Compatibility: a season archive whose link names no prediction
    // archive is detached: it belongs to the group whose prediction archive
    // names it, or to the only group. A prediction archive may name a
    // detached archive or its own DEVSEASONAL. Rondi refuses the other
    // wrong-type links (a prediction archive naming any other archive, a
    // SEASONAL naming a prediction archive that does not name it back) and
    // links past the last archive.
    // Provenance: black-box; docs/compatibility/holt-winters.md HW-26.
    pub fn find_all(kinds: &[ArchiveKind], archives: &[RrdArchiveInfo]) -> Option<Vec<Group>> {
        let role = |index: usize| match kinds[index] {
            ArchiveKind::HoltWinters(role) => Some(role),
            ArchiveKind::Classic(_) => None,
        };
        let link = |index: usize| Group::dependent(archives, index);
        let is_prediction =
            |index: Option<usize>| matches!(index.and_then(role), Some(Role::Prediction { .. }));
        let is_season =
            |index: usize| matches!(role(index), Some(Role::Seasonal | Role::DevSeasonal));
        // A link past the last archive makes RRDtool read outside the
        // archive definitions; Rondi refuses such a file.
        if (0..kinds.len()).any(|index| role(index).is_some() && link(index).is_none()) {
            return None;
        }
        // The DEVSEASONAL archives linked to each archive.
        let mut deviations: Vec<Vec<usize>> = vec![Vec::new(); kinds.len()];
        for index in 0..kinds.len() {
            if let (Some(Role::DevSeasonal), Some(target)) = (role(index), link(index)) {
                deviations[target].push(index);
            }
        }
        let mut owner: Vec<Option<usize>> = vec![None; kinds.len()];
        let mut groups = Vec::new();
        for (prediction, archive) in archives.iter().enumerate() {
            let Some(Role::Prediction { multiplicative }) = role(prediction) else {
                continue;
            };
            // Besides a season archive, the source may be the prediction
            // archive itself or an archive whose words 2 and 3 no update
            // changes: a classic or DEVPREDICT archive, or a FAILURES archive
            // that checks nothing.
            let source = link(prediction).filter(|&source| {
                is_season(source)
                    || source == prediction
                    || match role(source) {
                        None | Some(Role::DevPredict) => true,
                        Some(Role::Failures) => !is_prediction(link(source).and_then(link)),
                        Some(_) => false,
                    }
            })?;
            let seasonal = (role(source) == Some(Role::Seasonal)
                && link(source) == Some(prediction))
            .then_some(source);
            let dev_seasonal = match deviations[prediction][..] {
                [] => None,
                [index] => Some(index),
                _ => return None,
            };
            let detached = (is_season(source) && !is_prediction(link(source))).then_some(source);
            if is_season(source)
                && seasonal.is_none()
                && detached.is_none()
                && dev_seasonal != Some(source)
            {
                return None;
            }
            for index in [Some(prediction), seasonal, dev_seasonal, detached]
                .into_iter()
                .flatten()
            {
                if owner[index].replace(groups.len()).is_some() {
                    return None;
                }
            }
            groups.push(Group {
                prediction: Some(prediction),
                source: Some(source),
                seasonal,
                dev_seasonal,
                dev_predict: Vec::new(),
                failures: Vec::new(),
                detached: detached.into_iter().collect(),
                multiplicative,
                stretched: archive.pdp_per_row > 1,
            });
        }
        // Compatibility: a file with Holt-Winters archives but no prediction
        // archive (as `tune DELRRA` of the prediction archive leaves it)
        // updates them as one group without a prediction: its season
        // archives are detached and its FAILURES archives check nothing.
        // Provenance: black-box; docs/compatibility/holt-winters.md HW-26.
        if groups.is_empty() {
            let first = (0..kinds.len()).find(|&index| role(index).is_some());
            if let Some(first) = first {
                groups.push(Group {
                    prediction: None,
                    source: None,
                    seasonal: None,
                    dev_seasonal: None,
                    dev_predict: Vec::new(),
                    failures: Vec::new(),
                    detached: Vec::new(),
                    multiplicative: false,
                    stretched: archives[first].pdp_per_row > 1,
                });
            }
        }
        // Archives whose updates read no other group member's words may
        // join any group: a detached season archive, a DEVPREDICT archive
        // linked to a classic or DEVPREDICT archive, and a FAILURES archive
        // that checks nothing.
        let free_group = |index: usize, groups: &[Group]| {
            let stretched = archives[index].pdp_per_row > 1;
            groups
                .iter()
                .position(|group| group.stretched == stretched)
                .or((!groups.is_empty()).then_some(0))
        };
        let mut pending: Vec<usize> = (0..kinds.len())
            .filter(|&index| role(index).is_some() && owner[index].is_none())
            .collect();
        // Each pass places the archives linked to placed ones, so a chain of
        // leaves joins the group at its end.
        loop {
            let mut placed = false;
            for index in std::mem::take(&mut pending) {
                let leaves: fn(&mut Group) -> &mut Vec<usize> = match role(index) {
                    Some(Role::DevPredict) => |group: &mut Group| &mut group.dev_predict,
                    Some(Role::Failures) => |group: &mut Group| &mut group.failures,
                    // A season archive linked to a prediction archive must be
                    // in that archive's group.
                    _ if is_prediction(link(index)) => return None,
                    _ => |group: &mut Group| &mut group.detached,
                };
                let number = match role(index) {
                    // A FAILURES archive checks values against the
                    // prediction archive its link's link names, and
                    // otherwise only stores them (HW-14 and the links rule).
                    Some(Role::Failures) => match link(index).and_then(link) {
                        Some(checked) if is_prediction(Some(checked)) => link(index)
                            .and_then(|target| owner[target])
                            .or(owner[checked]),
                        _ => free_group(index, &groups),
                    },
                    // DEVPREDICT reads words that no update changes in a
                    // classic or DEVPREDICT archive.
                    Some(Role::DevPredict) => match link(index) {
                        Some(target) if matches!(role(target), None | Some(Role::DevPredict)) => {
                            free_group(index, &groups)
                        }
                        target => target.and_then(|target| owner[target]),
                    },
                    _ => free_group(index, &groups),
                };
                match number {
                    Some(number) => {
                        leaves(&mut groups[number]).push(index);
                        owner[index] = Some(number);
                        placed = true;
                    }
                    None => pending.push(index),
                }
            }
            if !placed || pending.is_empty() {
                break;
            }
        }
        // In a file with one group, the rest belong to it whatever their
        // links name.
        let only = (groups.len() == 1).then_some(0);
        for index in pending {
            let number = only?;
            match role(index) {
                Some(Role::DevPredict) => groups[number].dev_predict.push(index),
                Some(Role::Failures) => groups[number].failures.push(index),
                _ => return None,
            }
        }
        for group in &mut groups {
            group.dev_predict.sort_unstable();
            group.failures.sort_unstable();
            group.detached.sort_unstable();
        }
        Some(groups)
    }

    /// The archive that the `dependent_rra_idx` of archive `index` names,
    /// when it is in range.
    // Compatibility: DEVPREDICT and FAILURES read the archive their stored
    // dependent_rra_idx names, whatever its type, not the DEVSEASONAL
    // archive found by type.
    // Provenance: black-box compatibility test (vectors 037 to 046, and
    // hwimp with the DEVPREDICT and FAILURES links patched to every index).
    fn dependent(archives: &[RrdArchiveInfo], index: usize) -> Option<usize> {
        usize::try_from(archives[index].param_u64(param::DEPENDENT))
            .ok()
            .filter(|&dependent| dependent < archives.len())
    }

    /// Every archive of the group.
    pub fn archives(&self) -> impl Iterator<Item = usize> {
        [self.prediction, self.seasonal, self.dev_seasonal]
            .into_iter()
            .flatten()
            .chain(self.dev_predict.iter().copied())
            .chain(self.failures.iter().copied())
            .chain(self.detached.iter().copied())
    }

    /// The SEASONAL and DEVSEASONAL archives linked to the prediction
    /// archive, with whether each is SEASONAL.
    pub fn seasons(&self) -> impl Iterator<Item = (usize, bool)> {
        [(self.seasonal, true), (self.dev_seasonal, false)]
            .into_iter()
            .filter_map(|(index, seasonal)| Some((index?, seasonal)))
    }
}

/// The rows of one season archive that lie inside the file, row-major with
/// one value per DS. A row past them reads as unknown.
#[derive(Debug, Default)]
struct SeasonRows {
    values: Vec<f64>,
    sources: usize,
}

impl SeasonRows {
    fn slot(&self, row: u64, ds: usize) -> Option<usize> {
        usize::try_from(row)
            .ok()?
            .checked_mul(self.sources)?
            .checked_add(ds)
            .filter(|&at| at < self.values.len())
    }

    fn get(&self, row: u64, ds: usize) -> f64 {
        self.slot(row, ds)
            .map_or_else(rrd_nan, |at| self.values[at])
    }

    fn set(&mut self, row: u64, ds: usize, value: f64) {
        if let Some(at) = self.slot(row, ds) {
            self.values[at] = value;
        }
    }

    /// Reads the rows of `archive` that fit in a file of `file_len` bytes,
    /// at most `budget` bytes of them.
    // Compatibility: a damaged row count can place rows past the end of the
    // file; those read as unknown, and writing one fails the update.
    // Provenance: specification (docs/compatibility/update.md UP-38).
    fn load(
        file: &mut File,
        archive: &RrdArchiveInfo,
        sources: usize,
        file_len: u64,
        budget: u64,
    ) -> Result<SeasonRows, StoreError> {
        let row_bytes = (sources * VALUE_LEN) as u64;
        if row_bytes == 0 {
            return Ok(SeasonRows::default());
        }
        let room = file_len.saturating_sub(archive.data_offset);
        let fit = archive.rows.min(room.min(budget) / row_bytes);
        // fit * row_bytes <= budget <= file_len, so the buffer is bounded
        // by the file.
        let mut bytes = vec![0u8; (fit * row_bytes) as usize];
        if fit > 0 {
            file.seek(SeekFrom::Start(archive.data_offset))?;
            file.read_exact(&mut bytes)?;
        }
        let values = bytes
            .as_chunks::<VALUE_LEN>()
            .0
            .iter()
            .map(|chunk| f64::from_le_bytes(*chunk))
            .collect();
        Ok(SeasonRows { values, sources })
    }
}

/// The rows of every SEASONAL and DEVSEASONAL archive, by archive index,
/// kept in step with the rows the update writes.
#[derive(Debug, Default)]
pub(crate) struct Seasons {
    archives: Vec<SeasonRows>,
}

impl Seasons {
    /// Reads the rows of the season archives of `groups`, and no others.
    pub fn load(file: &mut File, info: &RrdInfo, groups: &[Group]) -> Result<Seasons, StoreError> {
        let file_len = file.metadata()?.len();
        // The archives' rows lie apart in a file that is not damaged, so
        // together they hold at most its length; a crafted file whose
        // archives overlap reads its excess rows as unknown.
        let mut budget = file_len;
        let sources = info.data_sources.len();
        let mut archives: Vec<SeasonRows> = info
            .archives
            .iter()
            .map(|_| SeasonRows::default())
            .collect();
        let detached = groups
            .iter()
            .flat_map(|group| group.detached.iter().copied());
        for index in groups
            .iter()
            .flat_map(Group::seasons)
            .map(|(index, _)| index)
            .chain(detached)
        {
            let rows = SeasonRows::load(file, &info.archives[index], sources, file_len, budget)?;
            budget -= (rows.values.len() * VALUE_LEN) as u64;
            archives[index] = rows;
        }
        Ok(Seasons { archives })
    }

    /// The value of DS `ds` in row `row` of season archive `archive`;
    /// unknown for a row outside the file.
    fn get(&self, archive: usize, row: u64, ds: usize) -> f64 {
        self.archives
            .get(archive)
            .map_or_else(rrd_nan, |rows| rows.get(row, ds))
    }

    pub(super) fn set(&mut self, archive: usize, row: u64, ds: usize, value: f64) {
        if let Some(rows) = self.archives.get_mut(archive) {
            rows.set(row, ds, value);
        }
    }
}

/// How the smoothing pass treats one season archive.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Window {
    /// The centred running mean of 2*h* + 1 rows, 1 ≤ *h* < P.
    Half(u64),
    /// The x86_64 treatment of an out-of-range half-width (HW-18a).
    #[cfg_attr(not(target_arch = "x86_64"), allow(dead_code))]
    Rotate,
}

/// The smoothing window of season archive `archive`, when the pass smooths
/// it: 1 ≤ *h* < P, so the window is narrower than 2P + 1, or, on x86_64
/// only, the rotation of HW-18a.
// Compatibility: the window fraction is the stored smoothing_window for a
// version that reads as 4 or more and 0.05 otherwise; h = trunc(f·P / 2).
// Provenance: specification (docs/compatibility/holt-winters.md HW-18).
// Compatibility: a fraction of 2 or more (h ≥ P), NaN or negative occurs
// only in a crafted file; such an archive is left unsmoothed, so the pass
// stays linear in P. RRDtool smooths at 2 and above (hwsm10 patched to 2.0
// and 2.5), so Rondi diverges there; fractions in (1, 2) match it.
// Provenance: specification (docs/compatibility/holt-winters.md HW-18 does
// not cover fractions above 1; Rondi's choice).
// Compatibility: on x86_64 only, f·P / 2 that is NaN or at most −2^63
// rotates the rows instead (HW-18a); other platforms leave them unsmoothed.
// Provenance: black-box compatibility test (vector 205 and the HW-18a
// probes in docs/compatibility/holt-winters.md).
fn window(archive: &RrdArchiveInfo, version: &str) -> Option<Window> {
    let fraction = if crate::rrd_binary::version_number(version.as_bytes()) >= 4 {
        archive.param_f64(param::SMOOTHING_WINDOW)
    } else {
        0.05
    };
    let half = (fraction * archive.rows as f64 / 2.0).trunc();
    if half >= 1.0 && half < archive.rows as f64 {
        return Some(Window::Half(half as u64));
    }
    #[cfg(target_arch = "x86_64")]
    if half.is_nan() || half <= -(2f64.powi(63)) {
        return Some(Window::Rotate);
    }
    None
}

/// The rows of HW-18a: row *i* takes the value of row *i* − *k* (mod P),
/// *k* = 2^63 mod P, except row *k*, which becomes 0.
fn rotated(rows: &[f64], sources: usize, period: usize) -> Vec<f64> {
    let k = ((1u128 << 63) % period as u128) as usize;
    let mut out = vec![0.0; rows.len()];
    for row in (0..period).filter(|&row| row != k) {
        let from = (row + period - k) % period;
        out[row * sources..(row + 1) * sources]
            .copy_from_slice(&rows[from * sources..(from + 1) * sources]);
    }
    out
}

/// The smoothing pass of an `update` command (HW-18): smooths the SEASONAL
/// and DEVSEASONAL rows in `seasons`, moves the SEASONAL mean into the
/// prediction archive's intercept, and queues every smoothed row, one range
/// per row, in `rows_out`. Prints nothing. Called once, after the last
/// argument of a command that succeeded and whose season counters
/// triggered.
// Compatibility: each row becomes the centred circular running mean of
// 2h + 1 rows, summed from rows −h … h for row 0 and then by subtracting
// row i − h − 1 and adding row i + h; the sums read the rows as they were
// before the pass. SEASONAL then has its mean m removed (subtracted, or
// divided for MHWPREDICT) and the intercept gains m (added for both). An
// archive holding an unknown for any DS is left unchanged for every DS.
// Provenance: specification (docs/compatibility/holt-winters.md HW-18).
// Compatibility: the pass is file-wide: once any season archive of any
// group triggers, it runs over every SEASONAL and DEVSEASONAL archive of the
// file, each with its own window and period, and each SEASONAL moves its mean
// into the prediction archive of its own group.
// Provenance: black-box; docs/compatibility/holt-winters.md HW-24.
// Compatibility: a detached SEASONAL archive that the pass would smooth
// (its window smooths and its rows are known) fails the pass with RRDtool's
// message naming the type of the archive its link names; the archives
// before it in the file stay smoothed and the ones after it are not.
// Provenance: black-box; docs/compatibility/holt-winters.md HW-26.
pub(crate) fn smooth(
    groups: &[Group],
    archives: &mut [RrdArchiveInfo],
    seasons: &mut Seasons,
    version: &str,
    rows_out: &mut RowQueue,
) -> Result<(), StoreError> {
    let mut targets: Vec<Smoothed> = Vec::new();
    for group in groups {
        let model = Model {
            multiplicative: group.multiplicative,
        };
        for (index, seasonal) in group.seasons() {
            let mean = group
                .prediction
                .filter(|_| seasonal)
                .map(|prediction| (prediction, model));
            targets.push(Smoothed::Linked { index, mean });
        }
        for &index in &group.detached {
            targets.push(if archives[index].consolidation == "SEASONAL" {
                let linked = Group::dependent(archives, index)
                    .map_or_else(Vec::new, |link| archives[link].raw_consolidation.clone());
                Smoothed::Invalid { index, linked }
            } else {
                Smoothed::Linked { index, mean: None }
            });
        }
    }
    targets.sort_by_key(Smoothed::index);
    for target in &targets {
        if let Some(store) = seasons.archives.get_mut(target.index()) {
            smooth_archive(archives, store, target, version, rows_out)?;
        }
    }
    Ok(())
}

/// The season archive the smoothing pass is on.
enum Smoothed {
    /// A season archive; a SEASONAL one names the prediction archive that
    /// takes its mean, and that archive's model.
    Linked {
        index: usize,
        mean: Option<(usize, Model)>,
    },
    /// A detached SEASONAL archive, with the consolidation function of the
    /// archive its link names.
    Invalid { index: usize, linked: Vec<u8> },
}

impl Smoothed {
    fn index(&self) -> usize {
        match self {
            Smoothed::Linked { index, .. } | Smoothed::Invalid { index, .. } => *index,
        }
    }
}

/// Smooths the rows `store` holds for one season archive, when its window
/// and rows allow it, and queues them in `rows_out`.
fn smooth_archive(
    archives: &mut [RrdArchiveInfo],
    store: &mut SeasonRows,
    target: &Smoothed,
    version: &str,
    rows_out: &mut RowQueue,
) -> Result<(), StoreError> {
    let index = target.index();
    let archive = &archives[index];
    let period = archive.rows;
    let Some(window) = window(archive, version) else {
        return Ok(());
    };
    // Every row must lie in the file and be known.
    let sources = store.sources;
    let complete = sources > 0
        && store.values.len() as u64 == period.saturating_mul(sources as u64)
        && store.values.iter().all(|value| !value.is_nan());
    if !complete {
        return Ok(());
    }
    let mean_to = match target {
        Smoothed::Linked { mean, .. } => *mean,
        Smoothed::Invalid { linked, .. } => {
            return Err(StoreError::rrd_from_bytes(
                [
                    b"apply smoother: SEASONAL rra doesn't have valid dependency: ".as_slice(),
                    linked,
                ]
                .concat(),
            ));
        }
    };
    let period = period as usize;
    let mut smoothed = match window {
        Window::Half(_) => vec![0.0; store.values.len()],
        Window::Rotate => rotated(&store.values, sources, period),
    };
    for ds in 0..sources {
        if let Window::Half(half) = window {
            running_mean(&store.values, &mut smoothed, sources, period, half, ds);
        }
        if let Some((prediction, model)) = mean_to {
            let mean = remove_mean(&mut smoothed, sources, period, ds, model);
            if let Some(prep) = archives[prediction].cdp_prep.get_mut(ds) {
                prep.set_f64(cdp::INTERCEPT, prep.word_f64(cdp::INTERCEPT) + mean);
            }
        }
    }
    store.values = smoothed;
    for (row, values) in store.values.chunks(sources).enumerate() {
        rows_out.push(index, row as u64, 1, values);
    }
    Ok(())
}

/// Fills DS `ds` of `smoothed` with the centred circular running mean of
/// 2`half` + 1 rows of `values`.
fn running_mean(
    values: &[f64],
    smoothed: &mut [f64],
    sources: usize,
    period: usize,
    half: u64,
    ds: usize,
) {
    let at = |row: usize, ds: usize| values[row * sources + ds];
    let half = half as usize;
    let width = (2 * half + 1) as f64;
    // Row −h is row P − (h mod P), and so on, circularly.
    let wrap = |offset: isize| offset.rem_euclid(period as isize) as usize;
    let mut sum = 0.0;
    for offset in -(half as isize)..=half as isize {
        sum += at(wrap(offset), ds);
    }
    smoothed[ds] = sum / width;
    for row in 1..period {
        sum -= at(wrap(row as isize - half as isize - 1), ds);
        sum += at(wrap(row as isize + half as isize), ds);
        smoothed[row * sources + ds] = sum / width;
    }
}

/// Removes the mean of DS `ds` from its rows in `smoothed` and returns it.
fn remove_mean(
    smoothed: &mut [f64],
    sources: usize,
    period: usize,
    ds: usize,
    model: Model,
) -> f64 {
    let mut total = 0.0;
    for row in 0..period {
        total += smoothed[row * sources + ds];
    }
    let mean = total / period as f64;
    for row in 0..period {
        let value = &mut smoothed[row * sources + ds];
        *value = model.remove(*value, mean);
    }
    mean
}

/// `count` rows of the same values, one per DS.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Span {
    pub values: Vec<f64>,
    pub count: u64,
}

/// What one Holt-Winters archive does with a run: the rows it writes after
/// its current row, in order, or (`skipped`) how many rows its current row
/// advances without writing or printing any.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GroupRows {
    pub archive: usize,
    pub spans: Vec<Span>,
    pub skipped: u64,
}

/// *blend*(*w*, *a*, *b*) = *w*·*a* + (1 − *w*)·*b*, fused where the
/// reference build fuses.
// Provenance: specification (docs/compatibility/holt-winters.md HW-10, HW-19).
fn blend(weight: f64, a: f64, b: f64) -> f64 {
    rrd_mul_add(weight, a, (1.0 - weight) * b)
}

/// How the season enters the prediction: added or multiplied.
#[derive(Clone, Copy)]
struct Model {
    multiplicative: bool,
}

impl Model {
    /// *a* ⊖ *b*: the value with the season taken out.
    // Compatibility: a multiplicative divisor that is not above 0 (negative,
    // 0, −0 or unknown) gives an unknown.
    // Provenance: specification (docs/compatibility/holt-winters.md HW-12a).
    fn remove(self, a: f64, b: f64) -> f64 {
        if !self.multiplicative {
            a - b
        } else if b > 0.0 {
            a / b
        } else {
            rrd_nan()
        }
    }

    /// The coefficient that leaves a level unchanged.
    fn identity(self) -> f64 {
        if self.multiplicative { 1.0 } else { 0.0 }
    }

    /// *a* ⊗ *b*: the level with the season put in.
    fn apply(self, a: f64, b: f64) -> f64 {
        if self.multiplicative { a * b } else { a + b }
    }
}

/// The prediction archive's state for one DS (HW-10).
#[derive(Clone, Copy)]
struct Level {
    intercept: f64,
    last_intercept: f64,
    slope: f64,
    last_slope: f64,
    nan_count: u64,
    last_nan_count: u64,
}

impl Level {
    fn read(prep: &RrdCdpPrepInfo) -> Level {
        Level {
            intercept: prep.word_f64(cdp::INTERCEPT),
            last_intercept: prep.word_f64(cdp::LAST_INTERCEPT),
            slope: prep.word_f64(cdp::SLOPE),
            last_slope: prep.word_f64(cdp::LAST_SLOPE),
            nan_count: prep.word_u64(cdp::NAN_COUNT),
            last_nan_count: prep.word_u64(cdp::LAST_NAN_COUNT),
        }
    }

    /// The intercept, slope and NaN count (words 2, 4 and 6).
    fn current(&self) -> (f64, f64, u64) {
        (self.intercept, self.slope, self.nan_count)
    }

    /// The last intercept, slope and NaN count (words 3, 5 and 7).
    fn previous(&self) -> (f64, f64, u64) {
        (self.last_intercept, self.last_slope, self.last_nan_count)
    }

    fn write(&self, prep: &mut RrdCdpPrepInfo) {
        prep.set_f64(cdp::INTERCEPT, self.intercept);
        prep.set_f64(cdp::LAST_INTERCEPT, self.last_intercept);
        prep.set_f64(cdp::SLOPE, self.slope);
        prep.set_f64(cdp::LAST_SLOPE, self.last_slope);
        prep.set_u64(cdp::NAN_COUNT, self.nan_count);
        prep.set_u64(cdp::LAST_NAN_COUNT, self.last_nan_count);
    }
}

/// What one PDP's learning gives the other archives (HW-12).
struct Learned {
    /// The prediction *p* the prediction archive writes.
    written: f64,
    /// The new coefficient *s'*.
    season: f64,
}

/// Learns from the PDP value `x` with the prefetched coefficient `s`.
// Compatibility: an unknown intercept (never set, or made unknown by
// learning) restarts the level from the next known value and blends a known
// coefficient with the new level; an unknown slope freezes the level; a
// missing coefficient (the first season) predicts nothing and keeps the
// level; otherwise the level, slope and coefficient are smoothed, and an
// unknown value projects the trend one step further.
// Provenance: specification (docs/compatibility/holt-winters.md HW-12, HW-19).
fn learn(
    level: &mut Level,
    x: f64,
    s: f64,
    alpha: f64,
    beta: f64,
    gamma: f64,
    model: Model,
) -> Learned {
    level.last_nan_count = level.nan_count;
    if level.intercept.is_nan() {
        level.last_intercept = level.intercept;
        level.last_slope = level.slope;
        if x.is_nan() {
            return Learned {
                written: rrd_nan(),
                season: s,
            };
        }
        level.intercept = x;
        level.last_intercept = x;
        level.slope = 0.0;
        level.last_slope = 0.0;
        level.nan_count = 1;
        level.last_nan_count = 1;
        let deseasoned = model.remove(x, level.intercept);
        return Learned {
            written: rrd_nan(),
            season: if s.is_nan() {
                deseasoned
            } else {
                blend(gamma, deseasoned, s)
            },
        };
    }
    level.last_intercept = level.intercept;
    level.last_slope = level.slope;
    if level.slope.is_nan() {
        return Learned {
            written: rrd_nan(),
            season: if x.is_nan() { s } else { rrd_nan() },
        };
    }
    if s.is_nan() {
        return Learned {
            written: rrd_nan(),
            season: model.remove(x, level.intercept),
        };
    }
    let base = rrd_mul_add(level.nan_count as f64, level.slope, level.intercept);
    let prediction = model.apply(base, s);
    let learned = |season| Learned {
        written: prediction,
        season,
    };
    if x.is_nan() {
        level.nan_count = level.nan_count.wrapping_add(1);
        return learned(s);
    }
    level.intercept = blend(alpha, model.remove(x, s), base);
    level.slope = blend(
        beta,
        level.intercept - level.last_intercept,
        level.last_slope,
    );
    level.nan_count = 1;
    learned(blend(gamma, model.remove(x, level.intercept), s))
}

/// The prediction *p̂* from an intercept, slope and NaN count and the
/// coefficient `s`; `None` when any of the three values is unknown.
// Compatibility: the deviation and the failure check compute the prediction
// from the prediction archive's words, so a level made by this PDP (HW-12
// case 1) predicts x ⊗ s, and an unknown intercept, slope or coefficient
// leaves no prediction.
// Provenance: black-box; docs/compatibility/holt-winters.md HW-12, HW-25.
// Compatibility: with no prediction the deviation is the unknown value
// itself rather than one derived from it; on x86_64 the two differ in sign.
// Provenance: black-box compatibility test (x86_64 probes of hwtune after
// tune --aberrant-reset and with patched intercept, season and deviation
// words).
fn predict((intercept, slope, nan_count): (f64, f64, u64), s: f64, model: Model) -> Option<f64> {
    if intercept.is_nan() || slope.is_nan() || s.is_nan() {
        return None;
    }
    Some(model.apply(rrd_mul_add(nan_count as f64, slope, intercept), s))
}

/// The new deviation from the value `x`, the prediction `p` the deviation
/// uses (`None` when there is none) and the prefetched deviation `d`.
// Provenance: specification (docs/compatibility/holt-winters.md HW-13).
fn deviate(x: f64, p: Option<f64>, d: f64, gamma: f64) -> f64 {
    let Some(p) = p else { return rrd_nan() };
    if x.is_nan() {
        d
    } else if d.is_nan() {
        (x - p).abs()
    } else {
        blend(gamma, (x - p).abs(), d)
    }
}

/// Whether `x` falls outside the band around `p` (a bound itself is inside).
// Compatibility: an unknown value is a violation whenever the deviation is
// known, whether or not there is a prediction.
// Provenance: specification (docs/compatibility/holt-winters.md HW-14, HW-19).
fn violates(x: f64, p: Option<f64>, d: f64, delta_pos: f64, delta_neg: f64) -> bool {
    if d.is_nan() {
        return false;
    }
    let p = p.unwrap_or_else(rrd_nan);
    x.is_nan() || x > rrd_mul_add(delta_pos, d, p) || x < rrd_mul_add(-delta_neg, d, p)
}

/// Shifts `violated` into the failure history of `prep` (newest first, the
/// first `window` bytes of the entry) and returns the FAILURES row value.
// Compatibility: the history is a byte string from byte 0 of the CDP entry,
// so it overlays the accumulator words.
// Provenance: specification (docs/compatibility/holt-winters.md HW-14).
fn record_failure(prep: &mut RrdCdpPrepInfo, window: u64, threshold: u64, violated: bool) -> f64 {
    let window = window.min(MAX_WINDOW_LEN) as usize;
    let mut bytes: Vec<u8> = prep.words.iter().flat_map(|w| w.to_le_bytes()).collect();
    if window > 0 {
        bytes.copy_within(0..window - 1, 1);
        bytes[0] = u8::from(violated);
    }
    let words = bytes.as_chunks::<8>().0;
    for (slot, chunk) in words.iter().enumerate().take(window.div_ceil(8)) {
        prep.set_u64(slot, u64::from_le_bytes(*chunk));
    }
    let ones = bytes[..window].iter().filter(|&&byte| byte == 1).count() as u64;
    if ones >= threshold { 1.0 } else { 0.0 }
}

/// Advances the season counter of a season archive whose current row moves
/// through the `count` rows from `first` on; true when the archive
/// triggers a smoothing pass.
// Compatibility: the counter counts passes through row 0 up to 4; from then
// on the smoothing index triggers. A run follows each row it reaches.
// Provenance: specification (docs/compatibility/holt-winters.md HW-17,
// HW-21).
// Compatibility: the archive has one counter, the first DS's entry; the
// other entries keep their value (vector 058 leaves the second DS at 1).
// Provenance: black-box compatibility test (vector 058, hw2ds).
pub(super) fn count_season(archive: &mut RrdArchiveInfo, first: u64, count: u64) -> bool {
    let rows = archive.rows;
    let smooth_at = archive.param_u64(param::SMOOTH_IDX);
    // At most `rows` positions, all distinct, so each row is reached at
    // most once and the order of row 0 and the smoothing index does not
    // matter.
    let reached = |row: u64| {
        row < rows
            && (count >= rows
                || (u128::from(row) + u128::from(rows) - u128::from(first)) % u128::from(rows)
                    < u128::from(count))
    };
    let Some(prep) = archive.cdp_prep.first_mut() else {
        return false;
    };
    if count == 0 {
        return false;
    }
    let counter = prep.word_u64(cdp::INIT_FLAG);
    if reached(0) && counter < 4 {
        prep.set_u64(cdp::INIT_FLAG, counter + 1);
        true
    } else {
        counter == 4 && reached(smooth_at)
    }
}

/// Stores the value of PDP `pdp` of a run of `len` into words 8 and 9: a
/// lone PDP sets *primary_value*, a pair sets *primary_value* and then
/// *secondary_value*.
// Provenance: specification (docs/compatibility/holt-winters.md HW-15,
// HW-20).
// Compatibility: DEVPREDICT and FAILURES store their pair the same way.
// Provenance: black-box compatibility test (hwimp, a run of two PDPs).
fn store_result(prep: &mut RrdCdpPrepInfo, pdp: u64, len: u64, value: f64) {
    let slot = if len >= 2 && pdp == 1 {
        cdp::SECONDARY
    } else {
        cdp::PRIMARY
    };
    prep.set_f64(slot, value);
}

/// Every archive of `group`, in archive order, with nothing written yet.
fn empty_rows(group: &Group) -> Vec<GroupRows> {
    let mut rows: Vec<GroupRows> = group
        .archives()
        .map(|archive| GroupRows {
            archive,
            spans: Vec::new(),
            skipped: 0,
        })
        .collect();
    rows.sort_by_key(|row| row.archive);
    rows
}

/// The rows of `archive` in `rows`, which [`empty_rows`] sorts by archive.
fn rows_of(rows: &mut [GroupRows], archive: usize) -> Option<&mut GroupRows> {
    let at = rows
        .binary_search_by_key(&archive, |row| row.archive)
        .ok()?;
    rows.get_mut(at)
}

/// Processes a run for every Holt-Winters archive of `group`: updates their
/// CDP state and the season rows, and returns what each archive writes, in
/// archive order. Current rows do not move; the caller writes each
/// archive's rows at its place. `triggered` is set when a season counter
/// reaches a smoothing point.
pub(crate) fn consolidate_group(
    group: &Group,
    archives: &mut [RrdArchiveInfo],
    seasons: &mut Seasons,
    run: &Run,
    triggered: &mut bool,
) -> Vec<GroupRows> {
    let mut rows = empty_rows(group);
    match run.len {
        0 => {}
        1 | 2 => {
            for pdp in 0..run.len {
                learn_pdp(group, archives, seasons, run, pdp, &mut rows, triggered);
            }
        }
        _ => skip_run(group, archives, seasons, run, &mut rows, triggered),
    }
    rows
}

/// The values each archive of a group writes for one PDP, one list per
/// archive, in DS order.
type PdpValues = Vec<(usize, Vec<f64>)>;

/// Adds `value` to the list of `archive`.
/// `values` is sorted by archive.
fn put(values: &mut PdpValues, archive: usize, value: f64) {
    if let Ok(at) = values.binary_search_by_key(&archive, |(index, _)| *index) {
        values[at].1.push(value);
    }
}

/// The row PDP `pdp` of a run reaches in `archive`: row pdp + 1 after the
/// current one (HW-11).
fn reached_row(archive: &RrdArchiveInfo, pdp: u64) -> u64 {
    advance_rows(archive.current_row, archive.rows, pdp + 1)
}

/// What PDP `pdp` of a run shares across the data sources.
struct PdpStep<'a> {
    group: &'a Group,
    run: &'a Run,
    pdp: u64,
    lone: bool,
    model: Model,
    seasonal_row: Option<u64>,
    deviation_row: Option<u64>,
    alpha: f64,
    beta: f64,
    gamma: f64,
    gamma_dev: f64,
    /// The archive each DEVPREDICT archive's link names.
    dev_predict: Vec<(usize, Option<usize>)>,
    failures: Vec<FailureCheck>,
}

/// One FAILURES archive's parameters and the archive its link names.
struct FailureCheck {
    index: usize,
    source: Option<usize>,
    delta_pos: f64,
    delta_neg: f64,
    window: u64,
    threshold: u64,
}

impl<'a> PdpStep<'a> {
    /// The row of archive `index` this PDP reaches.
    fn reached(&self, archives: &[RrdArchiveInfo], index: usize) -> u64 {
        reached_row(&archives[index], self.pdp)
    }

    fn new(group: &'a Group, archives: &[RrdArchiveInfo], run: &'a Run, pdp: u64) -> PdpStep<'a> {
        let reached = |index: Option<usize>| index.map(|index| reached_row(&archives[index], pdp));
        let param = |index: Option<usize>, slot: usize| {
            index.map_or_else(rrd_nan, |index| archives[index].param_f64(slot))
        };
        PdpStep {
            group,
            run,
            pdp,
            lone: run.len == 1,
            model: Model {
                multiplicative: group.multiplicative,
            },
            seasonal_row: reached(group.seasonal),
            deviation_row: reached(group.dev_seasonal),
            alpha: param(group.prediction, param::ALPHA),
            beta: param(group.prediction, param::BETA),
            gamma: param(group.seasonal, param::GAMMA),
            gamma_dev: param(group.dev_seasonal, param::GAMMA),
            dev_predict: group
                .dev_predict
                .iter()
                .map(|&index| (index, Group::dependent(archives, index)))
                .collect(),
            failures: group
                .failures
                .iter()
                .map(|&index| {
                    let archive = &archives[index];
                    FailureCheck {
                        index,
                        source: Group::dependent(archives, index),
                        delta_pos: archive.param_f64(param::DELTA_POS),
                        delta_neg: archive.param_f64(param::DELTA_NEG),
                        window: archive.param_u64(param::WINDOW_LEN),
                        threshold: archive.param_u64(param::THRESHOLD),
                    }
                })
                .collect(),
        }
    }
}

/// PDP `pdp` (0 or 1) of a run of one or two PDPs of `run.values`.
// Compatibility: a lone PDP writes the season rows and prefetches the row
// after the one written; a pair writes no season row, keeps each new
// coefficient and deviation only in words 8 and 9, and prefetches two rows
// ahead.
// Provenance: specification (docs/compatibility/holt-winters.md HW-11 to
// HW-17, HW-20).
fn learn_pdp(
    group: &Group,
    archives: &mut [RrdArchiveInfo],
    seasons: &mut Seasons,
    run: &Run,
    pdp: u64,
    rows: &mut [GroupRows],
    triggered: &mut bool,
) {
    let step = PdpStep::new(group, archives, run, pdp);
    let mut values: PdpValues = group
        .archives()
        .map(|index| (index, Vec::with_capacity(run.values.len())))
        .collect();
    values.sort_unstable_by_key(|(index, _)| *index);

    for (ds, &x) in run.values.iter().enumerate() {
        learn_source(&step, archives, seasons, &mut values, ds, x);
    }

    let detached = group
        .detached
        .iter()
        .map(|&index| (Some(index), Some(step.reached(archives, index))))
        .collect::<Vec<_>>();
    for (index, row) in [
        (group.seasonal, step.seasonal_row),
        (group.dev_seasonal, step.deviation_row),
    ]
    .into_iter()
    .chain(detached)
    {
        if let (Some(index), Some(row)) = (index, row) {
            *triggered |= count_season(&mut archives[index], row, 1);
            if let (false, Some(rows)) = (step.lone, rows_of(rows, index)) {
                rows.skipped += 1;
            }
        }
    }
    for (index, values) in values {
        if values.is_empty() {
            continue;
        }
        if let Some(rows) = rows_of(rows, index) {
            rows.spans.push(Span { values, count: 1 });
        }
    }
}

/// Learns the PDP value `x` of DS `ds` in every archive of the group.
fn learn_source(
    step: &PdpStep<'_>,
    archives: &mut [RrdArchiveInfo],
    seasons: &mut Seasons,
    values: &mut PdpValues,
    ds: usize,
    x: f64,
) {
    let group = step.group;
    let coefficient = |index: Option<usize>| {
        index
            .and_then(|index| archives[index].cdp_prep.get(ds))
            .map_or_else(rrd_nan, |prep| prep.word_f64(cdp::SEASONAL))
    };
    let (s, d) = (coefficient(group.seasonal), coefficient(group.dev_seasonal));
    // Words 2 and 3 of the archive each DEVPREDICT and FAILURES link names,
    // before this PDP changes them (HW-25).
    let dev_predict_sources: Vec<[f64; 2]> = step
        .dev_predict
        .iter()
        .map(|&(_, source)| season_words(archives, source, ds))
        .collect();
    let failure_sources: Vec<[f64; 2]> = step
        .failures
        .iter()
        .map(|check| season_words(archives, check.source, ds))
        .collect();
    let turn = match (group.prediction, group.source) {
        (Some(prediction), Some(source)) => {
            learn_prediction(step, archives, values, ds, x, prediction, source)
        }
        _ => None,
    };
    let seen_by = |reader: usize| turn.as_ref().and_then(|turn| turn.seen_by(reader));
    let season = turn.as_ref().map_or_else(rrd_nan, |turn| turn.season);
    let deviation = group.dev_seasonal.map_or_else(rrd_nan, |index| {
        deviate(x, seen_by(index), d, step.gamma_dev)
    });
    let season_writes = [
        SeasonWrite {
            index: group.seasonal,
            row: step.seasonal_row,
            value: season,
            used: s,
        },
        SeasonWrite {
            index: group.dev_seasonal,
            row: step.deviation_row,
            value: deviation,
            used: d,
        },
    ];
    for write in &season_writes {
        carry_season(step, archives, seasons, write, ds, values);
    }
    carry_detached(step, archives, seasons, values, ds, x);
    // The DEVPREDICT and FAILURES archives take their turns in file order,
    // so a DEVPREDICT linked to an earlier FAILURES archive reads the
    // history this PDP left (HW-25).
    let mut dev_predict = step.dev_predict.iter().zip(dev_predict_sources).peekable();
    let mut failures = step.failures.iter().zip(failure_sources).peekable();
    loop {
        let next_failure = failures.peek().map(|(check, _)| check.index);
        match dev_predict.peek() {
            Some(&(&(index, _), _)) if next_failure.is_none_or(|failure| index < failure) => {
                if let Some((&(index, source), before)) = dev_predict.next() {
                    carry_dev_predict(step, archives, values, ds, (index, source), before);
                }
            }
            _ => {
                let Some((check, before)) = failures.next() else {
                    break;
                };
                let seen = Seen {
                    x,
                    prediction: seen_by(check.index),
                    source_before: before,
                };
                carry_failures(step, check, archives, values, ds, &seen);
            }
        }
    }
}

/// What the prediction archive's update for one PDP and DS leaves for the
/// archives that read it.
struct PredictionTurn {
    prediction: usize,
    source: usize,
    /// Words 2 and 3 of `source` before this PDP.
    words: [f64; 2],
    /// Whether `source` is the group's SEASONAL or DEVSEASONAL archive.
    linked: bool,
    before: Level,
    after: Level,
    /// The SEASONAL archive's new coefficient.
    season: f64,
    model: Model,
}

impl PredictionTurn {
    /// The prediction archive `reader` sees at its own turn in file order
    /// (HW-25).
    fn seen_by(&self, reader: usize) -> Option<f64> {
        // Compatibility: the prediction uses word 2 or 3 of the archive the
        // prediction archive's link names as the coefficient, as it stands
        // at the reader's turn: word 3 of an archive before the reader in
        // the file, else word 2. A linked season archive's word 3 is then
        // the word 2 it had; any other archive keeps both words, but a
        // prediction archive linked to itself has changed its own for the
        // readers after it.
        // Provenance: black-box; docs/compatibility/holt-winters.md HW-26.
        let coefficient = if self.source == self.prediction && reader > self.prediction {
            self.after.last_intercept
        } else if self.source < reader && !self.linked {
            self.words[1]
        } else {
            self.words[0]
        };
        let level = if reader < self.prediction {
            self.before.current()
        } else {
            self.after.previous()
        };
        predict(level, coefficient, self.model)
    }
}

/// Updates the prediction archive for the PDP value `x` of DS `ds`, with
/// the coefficient from `source`.
fn learn_prediction(
    step: &PdpStep<'_>,
    archives: &mut [RrdArchiveInfo],
    values: &mut PdpValues,
    ds: usize,
    x: f64,
    prediction: usize,
    source: usize,
) -> Option<PredictionTurn> {
    let group = step.group;
    // The prediction archive reads its source at its own turn (see
    // PredictionTurn::seen_by).
    let words = season_words(archives, Some(source), ds);
    let linked = [group.seasonal, group.dev_seasonal].contains(&Some(source));
    let s_used = if source < prediction && !linked {
        words[1]
    } else {
        words[0]
    };
    let prep = archives[prediction].cdp_prep.get_mut(ds)?;
    let mut level = Level::read(prep);
    let before = level;
    let learned = learn(
        &mut level, x, s_used, step.alpha, step.beta, step.gamma, step.model,
    );
    // Compatibility: a SEASONAL archive that comes before its prediction
    // archive in the file sees the intercept before this PDP; when that is
    // unknown and the value known, the new coefficient is the identity of
    // the model (0, or 1 for MHWPREDICT), unblended.
    // Provenance: black-box; docs/compatibility/holt-winters.md HW-25.
    let season = if group.seasonal.is_some_and(|seasonal| seasonal < prediction)
        && before.intercept.is_nan()
        && !x.is_nan()
    {
        step.model.identity()
    } else {
        learned.season
    };
    level.write(prep);
    store_result(prep, step.pdp, step.run.len, learned.written);
    put(values, prediction, learned.written);

    Some(PredictionTurn {
        prediction,
        source,
        words,
        linked,
        before,
        after: level,
        season,
        model: step.model,
    })
}

/// Words 2 and 3 of DS `ds` of archive `index`; unknown without it.
fn season_words(archives: &[RrdArchiveInfo], index: Option<usize>, ds: usize) -> [f64; 2] {
    index
        .and_then(|index| archives[index].cdp_prep.get(ds))
        .map_or([rrd_nan(); 2], |prep| {
            [
                prep.word_f64(cdp::SEASONAL),
                prep.word_f64(cdp::LAST_SEASONAL),
            ]
        })
}

/// The new coefficient or deviation of one season archive for one DS.
struct SeasonWrite {
    index: Option<usize>,
    /// The row this PDP reaches.
    row: Option<u64>,
    value: f64,
    /// The coefficient or deviation the learning used.
    used: f64,
}

/// Stores a season archive's new value and prefetches its next one for DS
/// `ds`.
fn carry_season(
    step: &PdpStep<'_>,
    archives: &mut [RrdArchiveInfo],
    seasons: &mut Seasons,
    write: &SeasonWrite,
    ds: usize,
    values: &mut PdpValues,
) {
    let (Some(index), Some(row)) = (write.index, write.row) else {
        return;
    };
    let archive = &mut archives[index];
    // A lone PDP writes its row to the season store before the prefetch
    // reads the row after it (HW-15, HW-16); a pair reads two rows
    // ahead and writes no row (HW-20).
    if step.lone {
        seasons.set(index, row, ds, write.value);
        put(values, index, write.value);
    }
    let ahead = seasons.get(index, advance_rows(row, archive.rows, step.run.len), ds);
    if let Some(prep) = archive.cdp_prep.get_mut(ds) {
        prep.set_f64(cdp::LAST_SEASONAL, write.used);
        prep.set_f64(cdp::SEASONAL, ahead);
        store_result(prep, step.pdp, step.run.len, write.value);
    }
}

/// Stores the PDP value `x` of DS `ds` in each detached season archive.
// Compatibility: a season archive whose link names no prediction archive
// stores the PDP value as its row (a lone PDP) and in words 8 and 9, and
// keeps words 2 and 3: it prefetches nothing.
// Provenance: black-box; docs/compatibility/holt-winters.md HW-26.
fn carry_detached(
    step: &PdpStep<'_>,
    archives: &mut [RrdArchiveInfo],
    seasons: &mut Seasons,
    values: &mut PdpValues,
    ds: usize,
    x: f64,
) {
    for &index in &step.group.detached {
        if step.lone {
            seasons.set(index, step.reached(archives, index), ds, x);
            put(values, index, x);
        }
        if let Some(prep) = archives[index].cdp_prep.get_mut(ds) {
            store_result(prep, step.pdp, step.run.len, x);
        }
    }
}

// Compatibility: DEVPREDICT writes word 3 of the archive its link
// names, after this PDP's prediction and season updates: the
// deviation used when that is DEVSEASONAL, the coefficient used for
// SEASONAL, the last intercept for the prediction archive, and the
// stored word otherwise (0 in vectors 037 to 046).
// Provenance: black-box compatibility test (vectors 037 to 046;
// hwimp with the DEVPREDICT link patched to each archive).
// Compatibility: that holds when the linked archive comes before
// DEVPREDICT in the file (or is DEVPREDICT itself); when it comes after,
// DEVPREDICT writes its word 2 as it stood before this PDP (`before`):
// the same deviation or coefficient, but
// the intercept for a prediction archive.
// Provenance: black-box; docs/compatibility/holt-winters.md HW-25.
fn carry_dev_predict(
    step: &PdpStep<'_>,
    archives: &mut [RrdArchiveInfo],
    values: &mut PdpValues,
    ds: usize,
    (index, source): (usize, Option<usize>),
    before: [f64; 2],
) {
    let used = match source {
        Some(source) if source > index => before[0],
        _ => season_words(archives, source, ds)[1],
    };
    if let Some(prep) = archives[index].cdp_prep.get_mut(ds) {
        store_result(prep, step.pdp, step.run.len, used);
        put(values, index, used);
    }
}

/// What one FAILURES archive sees of a PDP at its turn.
struct Seen {
    x: f64,
    /// The prediction, from the prediction archive's words (HW-25).
    prediction: Option<f64>,
    /// Words 2 and 3 of the linked archive before this PDP.
    source_before: [f64; 2],
}

// Compatibility: FAILURES checks the value against the prediction
// only when the archive its link names itself links to the
// prediction archive; the deviation is that archive's word 3 after
// this PDP's updates (DEVSEASONAL's deviation used, SEASONAL's
// coefficient used, a DEVPREDICT's stored word). Otherwise it stores
// the PDP value and keeps its history.
// Provenance: black-box compatibility test (vectors 037 to 046;
// hwimp, hwfail and hwsw0 with the DEVPREDICT and FAILURES links
// patched to each archive).
// Compatibility: the archives take their turn in file order, so FAILURES
// sees the linked archive's words as they stand at its own turn, and reads
// word 3 when the SEASONAL archive (or the archive the prediction archive's
// link names) comes before FAILURES in the file and word 2 when it comes
// after.
// Provenance: black-box; docs/compatibility/holt-winters.md HW-25.
fn carry_failures(
    step: &PdpStep<'_>,
    check: &FailureCheck,
    archives: &mut [RrdArchiveInfo],
    values: &mut PdpValues,
    ds: usize,
    seen: &Seen,
) {
    let index = check.index;
    // The season archive the prediction archive's link names decides, which
    // is the SEASONAL archive in a group with valid links (HW-26).
    let word = usize::from(step.group.source.is_some_and(|source| source < index));
    let band = check
        .source
        .filter(|&source| {
            step.group.prediction.is_some()
                && Group::dependent(archives, source) == step.group.prediction
        })
        .map(|source| {
            let words = if source > index {
                seen.source_before
            } else {
                season_words(archives, Some(source), ds)
            };
            words[word]
        });
    if let Some(prep) = archives[index].cdp_prep.get_mut(ds) {
        let flag = match band {
            Some(d) => {
                let violated =
                    violates(seen.x, seen.prediction, d, check.delta_pos, check.delta_neg);
                record_failure(prep, check.window, check.threshold, violated)
            }
            None => seen.x,
        };
        store_result(prep, step.pdp, step.run.len, flag);
        put(values, index, flag);
    }
}

/// A run of three or more PDPs, whose value is ignored.
// Compatibility: each archive moves min(m, rows) rows: unknown prediction
// and DEVPREDICT rows, 0 in FAILURES, the season archives' rows unchanged;
// the level and slope stay, the NaN counts grow by m and m − 1, the
// failure history clears, and the season archives prefetch rows r0 + m and
// r0 + m + 1.
// Provenance: specification (docs/compatibility/holt-winters.md HW-21).
// Compatibility: the season archives write and print no row for the run;
// DEVPREDICT's words 8 and 9 become unknown and FAILURES' 0, also when
// their links name other archives.
// Provenance: black-box compatibility test (hwimp and hwsw0, runs of three
// and five PDPs).
fn skip_run(
    group: &Group,
    archives: &mut [RrdArchiveInfo],
    seasons: &Seasons,
    run: &Run,
    rows: &mut [GroupRows],
    triggered: &mut bool,
) {
    let len = run.len;
    let sources = run.values.len();
    let written = |archive: &RrdArchiveInfo| len.min(archive.rows);

    if let Some(index) = group.prediction {
        let prediction = &mut archives[index];
        for prep in prediction.cdp_prep.iter_mut().take(sources) {
            prep.set_u64(
                cdp::NAN_COUNT,
                prep.word_u64(cdp::NAN_COUNT).wrapping_add(len),
            );
            prep.set_u64(
                cdp::LAST_NAN_COUNT,
                prep.word_u64(cdp::LAST_NAN_COUNT).wrapping_add(len - 1),
            );
            prep.set_f64(cdp::PRIMARY, rrd_nan());
            prep.set_f64(cdp::SECONDARY, rrd_nan());
        }
        let count = written(prediction);
        if let Some(rows) = rows_of(rows, index) {
            rows.spans.push(Span {
                values: vec![rrd_nan(); sources],
                count,
            });
        }
    }

    // Compatibility: a detached season archive moves through a run as a
    // linked one does.
    // Provenance: black-box; docs/compatibility/holt-winters.md HW-26.
    let detached = group.detached.iter().copied();
    for index in group.seasons().map(|(index, _)| index).chain(detached) {
        let archive = &mut archives[index];
        let (current, period) = (archive.current_row, archive.rows);
        let last = advance_rows(current, period, len);
        let after = next_row(last, period);
        for (ds, prep) in archive.cdp_prep.iter_mut().enumerate().take(sources) {
            prep.set_f64(cdp::LAST_SEASONAL, seasons.get(index, last, ds));
            prep.set_f64(cdp::SEASONAL, seasons.get(index, after, ds));
        }
        let count = written(archive);
        *triggered |= count_season(archive, next_row(current, period), count);
        if let Some(rows) = rows_of(rows, index) {
            rows.skipped = count;
        }
    }

    let leaves = group
        .dev_predict
        .iter()
        .map(|&index| (index, rrd_nan()))
        .chain(group.failures.iter().map(|&index| (index, 0.0)));
    for (index, value) in leaves {
        let archive = &mut archives[index];
        let window = archive.param_u64(param::WINDOW_LEN).min(MAX_WINDOW_LEN) as usize;
        let failures = group.failures.contains(&index);
        for prep in archive.cdp_prep.iter_mut().take(sources) {
            if failures {
                clear_history(prep, window);
            }
            prep.set_f64(cdp::PRIMARY, value);
            prep.set_f64(cdp::SECONDARY, value);
        }
        let count = written(archive);
        if let Some(rows) = rows_of(rows, index) {
            rows.spans.push(Span {
                values: vec![value; sources],
                count,
            });
        }
    }
}

/// Sets the first `window` bytes of the CDP entry, the failure history, to
/// zero.
// Provenance: specification (docs/compatibility/holt-winters.md HW-21).
fn clear_history(prep: &mut RrdCdpPrepInfo, window: usize) {
    let mut bytes: Vec<u8> = prep.words.iter().flat_map(|w| w.to_le_bytes()).collect();
    bytes[..window].fill(0);
    let words = bytes.as_chunks::<8>().0;
    for (slot, chunk) in words.iter().enumerate().take(window.div_ceil(8)) {
        prep.set_u64(slot, u64::from_le_bytes(*chunk));
    }
}

/// Reads one row of `archive` from `file`; values past `file_len` read as
/// unknown (UP-38).
fn read_archive_row(
    file: &mut File,
    archive: &RrdArchiveInfo,
    sources: usize,
    file_len: u64,
    row: u64,
) -> Vec<f64> {
    let row_bytes = (sources * VALUE_LEN) as u64;
    if row_bytes == 0 || row >= archive.rows {
        return vec![rrd_nan(); sources];
    }
    let Some(offset) = row
        .checked_mul(row_bytes)
        .and_then(|offset| archive.data_offset.checked_add(offset))
    else {
        return vec![rrd_nan(); sources];
    };
    let Some(end) = offset.checked_add(row_bytes) else {
        return vec![rrd_nan(); sources];
    };
    if end > file_len {
        return vec![rrd_nan(); sources];
    }
    let mut bytes = vec![0u8; sources * VALUE_LEN];
    if file.seek(SeekFrom::Start(offset)).is_err() || file.read_exact(&mut bytes).is_err() {
        return vec![rrd_nan(); sources];
    }
    bytes
        .as_chunks::<VALUE_LEN>()
        .0
        .iter()
        .map(|chunk| f64::from_le_bytes(*chunk))
        .collect()
}

/// Applies Phase-1 CDP updates to one Holt-Winters archive that precedes an
/// unknown consolidation function, without writing rows or changing its
/// current row.
// Compatibility: RRDtool updates CDP state archive by archive before checking
// later consolidation function names, while coupled Holt-Winters row writes
// and 1- or 2-PDP learning run only in the second pass after all names pass.
// Provenance: black-box; docs/compatibility/update.md UP-41,
// docs/compatibility/holt-winters.md HW-21, HW-22.
pub(crate) fn update_cdp_before_unknown_cf(
    file: &mut File,
    file_len: u64,
    index: usize,
    archive: &mut RrdArchiveInfo,
    role: Role,
    run: &Run,
    step: u64,
) {
    if archive.pdp_per_row > 1 {
        let current_row = archive.current_row;
        let first = next_row(current_row, archive.rows);
        let mut discarded = RowQueue::default();
        let _ = consolidate_run(
            index,
            archive,
            ArchiveKind::Classic(Cf::Last),
            run,
            step,
            false,
            u64::MAX,
            &mut discarded,
            None,
        );
        archive.current_row = current_row;
        if matches!(role, Role::Seasonal | Role::DevSeasonal) && archive.rows > 0 {
            let _ = count_season(archive, first, run.len.min(archive.rows));
        }
        return;
    }
    if run.len <= 1 {
        return;
    }
    if run.len == 2 {
        if matches!(role, Role::Seasonal | Role::DevSeasonal) && archive.rows > 0 {
            let first = next_row(archive.current_row, archive.rows);
            let _ = count_season(archive, first, run.len.min(archive.rows));
        }
        return;
    }
    let len = run.len;
    let sources = run.values.len();
    match role {
        Role::Prediction { .. } => {
            for prep in archive.cdp_prep.iter_mut().take(sources) {
                prep.set_u64(
                    cdp::NAN_COUNT,
                    prep.word_u64(cdp::NAN_COUNT).wrapping_add(len),
                );
                prep.set_u64(
                    cdp::LAST_NAN_COUNT,
                    prep.word_u64(cdp::LAST_NAN_COUNT).wrapping_add(len - 1),
                );
                prep.set_f64(cdp::PRIMARY, rrd_nan());
                prep.set_f64(cdp::SECONDARY, rrd_nan());
            }
        }
        Role::Seasonal | Role::DevSeasonal => {
            if archive.rows == 0 {
                return;
            }
            let (current, period) = (archive.current_row, archive.rows);
            let last = advance_rows(current, period, len);
            let after = next_row(last, period);
            let last_values = read_archive_row(file, archive, sources, file_len, last);
            let after_values = read_archive_row(file, archive, sources, file_len, after);
            for (ds, prep) in archive.cdp_prep.iter_mut().enumerate().take(sources) {
                prep.set_f64(cdp::LAST_SEASONAL, last_values[ds]);
                prep.set_f64(cdp::SEASONAL, after_values[ds]);
            }
            let _ = count_season(archive, next_row(current, period), len.min(period));
        }
        Role::DevPredict => {
            for prep in archive.cdp_prep.iter_mut().take(sources) {
                prep.set_f64(cdp::PRIMARY, rrd_nan());
                prep.set_f64(cdp::SECONDARY, rrd_nan());
            }
        }
        Role::Failures => {
            let window = archive.param_u64(param::WINDOW_LEN).min(MAX_WINDOW_LEN) as usize;
            for prep in archive.cdp_prep.iter_mut().take(sources) {
                clear_history(prep, window);
                prep.set_f64(cdp::PRIMARY, 0.0);
                prep.set_f64(cdp::SECONDARY, 0.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::consolidate::{RowQueue, consolidate_all};
    use crate::update::{RrdUpdateSummary, update_rrd_text};
    use std::path::{Path, PathBuf};

    const STEP: u64 = 10;

    fn cdp_entry(sets: &[(usize, u64)]) -> RrdCdpPrepInfo {
        let mut prep = RrdCdpPrepInfo {
            value: rrd_nan(),
            unknown_datapoints: 0,
            primary_value: rrd_nan(),
            secondary_value: rrd_nan(),
            words: [0; 10],
        };
        prep.set_f64(0, rrd_nan());
        prep.set_f64(cdp::PRIMARY, rrd_nan());
        prep.set_f64(cdp::SECONDARY, rrd_nan());
        for &(slot, word) in sets {
            prep.set_u64(slot, word);
        }
        prep
    }

    fn archive(
        cf: &str,
        rows: u64,
        current_row: u64,
        params: &[(usize, u64)],
        prep: RrdCdpPrepInfo,
    ) -> RrdArchiveInfo {
        let mut param_words = [0u64; 10];
        for &(slot, word) in params {
            param_words[slot] = word;
        }
        RrdArchiveInfo {
            consolidation: cf.to_owned(),
            raw_consolidation: cf.as_bytes().to_vec(),
            rows,
            pdp_per_row: 1,
            xff: 0.0,
            param_words,
            current_row,
            cdp_prep: vec![prep],
            data_offset: 0,
        }
    }

    fn f(value: f64) -> u64 {
        value.to_bits()
    }

    fn kinds(archives: &[RrdArchiveInfo]) -> Vec<ArchiveKind> {
        archives
            .iter()
            .map(|a| ArchiveKind::from_raw(&a.raw_consolidation).unwrap())
            .collect()
    }

    /// An additive group with P = 4 and every weight 0.5, in archives 0 to 4,
    /// each linked to the archive its type depends on.
    fn additive_group() -> Vec<RrdArchiveInfo> {
        vec![
            archive(
                "HWPREDICT",
                8,
                0,
                &[
                    (param::ALPHA, f(0.5)),
                    (param::BETA, f(0.5)),
                    (param::DEPENDENT, 1),
                ],
                cdp_entry(&[
                    (cdp::INTERCEPT, f(10.0)),
                    (cdp::LAST_INTERCEPT, f(9.0)),
                    (cdp::SLOPE, f(1.0)),
                    (cdp::LAST_SLOPE, f(0.5)),
                    (cdp::NAN_COUNT, 1),
                    (cdp::LAST_NAN_COUNT, 1),
                ]),
            ),
            archive(
                "SEASONAL",
                4,
                0,
                &[(param::GAMMA, f(0.5)), (param::SMOOTH_IDX, 2)],
                cdp_entry(&[
                    (cdp::SEASONAL, f(2.0)),
                    (cdp::LAST_SEASONAL, f(1.5)),
                    (cdp::INIT_FLAG, 1),
                ]),
            ),
            archive(
                "DEVSEASONAL",
                4,
                0,
                &[(param::GAMMA, f(0.5)), (param::SMOOTH_IDX, 2)],
                cdp_entry(&[
                    (cdp::SEASONAL, f(1.0)),
                    (cdp::LAST_SEASONAL, f(0.25)),
                    (cdp::INIT_FLAG, 1),
                ]),
            ),
            archive("DEVPREDICT", 8, 0, &[(param::DEPENDENT, 2)], cdp_entry(&[])),
            archive(
                "FAILURES",
                8,
                0,
                &[
                    (param::DELTA_POS, f(2.0)),
                    (param::DELTA_NEG, f(2.0)),
                    (param::WINDOW_LEN, 9),
                    (param::THRESHOLD, 7),
                    (param::DEPENDENT, 2),
                ],
                cdp_entry(&[(0, 0)]),
            ),
        ]
    }

    /// Season rows for SEASONAL archive 1 and DEVSEASONAL archive 2.
    fn seasons(seasonal: &[f64], deviation: &[f64]) -> Seasons {
        seasons_at(&[(1, seasonal), (2, deviation)])
    }

    /// One-source season rows for the given archives.
    fn seasons_at(stores: &[(usize, &[f64])]) -> Seasons {
        let mut archives: Vec<SeasonRows> = Vec::new();
        for &(index, values) in stores {
            archives.resize_with(archives.len().max(index + 1), SeasonRows::default);
            archives[index] = SeasonRows {
                values: values.to_vec(),
                sources: 1,
            };
        }
        Seasons { archives }
    }

    /// The one group of `archives`.
    fn find(archives: &[RrdArchiveInfo]) -> Group {
        let mut groups = Group::find_all(&kinds(archives), archives).unwrap();
        assert_eq!(groups.len(), 1);
        groups.remove(0)
    }

    /// The values of the one row an archive writes for a lone PDP.
    fn lone(rows: &GroupRows) -> Vec<f64> {
        assert_eq!(rows.skipped, 0);
        assert_eq!(rows.spans.len(), 1, "{rows:?}");
        assert_eq!(rows.spans[0].count, 1);
        rows.spans[0].values.clone()
    }

    fn one_pdp(start: i64, value: f64) -> Run {
        Run {
            start,
            len: 1,
            end: start + STEP as i64,
            values: vec![value],
        }
    }

    #[test]
    fn groups_follow_prediction_archives() {
        let group = additive_group();
        let found = find(&group);
        assert_eq!(
            found,
            Group {
                prediction: Some(0),
                source: Some(1),
                seasonal: Some(1),
                dev_seasonal: Some(2),
                dev_predict: vec![3],
                failures: vec![4],
                detached: Vec::new(),
                multiplicative: false,
                stretched: false,
            }
        );
        // Without the prediction archive, as `tune DELRRA` of it leaves the
        // group (HW-26), the rest form one group without a prediction: both
        // season archives are detached.
        let rest = &group[1..];
        assert_eq!(
            find(rest),
            Group {
                prediction: None,
                source: None,
                seasonal: None,
                dev_seasonal: None,
                dev_predict: vec![2],
                failures: vec![3],
                detached: vec![0, 1],
                multiplicative: false,
                stretched: false,
            }
        );
        // A SEASONAL archive that no prediction archive links to.
        let mut twice = group.clone();
        twice.push(group[1].clone());
        assert_eq!(Group::find_all(&kinds(&twice), &twice), None);
        // Extra DEVPREDICT and FAILURES archives join the group.
        let mut leaves = group.clone();
        leaves.push(group[3].clone());
        leaves.push(group[4].clone());
        let found = find(&leaves);
        assert_eq!(
            (found.dev_predict, found.failures),
            (vec![3, 5], vec![4, 6])
        );
    }

    #[test]
    fn groups_follow_their_links() {
        // HW-24: two groups, the second's links shifted past the first.
        let mut archives = additive_group();
        let mut second = multiplicative_group();
        for archive in &mut second {
            archive.param_words[param::DEPENDENT] += 5;
        }
        archives.extend(second);
        let groups = Group::find_all(&kinds(&archives), &archives).unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[1].prediction, Some(5));
        assert_eq!(groups[1].dev_predict, vec![8]);
        assert_eq!(groups[1].failures, vec![9]);
        assert!(groups[1].multiplicative);
        // A leaf whose link names no archive has no group when there are
        // several.
        archives[9].param_words[param::DEPENDENT] = 20;
        assert_eq!(Group::find_all(&kinds(&archives), &archives), None);
    }

    /// The group with its links as `tune DELRRA` leaves them when it
    /// deletes one archive before it: each names the archive after the one
    /// it named.
    fn shifted_group() -> Vec<RrdArchiveInfo> {
        let mut archives = additive_group();
        for archive in &mut archives {
            archive.param_words[param::DEPENDENT] += 1;
        }
        archives
    }

    #[test]
    fn season_archives_linked_elsewhere_are_detached() {
        // HW-26: the prediction archive names DEVSEASONAL, SEASONAL names
        // itself and DEVSEASONAL names SEASONAL.
        let group = find(&shifted_group());
        assert_eq!(
            (group.source, group.seasonal, group.dev_seasonal),
            (Some(2), None, None)
        );
        assert_eq!(group.detached, vec![1, 2]);
        assert_eq!((group.dev_predict, group.failures), (vec![3], vec![4]));
        // A SEASONAL archive naming a prediction archive that names another
        // archive is refused.
        let mut archives = additive_group();
        archives[0].param_words[param::DEPENDENT] = 2;
        assert_eq!(Group::find_all(&kinds(&archives), &archives), None);
        // So is a link past the last archive.
        let mut archives = additive_group();
        archives[3].param_words[param::DEPENDENT] = 5;
        assert_eq!(Group::find_all(&kinds(&archives), &archives), None);
    }

    #[test]
    fn detached_season_archives_store_the_value() {
        let mut archives = shifted_group();
        let group = find(&archives);
        let mut rows = seasons(&[7.0, 8.0, 9.0, 10.0], &[5.0, 6.0, 7.0, 8.0]);
        let words = |archives: &[RrdArchiveInfo], index: usize| {
            season_words(archives, Some(index), 0).map(f64::to_bits)
        };
        let before = (words(&archives, 1), words(&archives, 2));
        let mut triggered = false;
        let written = consolidate_group(
            &group,
            &mut archives,
            &mut rows,
            &one_pdp(1_000_000_000, 14.0),
            &mut triggered,
        );
        assert_eq!(lone(&written[1]), vec![14.0]);
        assert_eq!(lone(&written[2]), vec![14.0]);
        assert_eq!((words(&archives, 1), words(&archives, 2)), before);
        assert_eq!(archives[1].cdp_prep[0].primary_value, 14.0);
    }

    #[test]
    fn detached_seasonal_fails_the_smoothing_pass() {
        let mut archives = shifted_group();
        archives[1].param_words[param::SMOOTHING_WINDOW] = 1.0f64.to_bits();
        let group = find(&archives);
        let mut rows = seasons(&[7.0, 8.0, 9.0, 10.0], &[5.0, 6.0, 7.0, 8.0]);
        let mut out = RowQueue::default();
        let result = smooth(
            std::slice::from_ref(&group),
            &mut archives,
            &mut rows,
            "0004",
            &mut out,
        );
        match result {
            Err(StoreError::Rrd(message)) => assert_eq!(
                message,
                "apply smoother: SEASONAL rra doesn't have valid dependency: SEASONAL"
            ),
            other => panic!("{other:?}"),
        }
        // With an unknown row the archive is skipped before the check.
        rows.set(1, 0, 0, rrd_nan());
        let result = smooth(
            std::slice::from_ref(&group),
            &mut archives,
            &mut rows,
            "0004",
            &mut RowQueue::default(),
        );
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn single_pdp_learns_like_hw_12() {
        let mut archives = additive_group();
        let group = find(&archives);
        let mut rows = seasons(&[7.0, 8.0, 9.0, 10.0], &[5.0, 6.0, 7.0, 8.0]);
        let mut triggered = false;

        let written = consolidate_group(
            &group,
            &mut archives,
            &mut rows,
            &one_pdp(1_000_000_000, 14.0),
            &mut triggered,
        );

        // base = 10 + 1·1 = 11, p = 11 + 2 = 13; I = blend(0.5, 12, 11),
        // T = blend(0.5, 1.5, 1), s' = blend(0.5, 2.5, 2),
        // d' = blend(0.5, |14 − 13|, 1).
        let values: Vec<(usize, Vec<f64>)> =
            written.iter().map(|row| (row.archive, lone(row))).collect();
        assert_eq!(
            values,
            vec![
                (0, vec![13.0]),
                (1, vec![2.25]),
                (2, vec![1.0]),
                (3, vec![1.0]),
                (4, vec![0.0]),
            ]
        );
        let level = &archives[0].cdp_prep[0];
        assert_eq!(level.word_f64(cdp::INTERCEPT), 11.5);
        assert_eq!(level.word_f64(cdp::LAST_INTERCEPT), 10.0);
        assert_eq!(level.word_f64(cdp::SLOPE), 1.25);
        assert_eq!(level.word_f64(cdp::LAST_SLOPE), 1.0);
        assert_eq!(level.word_u64(cdp::NAN_COUNT), 1);
        assert_eq!(level.word_u64(cdp::LAST_NAN_COUNT), 1);
        assert_eq!(level.primary_value, 13.0);
        assert_eq!(level.word_f64(cdp::PRIMARY), 13.0);
        assert!(level.secondary_value.is_nan());

        // The archives write row 1 (HW-11); the prefetch reads row 2 (HW-16).
        let seasonal = &archives[1].cdp_prep[0];
        assert_eq!(rows.archives[1].get(1, 0), 2.25);
        assert_eq!(seasonal.word_f64(cdp::SEASONAL), 9.0);
        assert_eq!(seasonal.word_f64(cdp::LAST_SEASONAL), 2.0);
        assert_eq!(seasonal.primary_value, 2.25);
        let deviation = &archives[2].cdp_prep[0];
        assert_eq!(rows.archives[2].get(1, 0), 1.0);
        assert_eq!(deviation.word_f64(cdp::SEASONAL), 7.0);
        assert_eq!(deviation.word_f64(cdp::LAST_SEASONAL), 1.0);
        assert_eq!(archives[3].cdp_prep[0].primary_value, 1.0);
        let failures = &archives[4].cdp_prep[0];
        assert_eq!(
            crate::holt_winters::failure_history(failures, 9),
            vec![0; 9]
        );
        assert_eq!(failures.primary_value, 0.0);
        // Row 1 is neither row 0 nor the smoothing index.
        assert!(!triggered);
        assert_eq!(seasonal.word_u64(cdp::INIT_FLAG), 1);
        // Current rows are moved by the writes, not here.
        assert!(archives.iter().all(|archive| archive.current_row == 0));
    }

    #[test]
    fn first_value_starts_the_level_and_season() {
        let mut archives = additive_group();
        archives[0].cdp_prep[0] = cdp_entry(&[
            (cdp::INTERCEPT, f(rrd_nan())),
            (cdp::LAST_INTERCEPT, f(rrd_nan())),
            (cdp::SLOPE, f(rrd_nan())),
            (cdp::LAST_SLOPE, f(rrd_nan())),
            (cdp::NAN_COUNT, 1),
            (cdp::LAST_NAN_COUNT, 1),
        ]);
        for index in [1, 2] {
            archives[index].cdp_prep[0].set_f64(cdp::SEASONAL, rrd_nan());
            archives[index].cdp_prep[0].set_f64(cdp::LAST_SEASONAL, rrd_nan());
        }
        let group = find(&archives);
        let nan = rrd_nan();
        let mut rows = seasons(&[nan; 4], &[nan; 4]);
        let mut triggered = false;
        let written = consolidate_group(
            &group,
            &mut archives,
            &mut rows,
            &one_pdp(1_000_000_000, 14.0),
            &mut triggered,
        );
        let level = &archives[0].cdp_prep[0];
        assert_eq!(level.word_f64(cdp::INTERCEPT), 14.0);
        assert_eq!(level.word_f64(cdp::LAST_INTERCEPT), 14.0);
        assert_eq!(level.word_f64(cdp::SLOPE), 0.0);
        assert_eq!(level.word_f64(cdp::LAST_SLOPE), 0.0);
        assert!(lone(&written[0])[0].is_nan());
        // s' = x − I = 0 for the additive model.
        assert_eq!(lone(&written[1]), vec![0.0]);
        assert!(lone(&written[2])[0].is_nan());
        assert!(lone(&written[3])[0].is_nan());
        assert_eq!(lone(&written[4]), vec![0.0]);
    }

    /// Runs one PDP of value `x` through `archives` with the given rows.
    fn learn_one(
        archives: &mut [RrdArchiveInfo],
        rows: &mut Seasons,
        x: f64,
    ) -> Vec<(usize, Vec<f64>)> {
        let group = find(archives);
        let mut triggered = false;
        consolidate_group(
            &group,
            archives,
            rows,
            &one_pdp(1_000_000_000, x),
            &mut triggered,
        )
        .iter()
        .map(|row| (row.archive, lone(row)))
        .collect()
    }

    fn multiplicative_group() -> Vec<RrdArchiveInfo> {
        let mut archives = additive_group();
        archives[0].consolidation = "MHWPREDICT".into();
        archives[0].raw_consolidation = b"MHWPREDICT".to_vec();
        archives
    }

    #[test]
    fn unknown_intercept_and_season_leave_no_prediction() {
        // HW-12 case 1 with s unknown: there is no p̂, so the deviation is
        // the unknown value itself (its sign shows on x86_64), whether d is
        // known or not.
        for d in [1.0, rrd_nan()] {
            let mut archives = additive_group();
            archives[0].cdp_prep[0].set_f64(cdp::INTERCEPT, rrd_nan());
            archives[1].cdp_prep[0].set_f64(cdp::SEASONAL, rrd_nan());
            archives[2].cdp_prep[0].set_f64(cdp::SEASONAL, d);
            let mut rows = seasons(&[rrd_nan(); 4], &[d; 4]);
            let written = learn_one(&mut archives, &mut rows, 14.0);
            assert_eq!(written[2].1[0].to_bits(), rrd_nan().to_bits(), "d = {d}");
        }
    }

    /// The additive group stored as SEASONAL, DEVSEASONAL, HWPREDICT,
    /// FAILURES, DEVPREDICT, with its links renumbered.
    fn reordered_group() -> Vec<RrdArchiveInfo> {
        let mut group = additive_group();
        let mut archives = vec![
            group[1].clone(),
            group[2].clone(),
            group[0].clone(),
            group.remove(4),
            group.remove(3),
        ];
        for (index, link) in [(0, 2), (1, 2), (2, 0), (3, 1), (4, 1)] {
            archives[index].param_words[param::DEPENDENT] = link;
        }
        archives
    }

    #[test]
    fn archives_before_the_prediction_see_its_old_intercept() {
        // HW-25: with I unknown and x known, SEASONAL before the prediction
        // archive writes the identity coefficient unblended, and
        // DEVSEASONAL and FAILURES before it have no prediction.
        let mut archives = reordered_group();
        let prep = &mut archives[2].cdp_prep[0];
        prep.set_f64(cdp::INTERCEPT, rrd_nan());
        let mut rows = seasons_at(&[(0, &[7.0, 8.0, 9.0, 10.0]), (1, &[5.0, 6.0, 7.0, 8.0])]);
        let written = learn_one(&mut archives, &mut rows, 14.0);
        assert_eq!(written[0], (0, vec![0.0]));
        assert!(written[1].1[0].is_nan());
        assert!(written[2].1[0].is_nan());
        assert_eq!(written[3], (3, vec![0.0]));
        assert_eq!(archives[2].cdp_prep[0].word_f64(cdp::INTERCEPT), 14.0);
    }

    #[test]
    fn failures_read_the_deviation_at_their_turn() {
        // HW-25: FAILURES before DEVSEASONAL, with SEASONAL before it, reads
        // DEVSEASONAL's word 3, the previous PDP's deviation (0.25), so
        // |14 − 13| = 1 exceeds 2 · 0.25 and is a violation; in file order
        // of section 2 the deviation used is 1 and it is not.
        let mut archives = additive_group();
        archives.swap(2, 4);
        for (index, link) in [(0, 1), (1, 0), (2, 4), (3, 4), (4, 0)] {
            archives[index].param_words[param::DEPENDENT] = link;
        }
        let mut rows = seasons_at(&[(1, &[7.0, 8.0, 9.0, 10.0]), (4, &[5.0, 6.0, 7.0, 8.0])]);
        learn_one(&mut archives, &mut rows, 14.0);
        assert_eq!(
            crate::holt_winters::failure_history(&archives[2].cdp_prep[0], 9)[0],
            1
        );
    }

    #[test]
    fn unknown_intercept_restarts_and_blends_the_known_season() {
        // HW-12 case 1 with s = 2 and d = 1 known: I = x, T = 0, p unknown,
        // s' = blend(0.5, 0, 2), and the deviation uses x + s = 16.
        let mut archives = additive_group();
        let prep = &mut archives[0].cdp_prep[0];
        prep.set_f64(cdp::INTERCEPT, rrd_nan());
        prep.set_u64(cdp::NAN_COUNT, 3);
        let mut rows = seasons(&[7.0, 8.0, 9.0, 10.0], &[5.0, 6.0, 7.0, 8.0]);
        let written = learn_one(&mut archives, &mut rows, 14.0);
        assert!(written[0].1[0].is_nan());
        assert_eq!(written[1].1, vec![1.0]);
        assert_eq!(written[2].1, vec![1.5]);
        assert_eq!(written[3].1, vec![1.0]);
        assert_eq!(written[4].1, vec![0.0]);
        let level = &archives[0].cdp_prep[0];
        assert_eq!(level.word_f64(cdp::INTERCEPT), 14.0);
        assert_eq!(level.word_f64(cdp::LAST_INTERCEPT), 14.0);
        assert_eq!(level.word_f64(cdp::SLOPE), 0.0);
        assert_eq!(level.word_f64(cdp::LAST_SLOPE), 0.0);
        assert_eq!(level.word_u64(cdp::NAN_COUNT), 1);
        assert_eq!(level.word_u64(cdp::LAST_NAN_COUNT), 1);

        // An unknown value keeps the level, leaves no prediction for the
        // deviation (d' unknown though d is known) and is a violation.
        let mut archives = additive_group();
        let prep = &mut archives[0].cdp_prep[0];
        prep.set_f64(cdp::INTERCEPT, rrd_nan());
        prep.set_u64(cdp::NAN_COUNT, 3);
        let mut rows = seasons(&[7.0, 8.0, 9.0, 10.0], &[5.0, 6.0, 7.0, 8.0]);
        let written = learn_one(&mut archives, &mut rows, rrd_nan());
        assert!(written[0].1[0].is_nan());
        assert_eq!(written[1].1, vec![2.0]);
        assert!(written[2].1[0].is_nan());
        let level = &archives[0].cdp_prep[0];
        assert!(level.word_f64(cdp::INTERCEPT).is_nan());
        assert!(level.word_f64(cdp::LAST_INTERCEPT).is_nan());
        assert_eq!(level.word_f64(cdp::SLOPE), 1.0);
        assert_eq!(level.word_f64(cdp::LAST_SLOPE), 1.0);
        assert_eq!(level.word_u64(cdp::NAN_COUNT), 3);
        assert_eq!(
            crate::holt_winters::failure_history(&archives[4].cdp_prep[0], 9)[0],
            1
        );
    }

    #[test]
    fn unknown_slope_freezes_the_level() {
        // HW-12 case 2: no prediction, I, T and n unchanged, s' unknown for
        // a known value and s for an unknown one, d' unknown.
        for (x, season) in [(14.0, rrd_nan()), (rrd_nan(), 2.0)] {
            let mut archives = additive_group();
            let prep = &mut archives[0].cdp_prep[0];
            prep.set_f64(cdp::SLOPE, rrd_nan());
            prep.set_u64(cdp::NAN_COUNT, 3);
            let mut rows = seasons(&[7.0, 8.0, 9.0, 10.0], &[5.0, 6.0, 7.0, 8.0]);
            let written = learn_one(&mut archives, &mut rows, x);
            assert!(written[0].1[0].is_nan());
            assert_eq!(written[1].1[0].to_bits(), season.to_bits());
            assert!(written[2].1[0].is_nan());
            let level = &archives[0].cdp_prep[0];
            assert_eq!(level.word_f64(cdp::INTERCEPT), 10.0);
            assert_eq!(level.word_f64(cdp::LAST_INTERCEPT), 10.0);
            assert!(level.word_f64(cdp::SLOPE).is_nan());
            assert!(level.word_f64(cdp::LAST_SLOPE).is_nan());
            assert_eq!(level.word_u64(cdp::NAN_COUNT), 3);
            assert_eq!(level.word_u64(cdp::LAST_NAN_COUNT), 3);
            let violated = u8::from(x.is_nan());
            assert_eq!(
                crate::holt_winters::failure_history(&archives[4].cdp_prep[0], 9)[0],
                violated
            );
        }
    }

    #[test]
    fn multiplicative_division_by_non_positive_is_unknown() {
        // HW-12a: s = −1 makes x ⊖ s unknown, so I, T and s' are unknown;
        // p = (10 + 1) × −1 is still written and used by the deviation.
        let mut archives = multiplicative_group();
        archives[1].cdp_prep[0].set_f64(cdp::SEASONAL, -1.0);
        let mut rows = seasons(&[7.0, 8.0, 9.0, 10.0], &[5.0, 6.0, 7.0, 8.0]);
        let written = learn_one(&mut archives, &mut rows, 14.0);
        assert_eq!(written[0].1, vec![-11.0]);
        assert!(written[1].1[0].is_nan());
        assert_eq!(written[2].1, vec![13.0]);
        let level = &archives[0].cdp_prep[0];
        assert!(level.word_f64(cdp::INTERCEPT).is_nan());
        assert!(level.word_f64(cdp::SLOPE).is_nan());
        assert_eq!(level.word_u64(cdp::NAN_COUNT), 1);

        // A new intercept at or below 0 keeps I and T but not s'.
        let mut archives = multiplicative_group();
        archives[1].cdp_prep[0].set_f64(cdp::SEASONAL, 1.0);
        let mut rows = seasons(&[7.0, 8.0, 9.0, 10.0], &[5.0, 6.0, 7.0, 8.0]);
        let written = learn_one(&mut archives, &mut rows, -11.0);
        // I = blend(0.5, −11, 11) = 0.
        assert_eq!(archives[0].cdp_prep[0].word_f64(cdp::INTERCEPT), 0.0);
        assert!(written[1].1[0].is_nan());

        // A first value below 0 gives an unknown first coefficient.
        let mut archives = multiplicative_group();
        archives[0].cdp_prep[0].set_f64(cdp::INTERCEPT, rrd_nan());
        archives[1].cdp_prep[0].set_f64(cdp::SEASONAL, rrd_nan());
        let nan = rrd_nan();
        let mut rows = seasons(&[nan; 4], &[nan; 4]);
        let written = learn_one(&mut archives, &mut rows, -5.0);
        assert_eq!(archives[0].cdp_prep[0].word_f64(cdp::INTERCEPT), -5.0);
        assert!(written[1].1[0].is_nan());
    }

    #[test]
    fn multiplicative_smoothing_with_mean_not_above_zero_is_unknown() {
        let mut archives = multiplicative_group();
        for index in [1, 2] {
            archives[index].param_words[param::SMOOTHING_WINDOW] = f(0.5);
        }
        let group = find(&archives);
        let mut rows = seasons(&[-1.0, -2.0, -4.0, 1.0], &[3.0, 1.0, 2.0, 6.0]);
        smooth(
            std::slice::from_ref(&group),
            &mut archives,
            &mut rows,
            "0004",
            &mut RowQueue::default(),
        )
        .unwrap();
        assert!(rows.archives[1].values.iter().all(|v| v.is_nan()));
        // The mean −1.5 is still added to the intercept.
        let intercept = archives[0].cdp_prep[0].word_f64(cdp::INTERCEPT);
        assert!(close(&[intercept], &[8.5]), "{intercept}");
    }

    #[test]
    fn season_counter_triggers_at_row_zero() {
        let mut archives = additive_group();
        // The next row of each season archive is row 0. A second DS.
        archives[1].current_row = 3;
        archives[2].current_row = 3;
        for archive in &mut archives {
            let second = archive.cdp_prep[0].clone();
            archive.cdp_prep.push(second);
        }
        let group = find(&archives);
        let mut rows = seasons(&[7.0, 8.0, 9.0, 10.0], &[5.0, 6.0, 7.0, 8.0]);
        for store in &mut rows.archives[1..=2] {
            store.values = store.values.iter().flat_map(|&v| [v, v]).collect();
            store.sources = 2;
        }
        let mut triggered = false;
        consolidate_group(
            &group,
            &mut archives,
            &mut rows,
            &Run {
                values: vec![14.0, 14.0],
                ..one_pdp(1_000_000_000, 14.0)
            },
            &mut triggered,
        );
        assert!(triggered);
        assert_eq!(archives[1].cdp_prep[0].word_u64(cdp::INIT_FLAG), 2);
        // Only the first DS holds the counter.
        assert_eq!(archives[1].cdp_prep[1].word_u64(cdp::INIT_FLAG), 1);
        assert_eq!(archives[2].cdp_prep[0].word_u64(cdp::INIT_FLAG), 2);
        // The prefetch after row 0 reads row 1.
        assert_eq!(archives[1].cdp_prep[0].word_f64(cdp::SEASONAL), 8.0);
    }

    #[test]
    fn failure_history_shifts_newest_first() {
        let mut archives = additive_group();
        // Far above p + 2·d = 15, a violation.
        let group = find(&archives);
        let mut history = [1u8, 1, 1, 1, 1, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
        history[9] = 1; // outside the window of 9: never counted or moved
        let failures = &mut archives[4].cdp_prep[0];
        failures.set_u64(0, u64::from_le_bytes(history[..8].try_into().unwrap()));
        failures.set_u64(1, u64::from_le_bytes(history[8..].try_into().unwrap()));
        let mut rows = seasons(&[7.0, 8.0, 9.0, 10.0], &[5.0, 6.0, 7.0, 8.0]);
        let mut triggered = false;
        let written = consolidate_group(
            &group,
            &mut archives,
            &mut rows,
            &one_pdp(1_000_000_000, 100.0),
            &mut triggered,
        );
        let failures = &archives[4].cdp_prep[0];
        assert_eq!(
            crate::holt_winters::failure_history(failures, 10),
            vec![1, 1, 1, 1, 1, 1, 1, 0, 0, 1]
        );
        // Seven of the nine bytes are 1.
        assert_eq!(lone(&written[4]), vec![1.0]);
        assert_eq!(failures.value.to_bits(), failures.words[0]);
        assert_eq!(failures.unknown_datapoints, failures.words[1]);
    }

    /// The additive group with P = 5 and both season archives at row 1.
    fn period_five_group() -> (Vec<RrdArchiveInfo>, Seasons) {
        let mut archives = additive_group();
        for index in [1, 2] {
            archives[index].rows = 5;
            archives[index].current_row = 1;
        }
        let rows = seasons(&[7.0, 8.0, 9.0, 10.0, 11.0], &[5.0, 6.0, 7.0, 8.0, 9.0]);
        (archives, rows)
    }

    fn run_of(len: u64, value: f64) -> Run {
        Run {
            start: 1_000_000_000,
            len,
            end: 1_000_000_000 + (len * STEP) as i64,
            values: vec![value],
        }
    }

    #[test]
    fn run_of_two_prefetches_two_ahead() {
        let (mut archives, mut rows) = period_five_group();
        // The newest failure result is 1; two shifts move it to byte 2.
        archives[4].cdp_prep[0].set_u64(0, 1);
        let group = find(&archives);
        let mut triggered = false;
        let written = consolidate_group(
            &group,
            &mut archives,
            &mut rows,
            &run_of(2, 14.0),
            &mut triggered,
        );

        // PDP 1 as in single_pdp_learns_like_hw_12: p = 13, I = 11.5,
        // T = 1.25, s' = 2.25, d' = 1; its prefetch reads row 1 + 1 + 2 = 4.
        // PDP 2: base = 12.75, p = 12.75 + 11, I = blend(0.5, 3, 12.75),
        // T = blend(0.5, I − 11.5, 1.25), s' = blend(0.5, 14 − I, 11).
        let level = &archives[0].cdp_prep[0];
        assert_eq!(level.primary_value, 13.0);
        assert_eq!(level.secondary_value, 23.75);
        assert_eq!(level.word_f64(cdp::INTERCEPT), 7.875);
        assert_eq!(level.word_f64(cdp::LAST_INTERCEPT), 11.5);
        assert_eq!(level.word_f64(cdp::SLOPE), -1.1875);
        let predictions: Vec<f64> = written[0].spans.iter().map(|span| span.values[0]).collect();
        assert_eq!(predictions, vec![13.0, 23.75]);

        let seasonal = &archives[1].cdp_prep[0];
        // After the run slot 2 holds row r0 + 4 = 0 and slot 3 the second
        // PDP's coefficient, row 4.
        assert_eq!(seasonal.word_f64(cdp::SEASONAL), 7.0);
        assert_eq!(seasonal.word_f64(cdp::LAST_SEASONAL), 11.0);
        assert_eq!(seasonal.primary_value, 2.25);
        assert_eq!(seasonal.secondary_value, 8.5625);
        let deviation = &archives[2].cdp_prep[0];
        assert_eq!(deviation.word_f64(cdp::SEASONAL), 5.0);
        assert_eq!(deviation.word_f64(cdp::LAST_SEASONAL), 9.0);
        // The season rows are unchanged and nothing is written to them.
        assert_eq!(rows.archives[1].values, vec![7.0, 8.0, 9.0, 10.0, 11.0]);
        assert_eq!(rows.archives[2].values, vec![5.0, 6.0, 7.0, 8.0, 9.0]);
        for index in [1, 2] {
            assert!(written[index].spans.is_empty());
            assert_eq!(written[index].skipped, 2);
        }
        // DEVPREDICT writes the deviation each PDP used.
        let dev_rows: Vec<f64> = written[3].spans.iter().map(|span| span.values[0]).collect();
        assert_eq!(dev_rows, vec![1.0, 9.0]);
        assert_eq!(archives[3].cdp_prep[0].primary_value, 1.0);
        assert_eq!(archives[3].cdp_prep[0].secondary_value, 9.0);
        let failures = &archives[4].cdp_prep[0];
        assert_eq!(
            crate::holt_winters::failure_history(failures, 9),
            vec![0, 0, 1, 0, 0, 0, 0, 0, 0]
        );
        assert!(!triggered);
    }

    #[test]
    fn run_of_many_ignores_value() {
        let outcome = |value: f64| {
            let (mut archives, mut rows) = period_five_group();
            for archive in &mut archives {
                archive.rows = 5;
            }
            archives[4].cdp_prep[0].set_u64(0, 0x0101_0001_0100_0101);
            archives[4].cdp_prep[0].set_u64(1, 0x01);
            let group = find(&archives);
            let mut triggered = false;
            let written = consolidate_group(
                &group,
                &mut archives,
                &mut rows,
                &run_of(7, value),
                &mut triggered,
            );
            (archives, rows, written, triggered)
        };
        let (archives, rows, written, triggered) = outcome(14.0);
        let (unknown, _, unknown_written, _) = outcome(rrd_nan());
        assert_eq!(format!("{archives:?}"), format!("{unknown:?}"));
        assert_eq!(format!("{written:?}"), format!("{unknown_written:?}"));

        // K = min(7, 5) = 5 rows in every archive.
        let nan_bits = rrd_nan().to_bits();
        for (index, bits) in [(0, nan_bits), (3, nan_bits), (4, 0)] {
            assert_eq!(written[index].spans.len(), 1);
            assert_eq!(written[index].spans[0].count, 5);
            assert_eq!(written[index].spans[0].values[0].to_bits(), bits);
        }
        for index in [1, 2] {
            assert!(written[index].spans.is_empty());
            assert_eq!(written[index].skipped, 5);
        }
        let level = &archives[0].cdp_prep[0];
        assert_eq!(level.word_f64(cdp::INTERCEPT), 10.0);
        assert_eq!(level.word_f64(cdp::LAST_INTERCEPT), 9.0);
        assert_eq!(level.word_f64(cdp::SLOPE), 1.0);
        assert_eq!(level.word_f64(cdp::LAST_SLOPE), 0.5);
        assert_eq!(level.word_u64(cdp::NAN_COUNT), 1 + 7);
        assert_eq!(level.word_u64(cdp::LAST_NAN_COUNT), 1 + 6);
        assert!(level.primary_value.is_nan() && level.secondary_value.is_nan());
        // Slot 3 is row (1 + 7) mod 5 = 3 and slot 2 the row after it.
        let seasonal = &archives[1].cdp_prep[0];
        assert_eq!(seasonal.word_f64(cdp::LAST_SEASONAL), 10.0);
        assert_eq!(seasonal.word_f64(cdp::SEASONAL), 11.0);
        let deviation = &archives[2].cdp_prep[0];
        assert_eq!(deviation.word_f64(cdp::LAST_SEASONAL), 8.0);
        assert_eq!(deviation.word_f64(cdp::SEASONAL), 9.0);
        assert_eq!(rows.archives[1].values, vec![7.0, 8.0, 9.0, 10.0, 11.0]);
        // Words 8 and 9 of the season archives are unchanged.
        assert!(seasonal.primary_value.is_nan());
        let failures = &archives[4].cdp_prep[0];
        assert_eq!(
            crate::holt_winters::failure_history(failures, 9),
            vec![0; 9]
        );
        assert_eq!(
            (failures.primary_value, failures.secondary_value),
            (0.0, 0.0)
        );
        let dev_predict = &archives[3].cdp_prep[0];
        assert!(dev_predict.primary_value.is_nan() && dev_predict.secondary_value.is_nan());
        // Five rows from row 2 pass row 0: the counter goes from 1 to 2.
        assert!(triggered);
        assert_eq!(seasonal.word_u64(cdp::INIT_FLAG), 2);
    }

    #[test]
    fn run_crossing_no_smoothing_point_does_not_trigger() {
        let (mut archives, mut rows) = period_five_group();
        let group = find(&archives);
        let mut triggered = false;
        // Rows 2 and 3 only.
        consolidate_group(
            &group,
            &mut archives,
            &mut rows,
            &run_of(2, 1.0),
            &mut triggered,
        );
        assert!(!triggered);
        // From row 1, three rows reach 2, 3 and 4; the counter at 4 waits
        // for the smoothing index 2.
        for index in [1, 2] {
            archives[index].current_row = 1;
            archives[index].cdp_prep[0].set_u64(cdp::INIT_FLAG, 4);
        }
        consolidate_group(
            &group,
            &mut archives,
            &mut rows,
            &run_of(3, 1.0),
            &mut triggered,
        );
        assert!(triggered);
        assert_eq!(archives[1].cdp_prep[0].word_u64(cdp::INIT_FLAG), 4);
    }

    /// The centred circular mean of `rows` with half-width `h`, summed
    /// directly.
    fn centred(rows: &[f64], h: usize) -> Vec<f64> {
        let p = rows.len();
        (0..p)
            .map(|i| {
                (0..=2 * h)
                    .map(|k| rows[(i + p * h + k - h) % p])
                    .sum::<f64>()
                    / (2 * h + 1) as f64
            })
            .collect()
    }

    fn close(a: &[f64], b: &[f64]) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(x, y)| (x - y).abs() <= 1e-12 * y.abs().max(1.0))
    }

    #[test]
    fn half_width_stays_below_the_period() {
        // P = 4: f = 1.99 gives h = 3; f = 2 would give h = P and is left
        // unsmoothed, as are NaN and negative fractions.
        let mut archive = additive_group().remove(1);
        let half = |h| Some(Window::Half(h));
        for (fraction, expected) in [(0.5, half(1)), (1.99, half(3)), (2.0, None), (-1.0, None)] {
            archive.param_words[param::SMOOTHING_WINDOW] = f(fraction);
            assert_eq!(window(&archive, "0004"), expected, "{fraction}");
        }
        // f·P / 2 NaN or at most −2^63 rotates on x86_64 only (HW-18a);
        // +inf and a fraction just above −2^62 (P = 4) stay unsmoothed.
        let rotate = cfg!(target_arch = "x86_64").then_some(Window::Rotate);
        for (fraction, expected) in [
            (f64::NAN, rotate),
            (-f64::NAN, rotate),
            (f64::NEG_INFINITY, rotate),
            (-(2f64.powi(62)), rotate),
            (-1e308, rotate),
            (-(2f64.powi(62)) + 1024.0, None),
            (f64::INFINITY, None),
            (1e308, None),
        ] {
            archive.param_words[param::SMOOTHING_WINDOW] = f(fraction);
            assert_eq!(window(&archive, "0004"), expected, "{fraction}");
        }
    }

    #[test]
    fn rotation_follows_hw_18a() {
        // 2^63 mod P: 0 for P = 8, 1 for P = 7, 3 for P = 5, 8 for P = 12.
        // Row k becomes 0 and row i takes row i − k, as RRDtool on x86_64
        // gives for vector 205 and the P = 5, 7 and 12 probes.
        let rows = [11.0, 0.0, 10.0, 30.0, 10.0, 1.0, 11.0, 31.0];
        assert_eq!(
            rotated(&rows, 1, 8),
            [0.0, 0.0, 10.0, 30.0, 10.0, 1.0, 11.0, 31.0]
        );
        let rows = [27.0, 0.0, -22.0, 9.0, 42.0, -35.0, -32.0];
        assert_eq!(
            rotated(&rows, 1, 7),
            [-32.0, 0.0, 0.0, -22.0, 9.0, 42.0, -35.0]
        );
        let rows = [-8.0, -22.0, 9.0, 42.0, -35.0];
        assert_eq!(rotated(&rows, 1, 5), [9.0, 42.0, -35.0, 0.0, -22.0]);
        let rows: Vec<f64> = (0..12).map(f64::from).collect();
        let expected = [4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 0.0, 1.0, 2.0, 3.0];
        assert_eq!(rotated(&rows, 1, 12), expected);
        // Rows move with all their sources.
        let rows = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0];
        assert_eq!(
            rotated(&rows, 2, 5),
            [5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 0.0, 0.0, 3.0, 4.0]
        );
    }

    #[test]
    fn smoothing_pass_follows_hw_18() {
        // P = 4, window 0.5 at version 0004: h = 1.
        let mut archives = additive_group();
        for index in [1, 2] {
            archives[index].param_words[param::SMOOTHING_WINDOW] = f(0.5);
        }
        let group = find(&archives);
        let seasonal = [1.0, 2.0, 4.0, 9.0];
        let deviation = [3.0, 1.0, 2.0, 6.0];
        let mut rows = seasons(&seasonal, &deviation);
        let mut out = RowQueue::default();
        smooth(
            std::slice::from_ref(&group),
            &mut archives,
            &mut rows,
            "0004",
            &mut out,
        )
        .unwrap();

        let smoothed = centred(&seasonal, 1);
        let mean = smoothed.iter().sum::<f64>() / 4.0;
        let expected: Vec<f64> = smoothed.iter().map(|v| v - mean).collect();
        assert!(
            close(&rows.archives[1].values, &expected),
            "{:?}",
            rows.archives[1].values
        );
        assert!(close(&rows.archives[2].values, &centred(&deviation, 1)));
        let intercept = archives[0].cdp_prep[0].word_f64(cdp::INTERCEPT);
        assert!(close(&[intercept], &[10.0 + mean]));
        // Every row of both archives is queued once, in row order; the
        // prefetched coefficients stay.
        let queued: Vec<(usize, u64)> = out
            .ranges
            .iter()
            .map(|r| (r.archive, r.first_row))
            .collect();
        assert_eq!(
            queued,
            vec![
                (1, 0),
                (1, 1),
                (1, 2),
                (1, 3),
                (2, 0),
                (2, 1),
                (2, 2),
                (2, 3)
            ]
        );
        assert!(out.ranges.iter().all(|r| r.count == 1));
        assert_eq!(archives[1].cdp_prep[0].word_f64(cdp::SEASONAL), 2.0);

        // MHWPREDICT divides by the mean and still adds it to the intercept.
        let mut archives = additive_group();
        archives[0].consolidation = "MHWPREDICT".into();
        archives[0].raw_consolidation = b"MHWPREDICT".to_vec();
        for index in [1, 2] {
            archives[index].param_words[param::SMOOTHING_WINDOW] = f(0.5);
        }
        let group = find(&archives);
        let mut rows = seasons(&seasonal, &deviation);
        smooth(
            std::slice::from_ref(&group),
            &mut archives,
            &mut rows,
            "0004",
            &mut RowQueue::default(),
        )
        .unwrap();
        let expected: Vec<f64> = smoothed.iter().map(|v| v / mean).collect();
        assert!(close(&rows.archives[1].values, &expected));
        let intercept = archives[0].cdp_prep[0].word_f64(cdp::INTERCEPT);
        assert!(close(&[intercept], &[10.0 + mean]));

        // Version 0003 uses 0.05: h = trunc(0.1) = 0, nothing changes.
        let mut archives = additive_group();
        for index in [1, 2] {
            archives[index].param_words[param::SMOOTHING_WINDOW] = f(0.5);
        }
        let mut rows = seasons(&seasonal, &deviation);
        let mut out = RowQueue::default();
        smooth(
            std::slice::from_ref(&group),
            &mut archives,
            &mut rows,
            "0003",
            &mut out,
        )
        .unwrap();
        assert!(out.ranges.is_empty());
        assert_eq!(rows.archives[1].values, seasonal.to_vec());
    }

    #[test]
    fn one_unknown_ds_blocks_smoothing_for_all() {
        let mut archives = additive_group();
        for archive in &mut archives {
            let second = archive.cdp_prep[0].clone();
            archive.cdp_prep.push(second);
        }
        for index in [1, 2] {
            archives[index].param_words[param::SMOOTHING_WINDOW] = f(0.5);
        }
        let group = find(&archives);
        // Row-major, two DSs: DS 1 of SEASONAL row 2 is unknown.
        let seasonal = [1.0, 5.0, 2.0, 6.0, 4.0, rrd_nan(), 9.0, 8.0];
        let deviation = [3.0, 1.0, 1.0, 2.0, 2.0, 3.0, 6.0, 4.0];
        let mut rows = seasons(&seasonal, &deviation);
        rows.archives[1].sources = 2;
        rows.archives[2].sources = 2;
        let mut out = RowQueue::default();
        smooth(
            std::slice::from_ref(&group),
            &mut archives,
            &mut rows,
            "0004",
            &mut out,
        )
        .unwrap();
        // SEASONAL is left alone for both DSs, and so is the intercept.
        let bits = |values: &[f64]| values.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&rows.archives[1].values), bits(&seasonal));
        assert_eq!(archives[0].cdp_prep[0].word_f64(cdp::INTERCEPT), 10.0);
        assert_eq!(archives[0].cdp_prep[1].word_f64(cdp::INTERCEPT), 10.0);
        // DEVSEASONAL is judged on its own rows and smoothed for both.
        assert!(out.ranges.iter().all(|range| range.archive == 2));
        assert_eq!(out.len(), 4);
        let ds0: Vec<f64> = rows.archives[2].values.iter().step_by(2).copied().collect();
        let ds1: Vec<f64> = rows.archives[2]
            .values
            .iter()
            .skip(1)
            .step_by(2)
            .copied()
            .collect();
        assert!(close(&ds0, &centred(&[3.0, 1.0, 2.0, 6.0], 1)));
        assert!(close(&ds1, &centred(&[1.0, 2.0, 3.0, 4.0], 1)));
    }

    #[test]
    fn dev_predict_and_failures_follow_their_links() {
        let temp = tempfile::tempdir().unwrap();
        // DEVPREDICT names SEASONAL (archive 2), FAILURES the AVERAGE
        // archive (0).
        let path = patched(
            temp.path(),
            "links",
            &[
                (param_offset(4, param::DEPENDENT), 2),
                (param_offset(5, param::DEPENDENT), 0),
            ],
        );
        let arguments: Vec<String> = (0..14)
            .map(|i| {
                format!(
                    "{}:{}",
                    1_000_000_010 + 10 * i,
                    [10, 20, 40, 20][i % 4] + i / 4
                )
            })
            .collect();
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let (rows, result) = update_rrd_text(&path, None, &arguments, false);
        result.unwrap();
        let of = |name: &str| -> Vec<f64> {
            rows.iter()
                .filter(|row| row.consolidation == name)
                .map(|row| row.values[0])
                .collect()
        };
        // FAILURES stores each value; DEVPREDICT the coefficient SEASONAL
        // used, which is its row of one season (four PDPs) before.
        let values: Vec<f64> = arguments
            .iter()
            .map(|a| a.split(':').nth(1).unwrap().parse().unwrap())
            .collect();
        assert_eq!(of("FAILURES"), values);
        let (seasonal, dev_predict) = (of("SEASONAL"), of("DEVPREDICT"));
        assert!(dev_predict[..4].iter().all(|v| v.is_nan()));
        assert_eq!(dev_predict[4..], seasonal[..10]);
        let info = crate::inspect_rrd_file(&path).unwrap();
        let failures = &info.archives[5].cdp_prep[0];
        assert_eq!(
            crate::holt_winters::failure_history(failures, 9),
            vec![0; 9]
        );
        assert_eq!(failures.primary_value, 23.0);

        // FAILURES names DEVPREDICT, which names the prediction archive, so
        // the values are checked, against DEVPREDICT's word 3 (0) as the
        // deviation: every value off the prediction is a violation.
        let path = patched(
            temp.path(),
            "chain",
            &[
                (param_offset(4, param::DEPENDENT), 1),
                (param_offset(5, param::DEPENDENT), 4),
            ],
        );
        let (rows, result) = update_rrd_text(&path, None, &arguments, false);
        result.unwrap();
        let failures: Vec<f64> = rows
            .iter()
            .filter(|row| row.consolidation == "FAILURES")
            .map(|row| row.values[0])
            .collect();
        // From PDP 5 on each is a violation; the seventh (PDP 11) reaches
        // the threshold.
        let mut expected = vec![0.0; 10];
        expected.extend([1.0; 4]);
        assert_eq!(failures, expected);
        let info = crate::inspect_rrd_file(&path).unwrap();
        let history = crate::holt_winters::failure_history(&info.archives[5].cdp_prep[0], 9);
        // The ten PDPs after the first season all have a prediction.
        assert_eq!(history, vec![1; 9]);

        // A prediction link to another type is refused before any write.
        let path = patched(
            temp.path(),
            "pred",
            &[(param_offset(1, param::DEPENDENT), 3)],
        );
        let before = std::fs::read(&path).unwrap();
        let (rows, result) = update_rrd_text(&path, None, &arguments, false);
        assert!(
            matches!(result, Err(StoreError::RrdUnsupported(_))),
            "{result:?}"
        );
        assert!(rows.is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn hw_group_with_mixed_pdps_per_row_is_refused_untouched() {
        // HW-23 is open: each Holt-Winters archive of hwimp (1 to 5) in
        // turn with two PDPs per row, as a restored, edited dump can give
        // it, is refused before anything is written.
        let temp = tempfile::tempdir().unwrap();
        for archive in 1..6 {
            let path = patched(
                temp.path(),
                &format!("pdp2-{archive}"),
                &[(rows_offset(archive) + 8, 2)],
            );
            let before = std::fs::read(&path).unwrap();
            let (rows, result) =
                update_rrd_text(&path, None, &["1000000010:10", "1000000020:20"], false);
            match &result {
                Err(StoreError::RrdUnsupported(message)) => {
                    assert!(message.contains("PDPs per row"), "{message}")
                }
                other => panic!("archive {archive}: {other:?}"),
            }
            assert!(rows.is_empty());
            assert_eq!(std::fs::read(&path).unwrap(), before);
        }
        // HW-22: with every one of them at two PDPs per row the group
        // updates.
        let all: Vec<(usize, u64)> = (1..6)
            .map(|archive| (rows_offset(archive) + 8, 2))
            .collect();
        let path = patched(temp.path(), "pdp2-all", &all);
        let (_, result) = update_rrd_text(&path, None, &["1000000010:10", "1000000020:20"], false);
        assert!(result.is_ok(), "{result:?}");
    }

    /// Row ranges as (first row, count, value bits) and summaries as
    /// (time, value bits).
    type Writes = (Vec<(u64, u64, Vec<u64>)>, Vec<(i64, Vec<u64>)>);

    /// Every write of `rows` and `summaries` for archive `index`.
    fn of_archive(
        index: usize,
        rows: &RowQueue,
        summaries: &[RrdUpdateSummary],
        name: &str,
    ) -> Writes {
        let bits = |values: &[f64]| values.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        (
            rows.ranges
                .iter()
                .filter(|range| range.archive == index)
                .map(|range| (range.first_row, range.count, bits(rows.values(range))))
                .collect(),
            summaries
                .iter()
                .filter(|summary| summary.consolidation == name)
                .map(|summary| (summary.timestamp, bits(&summary.values)))
                .collect(),
        )
    }

    #[test]
    fn classic_archive_unchanged_by_hw_group() {
        let average = || {
            let mut average = archive("AVERAGE", 5, 2, &[(0, f(0.5))], cdp_entry(&[(0, 0)]));
            average.pdp_per_row = 3;
            average.xff = 0.5;
            // Words 2 to 7 carry no classic state; they must survive.
            average.cdp_prep[0].words[3] = 0x0123_4567_89ab_cdef;
            average
        };
        let mut alone = vec![average()];
        let mut mixed = vec![average()];
        mixed.extend(additive_group());
        for archive in &mut mixed[1..] {
            archive.param_words[param::DEPENDENT] += 1;
        }
        let alone_kinds = kinds(&alone);
        let mixed_kinds = kinds(&mixed);
        let group = find(&mixed);
        let mut rows = seasons(&[7.0, 8.0, 9.0, 10.0], &[5.0, 6.0, 7.0, 8.0]);
        let mut triggered = false;
        let (mut alone_rows, mut alone_summaries) = (RowQueue::default(), Vec::new());
        let (mut mixed_rows, mut mixed_summaries) = (RowQueue::default(), Vec::new());
        for (pdp, value) in [3.0, rrd_nan(), 5.5, 1e300, -2.0, 0.0, 7.0]
            .iter()
            .enumerate()
        {
            let run = one_pdp(1_000_000_000 + pdp as i64 * STEP as i64, *value);
            consolidate_all(
                &mut alone,
                &alone_kinds,
                &run,
                STEP,
                false,
                &[],
                &mut alone_rows,
                Some(&mut alone_summaries),
                None,
            )
            .unwrap();
            consolidate_all(
                &mut mixed,
                &mixed_kinds,
                &run,
                STEP,
                false,
                &[],
                &mut mixed_rows,
                Some(&mut mixed_summaries),
                Some((std::slice::from_ref(&group), &mut rows, &mut triggered)),
            )
            .unwrap();
        }
        // Debug output spells every field, NaN included.
        assert_eq!(format!("{:?}", mixed[0]), format!("{:?}", alone[0]));
        assert_eq!(mixed[0].cdp_prep[0].words[3], 0x0123_4567_89ab_cdef);
        let alone_writes = of_archive(0, &alone_rows, &alone_summaries, "AVERAGE");
        assert!(!alone_writes.0.is_empty());
        assert_eq!(
            of_archive(0, &mixed_rows, &mixed_summaries, "AVERAGE"),
            alone_writes
        );
        // Each Holt-Winters archive wrote one row per PDP, after the
        // classic archive's rows of the same run.
        assert_eq!(
            mixed_rows.ranges.iter().filter(|r| r.archive == 1).count(),
            7
        );
        assert_eq!(mixed_summaries[0].consolidation, "HWPREDICT");
    }

    fn hwimp() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../rondi-cli/tests/data/hw/inputs/hwimp.rrd")
    }

    /// Offsets in hwimp.rrd: one DS, six archives (AVERAGE, HWPREDICT,
    /// SEASONAL, DEVSEASONAL, DEVPREDICT, FAILURES).
    fn param_offset(archive: usize, slot: usize) -> usize {
        128 + 120 + 120 * archive + 40 + 8 * slot
    }

    fn rows_offset(archive: usize) -> usize {
        128 + 120 + 120 * archive + 24
    }

    fn cdp_offset(archive: usize, slot: usize) -> usize {
        128 + 120 + 120 * 6 + 16 + 112 + 80 * archive + 8 * slot
    }

    fn pointer_offset(archive: usize) -> usize {
        cdp_offset(6, 0) + 8 * archive
    }

    fn patched(dir: &Path, name: &str, patches: &[(usize, u64)]) -> PathBuf {
        let mut bytes = std::fs::read(hwimp()).unwrap();
        for &(offset, word) in patches {
            bytes[offset..offset + 8].copy_from_slice(&word.to_le_bytes());
        }
        let path = dir.join(format!("{name}.rrd"));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn crafted_hw_parameters_do_not_panic() {
        let temp = tempfile::tempdir().unwrap();
        let nan = f(f64::NAN);
        let cases: Vec<(&str, Vec<(usize, u64)>)> = vec![
            ("seasonal-0-rows", vec![(rows_offset(2), 0)]),
            ("seasonal-huge-rows", vec![(rows_offset(2), 4 + (1 << 61))]),
            ("seasonal-max-rows", vec![(rows_offset(2), u64::MAX)]),
            (
                "dependent-out-of-range",
                (1..6)
                    .map(|archive| (param_offset(archive, param::DEPENDENT), u64::MAX))
                    .collect(),
            ),
            (
                "window-nan",
                vec![
                    (param_offset(2, param::SMOOTHING_WINDOW), nan),
                    (param_offset(3, param::SMOOTHING_WINDOW), nan),
                ],
            ),
            (
                "window-huge",
                vec![
                    (param_offset(2, param::SMOOTHING_WINDOW), f(1e308)),
                    (param_offset(3, param::SMOOTHING_WINDOW), f(-1e308)),
                ],
            ),
            (
                "window-len-0",
                vec![(param_offset(5, param::WINDOW_LEN), 0)],
            ),
            (
                "window-len-29",
                vec![(param_offset(5, param::WINDOW_LEN), 29)],
            ),
            (
                "window-len-max",
                vec![(param_offset(5, param::WINDOW_LEN), u64::MAX)],
            ),
            (
                "threshold-above-window",
                vec![(param_offset(5, param::THRESHOLD), 100)],
            ),
            (
                "threshold-max-window-0",
                vec![
                    (param_offset(5, param::THRESHOLD), u64::MAX),
                    (param_offset(5, param::WINDOW_LEN), 0),
                ],
            ),
            (
                "stretched-pdp-max",
                (1..6)
                    .map(|archive| (rows_offset(archive) + 8, u64::MAX))
                    .collect(),
            ),
            (
                "stretched-huge-rows",
                (1..6)
                    .flat_map(|archive| {
                        [
                            (rows_offset(archive) + 8, 3),
                            (rows_offset(archive), 1 << 61),
                        ]
                    })
                    .collect(),
            ),
            (
                // Every archive linked to itself: detached season archives
                // and a prediction archive reading its own words (HW-26).
                "linked-to-self",
                (1..6)
                    .map(|archive| (param_offset(archive, param::DEPENDENT), archive as u64))
                    .collect(),
            ),
            (
                "detached-huge-rows",
                vec![
                    (param_offset(1, param::DEPENDENT), 3),
                    (param_offset(2, param::DEPENDENT), 0),
                    (param_offset(3, param::DEPENDENT), 0),
                    (rows_offset(2), u64::MAX),
                    (rows_offset(3), 1 << 61),
                ],
            ),
            (
                "smooth-idx-max",
                vec![
                    (param_offset(2, param::SMOOTH_IDX), u64::MAX),
                    (param_offset(3, param::SMOOTH_IDX), u64::MAX),
                ],
            ),
            (
                "current-rows-max",
                (1..6)
                    .map(|archive| (pointer_offset(archive), u64::MAX))
                    .collect(),
            ),
            (
                "nan-count-max",
                vec![
                    (cdp_offset(1, cdp::NAN_COUNT), u64::MAX),
                    (cdp_offset(2, cdp::INIT_FLAG), u64::MAX),
                ],
            ),
            (
                "weights-nan",
                vec![
                    (param_offset(1, param::ALPHA), nan),
                    (param_offset(1, param::BETA), nan),
                    (param_offset(2, param::GAMMA), nan),
                    (param_offset(5, param::DELTA_POS), nan),
                ],
            ),
        ];
        let arguments: Vec<String> = (1..=12)
            .map(|i| format!("{}:{}", 1_000_000_000 + 10 * i, (i * 7) % 11))
            .collect();
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        for (name, patches) in cases {
            let path = patched(temp.path(), name, &patches);
            let before = std::fs::read(&path).unwrap();
            let started = std::time::Instant::now();
            let (_, result) = update_rrd_text(&path, None, &arguments, false);
            assert!(
                started.elapsed() < std::time::Duration::from_secs(10),
                "{name}: took {:?}",
                started.elapsed()
            );
            if name.starts_with("window-len-29") || name.starts_with("window-len-max") {
                // HW-5: refused before anything is written.
                assert!(result.is_err(), "{name}");
                assert_eq!(std::fs::read(&path).unwrap(), before, "{name}");
            }
        }

        // SEASONAL claims 2^61 + 4 rows; with one DS the size check wraps
        // and passes (UP-38). Its row 3 is current and the file holds 24 of
        // its rows, so the 21st PDP writes row 24, outside the file.
        let path = patched(temp.path(), "up38", &[(rows_offset(2), 4 + (1 << 61))]);
        let before = std::fs::read(&path).unwrap();
        let arguments: Vec<String> = (1..=30)
            .map(|i| format!("{}:{}", 1_000_000_000 + 10 * i, (i * 7) % 11))
            .collect();
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let (rows, result) = update_rrd_text(&path, None, &arguments, false);
        let error = result.unwrap_err().to_string();
        assert!(error.starts_with("writing rrd: "), "{error}");
        let after = std::fs::read(&path).unwrap();
        assert_eq!(after.len(), before.len());
        let info = crate::inspect_rrd_file(&path).unwrap();
        // The failing argument's time is not stored.
        assert_eq!(info.last_update, 1_000_000_200);
        let current: Vec<u64> = info.archives.iter().map(|a| a.current_row).collect();
        // Archives before SEASONAL advanced for the failing PDP, SEASONAL
        // advanced to the row outside the file, later archives did not.
        assert_eq!(current, vec![6, 0, 24, 2, 8, 1]);
        // 20 PDPs print six rows each; the failing one prints the AVERAGE,
        // HWPREDICT and the outside row's first value.
        assert_eq!(rows.len(), 20 * 6 + 3);
        assert_eq!(rows.last().unwrap().consolidation, "SEASONAL");
    }
}
