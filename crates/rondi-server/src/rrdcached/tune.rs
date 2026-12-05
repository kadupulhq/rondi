//! `TUNE <file> <argc> <argv0> <args...>` (RC-90, RC-91).

use super::files::Access;
use super::service::{Answer, Shared};
use rondi::{HeaderOption, HwTuneOption};
use std::ffi::OsStr;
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
    let count_text = String::from_utf8_lossy(&fields[2]).into_owned();
    let words = &fields[3..];
    let count = rondi::c_strtol(&count_text, 10);
    let count = match count {
        (value, end) if end > 0 && value > 0 => value as usize,
        _ => return failed(format!("Invalid argument count specified: {count_text}")),
    };
    if words.len() > count {
        return failed(format!("Too many arguments (expected {count})"));
    }
    if words.len() < count {
        return failed(format!("Invalid argument count specified: {count_text}"));
    }
    let joined = shared.names.join(&fields[1]);
    let target = match shared.locate(&joined) {
        Ok(target) => target,
        Err(answer) => return answer,
    };
    let got = |text: String| failed(format!("Got error {text}"));
    let file = match target.open(Access::Write) {
        Ok(file) => file,
        Err(error) => return got(super::service::opening(&joined, &error)),
    };
    let path = Path::new(OsStr::from_bytes(&joined));
    // The file must be a readable RRD before any option is read.
    if let Err(error) = file
        .try_clone()
        .map_err(rondi::StoreError::from)
        .and_then(|reader| rondi::inspect_rrd_open_file(reader, path))
    {
        return got(error.to_string());
    }
    // Every option writes when it is read, through its own handle on the
    // file (TH-1, TH-2, HW-30 to HW-35).
    let mut file_tune = FileTune { file: &file, path };
    match read_options(&words[1.min(words.len())..], &mut file_tune) {
        Ok(()) => Answer::Done(b"0 Success\n".to_vec()),
        Err(text) => got(text),
    }
}

/// The open file the options are written to.
struct FileTune<'a> {
    file: &'a std::fs::File,
    path: &'a Path,
}

impl FileTune<'_> {
    fn handle(&self) -> Result<std::fs::File, String> {
        self.file.try_clone().map_err(|error| error.to_string())
    }

    fn header(&self, option: HeaderOption) -> Result<(), String> {
        rondi::tune_header_file(self.handle()?, self.path, &[option])
            .map_err(|error| error.to_string())
    }

    fn holt_winters(&self, option: HwTuneOption) -> Result<(), String> {
        rondi::tune_holt_winters_file(self.handle()?, self.path, &[option])
            .map_err(|error| error.to_string())
    }

    /// HW-35: the name is looked up after the renames written so far.
    fn aberrant_reset(&self, name: &str) -> Result<(), String> {
        let info = rondi::inspect_rrd_open_file(self.handle()?, self.path)
            .map_err(|error| error.to_string())?;
        let source = rondi::find_data_source(&info, name).map_err(|error| error.to_string())?;
        self.holt_winters(HwTuneOption::AberrantReset(source))
    }
}

/// Reads the options and writes each change; stops at the first error.
fn read_options(words: &[Vec<u8>], target: &mut FileTune<'_>) -> Result<(), String> {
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
            Some(long) => Some(long_option(long, words, &mut index)?),
            None => match word.as_slice() {
                [b'-', letter, rest @ ..] => Some(short_option(*letter, rest, words, &mut index)?),
                _ => None,
            },
        };
        match option {
            Some((letter, argument)) => apply(letter, &argument, target)?,
            None => positional.push(word),
        }
    }
    refuse_structure_words(&positional)
}

/// The next word, as an option's argument.
fn take_argument(words: &[Vec<u8>], index: &mut usize) -> Option<Vec<u8>> {
    let argument = words.get(*index)?.clone();
    *index += 1;
    Some(argument)
}

/// `--name` or `--name=value`: the option's letter and its argument.
fn long_option(long: &[u8], words: &[Vec<u8>], index: &mut usize) -> Result<(u8, Vec<u8>), String> {
    let (name, attached) = match long.iter().position(|&byte| byte == b'=') {
        Some(at) => (&long[..at], Some(long[at + 1..].to_vec())),
        None => (long, None),
    };
    let Some(&(letter, full)) = OPTIONS.iter().find(|(_, full)| full.as_bytes() == name) else {
        return Err(format!(
            "invalid option -- '{}'",
            String::from_utf8_lossy(long)
        ));
    };
    let argument = attached
        .or_else(|| take_argument(words, index))
        .ok_or_else(|| format!("option requires argument -- '{full}'"))?;
    Ok((letter, argument))
}

/// `-x` with its argument attached or in the next word.
fn short_option(
    letter: u8,
    rest: &[u8],
    words: &[Vec<u8>],
    index: &mut usize,
) -> Result<(u8, Vec<u8>), String> {
    if !OPTIONS.iter().any(|(short, _)| *short == letter) {
        return Err(format!(
            "invalid option -- '{}'",
            String::from_utf8_lossy(&[letter])
        ));
    }
    let argument = if rest.is_empty() {
        take_argument(words, index)
            .ok_or_else(|| format!("option requires an argument -- '{}'", char::from(letter)))?
    } else {
        rest.to_vec()
    };
    Ok((letter, argument))
}

// Rondi difference (known defect, RD-019): data source and archive
// changes are not supported; other words are ignored like upstream.
fn refuse_structure_words(positional: &[&Vec<u8>]) -> Result<(), String> {
    for word in positional {
        for prefix in [&b"DS:"[..], b"DEL:", b"DELRRA:", b"RRA:", b"RRA#"] {
            if word.starts_with(prefix) {
                return Err(format!(
                    "{} is not supported by Rondi",
                    String::from_utf8_lossy(word)
                ));
            }
        }
    }
    Ok(())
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
        // Compatibility: --daemon is ignored and a step of zero or less
        // leaves the step alone. Provenance: black-box compatibility test.
        b'D' => Ok(()),
        b't' if rondi::c_strtol(&text, 10).0 <= 0 => Ok(()),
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
        other => Err(unsupported(other)),
    }
}

/// The refusal of an option Rondi does not support.
// Rondi difference (known defect, RD-019): step changes are not supported.
fn unsupported(letter: u8) -> String {
    let full = OPTIONS
        .iter()
        .find(|(short, _)| *short == letter)
        .map_or("", |(_, full)| full);
    format!("--{full} is not supported by Rondi")
}
