//! The value cache: one entry per file name holding the values accepted
//! for it and not yet written, the write queue, the counters `STATS`
//! reports and the journal.

use super::depth::Depth;
use super::journal::Journal;
use super::protocol;
use std::collections::{HashMap, HashSet, VecDeque};

/// Estimated memory of one queued value beyond its text.
const VALUE_OVERHEAD: usize = 48;

/// Estimated memory of one entry beyond its name.
const ENTRY_OVERHEAD: usize = 160;

/// The counters of `STATS` that are not derived from the cache.
#[derive(Debug, Default)]
pub(crate) struct Stats {
    pub(crate) updates_received: u64,
    pub(crate) flushes_received: u64,
    pub(crate) updates_written: u64,
    pub(crate) data_sets_written: u64,
}

#[derive(Debug)]
pub(crate) struct Entry {
    /// Accepted values, as received, oldest first.
    pub(crate) values: Vec<Vec<u8>>,
    /// The timestamp a new value must exceed.
    pub(crate) last: f64,
    /// When the oldest value still held arrived (seconds).
    pub(crate) first_at: i64,
    /// When the entry last received a value or was written (seconds).
    pub(crate) touched: i64,
    pub(crate) suspended: bool,
    pub(crate) queued: bool,
    /// A write of this entry's values is in progress.
    pub(crate) writing: bool,
    /// How much longer than `-w` the oldest value may wait, for `-z`.
    jitter: i64,
    /// The journal generation that holds the oldest value not yet written.
    generation: u64,
    /// Journal lines of values accepted while `writing`. They follow the
    /// `wrote` line, which drops every value before it at a replay.
    deferred: Vec<Vec<u8>>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) entries: HashMap<Vec<u8>, Entry>,
    depth: Depth,
    /// Entries waiting for a write thread, in order.
    pub(crate) queue: VecDeque<Vec<u8>>,
    /// Entries with values from a replay. A name leaves with its values, so
    /// this is at most a second copy of names that `held` counts.
    pub(crate) replayed: HashSet<Vec<u8>>,
    pub(crate) stats: Stats,
    /// Estimated memory held by entries and their values.
    pub(crate) held: usize,
    /// The part of `held` that writing the values frees.
    pub(crate) unwritten: usize,
    pub(crate) journal: Option<Journal>,
    /// The final write has begun; later updates would be lost.
    pub(crate) closed: bool,
    /// `-z`, in seconds.
    jitter: i64,
    seed: u64,
}

/// The cost of a value in the memory estimate.
pub(crate) fn value_cost(value: &[u8]) -> usize {
    value.len() + VALUE_OVERHEAD
}

/// The cost of an entry in the memory estimate.
pub(crate) fn entry_cost(name: &[u8]) -> usize {
    name.len() + ENTRY_OVERHEAD
}

/// The cost of a journal line that waits for a write to end.
fn deferred_cost(line: &[u8]) -> usize {
    line.len() + std::mem::size_of::<Vec<u8>>()
}

/// Why a value was not queued.
#[derive(Debug, PartialEq)]
pub(crate) enum Refused {
    NoTimestamp(Vec<u8>),
    TooOld { time: f64, last: f64 },
}

impl Refused {
    pub(crate) fn text(&self) -> Vec<u8> {
        match self {
            Self::NoTimestamp(value) => {
                [b"Cannot find timestamp in '".as_slice(), value, b"'!"].concat()
            }
            Self::TooOld { time, last } => format!(
                "illegal attempt to update using time {time:.6} when last update time is \
                 {last:.6} (minimum one second step)"
            )
            .into_bytes(),
        }
    }
}

