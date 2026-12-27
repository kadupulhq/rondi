//! The request handlers and the state they share: the file names, the
//! value cache and the journal (docs/compatibility/rrdcached.md).
//!
//! Handlers run on blocking threads. The cache lock is never held across
//! file I/O: a handler reads what it needs under the lock, works on files
//! without it, and takes it again to record the result.

use super::cache::{self, State};
use super::commands::{self, Command};
use super::config::LogLevel;
use super::fetch::{self, FetchReply};
use super::files::{Access, Denied, Names, Target, file_type};
use super::journal::{self, Journal};
use super::log;
use super::protocol::{self, Request};
use rustix::fs::FileType;
use rustix::io::Errno;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use tokio::sync::Notify;

/// Daemon options the handlers use.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Settings {
    /// `-O`.
    pub(crate) no_overwrite: bool,
    /// `-R`.
    pub(crate) recursive_create: bool,
    /// `-w`, in seconds.
    pub(crate) write_interval: i64,
    /// `-z`, in seconds.
    pub(crate) write_jitter: i64,
    /// `-F`.
    pub(crate) flush_at_shutdown: bool,
    /// Bound on the estimated memory of entries and values.
    pub(crate) max_pending_bytes: usize,
}

pub(crate) struct Shared {
    pub(crate) names: Names,
    pub(crate) settings: Settings,
    state: Mutex<State>,
    /// Signalled when a write of an entry finishes.
    written: Condvar,
    /// Notified when an entry is queued for a write thread.
    pub(crate) queued: Arc<Notify>,
    /// Slots for `CREATE` requests that read `-r` and `-t` files; a
    /// connection waits for one before the request runs.
    pub(crate) create_inputs: Arc<tokio::sync::Semaphore>,
    /// Slots for `DUMP` requests, held until the reply is sent.
    pub(crate) dumps: Arc<tokio::sync::Semaphore>,
    /// Places for `DUMP` requests that run or wait for a slot.
    pub(crate) dump_queue: Arc<tokio::sync::Semaphore>,
}

/// What a handler answers.
pub(crate) enum Answer {
    /// A complete success reply; a batch does not send it.
    Done(Vec<u8>),
    /// An error, without the `-1 ` and the final LF.
    Failed(Vec<u8>),
    /// An error after which the connection closes; a batch closes too.
    FailedThenClose(Vec<u8>),
    /// `DUMP` XML streamed in bounded chunks, after which the connection closes.
    Dump(Box<rondi::RrdDump>),
    /// `FETCH` and `FETCHBIN` rows, sent as they are formatted.
    Fetch(Box<FetchReply>),
}

impl Answer {
    fn failed(text: impl Into<Vec<u8>>) -> Self {
        Self::Failed(text.into())
    }
}

/// The current time in whole seconds.
pub(crate) fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

fn as_path(bytes: &[u8]) -> &Path {
    Path::new(OsStr::from_bytes(bytes))
}

/// Text after `-1 ` for an RRD error: `RRD Error: <message>`.
fn rrd_error(message: impl AsRef<[u8]>) -> Answer {
    Answer::Failed([b"RRD Error: ".as_slice(), message.as_ref()].concat())
}

/// A reader's error text for the file `joined`, with the name as sent.
// Compatibility: names are bytes and replies echo them unchanged, also
// where they are not UTF-8 (RC-16). The reader spells a path that is not
// UTF-8 with replacement characters, which are put back here.
// Provenance: black-box; docs/compatibility/rrdcached.md RC-16.
pub(crate) fn naming(message: impl std::fmt::Display, joined: &[u8]) -> Vec<u8> {
    let text = message.to_string();
    if std::str::from_utf8(joined).is_ok() {
        return text.into_bytes();
    }
    let shown = String::from_utf8_lossy(joined);
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(at) = rest.find(shown.as_ref()) {
        out.extend_from_slice(&rest.as_bytes()[..at]);
        out.extend_from_slice(joined);
        rest = &rest[at + shown.len()..];
    }
    out.extend_from_slice(rest.as_bytes());
    out
}

/// `opening '<path>': <reason>`, the reader's text for a failed open.
pub(crate) fn opening(joined: &[u8], error: &std::io::Error) -> Vec<u8> {
    [
        b"opening '".as_slice(),
        joined,
        b"': ",
        super::error_text(error).as_bytes(),
    ]
    .concat()
}

/// The outcome of writing an entry's values.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Written {
    /// The name has no entry.
    Absent,
    /// The entry is suspended and was left alone.
    Suspended,
    /// The entry's values, if any, were written.
    Done,
}

/// The reply to a request refused by the memory bound.
const FULL: &str = "Pending updates exceed the daemon's memory limit; retry later";

impl Shared {
    pub(crate) fn new(names: Names, settings: Settings, journal: Option<Journal>) -> Self {
        Self {
            names,
            settings,
            state: Mutex::new(State::new(journal, settings.write_jitter)),
            written: Condvar::new(),
            queued: Arc::new(Notify::new()),
            create_inputs: Arc::new(tokio::sync::Semaphore::new(super::create::INPUT_SLOTS)),
            dumps: Arc::new(tokio::sync::Semaphore::new(super::DUMP_SLOTS)),
            dump_queue: Arc::new(tokio::sync::Semaphore::new(super::DUMP_PLACES)),
        }
    }

    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Runs one request (other than `QUIT`, `BATCH` and `.`). `line` is
    /// the request without its line end.
    pub(crate) fn execute(&self, command: Command, line: &[u8]) -> Answer {
        let request = protocol::split(line);
        let fields = &request.fields;
        let usage = || Answer::failed(command.usage());
        match command {
            Command::Ping => Answer::Done(b"0 PONG\n".to_vec()),
            Command::Help => Answer::Done(commands::help(request.field(1))),
            Command::Stats => Answer::Done(self.state().statistics().into_bytes()),
            Command::Queue => Answer::Done(self.queue_listing()),
            Command::FlushAll => Answer::Done(self.flush_all()),
            Command::SuspendAll => Answer::Done(self.suspend_all(true)),
            Command::ResumeAll => Answer::Done(self.suspend_all(false)),
            Command::List => match super::listing::list(&self.names, &fields[1..]) {
                Ok(reply) => Answer::Done(reply),
                Err(error) => Answer::Failed(error),
            },
            Command::Update => match request.field(1) {
                None => usage(),
                Some(name) => self.update(name, &request, Source::Client),
            },
            Command::Pending => match request.field(1) {
                None => usage(),
                Some(name) => Answer::Done(self.pending(name)),
            },
            Command::Forget => match request.field(1) {
                None => usage(),
                Some(name) => self.forget(name),
            },
            Command::Flush => match request.field(1) {
                None => usage(),
                Some(name) => self.flush(name),
            },
            Command::Suspend | Command::Resume => match request.field(1) {
                None => Answer::FailedThenClose(command.usage().into_bytes()),
                Some(name) => self.suspend(name, command == Command::Suspend),
            },
            Command::Info => match request.field(1) {
                None => usage(),
                Some(name) => self.info(name),
            },
            Command::Last => match request.field(1) {
                None => usage(),
                Some(name) => self.last(name),
            },
            Command::First => match (request.field(1), request.field(2)) {
                (Some(name), Some(index)) => self.first(name, index),
                _ => usage(),
            },
            Command::Dump => match request.field(1) {
                None => usage(),
                Some(name) => self.dump(name),
            },
            Command::Fetch | Command::FetchBin => {
                if fields.len() < 3 {
                    return usage();
                }
                fetch::fetch(self, fields, command == Command::FetchBin)
            }
            Command::Create => match request.field(1) {
                None => usage(),
                Some(name) => super::create::create(self, name, &fields[2..]),
            },
            Command::Tune => {
                if fields.len() < 3 {
                    return usage();
                }
                super::tune::tune(self, fields)
            }
            Command::Batch | Command::Quit | Command::Wrote | Command::Dot => {
                unreachable!("{command:?} is handled by the connection")
            }
        }
    }

    /// The target of a joined name, or the `-B` refusal.
    pub(crate) fn locate(&self, joined: &[u8]) -> Result<Target, Answer> {
        self.names
            .locate(joined)
            .map_err(|Denied(text)| Answer::Failed(text))
    }

    /// Reads a file's header, with the reader's error text on failure.
    pub(crate) fn inspect(
        &self,
        target: &Target,
        joined: &[u8],
    ) -> Result<rondi::RrdInfo, Vec<u8>> {
        let file = target
            .open(Access::Read)
            .map_err(|error| opening(joined, &error))?;
        rondi::inspect_rrd_open_file(file, as_path(joined)).map_err(|error| naming(error, joined))
    }

