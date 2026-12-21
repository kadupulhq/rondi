//! `TUNE <file> <argc> <argv0> <args...>` (RC-90 to RC-92).

use super::files::{Access, Target};
use super::service::{Answer, Shared};
use rondi::{HeaderOption, HwTuneOption};
use std::ffi::{CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// The `rrdtool tune` options: short letter, long name.
const OPTIONS: &[(u8, &str)] = &[
    (b'h', "heartbeat"),
    (b'i', "minimum"),
    (b'a', "maximum"),
    (b'd', "data-source-type"),
    (b'r', "data-source-rename"),
    (b'p', "deltapos"),
    (b'n', "deltaneg"),
    (b'f', "failure-threshold"),
    (b'w', "window-length"),
    (b'x', "alpha"),
    (b'y', "beta"),
    (b'z', "gamma"),
    (b'v', "gamma-deviation"),
    (b's', "smoothing-window"),
    (b'S', "smoothing-window-deviation"),
    (b'b', "aberrant-reset"),
    (b't', "step"),
    (b'D', "daemon"),
];

/// The argument count of a `TUNE` request, if it is valid.
// Compatibility: the count is a whole decimal field from 1 to 2147483647
// (`2x`, `3.0`, `0x3` and `0` are invalid) (RC-94). Provenance:
// black-box; docs/compatibility/rrdcached.md RC-94.
fn argument_count(field: &[u8]) -> Option<usize> {
    super::protocol::int_field(field)
        .filter(|&count| count > 0)
        .and_then(|count| usize::try_from(count).ok())
}

/// An unlocked [`std::fs::File`] handle whose drop coordinates with
/// [`rondi::close_rrd_unlocked`] so an early error or option-only `TUNE`
/// cannot strip an active POSIX `fcntl` record lock held by another worker.
struct UnlockedFile(Option<std::fs::File>);

impl UnlockedFile {
    fn as_file(&self) -> &std::fs::File {
        self.0.as_ref().expect("open until into_inner or drop")
    }

    fn into_inner(mut self) -> std::fs::File {
        self.0.take().expect("open until into_inner")
    }
}

impl Drop for UnlockedFile {
    fn drop(&mut self) {
        if let Some(file) = self.0.take() {
            rondi::close_rrd_unlocked(file);
        }
    }
}

// Compatibility: the argument count must be a positive number and match
// the words sent; the file is opened read-write before the options are
// read; options are read like getopt_long, letting other words through;
// each option is applied in order and the first failing one stops the
// rest, keeping the settings before it (RC-90). Provenance: black-box
// compatibility test.
// Rondi policy (RC-91): a count larger than the words sent is answered
// with the count error instead of reading past the request.
pub(crate) fn tune(shared: &Shared, fields: &[Vec<u8>]) -> Answer {
    let failed = |text: String| Answer::Failed(text.into_bytes());
    let invalid_count = || {
        let mut text = b"Invalid argument count specified: ".to_vec();
        text.extend_from_slice(&fields[2]);
        Answer::Failed(text)
    };
    let words = &fields[3..];
    let Some(count) = argument_count(&fields[2]) else {
        return invalid_count();
    };
    if words.len() > count {
        return failed(format!("Too many arguments (expected {count})"));
    }
    if words.len() < count {
        return invalid_count();
    }
    let joined = shared.names.join(&fields[1]);
    let target = match shared.locate(&joined) {
        Ok(target) => target,
        Err(answer) => return answer,
    };
    // The reader's texts spell a name that is not UTF-8 with replacement
    // characters; naming puts its bytes back (RC-16).
    let got = |text: &[u8]| Answer::Failed([b"Got error ".as_slice(), text].concat());
    let named = |text: String| got(&super::service::naming(text, &joined));
    let file = match target.open(Access::Write) {
        Ok(file) => UnlockedFile(Some(file)),
        Err(error) => return got(&super::service::opening(&joined, &error)),
    };
    let path = Path::new(OsStr::from_bytes(&joined));
    // The file must be a readable RRD before any option is read; its
    // layout then stays the one read here (HW-34b).
    let layout = match file
        .as_file()
        .try_clone()
        .map_err(rondi::StoreError::from)
        .and_then(|reader| rondi::inspect_rrd_open_file(reader, path))
    {
        Ok(info) => rondi::TuneLayout::of(&info),
        Err(error) => return named(error.to_string()),
    };
    // Every option writes when it is read, through its own handle on the
    // file (TH-1, TH-2, HW-30 to HW-35).
    let mut file_tune = FileTune {
        file: file.as_file(),
        path,
        new_step: -1,
        layout,
    };
    let operands = match read_options(&words[1.min(words.len())..], &mut file_tune) {
        Ok(operands) => operands,
        Err(OptionError::Option(text)) => return got(&text),
        Err(OptionError::Change(text)) => return named(text),
    };
    let new_step = file_tune.new_step;
    // The first operand is the file name of `rrdtool tune`'s argument
    // vector; the request's own file name is the one changed.
    let changes = operands.get(1..).unwrap_or_default();
    match change_structure(&target, file, changes, new_step, layout) {
        Ok(()) => Answer::Done(b"0 Success\n".to_vec()),
        Err(text) => named(text),
    }
}

// Compatibility: after the options, the words after the argument vector's
// file name are the structure changes of `rrdtool tune` (TM-8 to TM-59),
// applied with the last `--step`; the reply is `0 Success` whether they
// change the file or fail, and a failure leaves the file unchanged (RC-92).
// Provenance: black-box compatibility test.
// Rondi policy (RC-92): where the reference writes a partly parsed data
// source after a `DS:` word fails to parse (TM-18), the file is left
// unchanged; Rondi's own refusals (a consolidation function it does not
// know, a version field without a NUL (ID-008), the size limit) are reported as errors
// instead of being answered with success.
fn change_structure(
    target: &Target,
    file: UnlockedFile,
    words: &[&Vec<u8>],
    new_step: i32,
    layout: rondi::TuneLayout,
) -> Result<(), String> {
    if words.is_empty() {
        return Ok(());
    }
    let mut ops = Vec::with_capacity(words.len());
    for word in words {
        // A word that is not UTF-8 is no valid structure word: its names
        // and numbers are ASCII. It fails like any unparsable word.
        let Ok(word) = std::str::from_utf8(word) else {
            return Ok(());
        };
        match rondi::RrdStructureOp::parse(word) {
            Ok(op) => ops.push(op),
            Err(_) => return Ok(()),
        }
    }
    let Some((directory, name)) = entry_of(target) else {
        return Ok(());
    };
    match rondi::modify_rrd_file_at(
        &directory,
        &name,
        file.into_inner(),
        &ops,
        new_step,
        rondi::DAEMON_CREATE_MAX_BYTES,
        // Under -B no link is followed (RC-31).
        matches!(target, Target::Path(_)),
        layout,
    ) {
        Ok(()) => Ok(()),
        Err(error) if refused_by_rondi(&error) => Err(error.to_string()),
        Err(_) => Ok(()),
    }
}

/// Whether a structure change failed because Rondi does not implement it
/// or limits it, rather than for a reason the reference shares.
fn refused_by_rondi(error: &rondi::StoreError) -> bool {
    matches!(error, rondi::StoreError::RrdUnsupported(_))
        || error.to_string().ends_with(" not supported by Rondi")
}

/// The directory holding the file and its name there.
fn entry_of(target: &Target) -> Option<(std::fs::File, CString)> {
    match target {
        Target::Within(Ok(entry)) => {
            let name = entry.name.clone()?;
            Some((entry.parent.try_clone().ok()?, name))
        }
        Target::Within(Err(_)) => None,
        Target::Path(path) => {
            let name = CString::new(path.file_name()?.as_bytes()).ok()?;
            let parent = match path.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent,
                _ => Path::new("."),
            };
            Some((super::files::open_directory_path(parent).ok()?, name))
        }
    }
}