/// The timestamp a value starts with: a decimal number, optionally signed,
/// with an optional fraction and exponent, followed by `:`.
// Compatibility: leading white space is skipped; `N`, at-style times,
// hexadecimal, `inf` and `nan` are refused; the number converts as
// RRDtool converts decimals, so 1000000300.123456789 and
// 1000000300.1234567891 differ (RC-42, RC-43). Provenance: black-box
// compatibility test.
pub(crate) fn timestamp(value: &[u8]) -> Option<f64> {
    let bytes = value;
    let mut at = bytes
        .iter()
        .take_while(|byte| matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r'))
        .count();
    let start = at;
    if matches!(bytes.get(at), Some(b'+' | b'-')) {
        at += 1;
    }
    let digits = |from: usize| {
        bytes[from..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    let whole = digits(at);
    at += whole;
    let mut fraction = 0;
    if bytes.get(at) == Some(&b'.') {
        fraction = digits(at + 1);
        at += 1 + fraction;
    }
    if whole + fraction == 0 {
        return None;
    }
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        let mut exponent = at + 1;
        if matches!(bytes.get(exponent), Some(b'+' | b'-')) {
            exponent += 1;
        }
        let count = digits(exponent);
        if count > 0 {
            at = exponent + count;
        }
    }
    if bytes.get(at) != Some(&b':') {
        return None;
    }
    // The bytes from `start` to `at` are ASCII.
    rondi::parse_rrd_number(std::str::from_utf8(&value[start..at]).ok()?)
}

impl State {
    pub(crate) fn new(journal: Option<Journal>, jitter: i64) -> Self {
        Self {
            journal,
            jitter,
            seed: seed(),
            ..Self::default()
        }
    }

    /// The height `TreeDepth` reports.
    pub(crate) fn depth(&self) -> u32 {
        self.depth.height()
    }

    /// Adds an entry unless one exists; its first value must be later than
    /// `last`.
    pub(crate) fn insert(&mut self, name: &[u8], last: f64, now: i64) {
        if self.entries.contains_key(name) {
            return;
        }
        self.entries.insert(
            name.to_vec(),
            Entry {
                values: Vec::new(),
                last,
                first_at: now,
                touched: now,
                suspended: false,
                queued: false,
                writing: false,
                jitter: 0,
                generation: 0,
                deferred: Vec::new(),
            },
        );
        self.depth.insert(name);
        self.held += entry_cost(name);
    }

    /// Removes an entry and its values.
    pub(crate) fn remove(&mut self, name: &[u8]) -> Option<Entry> {
        let entry = self.entries.remove(name)?;
        self.depth.remove(name);
        self.queue.retain(|queued| queued != name);
        self.replayed.remove(name);
        self.held = self.held.saturating_sub(entry_cost(name));
        self.release(&entry.values);
        let deferred = entry.deferred.iter().map(|line| deferred_cost(line));
        self.held = self.held.saturating_sub(deferred.sum());
        Some(entry)
    }

    /// Takes values that left the cache out of the memory estimate.
    fn release(&mut self, values: &[Vec<u8>]) {
        let cost = values.iter().map(|value| value_cost(value)).sum::<usize>();
        self.held = self.held.saturating_sub(cost);
        self.unwritten = self.unwritten.saturating_sub(cost);
    }

    /// Queues `values` for an entry, left to right, stopping at the first
    /// refused one (RC-44, RC-49). Returns how many were queued.
    pub(crate) fn add_values<'a>(
        &mut self,
        name: &[u8],
        values: impl IntoIterator<Item = &'a [u8]>,
        now: i64,
    ) -> (usize, Option<Refused>) {
        let generation = self.generation();
        let Some(entry) = self.entries.get_mut(name) else {
            return (0, None);
        };
        let mut count = 0;
        for value in values {
            let Some(time) = timestamp(value) else {
                return (count, Some(Refused::NoTimestamp(value.to_vec())));
            };
            // Compatibility: each value must be later than the previous
            // one (RC-44). Provenance: black-box compatibility test.
            if time.partial_cmp(&entry.last) != Some(std::cmp::Ordering::Greater) {
                let last = entry.last;
                return (count, Some(Refused::TooOld { time, last }));
            }
            if entry.values.is_empty() {
                entry.first_at = now;
                if self.jitter > 0 {
                    self.seed = next_random(self.seed);
                    entry.jitter = (self.seed % self.jitter.unsigned_abs()) as i64;
                }
                if !entry.writing {
                    entry.generation = generation;
                }
            }
            entry.last = time;
            entry.values.push(value.to_vec());
            entry.touched = now;
            self.held += value_cost(value);
            self.unwritten += value_cost(value);
            count += 1;
        }
        (count, None)
    }

    /// Queues an entry for a write thread if it holds values and is not
    /// suspended, queued or being written. Returns whether it was queued.
    pub(crate) fn enqueue(&mut self, name: &[u8]) -> bool {
        let Some(entry) = self.entries.get_mut(name) else {
            return false;
        };
        if entry.values.is_empty() || entry.suspended || entry.queued || entry.writing {
            return false;
        }
        entry.queued = true;
        self.queue.push_back(name.to_vec());
        true
    }

    /// Whether an entry's oldest value has waited `interval` seconds and
    /// the entry's share of `-z`.
    // Compatibility: `-z` spreads the times at which files become due and
    // does not slow the write threads (RCD-42). Provenance: rrdcached(1)
    // and black-box run.
    pub(crate) fn is_due(&self, name: &[u8], now: i64, interval: i64) -> bool {
        self.entries
            .get(name)
            .is_some_and(|entry| now - entry.first_at >= interval.saturating_add(entry.jitter))
    }

    /// Whether the values take half of the memory that `bound` leaves
    /// after the entries themselves.
    pub(crate) fn is_crowded(&self, bound: usize) -> bool {
        let entries = self.held.saturating_sub(self.unwritten);
        self.unwritten >= bound.saturating_sub(entries) / 2
    }

    /// Queues every entry whose oldest value is at least `age` seconds old
    /// (RCD-40). Returns how many were queued.
    pub(crate) fn enqueue_older_than(&mut self, now: i64, age: i64) -> usize {
        let due = self
            .entries
            .iter()
            .filter(|(_, entry)| !entry.values.is_empty() && now - entry.first_at >= age)
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();
        due.iter().filter(|name| self.enqueue(name)).count()
    }

    /// Drops entries without values that saw no activity for `idle`
    /// seconds.
    pub(crate) fn expire(&mut self, now: i64, idle: i64) {
        let idle_names = self
            .entries
            .iter()
            .filter(|(_, entry)| {
                entry.values.is_empty()
                    && !entry.writing
                    && !entry.suspended
                    && now - entry.touched >= idle
            })
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();
        for name in idle_names {
            self.remove(&name);
        }
    }

    /// Takes an entry's values for writing and marks it as being written.
    pub(crate) fn take_values(&mut self, name: &[u8]) -> Vec<Vec<u8>> {
        let Some(entry) = self.entries.get_mut(name) else {
            return Vec::new();
        };
        let values = std::mem::take(&mut entry.values);
        entry.writing = !values.is_empty();
        if entry.queued {
            entry.queued = false;
            self.queue.retain(|queued| queued != name);
        }
        self.replayed.remove(name);
        self.release(&values);
        values
    }

    /// The `STATS` reply (RC-55).
    pub(crate) fn statistics(&self) -> String {
        let (bytes, rotations) = self
            .journal
            .as_ref()
            .map_or((0, 0), |journal| (journal.bytes, journal.rotations));
        format!(
            "9 Statistics follow\nQueueLength: {}\nUpdatesReceived: {}\nFlushesReceived: {}\n\
             UpdatesWritten: {}\nDataSetsWritten: {}\nTreeNodesNumber: {}\nTreeDepth: {}\n\
             JournalBytes: {bytes}\nJournalRotate: {rotations}\n",
            self.queue.len(),
            self.stats.updates_received,
            self.stats.flushes_received,
            self.stats.updates_written,
            self.stats.data_sets_written,
            self.entries.len(),
            self.depth(),
        )
    }

    pub(crate) fn journal(&mut self, line: &[u8]) {
        if let Some(journal) = &mut self.journal {
            journal.append(line);
        }
    }

    /// Journals an `update` line of which `accepted` values were queued.
    pub(crate) fn journal_update(&mut self, name: &[u8], line: Vec<u8>, accepted: usize) {
        if self.journal.is_none() {
            return;
        }
        match self.entries.get_mut(name) {
            // A line without accepted values changes nothing at a replay,
            // and nothing would bound the memory such lines take here.
            Some(entry) if entry.writing => {
                if accepted > 0 {
                    self.held += deferred_cost(&line);
                    entry.deferred.push(line);
                }
            }
            _ => self.journal(&line),
        }
    }

    /// Records that the write of an entry's values has finished.
    pub(crate) fn finish_write(&mut self, name: &[u8], line: &[u8], now: i64) {
        self.journal(line);
        let generation = self.generation();
        let Some(entry) = self.entries.get_mut(name) else {
            return;
        };
        entry.writing = false;
        entry.touched = now;
        entry.generation = generation;
        for line in std::mem::take(&mut entry.deferred) {
            self.held = self.held.saturating_sub(deferred_cost(&line));
            self.journal(&line);
        }
    }

    fn generation(&self) -> u64 {
        self.journal.as_ref().map_or(0, Journal::generation)
    }

    /// Starts a new journal file. Returns the generation that ended and the
    /// entries whose values only older files hold.
    pub(crate) fn begin_rotation(&mut self) -> Option<(u64, Vec<Vec<u8>>)> {
        let journal = self.journal.as_mut()?;
        if !journal.begin_next() {
            return None;
        }
        let closed = journal.generation() - 1;
        let due = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.generation < closed && !entry.values.is_empty())
            .map(|(name, _)| name.clone())
            .collect();
        Some((closed, due))
    }

    /// The journal lines that copy an entry's values, unless they need no
    /// copy any more or are being written.
    pub(crate) fn lines_to_copy(&self, name: &[u8], closed: u64) -> Option<Vec<u8>> {
        let entry = self.entries.get(name)?;
        (entry.generation < closed && !entry.writing && !entry.values.is_empty())
            .then(|| copy_lines(name, &entry.values))
    }

    /// Ends a rotation. `copied` are the entries whose values are in the
    /// copy, if one was written. It gets its name, and older files that no
    /// entry needs are removed.
    ///
    /// A copy repeats values of several older files, and a replay refuses a
    /// value older than one it has. So older files go all together or, when
    /// a copy failed or a file being written still needs one, not at all.
    pub(crate) fn finish_rotation(&mut self, closed: u64, copied: &[Vec<u8>]) {
        let Some(journal) = &mut self.journal else {
            return;
        };
        let names = copied.iter().collect::<HashSet<_>>();
        let mut unneeded = !self.entries.iter().any(|(name, entry)| {
            entry.generation < closed
                && (entry.writing || !entry.values.is_empty())
                && !names.contains(name)
        });
        if !copied.is_empty() {
            match journal.finish_copy(closed, unneeded) {
                Ok(()) => {
                    for name in copied {
                        if let Some(entry) = self.entries.get_mut(name) {
                            entry.generation = entry.generation.max(closed);
                        }
                    }
                }
                Err(error) => {
                    journal.abandon_copy(&error);
                    unneeded = false;
                }
            }
        }
        if unneeded {
            journal.remove_old();
        } else {
            journal.report_kept();
        }
    }

    /// Closes the journal, removing its files when every value is
    /// `written`.
    pub(crate) fn finish_journal(&mut self, written: bool) {
        let deferred = self
            .entries
            .values_mut()
            .flat_map(|entry| std::mem::take(&mut entry.deferred))
            .collect::<Vec<_>>();
        for line in deferred {
            self.journal(&line);
        }
        if let Some(journal) = &mut self.journal {
            journal.finish(written);
        }
    }
}