    /// Queues the values of an `UPDATE` request or journal line.
    // Compatibility: a name without an entry must be an existing regular
    // RRD file, whose last update the first value must exceed; the
    // request counts in UpdatesReceived once its name is present; values
    // queue left to right until one is refused (RC-40 to RC-49).
    // Provenance: rrdcached(1) and black-box compatibility test.
    pub(crate) fn update(&self, name: &[u8], request: &Request<'_>, source: Source) -> Answer {
        // Rondi policy (RC-49): the journal records the request text as
        // sent, so a request it could not record whole is refused.
        if source == Source::Client && (request.rest.len() > 4095 || request.rest.contains(&0)) {
            return Answer::failed("Request must be under 4096 bytes without NUL");
        }
        self.state().stats.updates_received += 1;
        let joined = self.names.join(name);
        let target = match self.locate(&joined) {
            Ok(target) => target,
            Err(answer) => return answer,
        };
        let values = &request.fields[2..];
        // Rondi policy (RCD-60): at the memory bound the request writes
        // waiting files to make room, and is refused, before it is
        // journaled or acknowledged, only when there is nothing to write.
        // Replayed values were acknowledged, so they are kept; the write
        // below bounds them.
        let cost = values
            .iter()
            .map(|value| cache::value_cost(value))
            .sum::<usize>();
        let fits = |state: &State, extra: usize| {
            source == Source::Journal
                || state.held + cost + extra <= self.settings.max_pending_bytes
        };
        // The file is read without the lock; an entry removed meanwhile
        // sends the request back to read it.
        let mut last = None;
        let mut state = loop {
            if last.is_none() && !self.state().entries.contains_key(&joined) {
                match self.last_update(&target, &joined) {
                    Ok(time) => last = Some(time),
                    Err(answer) => return answer,
                }
            }
            let mut state = self.state();
            if state.entries.contains_key(&joined) {
                if fits(&state, 0) {
                    break state;
                }
                drop(state);
                if self.make_room() {
                    continue;
                }
                return Answer::failed(FULL);
            }
            let Some(time) = last.take() else {
                continue;
            };
            if !fits(&state, cache::entry_cost(&joined)) {
                drop(state);
                if self.make_room() {
                    continue;
                }
                return Answer::failed(FULL);
            }
            state.insert(&joined, time, now());
            break state;
        };
        // A request can outlast the time connections get to finish.
        if source == Source::Client && state.closed {
            return Answer::failed("Daemon is shutting down");
        }
        let now = now();
        let (count, refused) = state.add_values(&joined, values.iter().map(Vec::as_slice), now);
        if source == Source::Client {
            let line = [b"update ", request.rest].concat();
            state.journal_update(&joined, line, count);
        }
        // Rondi policy (RCD-60): once values take half of the room, a file is
        // written as soon as it is updated.
        let crowded = state.is_crowded(self.settings.max_pending_bytes);
        if source == Source::Journal && count > 0 && !state.replayed.contains(&joined) {
            state.replayed.insert(joined.clone());
        }
        if crowded && source == Source::Journal {
            // No write thread runs during a replay. Writing every file here
            // frees half of the room at once; writing only this one would
            // leave the cache crowded and cost a write for each line after.
            // The names are listed because a scan of the entries for each
            // line is slow when names alone keep the cache crowded.
            let names = std::mem::take(&mut state.replayed);
            drop(state);
            for name in names {
                self.write_entry(&name);
            }
        } else {
            let due = crowded || state.is_due(&joined, now, self.settings.write_interval);
            if due && state.enqueue(&joined) {
                self.queued.notify_one();
            }
            drop(state);
        }
        match refused {
            Some(refused) => Answer::failed(refused.text()),
            None if count == 0 => Answer::failed("No values updated."),
            None => Answer::Done(format!("0 errors, enqueued {count} value(s).\n").into_bytes()),
        }
    }