/// The open file the options are written to.
struct FileTune<'a> {
    file: &'a std::fs::File,
    path: &'a Path,
    /// The last `--step` value, read as C `atoi`; -1 when none was given.
    new_step: i32,
    /// The layout the file was first read with (HW-34b).
    layout: rondi::TuneLayout,
}

impl FileTune<'_> {
    fn handle(&self) -> Result<std::fs::File, String> {
        self.file.try_clone().map_err(|error| error.to_string())
    }

    fn header(&self, option: HeaderOption) -> Result<(), String> {
        rondi::tune_header_file(self.handle()?, self.path, &[option], self.layout)
            .map_err(|error| error.to_string())
    }

    fn holt_winters(&self, option: HwTuneOption) -> Result<(), String> {
        rondi::tune_holt_winters_file(self.handle()?, self.path, &[option], self.layout)
            .map_err(|error| error.to_string())
    }

    /// HW-35: the name is looked up after the renames written so far.
    fn aberrant_reset(&self, name: &str) -> Result<(), String> {
        let info = self
            .layout
            .inspect(self.handle()?, self.path)
            .map_err(|error| error.to_string())?;
        let source = rondi::find_data_source(&info, name).map_err(|error| error.to_string())?;
        self.holt_winters(HwTuneOption::AberrantReset(source))
    }
}

/// Why reading the options stopped.
enum OptionError {
    /// An option word or its argument was refused, with the text as sent.
    Option(Vec<u8>),
    /// Writing a change failed, with the reader's text.
    Change(String),
}