/// xorshift64*: enough to spread writes, not for anything secret.
pub(super) fn next_random(mut state: u64) -> u64 {
    if state == 0 {
        state = 0x2545_f491_4f6c_dd1d;
    }
    state ^= state >> 12;
    state ^= state << 25;
    state ^= state >> 27;
    state.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

/// Journal lines that queue `values`. Each value has a line of its own,
/// because a replay may meet some of them again and refuses the whole rest
/// of a line with a repeated one.
fn copy_lines(name: &[u8], values: &[Vec<u8>]) -> Vec<u8> {
    let name = protocol::escape(name);
    let mut lines = Vec::new();
    for value in values {
        lines.extend_from_slice(b"update ");
        lines.extend_from_slice(&name);
        lines.push(b' ');
        lines.extend_from_slice(&protocol::escape(value));
        lines.push(b'\n');
    }
    lines
}

fn seed() -> u64 {
    let clock = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos() as u64);
    (clock ^ u64::from(std::process::id()).rotate_left(32)) | 1
}

#[cfg(test)]
mod tests {
    use super::*;

    // `-z` spreads files over the interval after `-w` (RCD-42).
    #[test]
    fn jitter_spreads_when_entries_become_due() {
        let mut state = State::new(None, 10);
        let names = (0..200_u32)
            .map(|n| n.to_string().into_bytes())
            .collect::<Vec<_>>();
        for name in &names {
            state.insert(name, 0.0, 100);
            state.add_values(name, [&b"1:1"[..]], 100);
        }
        let due = |now| {
            names
                .iter()
                .filter(|name| state.is_due(name, now, 5))
                .count()
        };
        assert_eq!(due(104), 0);
        assert!((1..100).contains(&due(105)));
        assert!((50..150).contains(&due(109)));
        assert_eq!(due(114), 200);
    }