    /// Writes one waiting file, or waits for a write in progress. Returns
    /// false when neither is possible, so that no memory can be freed.
    fn make_room(&self) -> bool {
        while let Some(name) = self.next_queued() {
            if self.write_entry(&name) == Written::Done {
                return true;
            }
        }
        // Some files wait without being queued, for example after RESUME.
        let state = self.state();
        let waiting = state
            .entries
            .iter()
            .find(|(_, entry)| !entry.values.is_empty() && !entry.suspended && !entry.writing);
        if let Some(name) = waiting.map(|(name, _)| name.clone()) {
            drop(state);
            self.write_entry(&name);
            return true;
        }
        if state.entries.values().any(|entry| entry.writing) {
            drop(
                self.written
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
            return true;
        }
        false
    }

    /// Refuses updates from now on: the final write is about to start.
    pub(crate) fn close(&self) {
        self.state().closed = true;
    }

    /// The last update time of a file about to get a cache entry.
    fn last_update(&self, target: &Target, joined: &[u8]) -> Result<f64, Answer> {
        match target.status() {
            Err(error) if Errno::from_io_error(&error) == Some(Errno::NOENT) => {
                return Err(Answer::Failed([b"No such file: ", joined].concat()));
            }
            Err(error) => {
                return Err(Answer::failed(format!(
                    "stat failed with error {}.",
                    error.raw_os_error().unwrap_or(0)
                )));
            }
            Ok(status) if file_type(&status) != FileType::RegularFile => {
                return Err(Answer::Failed([b"Not a regular file: ", joined].concat()));
            }
            Ok(_) => {}
        }
        let info = self.inspect(target, joined).map_err(rrd_error)?;
        Ok(info.last_update as f64 + info.last_update_usec as f64 / 1e6)
    }

    fn pending(&self, name: &[u8]) -> Vec<u8> {
        let joined = self.names.join(name);
        let state = self.state();
        let values = state
            .entries
            .get(&joined)
            .map_or(&[][..], |entry| entry.values.as_slice());
        let mut reply = format!("{} updates pending\n", values.len()).into_bytes();
        for value in values {
            reply.extend_from_slice(value);
            reply.push(b'\n');
        }
        reply
    }

    fn forget(&self, name: &[u8]) -> Answer {
        let joined = self.names.join(name);
        if let Err(answer) = self.locate(&joined) {
            return answer;
        }
        let mut state = self.state();
        while state
            .entries
            .get(&joined)
            .is_some_and(|entry| entry.writing)
        {
            state = self
                .written
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if state.remove(&joined).is_none() {
            return Answer::failed("No such file or directory");
        }
        let mut line = b"forget ".to_vec();
        line.extend_from_slice(&protocol::escape(&joined));
        state.journal(&line);
        Answer::Done(b"0 Gone!\n".to_vec())
    }

    // Compatibility: FLUSH writes the entry before answering and counts in
    // FlushesReceived once its name is present; without an entry it
    // reports whether the name is a regular file (RC-50, RC-112).
    // Provenance: rrdcached(1) and black-box compatibility test.
    fn flush(&self, name: &[u8]) -> Answer {
        self.state().stats.flushes_received += 1;
        let joined = self.names.join(name);
        let target = match self.locate(&joined) {
            Ok(target) => target,
            Err(answer) => return answer,
        };
        if self.write_entry(&joined) != Written::Absent {
            return Answer::Done([b"0 Successfully flushed ", &joined[..], b".\n"].concat());
        }
        match target.status() {
            Ok(status) if file_type(&status) == FileType::RegularFile => {
                Answer::Done([b"0 Nothing to flush: ", &joined[..], b".\n"].concat())
            }
            _ => Answer::Failed([b"No such file: ", &joined[..], b"."].concat()),
        }
    }

    fn flush_all(&self) -> Vec<u8> {
        let mut state = self.state();
        let names = state.entries.keys().cloned().collect::<Vec<_>>();
        let queued = names.iter().filter(|name| state.enqueue(name)).count();
        drop(state);
        for _ in 0..queued {
            self.queued.notify_one();
        }
        b"0 Started flush.\n".to_vec()
    }

    fn queue_listing(&self) -> Vec<u8> {
        let state = self.state();
        let mut reply = format!("{} in queue.\n", state.queue.len()).into_bytes();
        for name in &state.queue {
            let count = state
                .entries
                .get(name)
                .map_or(0, |entry| entry.values.len());
            reply.extend_from_slice(format!("{count} ").as_bytes());
            reply.extend_from_slice(name);
            reply.push(b'\n');
        }
        reply
    }

    // Compatibility: SUSPEND and RESUME name an existing entry, and a
    // name without one closes the connection after the error (RC-110).
    // Provenance: rrdcached(1) and black-box compatibility test.
    fn suspend(&self, name: &[u8], suspend: bool) -> Answer {
        let joined = self.names.join(name);
        let mut state = self.state();
        let Some(entry) = state.entries.get_mut(&joined) else {
            return Answer::FailedThenClose(
                [&joined[..], b" - No such file or directory"].concat(),
            );
        };
        let outcome: &[u8] = match (suspend, entry.suspended) {
            (true, true) => b" already suspended\n",
            (false, false) => b" not suspended\n",
            (true, false) => b" suspended\n",
            (false, true) => b" resumed\n",
        };
        let text = [b"0 ", &joined[..], outcome].concat();
        let dequeue = suspend && entry.queued;
        entry.queued &= !suspend;
        entry.suspended = suspend;
        if dequeue {
            state.queue.retain(|queued| queued != &joined);
        }
        Answer::Done(text)
    }

    fn suspend_all(&self, suspend: bool) -> Vec<u8> {
        let mut state = self.state();
        let mut changed = 0;
        for entry in state.entries.values_mut() {
            if entry.suspended != suspend {
                entry.suspended = suspend;
                entry.queued &= !suspend;
                changed += 1;
            }
        }
        if suspend {
            state.queue.clear();
            format!("0 {changed} rrds suspend\n").into_bytes()
        } else {
            format!("0 {changed} rrds resumed\n").into_bytes()
        }
    }

    fn info(&self, name: &[u8]) -> Answer {
        let joined = self.names.join(name);
        let target = match self.locate(&joined) {
            Ok(target) => target,
            Err(answer) => return answer,
        };
        match self.inspect(&target, &joined) {
            Ok(info) => match info_reply(&joined, &info) {
                Ok(reply) => Answer::Done(reply),
                Err(message) => rrd_error(message),
            },
            Err(error) => rrd_error(error),
        }
    }

    // Compatibility: LAST answers the latest time the cache accepted for
    // the file, or else the file's last update, rounded down to a multiple
    // of the file's step; nothing is written first (RC-61, info-004).
    // Provenance: black-box compatibility test.
    fn last(&self, name: &[u8]) -> Answer {
        let joined = self.names.join(name);
        let target = match self.locate(&joined) {
            Ok(target) => target,
            Err(answer) => return answer,
        };
        match self.inspect(&target, &joined) {
            Ok(info) => {
                let cached = self.state().entries.get(&joined).map(|entry| entry.last);
                let last = match cached {
                    // The saturating conversion keeps a huge accepted
                    // time from wrapping.
                    Some(time) if time.is_finite() => time.floor() as i64,
                    _ => info.last_update,
                };
                let step = i64::try_from(info.step).unwrap_or(i64::MAX).max(1);
                let last = last.wrapping_sub(last.rem_euclid(step));
                Answer::Done(format!("0 {last}\n").into_bytes())
            }
            Err(error) => rrd_error(error),
        }
    }

    // Compatibility: the index is required and must be a whole decimal
    // field from 0 to 2147483647 (RC-62, RC-94). Provenance: black-box;
    // docs/compatibility/rrdcached.md RC-94.
    fn first(&self, name: &[u8], index: &[u8]) -> Answer {
        let Some(index) = protocol::int_field(index) else {
            let mut text = b"Invalid index specified: ".to_vec();
            text.extend_from_slice(index);
            return Answer::Failed(text);
        };
        let joined = self.names.join(name);
        let target = match self.locate(&joined) {
            Ok(target) => target,
            Err(answer) => return answer,
        };
        let info = match self.inspect(&target, &joined) {
            Ok(info) => info,
            Err(error) => return rrd_error(error),
        };
        match rondi::first_rrd_time_from_info(&info, index as usize) {
            Ok(first) => Answer::Done(format!("0 {first}\n").into_bytes()),
            Err(error) => rrd_error(naming(error, &joined)),
        }
    }

    // Compatibility: DUMP sends the XML with the DTD header and no status
    // line, then closes the connection; errors name the file as sent
    // (RC-95). Provenance: black-box compatibility test.
    // Rondi policy: DUMP is confined by -B like every other command.
    fn dump(&self, name: &[u8]) -> Answer {
        let joined = self.names.join(name);
        let target = match self.locate(&joined) {
            Ok(target) => target,
            Err(answer) => return answer,
        };
        self.write_entry(&joined);
        let failed = |what: &str, reason: String| {
            let mut text = name.to_vec();
            text.extend_from_slice(format!(": {what}: {reason}").as_bytes());
            Answer::Failed(text)
        };
        match target.status() {
            Err(error) => return failed("failed to stat", super::error_text(&error)),
            Ok(status) if file_type(&status) != FileType::RegularFile => {
                // errno 0, whose text the reference prints here.
                let none = std::io::Error::from_raw_os_error(0);
                return failed("failed to stat", super::error_text(&none));
            }
            Ok(_) => {}
        }
        let file = match target.open(Access::Read) {
            Ok(file) => file,
            Err(error) => return failed("failed to stat", super::error_text(&error)),
        };
        // Rondi policy (RC-95): the lock goes before anything is sent, so a
        // client that stops reading does not keep the file from updates.
        let dump = rondi::RrdDump::open(file, as_path(&joined)).and_then(|mut dump| {
            dump.release_lock()?;
            Ok(dump)
        });
        match dump {
            Ok(dump) => Answer::Dump(Box::new(dump)),
            Err(error) => failed("failed to relay dump", error.to_string()),
        }
    }

    /// Writes an entry's pending values to its file and waits for any
    /// write of it already in progress.
    // Compatibility: a write applies values up to the first one the file
    // refuses; the error is only logged, the values are dropped either way
    // and `wrote <name>` is journaled (RC-45, RCD-30). Provenance:
    // black-box compatibility test.
    pub(crate) fn write_entry(&self, name: &[u8]) -> Written {
        let mut state = self.state();
        loop {
            match state.entries.get(name) {
                None => return Written::Absent,
                Some(entry) if entry.writing => {
                    state = self
                        .written
                        .wait(state)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                Some(entry) if entry.suspended => return Written::Suspended,
                Some(_) => break,
            }
        }
        let values = state.take_values(name);
        if values.is_empty() {
            return Written::Done;
        }
        drop(state);
        self.apply(name, &values);
        let mut state = self.state();
        state.stats.updates_written += 1;
        state.stats.data_sets_written += values.len() as u64;
        // Rondi policy: the name is escaped as a request field, so a name
        // holding a space replays as itself and not as another entry; a
        // name without spaces or backslashes is written as upstream writes
        // it.
        let mut line = b"wrote ".to_vec();
        line.extend_from_slice(&protocol::escape(name));
        // Rondi policy: values that arrived during the write are journaled
        // now, so that a replay does not drop them with the written ones.
        state.finish_write(name, &line, now());
        if state.is_crowded(self.settings.max_pending_bytes) && state.enqueue(name) {
            self.queued.notify_one();
        }
        drop(state);
        self.written.notify_all();
        Written::Done
    }

    fn apply(&self, name: &[u8], values: &[Vec<u8>]) {
        let path = as_path(name);
        let file = match self.names.locate(name) {
            Ok(target) => target.open(Access::Write),
            Err(Denied(_)) => Err(std::io::Error::from(Errno::ACCESS)),
        };
        let result = match file {
            Ok(file) => {
                // A value that is not UTF-8 holds a byte no number or
                // timestamp can contain, so the replacement character
                // fails it just as the bytes would.
                let values = values
                    .iter()
                    .map(|value| String::from_utf8_lossy(value))
                    .collect::<Vec<_>>();
                let values = values.iter().map(AsRef::as_ref).collect::<Vec<&str>>();
                rondi::update_rrd_text_file_quiet(file, path, None, &values, false)
                    .map_err(|error| error.to_string())
            }
            Err(error) => Err(String::from_utf8_lossy(&opening(name, &error)).into_owned()),
        };
        if let Err(error) = result {
            // Compatibility: LOG_NOTICE (RCD-50). Provenance: black-box run.
            log::report(
                LogLevel::Notice,
                &format!("cannot write {}: {error}", path.display()),
            );
            tracing::warn!(path = %path.display(), error, "rrdcached_write_failed");
        }
    }

    /// Takes the next entry queued for a write thread.
    pub(crate) fn next_queued(&self) -> Option<Vec<u8>> {
        let mut state = self.state();
        let name = state.queue.pop_front()?;
        if let Some(entry) = state.entries.get_mut(&name) {
            entry.queued = false;
        }
        Some(name)
    }

    /// The `-f` pass: queue entries older than `-w`, drop entries idle for
    /// `idle` seconds, start a new journal file (RCD-40, RCD-41).
    pub(crate) fn flush_pass(&self, idle: i64) {
        let now = now();
        let mut state = self.state();
        let queued = state.enqueue_older_than(now, self.settings.write_interval);
        state.expire(now, idle);
        let rotation = state.begin_rotation();
        drop(state);
        for _ in 0..queued {
            self.queued.notify_one();
        }
        if let Some((closed, due)) = rotation {
            self.copy_waiting(closed, due);
        }
    }

    /// Copies the values of the entries `due` to a journal file of their own
    /// and removes the files older than generation `closed`.
    // Rondi policy (RCD-31): a value that only those files hold is copied
    // first, so a crash does not lose it, and a file that is never written,
    // such as a suspended one, cannot keep every journal. When the copy
    // fails the files stay, and the next pass tries again. Requests go on
    // meanwhile: the lock is held for one entry at a time and not while the
    // copy is written. What changes in between is in the new journal file.
    fn copy_waiting(&self, closed: u64, due: Vec<Vec<u8>>) {
        let mut copied = Vec::new();
        if !due.is_empty() {
            let copy = || {
                use std::io::Write as _;
                let file = match &self.state().journal {
                    Some(journal) => journal.start_copy()?,
                    None => return Ok(()),
                };
                let mut file = std::io::BufWriter::with_capacity(1 << 16, file);
                for name in due {
                    let lines = self.state().lines_to_copy(&name, closed);
                    if let Some(lines) = lines {
                        file.write_all(&lines)?;
                        copied.push(name);
                    }
                }
                // The older files, which may be on disk by now, are removed
                // for this one.
                file.into_inner()
                    .map_err(std::io::IntoInnerError::into_error)?
                    .sync_data()
            };
            let written: std::io::Result<()> = copy();
            if let Err(error) = written {
                copied.clear();
                if let Some(journal) = &self.state().journal {
                    journal.abandon_copy(&error);
                }
            }
        }
        self.state().finish_rotation(closed, &copied);
    }

    /// Names of the entries holding values.
    pub(crate) fn pending_names(&self) -> Vec<Vec<u8>> {
        self.state()
            .entries
            .iter()
            .filter(|(_, entry)| !entry.values.is_empty())
            .map(|(name, _)| name.clone())
            .collect()
    }

    pub(crate) fn journaled(&self) -> bool {
        self.state().journal.is_some()
    }

    /// Closes the journal, removing its files when `written`.
    pub(crate) fn finish(&self, written: bool) {
        self.state().finish_journal(written);
    }

    /// Replays the journal files found at startup, then starts a new
    /// journal file (RCD-31, RCD-32). Returns whether any update line was
    /// replayed.
    pub(crate) fn replay(&self, files: &[std::ffi::CString]) -> Result<bool, String> {
        let mut replayed = false;
        let files = match &self.state().journal {
            Some(journal) => journal.to_replay(files),
            None => return Ok(false),
        };
        for name in files {
            let opened = {
                let state = self.state();
                let Some(journal) = state.journal.as_ref() else {
                    return Ok(false);
                };
                match journal.open_for_replay(name) {
                    Ok(Some(file)) => file,
                    Ok(None) => {
                        log::report(
                            LogLevel::Warning,
                            &format!(
                                "skipping journal {}: not a regular file of this account",
                                journal.display(name).display()
                            ),
                        );
                        tracing::warn!(
                            journal = %journal.display(name).display(),
                            "rrdcached_journal_skipped"
                        );
                        continue;
                    }
                    Err(error) => {
                        return Err(format!(
                            "cannot read journal {}: {error}",
                            journal.display(name).display()
                        ));
                    }
                }
            };
            journal::each_line(opened, |line| {
                replayed |= self.replay_line(line);
            })?;
        }
        let mut state = self.state();
        state.replayed = HashSet::new();
        if let Some(journal) = &mut state.journal {
            journal
                .start()
                .map_err(|error| format!("cannot start a journal file: {error}"))?;
        }
        Ok(replayed)
    }

    // Compatibility: `update` (any case) queues values like UPDATE and
    // always counts in UpdatesReceived; `wrote` drops an entry's values;
    // `forget` removes the entry; anything else is skipped (RCD-32).
    // Provenance: black-box compatibility test.
    // Rondi policy: under -B a name outside the base directory is refused
    // like a request's, and values beyond half the memory bound are
    // written to their files at once.
    fn replay_line(&self, line: &[u8]) -> bool {
        let request = protocol::split(line);
        let Some(word) = request.field(0) else {
            return false;
        };
        let name = request.field(1);
        if word.eq_ignore_ascii_case(b"update") {
            let Some(name) = name else {
                self.state().stats.updates_received += 1;
                return false;
            };
            self.update(name, &request, Source::Journal);
            return true;
        }
        let Some(name) = name else {
            return false;
        };
        let joined = self.names.join(name);
        let mut state = self.state();
        if word.eq_ignore_ascii_case(b"wrote") {
            state.take_values(&joined);
            if let Some(entry) = state.entries.get_mut(&joined) {
                entry.writing = false;
            }
        } else if word.eq_ignore_ascii_case(b"forget") {
            state.remove(&joined);
        }
        false
    }
}

/// Where an `UPDATE` comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Client,
    Journal,
}

/// `%.10e`-style text; `NaN` for NaN as the reply prints it (RC-60).
fn info_float(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_owned()
    } else {
        fetch::c_exponent(value, 10)
    }
}

/// The `INFO` reply: `<key> <type> <value>` lines (RC-60).
// Compatibility: the keys of `rrdtool info`; type 0 is a float, 1 an
// integer, 2 a string. Provenance: rrdcached(1) and black-box
// compatibility test.
fn info_reply(joined: &[u8], info: &rondi::RrdInfo) -> Result<Vec<u8>, String> {
    let mut lines: Vec<Vec<u8>> = Vec::new();
    let mut line = |key: &[u8], kind: u8, value: &[u8]| {
        let mut text = key.to_vec();
        text.extend_from_slice(format!(" {kind} ").as_bytes());
        text.extend_from_slice(value);
        lines.push(text);
    };
    line(b"filename", 2, joined);
    line(b"rrd_version", 2, info.version.as_bytes());
    line(b"step", 1, info.step.to_string().as_bytes());
    line(b"last_update", 1, info.last_update.to_string().as_bytes());
    line(b"header_size", 1, info.header_size.to_string().as_bytes());
    for (index, source) in info.data_sources.iter().enumerate() {
        let key =
            |field: &str| [b"ds[".as_slice(), &source.raw_name, b"].", field.as_bytes()].concat();
        let bound = |value: Option<f64>| info_float(value.unwrap_or(f64::NAN));
        line(&key("index"), 1, index.to_string().as_bytes());
        line(&key("type"), 2, &source.raw_kind);
        // Compatibility: a COMPUTE source shows its expression where the
        // other types show heartbeat and bounds, as `rrdtool info` does
        // (compute.md CP-9). Provenance: black-box; rrdcached.md RC-60.
        if let Some(cdef) = &source.cdef {
            line(&key("cdef"), 2, cdef);
        } else {
            line(
                &key("minimal_heartbeat"),
                1,
                source.heartbeat.to_string().as_bytes(),
            );
            line(&key("min"), 0, bound(source.minimum).as_bytes());
            line(&key("max"), 0, bound(source.maximum).as_bytes());
        }
        line(&key("last_ds"), 2, &source.raw_last_value);
        line(&key("value"), 0, info_float(source.pdp_value).as_bytes());
        line(
            &key("unknown_sec"),
            1,
            source.unknown_seconds.to_string().as_bytes(),
        );
    }
    for (index, archive) in info.archives.iter().enumerate() {
        let key = |field: &str| format!("rra[{index}].{field}").into_bytes();
        line(&key("cf"), 2, &archive.raw_consolidation);
        line(&key("rows"), 1, archive.rows.to_string().as_bytes());
        line(
            &key("cur_row"),
            1,
            archive.current_row.to_string().as_bytes(),
        );
        line(
            &key("pdp_per_row"),
            1,
            archive.pdp_per_row.to_string().as_bytes(),
        );
        // Compatibility: a Holt-Winters archive prints its own parameter and
        // CDP keys instead of xff and the classic CDP lines.
        // Provenance: specification (docs/compatibility/holt-winters.md HW-3).
        if let Some(fields) = rondi::holt_winters::info_fields(archive, &info.version)? {
            for (field, value) in fields {
                let key = key(&field);
                match value {
                    rondi::holt_winters::InfoValue::Float(v) => {
                        line(&key, 0, info_float(v).as_bytes());
                    }
                    rondi::holt_winters::InfoValue::Uint(v) => {
                        line(&key, 1, v.to_string().as_bytes());
                    }
                    rondi::holt_winters::InfoValue::Text(t) => line(&key, 2, &t),
                }
            }
            continue;
        }
        line(&key("xff"), 0, info_float(archive.xff).as_bytes());
        for (slot, prep) in archive.cdp_prep.iter().enumerate() {
            let prep_key =
                |field: &str| format!("rra[{index}].cdp_prep[{slot}].{field}").into_bytes();
            line(&prep_key("value"), 0, info_float(prep.value).as_bytes());
            line(
                &prep_key("unknown_datapoints"),
                1,
                prep.unknown_datapoints.to_string().as_bytes(),
            );
        }
    }
    let mut reply = format!("{} Info for ", lines.len()).into_bytes();
    reply.extend_from_slice(joined);
    reply.extend_from_slice(b" follows\n");
    for line in lines {
        reply.extend_from_slice(&line);
        reply.push(b'\n');
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::fs::File;
    use std::os::unix::fs::PermissionsExt;

    fn open(base: &Path, journal: &Path) -> Shared {
        open_bounded(base, journal, 1 << 20)
    }

    fn open_bounded(base: &Path, journal: &Path, max_pending_bytes: usize) -> Shared {
        let (journal, files) = Journal::open(journal).unwrap();
        let shared = Shared::new(
            Names::new(Some(base), true).unwrap(),
            Settings {
                no_overwrite: false,
                recursive_create: false,
                write_interval: 3600,
                write_jitter: 0,
                flush_at_shutdown: false,
                max_pending_bytes,
            },
            Some(journal),
        );
        shared.replay(&files).unwrap();
        shared
    }

    fn pending(shared: &Shared) -> BTreeMap<Vec<u8>, Vec<String>> {
        shared
            .state()
            .entries
            .iter()
            .filter(|(_, entry)| !entry.values.is_empty())
            .map(|(name, entry)| {
                let values = entry.values.iter();
                let values = values.map(|value| String::from_utf8(value.clone()).unwrap());
                (name.clone(), values.collect())
            })
            .collect()
    }

    fn reply(answer: Answer) -> Vec<u8> {
        match answer {
            Answer::Done(text) => text,
            Answer::Dump(mut dump) => {
                let mut text = Vec::new();
                dump.write_to(rondi::RrdDumpHeader::Dtd, &mut text).unwrap();
                text
            }
            Answer::Failed(text) | Answer::FailedThenClose(text) => [b"-1 ", &text[..]].concat(),
            Answer::Fetch(_) => b"fetch".to_vec(),
        }
    }

    // Rondi policy (RC-95): a DUMP whose reply is not read yet does not keep
    // the file from updates and writes.
    #[test]
    fn an_unread_dump_does_not_hold_the_file() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let (base, journal) = (root.join("b"), root.join("j"));
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&journal).unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o700)).unwrap();
        rondi::create_rrd_file(
            base.join("a.rrd"),
            1_000_000_000,
            1,
            &["DS:x:GAUGE:600:U:U".to_owned()],
            &["RRA:AVERAGE:0.5:1:10".to_owned()],
            false,
        )
        .unwrap();
        let shared = Arc::new(open(&base, &journal));
        let unread = shared.execute(Command::Dump, b"DUMP a.rrd");
        assert!(matches!(unread, Answer::Dump(_)));
        let (done, finished) = std::sync::mpsc::channel();
        let worker = Arc::clone(&shared);
        std::thread::spawn(move || {
            worker.execute(Command::Update, b"UPDATE a.rrd 1000000001:1");
            worker.execute(Command::Flush, b"FLUSH a.rrd");
            done.send(()).unwrap();
        });
        finished
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the update waits for the dump");
        drop(unread);
        let info = rondi::inspect_rrd_file(base.join("a.rrd")).unwrap();
        assert_eq!(info.last_update, 1_000_000_001);
    }

    // Rondi policy (RC-80): CREATE inputs are confined under -B, and a FIFO,
    // a directory or an oversized file is refused without blocking.
    #[test]
    fn create_inputs_are_confined_and_bounded() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let (base, journal) = (root.join("b"), root.join("j"));
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&journal).unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o700)).unwrap();
        let definitions = [
            "DS:x:GAUGE:600:U:U".to_owned(),
            "RRA:AVERAGE:0.5:1:10".to_owned(),
        ];
        for directory in [&base, &root] {
            rondi::create_rrd_at(
                &File::open(directory).unwrap(),
                OsStr::new("a.rrd"),
                1_000_000_000,
                300,
                &definitions,
                false,
            )
            .unwrap();
        }
        std::os::unix::fs::symlink("a.rrd", base.join("link.rrd")).unwrap();
        std::fs::create_dir(base.join("dir.rrd")).unwrap();
        let fifo = std::ffi::CString::new(base.join("fifo.rrd").as_os_str().as_bytes()).unwrap();
        // SAFETY: mkfifo(2) reads a NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o644) }, 0);
        // A sparse file past the input bound.
        File::create(base.join("big.rrd"))
            .unwrap()
            .set_len(rondi::DAEMON_CREATE_MAX_INPUT_BYTES + 1)
            .unwrap();
        // Two valid sources padded to just over half the input bound: each
        // fits, both together do not.
        let padded = rondi::DAEMON_CREATE_MAX_INPUT_BYTES / 2 + 1;
        for name in ["p1.rrd", "p2.rrd"] {
            std::fs::copy(base.join("a.rrd"), base.join(name)).unwrap();
            File::options()
                .write(true)
                .open(base.join(name))
                .unwrap()
                .set_len(padded)
                .unwrap();
        }
        let root_text = root.to_str().unwrap();
        let cases = [
            ("-r a.rrd", "0 RRD created OK\n".to_owned()),
            ("-t a.rrd", "0 RRD created OK\n".to_owned()),
            (
                "-r fifo.rrd",
                "-1 RRD Error: Cannot open source RRD fifo.rrd".to_owned(),
            ),
            (
                "-t dir.rrd",
                "-1 RRD Error: Cannot open template RRD dir.rrd".to_owned(),
            ),
            (
                "-r big.rrd",
                "-1 RRD Error: Cannot open source RRD big.rrd".to_owned(),
            ),
            ("-r p1.rrd -r p1.rrd", "0 RRD created OK\n".to_owned()),
            (
                "-r p1.rrd -r p2.rrd",
                "-1 RRD Error: Cannot open source RRD p2.rrd".to_owned(),
            ),
            (
                "-r link.rrd",
                format!("-1 {root_text}/b/link.rrd: Permission denied"),
            ),
            (
                "-t ../a.rrd",
                format!("-1 {root_text}/b/../a.rrd: Permission denied"),
            ),
            (
                &format!("-r {root_text}/a.rrd"),
                format!("-1 {root_text}/a.rrd: Permission denied"),
            ),
        ];
        let shared = open(&base, &journal);
        for (inputs, expected) in &cases {
            let words = if inputs.starts_with("-t") {
                String::new()
            } else {
                definitions.join(" ")
            };
            let request = format!("CREATE n.rrd {inputs} {words}");
            let request = request.trim_end().as_bytes();
            let command = Command::find(protocol::split(request).field(0).unwrap()).unwrap();
            let answer = reply(shared.execute(command, request));
            assert_eq!(String::from_utf8_lossy(&answer), *expected, "{inputs}");
            let _ = std::fs::remove_file(base.join("n.rrd"));
        }
        shared.finish(false);
    }

    // Names and values holding spaces, backslashes and carriage returns
    // must replay as exactly the entries and values that were
    // acknowledged; none may turn into a line about another file.
    #[test]
    fn hostile_names_and_values_replay_as_written() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let base = root.join("b");
        let journal = root.join("j");
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&journal).unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o700)).unwrap();
        let directory = File::open(&base).unwrap();
        let definitions = [
            "DS:x:GAUGE:600:U:U".to_owned(),
            "RRA:AVERAGE:0.5:1:10".to_owned(),
        ];
        for name in [
            "victim.rrd",
            "victim.rrd x",
            "s p.rrd",
            "back\\slash.rrd",
            "cr\r.rrd",
        ] {
            rondi::create_rrd_at(
                &directory,
                OsStr::new(name),
                1_000_000_000,
                300,
                &definitions,
                false,
            )
            .unwrap();
        }
        let shared = open(&base, &journal);
        let requests: [&[u8]; 9] = [
            b"UPDATE victim.rrd 1000000300:7",
            b"UPDATE victim.rrd\\ x 1000000300:1",
            b"FLUSH victim.rrd\\ x",
            b"UPDATE victim.rrd\\ x 1000000600:1\\ forget\\ victim.rrd",
            b"UPDATE s\\ p.rrd 1000000300:1 1000000600:2\\ x",
            b"UPDATE back\\\\slash.rrd 1000000300:1\\\\",
            b"UPDATE cr\r.rrd 1000000300:1\r",
            b"UPDATE victim.rrd 1000000600:8 x\\",
            b"FORGET s\\ p.rrd",
        ];
        for request in requests {
            let command = Command::find(protocol::split(request).field(0).unwrap()).unwrap();
            let answer = reply(shared.execute(command, request));
            assert!(!answer.starts_with(b"-1 No such"), "{answer:?}");
        }
        let before = pending(&shared);
        let key = |name: &str| base.join(name).as_os_str().as_bytes().to_vec();
        assert_eq!(
            before.get(&key("victim.rrd")),
            Some(&vec!["1000000300:7".to_owned(), "1000000600:8".to_owned()])
        );
        assert_eq!(
            before.get(&key("victim.rrd x")),
            Some(&vec!["1000000600:1 forget victim.rrd".to_owned()])
        );
        assert_eq!(
            before.get(&key("back\\slash.rrd")),
            Some(&vec!["1000000300:1\\".to_owned()])
        );
        assert_eq!(
            before.get(&key("cr\r.rrd")),
            Some(&vec!["1000000300:1\r".to_owned()])
        );
        assert!(!before.contains_key(&key("s p.rrd")));
        shared.finish(false);
        drop(shared);

        let replayed = open(&base, &journal);
        assert_eq!(pending(&replayed), before);
    }

    // RC-16: a reader's text names a file that is not UTF-8 as sent.
    #[test]
    fn errors_name_files_as_sent() {
        let joined = b"/b/\xe9.rrd";
        let shown = String::from_utf8_lossy(joined);
        assert_eq!(
            naming(format!("'{shown}' is not an RRD file: {shown}"), joined),
            b"'/b/\xe9.rrd' is not an RRD file: /b/\xe9.rrd"
        );
        assert_eq!(naming("plain /b/a.rrd", b"/b/a.rrd"), b"plain /b/a.rrd");
        assert_eq!(
            opening(joined, &std::io::Error::from(Errno::NOENT)),
            b"opening '/b/\xe9.rrd': No such file or directory"
        );
    }

    // Rondi policy (RCD-60): at the memory bound a request writes waiting
    // values to make room. With nothing to write it is refused before it is
    // journaled, so replay cannot bring it back.
    #[test]
    fn values_past_the_memory_bound_are_refused_unjournaled() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let (base, journal) = (root.join("b"), root.join("j"));
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&journal).unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o700)).unwrap();
        rondi::create_rrd_at(
            &File::open(&base).unwrap(),
            OsStr::new("a.rrd"),
            1_000_000_000,
            300,
            &[
                "DS:x:GAUGE:600:U:U".to_owned(),
                "RRA:AVERAGE:0.5:1:10".to_owned(),
            ],
            false,
        )
        .unwrap();
        let bound = cache::entry_cost(base.join("a.rrd").as_os_str().as_bytes())
            + cache::value_cost(b"1000000300:1");
        let shared = open_bounded(&base, &journal, bound);
        let update = |time: u32| {
            let request = format!("UPDATE a.rrd {time}:1");
            reply(shared.execute(Command::Update, request.as_bytes()))
        };
        let queued = b"0 errors, enqueued 1 value(s).\n";
        assert_eq!(update(1_000_000_300), queued);
        assert_eq!(update(1_000_000_600), queued);
        assert_eq!(
            rondi::inspect_rrd_file(base.join("a.rrd"))
                .unwrap()
                .last_update,
            1_000_000_300
        );
        shared.execute(Command::Suspend, b"SUSPEND a.rrd");
        assert_eq!(update(1_000_000_900), [b"-1 ", FULL.as_bytes()].concat());
        shared.finish(false);
        drop(shared);
        let replayed = open(&base, &journal);
        assert_eq!(
            pending(&replayed).into_values().next().unwrap(),
            ["1000000600:1"]
        );
    }

    // Rondi policy (RCD-30): values that arrive while their file is being
    // written are journaled after the `wrote` line, so every one of them
    // replays, with or without early writes, however many there are.
    #[test]
    fn values_that_arrive_during_a_write_replay() {
        for bound in [1 << 20, 1] {
            let temp = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(temp.path()).unwrap();
            let (base, journal) = (root.join("b"), root.join("j"));
            std::fs::create_dir(&base).unwrap();
            std::fs::create_dir(&journal).unwrap();
            std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o700)).unwrap();
            let path = base.join("a.rrd");
            rondi::create_rrd_file(
                &path,
                1_000_000_000,
                1,
                &["DS:x:GAUGE:600:U:U".to_owned()],
                &["RRA:AVERAGE:0.5:1:1000".to_owned()],
                false,
            )
            .unwrap();
            let name = path.as_os_str().as_bytes();
            let shared = open(&base, &journal);
            let update = |seconds: std::ops::RangeInclusive<u32>| {
                let mut request = b"UPDATE a.rrd".to_vec();
                for second in seconds {
                    request.extend(format!(" {}:{second}", 1_000_000_000 + second).into_bytes());
                }
                assert!(reply(shared.execute(Command::Update, &request)).starts_with(b"0 "));
            };
            update(1..=2);
            let written = shared.state().take_values(name);
            // More than one journal line may hold (8192 bytes).
            for start in (3..900).step_by(100) {
                update(start..=start + 99);
            }
            let held = shared.state().held;
            shared.apply(name, &written);
            shared.state().finish_write(name, b"wrote a.rrd", now());
            let state = shared.state();
            assert!(held > state.held, "waiting journal lines count as memory");
            assert_eq!(state.held, state.unwritten + cache::entry_cost(name));
            drop(state);
            update(903..=903);
            shared.finish(false);
            drop(shared);

            let replayed = open_bounded(&base, &journal, bound);
            for name in replayed.pending_names() {
                replayed.write_entry(&name);
            }
            let info = rondi::inspect_rrd_file(&path).unwrap();
            assert_eq!(info.last_update, 1_000_000_903);
            let rows = rondi::fetch_rrd_file(&path, "AVERAGE", 1_000_000_000, 1_000_000_903, 1);
            let rows = rows.unwrap();
            for second in 1..=903_u32 {
                assert_eq!(
                    rows.rows[second as usize - 1].values[0],
                    Some(f64::from(second)),
                    "bound {bound}, second {second}"
                );
            }
        }
    }

    // Rondi policy (RCD-31): rotation keeps the values not yet written,
    // however long that takes, in no more than three journal files.
    #[test]
    fn rotation_keeps_unwritten_values() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let (base, journal) = (root.join("b"), root.join("j"));
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&journal).unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o700)).unwrap();
        rondi::create_rrd_file(
            base.join("a.rrd"),
            1_000_000_000,
            1,
            &["DS:x:GAUGE:600:U:U".to_owned()],
            &["RRA:AVERAGE:0.5:1:10".to_owned()],
            false,
        )
        .unwrap();
        let count = || std::fs::read_dir(&journal).unwrap().count();
        let shared = open(&base, &journal);
        shared.execute(Command::Update, b"UPDATE a.rrd 1000000001:1");
        shared.flush_pass(3600);
        shared.execute(Command::Update, b"UPDATE a.rrd 1000000002:2");
        for _ in 0..4 {
            shared.flush_pass(3600);
            assert!(count() <= 3);
            let copy = root.join("copy");
            std::fs::create_dir(&copy).unwrap();
            std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o700)).unwrap();
            for file in std::fs::read_dir(&journal).unwrap() {
                let file = file.unwrap();
                std::fs::copy(file.path(), copy.join(file.file_name())).unwrap();
            }
            let crashed = open(&base, &copy);
            assert_eq!(
                pending(&crashed).into_values().collect::<Vec<_>>(),
                [["1000000001:1", "1000000002:2"]]
            );
            drop(crashed);
            std::fs::remove_dir_all(&copy).unwrap();
        }
        shared.finish(false);
        drop(shared);
        let shared = open(&base, &journal);
        assert_eq!(
            pending(&shared).into_values().collect::<Vec<_>>(),
            [["1000000001:1", "1000000002:2"]]
        );
        for name in shared.pending_names() {
            shared.write_entry(&name);
        }
        for _ in 0..3 {
            shared.flush_pass(3600);
        }
        assert_eq!(count(), 2, "written values need no old journals");
        shared.finish(false);
    }

    // Rondi policy (RCD-31): a crash at any point of a rotation loses no
    // waiting value and stores no wrong one, whether the replay keeps the
    // values or writes them early, and also when a copy failed before.
    #[test]
    fn interrupted_journal_copies_lose_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let (base, journal) = (root.join("b"), root.join("j"));
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&journal).unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = base.join("a\\ b.rrd");
        let create = || {
            let _ = std::fs::remove_file(&path);
            rondi::create_rrd_file(
                &path,
                1_000_000_000,
                1,
                &["DS:x:GAUGE:600:U:U".to_owned()],
                &["RRA:AVERAGE:0.5:1:100".to_owned()],
                false,
            )
            .unwrap();
        };
        let files = || {
            std::fs::read_dir(&journal)
                .unwrap()
                .map(|file| file.unwrap())
                .filter(|file| file.file_type().unwrap().is_file())
                .map(|file| (file.file_name(), std::fs::read(file.path()).unwrap()))
                .collect::<BTreeMap<_, _>>()
        };
        // Replays `files` as a crash would leave them. The file must then
        // hold the values 1 to `last`.
        let check = |files: &BTreeMap<std::ffi::OsString, Vec<u8>>, last: u32, label: &str| {
            for bound in [1 << 20, 700, 600, 500, 1] {
                create();
                let crashed = tempfile::tempdir_in(&root).unwrap();
                for (name, contents) in files {
                    std::fs::write(crashed.path().join(name), contents).unwrap();
                }
                let shared = open_bounded(&base, crashed.path(), bound);
                for name in shared.pending_names() {
                    shared.write_entry(&name);
                }
                let end = 1_000_000_000 + i64::from(last);
                let rows = rondi::fetch_rrd_file(&path, "AVERAGE", 1_000_000_000, end, 1).unwrap();
                let values = rows.rows.iter().map(|row| row.values[0]);
                assert_eq!(
                    values.take(last as usize).collect::<Vec<_>>(),
                    (1..=last).map(|n| Some(f64::from(n))).collect::<Vec<_>>(),
                    "{label}, bound {bound}"
                );
            }
        };
        create();
        let shared = open(&base, &journal);
        let mut last = 0;
        let mut update = |count: u32| {
            let mut request = b"UPDATE a\\\\\\ b.rrd".to_vec();
            for n in last + 1..=last + count {
                request.extend(format!(" {}:{n}", 1_000_000_000 + n).into_bytes());
            }
            last += count;
            assert!(reply(shared.execute(Command::Update, &request)).starts_with(b"0 "));
            last
        };
        update(1);
        let blocker = journal.join("rondi.journal.copy");
        for pass in 0..8 {
            // Values of one and of several lines in every file.
            update(2);
            let last = update(1);
            // The buffer reaches the closed file with the rotation.
            let before = files();
            if (2..5).contains(&pass) {
                let _ = std::fs::create_dir(&blocker);
            } else {
                let _ = std::fs::remove_dir(&blocker);
            }
            shared.flush_pass(3600);
            let after = files();
            check(&after, last, &format!("after pass {pass}"));
            // Before the old files are removed, with an unfinished copy.
            let mut both = before.clone();
            both.extend(after.clone());
            check(&both, last, &format!("before removal in pass {pass}"));
            // A kill between two removals leaves any part of the old files.
            let old = before
                .keys()
                .filter(|name| !after.contains_key(*name))
                .collect::<Vec<_>>();
            for kept in 0..1_u32 << old.len() {
                let mut some = both.clone();
                some.retain(|name, _| {
                    old.iter()
                        .position(|old| *old == name)
                        .is_none_or(|at| kept & (1 << at) != 0)
                });
                check(&some, last, &format!("removal {kept:b} in pass {pass}"));
            }
            both.retain(|name, _| {
                let name_is_new = !before.contains_key(name);
                !(name_is_new && name.as_bytes().ends_with(b".full"))
            });
            both.insert("rondi.journal.copy".into(), b"update a".to_vec());
            check(&both, last, &format!("before the copy in pass {pass}"));
            if !(2..5).contains(&pass) {
                assert!(after.len() <= 3, "{:?}", after.keys());
            }
        }
        shared.finish(true);
        assert_eq!(files().len(), 0);
    }

    // Rondi policy (RCD-31): when a file being written keeps an old journal,
    // the ones before it stay too: without them the replay of another file
    // would start in the middle.
    #[test]
    fn a_write_in_progress_keeps_every_old_journal() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let (base, journal) = (root.join("b"), root.join("j"));
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&journal).unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o700)).unwrap();
        for name in ["a.rrd", "b.rrd"] {
            rondi::create_rrd_file(
                base.join(name),
                1_000_000_000,
                1,
                &["DS:x:GAUGE:600:U:U".to_owned()],
                &["RRA:AVERAGE:0.5:1:10".to_owned()],
                false,
            )
            .unwrap();
        }
        let blocker = journal.join("rondi.journal.copy");
        let shared = open(&base, &journal);
        std::fs::create_dir(&blocker).unwrap();
        shared.execute(Command::Update, b"UPDATE a.rrd 1000000001:1");
        shared.flush_pass(3600);
        shared.execute(Command::Update, b"UPDATE a.rrd 1000000002:2");
        shared.execute(Command::Update, b"UPDATE b.rrd 1000000001:1");
        shared.flush_pass(3600);
        std::fs::remove_dir(&blocker).unwrap();
        let written = base.join("b.rrd");
        let written = written.as_os_str().as_bytes();
        shared.state().take_values(written);
        let check = |label: &str| {
            let copy = tempfile::tempdir_in(&root).unwrap();
            for file in std::fs::read_dir(&journal).unwrap() {
                let file = file.unwrap();
                if file.file_type().unwrap().is_file() {
                    std::fs::copy(file.path(), copy.path().join(file.file_name())).unwrap();
                }
            }
            let replayed = open(&base, copy.path());
            assert_eq!(
                pending(&replayed).into_values().collect::<Vec<_>>(),
                [vec!["1000000001:1", "1000000002:2"], vec!["1000000001:1"]],
                "{label}"
            );
        };
        shared.flush_pass(3600);
        check("one copy");
        // Rotations that make no copy, because it fails or because the other
        // file is being written too.
        std::fs::create_dir(&blocker).unwrap();
        shared.flush_pass(3600);
        check("failed copy");
        std::fs::remove_dir(&blocker).unwrap();
        let other = base.join("a.rrd");
        shared.state().take_values(other.as_os_str().as_bytes());
        shared.flush_pass(3600);
        check("nothing to copy");
        shared.finish(false);
    }

    // Rondi policy (RCD-31): requests and writes go on during a rotation.
    // Whatever they interleave with, a restart finds every value.
    #[test]
    fn updates_during_journal_copies_replay() {
        const FILES: u32 = 4;
        const VALUES: u32 = 3000;
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let (base, journal) = (root.join("b"), root.join("j"));
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&journal).unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = |file: u32| base.join(format!("{file}.rrd"));
        for file in 0..FILES {
            rondi::create_rrd_file(
                path(file),
                1_000_000_000,
                1,
                &["DS:x:GAUGE:600:U:U".to_owned()],
                &[format!("RRA:AVERAGE:0.5:1:{VALUES}")],
                false,
            )
            .unwrap();
        }
        let shared = open(&base, &journal);
        let done = std::sync::atomic::AtomicBool::new(false);
        let relaxed = std::sync::atomic::Ordering::Relaxed;
        std::thread::scope(|scope| {
            let clients = [0, 1].map(|client| {
                let shared = &shared;
                scope.spawn(move || {
                    for n in 1..=VALUES {
                        for file in (client..FILES).step_by(2) {
                            let request = format!("UPDATE {file}.rrd {}:{n}", 1_000_000_000 + n);
                            let answer = shared.execute(Command::Update, request.as_bytes());
                            assert!(reply(answer).starts_with(b"0 "));
                        }
                    }
                })
            });
            // File 0 is never written here, so each pass copies its values.
            scope.spawn(|| {
                while !done.load(relaxed) {
                    for file in 1..FILES {
                        shared.write_entry(path(file).as_os_str().as_bytes());
                        std::thread::yield_now();
                    }
                }
            });
            scope.spawn(|| {
                while !done.load(relaxed) {
                    shared.flush_pass(3600);
                }
            });
            for client in clients {
                client.join().unwrap();
            }
            done.store(true, relaxed);
        });
        shared.finish(false);
        drop(shared);
        let replayed = open(&base, &journal);
        for name in replayed.pending_names() {
            replayed.write_entry(&name);
        }
        for file in 0..FILES {
            let end = 1_000_000_000 + i64::from(VALUES);
            let rows = rondi::fetch_rrd_file(path(file), "AVERAGE", 1_000_000_000, end, 1).unwrap();
            for n in 1..=VALUES {
                assert_eq!(
                    rows.rows[n as usize - 1].values[0],
                    Some(f64::from(n)),
                    "file {file}"
                );
            }
        }
    }

    // Rondi policy (RCD-60): names a replay drops leave its list of files to
    // write, or a long journal could grow the list past the memory bound.
    #[test]
    fn a_replay_lists_only_files_with_values() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let base = root.join("b");
        let journal = root.join("j");
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&journal).unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o700)).unwrap();
        for name in ["a", "b", "c"] {
            rondi::create_rrd_file(
                base.join(name),
                1_000_000_000,
                1,
                &["DS:x:GAUGE:600:U:U".to_owned()],
                &["RRA:AVERAGE:0.5:1:10".to_owned()],
                false,
            )
            .unwrap();
        }
        let shared = open(&base, &journal);
        for line in [
            "update a 1000000001:1",
            "update b 1000000001:1",
            "update c 1000000001:1",
            "forget a",
            "wrote b",
        ] {
            shared.replay_line(line.as_bytes());
        }
        let left = base.join("c").as_os_str().as_bytes().to_vec();
        assert_eq!(shared.state().replayed, HashSet::from([left]));
    }

    // Rondi policy (RCD-60): a replay past half the memory bound writes every
    // waiting file, not one file for each line, which would make the start
    // after a full cache take minutes.
    #[test]
    fn a_crowded_replay_writes_files_together() {
        const FILES: u32 = 20;
        const VALUES: u32 = 50;
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let (base, journal) = (root.join("b"), root.join("j"));
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&journal).unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut lines = String::new();
        for file in 0..FILES {
            rondi::create_rrd_file(
                base.join(format!("{file}.rrd")),
                1_000_000_000,
                1,
                &["DS:x:GAUGE:600:U:U".to_owned()],
                &["RRA:AVERAGE:0.5:1:100".to_owned()],
                false,
            )
            .unwrap();
            // One file after the other, as a journal copy has them.
            for n in 1..=VALUES {
                lines += &format!("update {file}.rrd {}:{n}\n", 1_000_000_000 + n);
            }
        }
        std::fs::write(journal.join("rrd.journal.1000000000.000001"), lines).unwrap();
        let entry = cache::entry_cost(base.join("10.rrd").as_os_str().as_bytes());
        let value = cache::value_cost(b"1000000001:10");
        // Room for half of the values, so the replay is crowded at a quarter.
        let bound = FILES as usize * (entry + VALUES as usize * value / 2);
        let shared = open_bounded(&base, &journal, bound);
        let written = shared.state().stats.updates_written;
        assert!((1..=u64::from(3 * FILES)).contains(&written), "{written}");
        for name in shared.pending_names() {
            shared.write_entry(&name);
        }
        for file in 0..FILES {
            let info = rondi::inspect_rrd_file(base.join(format!("{file}.rrd"))).unwrap();
            assert_eq!(info.last_update, 1_000_000_000 + i64::from(VALUES));
        }
    }

    // Rondi policy (RCD-60): files that wait without being queued, here
    // after RESUMEALL, are written to make room too.
    #[test]
    fn resumed_files_make_room() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let (base, journal) = (root.join("b"), root.join("j"));
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&journal).unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o700)).unwrap();
        for name in ["a.rrd", "b.rrd"] {
            rondi::create_rrd_file(
                base.join(name),
                1_000_000_000,
                1,
                &["DS:x:GAUGE:600:U:U".to_owned()],
                &["RRA:AVERAGE:0.5:1:10".to_owned()],
                false,
            )
            .unwrap();
        }
        let entry = cache::entry_cost(base.join("a.rrd").as_os_str().as_bytes());
        let bound = 2 * entry + 3 * cache::value_cost(b"1000000001:1");
        let shared = open_bounded(&base, &journal, bound);
        let update = |request: &[u8]| reply(shared.execute(Command::Update, request));
        let full = [b"-1 ", FULL.as_bytes()].concat();
        update(b"UPDATE a.rrd 1000000001:1");
        shared.execute(Command::SuspendAll, b"SUSPENDALL");
        assert!(update(b"UPDATE a.rrd 1000000002:1 1000000003:1").starts_with(b"0 "));
        assert_eq!(update(b"UPDATE b.rrd 1000000001:1"), full);
        shared.execute(Command::ResumeAll, b"RESUMEALL");
        assert_eq!(shared.next_queued(), None);
        assert!(update(b"UPDATE b.rrd 1000000001:1").starts_with(b"0 "));
        shared.close();
        assert_eq!(
            update(b"UPDATE b.rrd 1000000002:1"),
            b"-1 Daemon is shutting down"
        );
        shared.finish(false);
    }

    // Rondi policy (RCD-60): from half the memory bound on, updated files
    // are queued for writing, and a replay writes them itself, so neither a
    // busy daemon nor a restart after a crash loses acknowledged values.
    #[test]
    fn values_past_half_the_memory_bound_are_written_early() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let (base, journal) = (root.join("b"), root.join("j"));
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&journal).unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o700)).unwrap();
        for name in ["a.rrd", "b.rrd"] {
            rondi::create_rrd_at(
                &File::open(&base).unwrap(),
                OsStr::new(name),
                1_000_000_000,
                1,
                &[
                    "DS:x:GAUGE:600:U:U".to_owned(),
                    "RRA:AVERAGE:0.5:1:10".to_owned(),
                ],
                false,
            )
            .unwrap();
        }
        let update = |shared: &Shared, name: &str, second: u32| {
            let request = format!("UPDATE {name} {}:1", 1_000_000_000 + second);
            assert_eq!(
                reply(shared.execute(Command::Update, request.as_bytes())),
                b"0 errors, enqueued 1 value(s).\n"
            );
        };
        let value = cache::value_cost(b"1000000001:1");
        let last = |name: &str| {
            rondi::inspect_rrd_file(base.join(name))
                .unwrap()
                .last_update
        };

        let entries = ["a.rrd", "b.rrd"]
            .map(|name| cache::entry_cost(base.join(name).as_os_str().as_bytes()));
        let bound = 200 * value + entries.iter().sum::<usize>();
        let half = 100;
        let shared = open_bounded(&base, &journal, bound);
        for second in 1..half {
            update(&shared, "a.rrd", second);
        }
        assert_eq!(shared.next_queued(), None);
        update(&shared, "b.rrd", 1);
        let queued = shared.next_queued().unwrap();
        assert!(queued.ends_with(b"/b.rrd"));
        update(&shared, "a.rrd", half);
        shared.write_entry(&shared.next_queued().unwrap());
        assert_eq!(last("a.rrd"), 1_000_000_000 + i64::from(half));
        shared.finish(false);
        drop(shared);

        // A journal with more values than fit still replays in full.
        let shared = open(&base, &journal);
        for second in half + 1..half + 50 {
            update(&shared, "a.rrd", second);
        }
        shared.finish(false);
        drop(shared);
        let replayed = open_bounded(&base, &journal, 8 * value);
        assert!(replayed.state().unwritten <= 4 * value);
        for name in replayed.pending_names() {
            replayed.write_entry(&name);
        }
        assert_eq!(last("a.rrd"), 1_000_000_000 + i64::from(half + 49));
        assert_eq!(last("b.rrd"), 1_000_000_001);
        assert_eq!(replayed.state().unwritten, 0);
    }

    #[test]
    fn rrdcached_info_prints_hw_fields() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let base = root.join("b");
        let journal = root.join("j");
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&journal).unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o700)).unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../rondi-cli/tests/data/hw/inputs/hwimp.rrd");
        std::fs::copy(source, base.join("hwimp.rrd")).unwrap();
        let shared = open(&base, &journal);
        let answer = reply(shared.execute(Command::Info, b"INFO hwimp.rrd"));
        let text = String::from_utf8(answer).unwrap();
        assert!(text.contains("rra[1].alpha 0 1.0000000000e-01\n"), "{text}");
        assert!(
            text.contains("rra[5].cdp_prep[0].history 2 000000000\n"),
            "{text}"
        );
        assert!(!text.contains("rra[1].xff"), "{text}");
        shared.finish(false);
    }

    #[test]
    fn rrdcached_last_does_not_underflow_at_i64_min() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let (base, journal) = (root.join("b"), root.join("j"));
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&journal).unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o700)).unwrap();
        let rrd = base.join("min.rrd");
        rondi::create_rrd_file(
            &rrd,
            1_000_000_000,
            300,
            &["DS:x:GAUGE:600:U:U".to_owned()],
            &["RRA:AVERAGE:0.5:1:4".to_owned()],
            false,
        )
        .unwrap();
        // Patch live_head.last_up (immediately after stat_head + ds_def + rra_def) to i64::MIN.
        let mut bytes = std::fs::read(&rrd).unwrap();
        let live_offset = 128 + 120 + 120;
        bytes[live_offset..live_offset + 8].copy_from_slice(&i64::MIN.to_le_bytes());
        std::fs::write(&rrd, bytes).unwrap();

        let shared = open(&base, &journal);
        let answer = reply(shared.execute(Command::Last, b"LAST min.rrd"));
        let expected = i64::MIN.wrapping_sub(i64::MIN.rem_euclid(300));
        assert_eq!(answer, format!("0 {expected}\n").into_bytes());
        shared.finish(false);
    }

    #[test]
    fn forget_and_suspended_write_entry_wait_for_in_flight_write() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let (base, journal) = (root.join("b"), root.join("j"));
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&journal).unwrap();
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o700)).unwrap();
        let rrd = base.join("inflight.rrd");
        rondi::create_rrd_file(
            &rrd,
            1_000_000_000,
            300,
            &["DS:x:GAUGE:600:U:U".to_owned()],
            &["RRA:AVERAGE:0.5:1:4".to_owned()],
            false,
        )
        .unwrap();
        let shared = std::sync::Arc::new(open(&base, &journal));
        assert_eq!(
            reply(shared.execute(Command::Update, b"UPDATE inflight.rrd 1000000300:1")),
            b"0 errors, enqueued 1 value(s).\n"
        );
        let key = shared.names.join(b"inflight.rrd");
        {
            let mut state = shared.state();
            let entry = state.entries.get_mut(&key).unwrap();
            entry.writing = true;
            entry.suspended = true;
        }
        let s1 = std::sync::Arc::clone(&shared);
        let k1 = key.clone();
        let writer = std::thread::spawn(move || s1.write_entry(&k1));
        std::thread::sleep(std::time::Duration::from_millis(80));
        assert!(!writer.is_finished());
        {
            let mut state = shared.state();
            state.entries.get_mut(&key).unwrap().writing = false;
        }
        shared.written.notify_all();
        assert_eq!(writer.join().unwrap(), Written::Suspended);

        {
            let mut state = shared.state();
            state.entries.get_mut(&key).unwrap().writing = true;
        }
        let s2 = std::sync::Arc::clone(&shared);
        let forgetter =
            std::thread::spawn(move || reply(s2.execute(Command::Forget, b"FORGET inflight.rrd")));
        std::thread::sleep(std::time::Duration::from_millis(80));
        assert!(!forgetter.is_finished());
        {
            let mut state = shared.state();
            state.entries.get_mut(&key).unwrap().writing = false;
        }
        shared.written.notify_all();
        assert_eq!(forgetter.join().unwrap(), b"0 Gone!\n");
        shared.finish(false);
    }
}