/// Reads the options and writes each change; stops at the first error.
/// Returns the operands.
fn read_options<'w>(
    words: &'w [Vec<u8>],
    target: &mut FileTune<'_>,
) -> Result<Vec<&'w Vec<u8>>, OptionError> {
    let mut index = 0;
    let mut positional = Vec::new();
    while index < words.len() {
        let word = &words[index];
        index += 1;
        if word == b"--" {
            positional.extend(words[index..].iter());
            break;
        }
        let option = match word.strip_prefix(b"--") {
            Some(long) => Some(long_option(long, words, &mut index).map_err(OptionError::Option)?),
            None => match word.as_slice() {
                [b'-', letter, rest @ ..] => Some(
                    short_option(*letter, rest, words, &mut index).map_err(OptionError::Option)?,
                ),
                _ => None,
            },
        };
        match option {
            Some((letter, argument)) => {
                apply(letter, &argument, target).map_err(OptionError::Change)?;
            }
            None => positional.push(word),
        }
    }
    Ok(positional)
}

/// The next word, as an option's argument.
fn take_argument(words: &[Vec<u8>], index: &mut usize) -> Option<Vec<u8>> {
    let argument = words.get(*index)?.clone();
    *index += 1;
    Some(argument)
}

/// `--name` or `--name=value`: the option's letter and its argument.
fn long_option(
    long: &[u8],
    words: &[Vec<u8>],
    index: &mut usize,
) -> Result<(u8, Vec<u8>), Vec<u8>> {
    let (name, attached) = match long.iter().position(|&byte| byte == b'=') {
        Some(at) => (&long[..at], Some(long[at + 1..].to_vec())),
        None => (long, None),
    };
    let Some(&(letter, full)) = OPTIONS.iter().find(|(_, full)| full.as_bytes() == name) else {
        return Err(invalid_option(long));
    };
    let argument = attached
        .or_else(|| take_argument(words, index))
        .ok_or_else(|| format!("option requires argument -- '{full}'").into_bytes())?;
    Ok((letter, argument))
}

/// `invalid option -- '<text>'`, with the text as sent.
fn invalid_option(text: &[u8]) -> Vec<u8> {
    [b"invalid option -- '".as_slice(), text, b"'"].concat()
}

/// `-x` with its argument attached or in the next word.
fn short_option(
    letter: u8,
    rest: &[u8],
    words: &[Vec<u8>],
    index: &mut usize,
) -> Result<(u8, Vec<u8>), Vec<u8>> {
    if !OPTIONS.iter().any(|(short, _)| *short == letter) {
        return Err(invalid_option(&[letter]));
    }
    let argument = if rest.is_empty() {
        take_argument(words, index).ok_or_else(|| {
            format!("option requires an argument -- '{}'", char::from(letter)).into_bytes()
        })?
    } else {
        rest.to_vec()
    };
    Ok((letter, argument))
}

// Compatibility: each header option reads its `name:value` before looking
// the name up, and reports `invalid arguments for <setting>` or `unknown
// data source name '<name>'` (RC-90, TH-3, TH-4). Provenance: specification
// (docs/compatibility/tune-header.md).
fn apply(letter: u8, argument: &[u8], target: &mut FileTune<'_>) -> Result<(), String> {
    let text = String::from_utf8_lossy(argument).into_owned();
    match letter {
        b'h' => target.header(HeaderOption::Heartbeat(text)),
        b'i' => target.header(HeaderOption::Minimum(text)),
        b'a' => target.header(HeaderOption::Maximum(text)),
        b'd' => target.header(HeaderOption::DataSourceType(text)),
        b'r' => target.header(HeaderOption::Rename(text)),
        // Compatibility: --daemon is ignored; --step only takes effect with
        // a structure change, and a step of zero or less leaves the step
        // alone (TM-49). Provenance: black-box compatibility test.
        b'D' => Ok(()),
        b't' => {
            // C `atoi`: `strtol` narrowed to `int`.
            target.new_step = rondi::c_strtol(&text, 10).0 as i32;
            Ok(())
        }
        b'b' => target.aberrant_reset(&text),
        b'x' | b'y' | b'z' | b'v' | b's' | b'S' | b'f' | b'w' | b'p' | b'n' => {
            target.holt_winters(match letter {
                b'x' => HwTuneOption::Alpha(text),
                b'y' => HwTuneOption::Beta(text),
                b'z' => HwTuneOption::Gamma(text),
                b'v' => HwTuneOption::GammaDeviation(text),
                b's' => HwTuneOption::SmoothingWindow(text),
                b'S' => HwTuneOption::SmoothingWindowDeviation(text),
                b'p' => HwTuneOption::DeltaPos(text),
                b'n' => HwTuneOption::DeltaNeg(text),
                b'w' => HwTuneOption::WindowLength(text),
                _ => HwTuneOption::FailureThreshold(text),
            })
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::argument_count;

    // RC-94: a count is a whole decimal field and at least 1.
    #[test]
    fn counts_are_positive_whole_fields() {
        assert_eq!(argument_count(b"3"), Some(3));
        assert_eq!(argument_count(b"+3"), Some(3));
        for text in [&b"0"[..], b"-0", b"2x", b"1x", b"3\t", b"\xe9"] {
            assert_eq!(argument_count(text), None, "{text:?}");
        }
    }
}