    #[test]
    fn timestamps_need_a_number_and_a_colon() {
        assert_eq!(timestamp(b"1000000300:1:2"), Some(1_000_000_300.0));
        assert_eq!(timestamp(b"1000000300:"), Some(1_000_000_300.0));
        assert_eq!(timestamp(b"+1000000300.5:x"), Some(1_000_000_300.5));
        assert_eq!(timestamp(b".5e9:1"), Some(5e8));
        assert_eq!(timestamp(b"1000000300.:1"), Some(1_000_000_300.0));
        assert_eq!(timestamp(b"\t1000000300:1"), Some(1_000_000_300.0));
        assert_eq!(timestamp(b"1e:1"), None);
        assert_eq!(timestamp(b"1e9:1"), Some(1e9));
        assert_eq!(timestamp(b"1e400:1"), Some(f64::INFINITY));
        assert_eq!(timestamp(b"-0:1").map(f64::is_sign_negative), Some(true));
        for refused in [
            &b"N:1"[..],
            b"n:1",
            b"1000000300@1",
            b"x",
            b":1",
            b"1000000300",
            b"0x3B9ACB2C:1",
            b"inf:1",
            b"nan:1",
            b"1000000300x:1",
            b"",
            b".:1",
            b"+:1",
            b"\xe9:1",
            b"1000000300\xe9:1",
        ] {
            assert_eq!(timestamp(refused), None, "{refused:?}");
        }
        assert_ne!(
            timestamp(b"1000000300.123456789:1"),
            timestamp(b"1000000300.1234567891:1")
        );
        assert_eq!(
            timestamp(b"1000000300.1234567891:1"),
            timestamp(b"1000000300.1234567892:1")
        );
    }

    #[test]
    fn values_stop_at_the_first_refusal() {
        let mut state = State::default();
        state.insert(b"/b/a.rrd", 1_000_000_000.0, 10);
        let (count, refused) = state.add_values(
            b"/b/a.rrd",
            [&b"1000000300:1"[..], b"1000000200:2", b"1000000600:3"],
            11,
        );
        assert_eq!(count, 1);
        assert_eq!(
            refused.unwrap().text(),
            b"illegal attempt to update using time 1000000200.000000 when last update time is \
             1000000300.000000 (minimum one second step)"
        );
        assert_eq!(
            Refused::NoTimestamp(b"\xe9".to_vec()).text(),
            b"Cannot find timestamp in '\xe9'!"
        );
        assert_eq!(
            state.entries[&b"/b/a.rrd".to_vec()].values,
            [b"1000000300:1"]
        );
        assert!(state.enqueue(b"/b/a.rrd"));
        assert!(!state.enqueue(b"/b/a.rrd"));
        assert_eq!(state.take_values(b"/b/a.rrd"), [b"1000000300:1"]);
        assert!(state.queue.is_empty());
        assert_eq!(state.held, entry_cost(b"/b/a.rrd"));
        assert_eq!(state.unwritten, 0);
        state
            .entries
            .get_mut(b"/b/a.rrd".as_slice())
            .unwrap()
            .writing = false;
        state.expire(20, 5);
        assert!(state.entries.is_empty());
        assert_eq!(state.held, 0);
        assert_eq!(state.depth(), 0);
    }

    #[test]
    fn old_entries_queue_in_one_pass() {
        let mut state = State::default();
        for name in [&b"a"[..], b"b", b"c"] {
            state.insert(name, 0.0, 0);
        }
        state.add_values(b"a", [&b"1:1"[..]], 0);
        state.add_values(b"b", [&b"1:1"[..]], 5);
        state.add_values(b"c", [&b"1:1"[..]], 0);
        state.entries.get_mut(b"c".as_slice()).unwrap().suspended = true;
        assert_eq!(state.enqueue_older_than(10, 10), 1);
        assert_eq!(state.queue, [b"a".to_vec()]);
        assert!(state.statistics().contains("QueueLength: 1\n"));
        assert!(
            state
                .statistics()
                .contains("TreeNodesNumber: 3\nTreeDepth: 2\n")
        );
        state.remove(b"a");
        assert!(state.queue.is_empty());
    }
}
