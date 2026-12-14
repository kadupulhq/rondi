//! `CREATE <file> [options] <DS...> <RRA...>` (RC-80 to RC-83).

use super::files::{Access, Denied, Target, denied, file_type};
use super::service::{Answer, Shared};
use rustix::fs::FileType;
use rustix::io::Errno;
use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// The earliest start a new file may have: 1980-01-01.
const EARLIEST_START: i64 = 315_360_000;

/// File names in the base directory that belong to Rondi's own store.
const RESERVED: [&[u8]; 2] = [b".rondi.lock", b"rondi.journal"];

#[derive(Debug, Default)]
struct Options {
    start: Option<i64>,
    step: i64,
    no_overwrite: bool,
    /// `-r`, in request order.
    sources: Vec<Vec<u8>>,
    /// The last `-t`.
    template: Option<Vec<u8>>,
    /// Every `-r` and `-t` name, in request order.
    inputs: Vec<Vec<u8>>,
    definitions: Vec<String>,
    /// Whether a definition holds bytes mapped by [`definition`].
    mapped: bool,
}

/// C `atol`: leading digits after optional white space and sign; 0 when
/// there are none.
fn atol(text: &[u8]) -> i64 {
    rondi::c_strtol(&String::from_utf8_lossy(text), 10).0
}

/// A request whose words are not those of `CREATE`.
#[derive(Debug)]
struct Usage {
    /// The `-r` and `-t` names read before the word that was refused.
    inputs: Vec<Vec<u8>>,
}

// Compatibility: words starting with `-` are options anywhere on the line,
// recognized by their second byte; `-b`, `-s`, `-r` and `-t` take the next
// word, which must not be empty; `DS:` and `RRA:` words are definitions in
// any order; anything else is a usage error (RC-80). Provenance:
// black-box compatibility test.
fn parse(words: &[Vec<u8>]) -> Result<Options, Usage> {
    let mut options = Options::default();
    match read_words(&mut options, words) {
        Some(()) => Ok(options),
        None => Err(Usage {
            inputs: options.inputs,
        }),
    }
}

/// Reads `words` into `options` up to the first word that is refused.
fn read_words(options: &mut Options, words: &[Vec<u8>]) -> Option<()> {
    let mut words = words.iter();
    while let Some(word) = words.next() {
        if word.starts_with(b"DS:") || word.starts_with(b"RRA:") {
            let text = definition(word);
            options.mapped |= std::str::from_utf8(word).is_err() && !text.is_ascii();
            options.definitions.push(text);
            continue;
        }
        let letter = match word.as_slice() {
            [b'-', letter, ..] => *letter,
            _ => return None,
        };
        match letter {
            b'O' => options.no_overwrite = true,
            b'b' | b's' | b'r' | b't' => {
                let argument = words.next().filter(|argument| !argument.is_empty())?;
                match letter {
                    b'b' => options.start = Some(atol(argument)),
                    b's' => options.step = atol(argument),
                    b'r' => {
                        options.sources.push(argument.clone());
                        options.inputs.push(argument.clone());
                    }
                    _ => {
                        options.template = Some(argument.clone());
                        options.inputs.push(argument.clone());
                    }
                }
            }
            _ => return None,
        }
    }
    Some(())
}

/// The first of the private-use characters that stand for the bytes
/// 0x80 to 0xFF of a definition that is not UTF-8.
const RAW_BYTE_BASE: u32 = 0xF700;

/// A definition word as text for the reader.
// Compatibility: a DS definition holding a byte of 0x80 or above fails
// as `invalid DS format`, and an RRA definition that is not UTF-8 is read
// with those bytes kept, so an error quotes them as sent.
// Provenance: black-box; docs/compatibility/rrdcached.md RC-16.
fn definition(word: &[u8]) -> String {
    if word.starts_with(b"DS:") && !word.is_ascii() {
        // `DS:` alone is refused with that text, in the same order.
        return "DS:".to_owned();
    }
    match std::str::from_utf8(word) {
        Ok(text) => text.to_owned(),
        Err(_) => word
            .iter()
            .map(|&byte| match byte {
                0x80.. => char::from_u32(RAW_BYTE_BASE + u32::from(byte)).unwrap_or('?'),
                _ => char::from(byte),
            })
            .collect(),
    }
}

/// `text` with the characters of [`definition`] turned back into bytes.
fn raw_bytes(text: &[u8]) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(text) else {
        return text.to_vec();
    };
    let mut out = Vec::with_capacity(text.len());
    for character in text.chars() {
        match u32::from(character).checked_sub(RAW_BYTE_BASE) {
            Some(byte @ 0x80..=0xFF) => out.push(byte as u8),
            _ => out.extend_from_slice(character.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    out
}

pub(crate) fn create(shared: &Shared, name: &[u8], words: &[Vec<u8>]) -> Answer {
    let usage = || Answer::Failed(super::commands::Command::Create.usage().into_bytes());
    let joined = shared.names.join(name);
    if let Err(Denied(text)) = shared.names.locate(&joined) {
        return Answer::Failed(text);
    }
    let (parent, last) = split_name(&joined);
    // Rondi policy (RC-31): an empty name, which would name the base
    // directory, and Rondi's own store files are never replaced.
    if name.is_empty() || RESERVED.contains(&last) {
        return Answer::Failed(denied(&joined));
    }
    let options = parse(words);
    // Compatibility: reading `-r` or `-t` writes the pending values of the
    // cache entry whose name is the option's argument as sent, also in a
    // request that fails afterwards (RC-83).
    // Provenance: black-box compatibility test.
    let inputs = match &options {
        Ok(options) => &options.inputs,
        Err(usage) => &usage.inputs,
    };
    for name in inputs {
        shared.write_entry(name);
    }
    let Ok(options) = options else {
        return usage();
    };
    // Compatibility: `-b -1` and a missing `-b` take the start from the
    // latest source, then the template, then ten seconds ago; anything
    // else before 1980 is refused. Provenance: black-box compatibility
    // test.
    let start = match options.start {
        None | Some(-1) => None,
        Some(start) if start < EARLIEST_START => {
            return Answer::Failed(b"The first entry must be after 1980.".to_vec());
        }
        Some(start) => Some(start),
    };
    // A step of 0 takes the template's or the default 300; the value
    // passes through as C long.
    let step = (options.step != 0).then_some(options.step as u64);
    if joined.ends_with(b"/") {
        return trailing_slash(shared, &joined);
    }
    let directory = match open_parent(shared, &joined, parent) {
        Ok(directory) => directory,
        Err(answer) => return answer,
    };
    let mut inputs = InputNames::default();
    let sources = options
        .sources
        .iter()
        .map(|name| inputs.spell(name))
        .collect::<Vec<_>>();
    let template = options.template.as_deref().map(|name| inputs.spell(name));
    let create = rondi::CreateOptions {
        step,
        start,
        no_overwrite: options.no_overwrite || shared.settings.no_overwrite,
        template: template.as_deref(),
        sources: &sources,
    };
    let mut refused = None;
    let created = rondi::create_rrd_at_with(
        &directory,
        OsStr::from_bytes(last),
        &create,
        &options.definitions,
        &mut |name| open_input(shared, inputs.raw(name), &mut refused),
    );
    if let Some(Denied(text)) = refused {
        return Answer::Failed(text);
    }
    match created {
        Ok(()) => Answer::Done(b"0 RRD created OK\n".to_vec()),
        Err(rondi::StoreError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Answer::Failed(
                [
                    b"RRD Error: creating '".as_slice(),
                    &joined,
                    b"': File exists",
                ]
                .concat(),
            )
        }
        // Compatibility: a name the file system cannot hold (macOS refuses
        // bytes that are not UTF-8) fails where the reference makes its
        // temporary file beside the new one (RC-16). Provenance:
        // black-box; docs/compatibility/rrdcached.md RC-16.
        Err(rondi::StoreError::Io(error)) if Errno::from_io_error(&error) == Some(Errno::ILSEQ) => {
            Answer::Failed(b"RRD Error: Cannot create temporary file".to_vec())
        }
        Err(error) => {
            let text = format!("RRD Error: {error}");
            // Only a request with mapped bytes has characters to turn back.
            let text = if options.mapped {
                raw_bytes(text.as_bytes())
            } else {
                text.into_bytes()
            };
            Answer::Failed(inputs.restore(&text))
        }
    }
}

/// The `-r` and `-t` names as text for the reader. A name that is
/// not UTF-8 is replaced by a token holding NUL bytes, which no request
/// field can hold, and is mapped back when the file is opened and in error
/// texts, so the reply names it as sent (RC-16).
#[derive(Default)]
struct InputNames {
    raw: Vec<Vec<u8>>,
}

impl InputNames {
    fn token(index: usize) -> String {
        format!("\0{index}\0")
    }

    fn spell(&mut self, name: &[u8]) -> String {
        match std::str::from_utf8(name) {
            Ok(text) => text.to_owned(),
            Err(_) => {
                self.raw.push(name.to_vec());
                Self::token(self.raw.len() - 1)
            }
        }
    }

    fn raw<'a>(&'a self, name: &'a str) -> &'a [u8] {
        name.strip_prefix('\0')
            .and_then(|rest| rest.strip_suffix('\0'))
            .and_then(|index| index.parse::<usize>().ok())
            .and_then(|index| self.raw.get(index))
            .map_or(name.as_bytes(), Vec::as_slice)
    }

    fn restore(&self, text: &[u8]) -> Vec<u8> {
        let mut text = text.to_vec();
        for (index, raw) in self.raw.iter().enumerate() {
            let token = Self::token(index);
            let mut out = Vec::with_capacity(text.len());
            let mut rest = text.as_slice();
            while let Some(at) = rest
                .windows(token.len())
                .position(|window| window == token.as_bytes())
            {
                out.extend_from_slice(&rest[..at]);
                out.extend_from_slice(raw);
                rest = &rest[at + token.len()..];
            }
            out.extend_from_slice(rest);
            text = out;
        }
        text
    }
}

/// How many `CREATE` requests with `-r` or `-t` run at once.
// Rondi policy (RC-80): each may hold DAEMON_CREATE_MAX_INPUT_BYTES of
// source data until its file is written, so the slots bound that memory
// across connections. The reference has no such bound.
pub(crate) const INPUT_SLOTS: usize = 2;

/// Whether a `CREATE` request's words after its file name may name a
/// source or template, by the option rule of [`parse`]. A word that is
/// another option's argument may count too; that only takes a slot.
pub(crate) fn reads_inputs(words: &[Vec<u8>]) -> bool {
    words
        .iter()
        .any(|word| matches!(word.as_slice(), [b'-', b'r' | b't', ..]))
}

/// Opens a `-r` or `-t` file for reading. A refusal by `-B` is kept in
/// `refused`, whose text becomes the reply.
// Compatibility: a relative name is below the base directory and an
// absolute one is used as sent, with or without -B; a missing, unreadable
// or invalid file gives `Cannot open source RRD <name>` or `Cannot open
// template RRD <name>` (RC-80). Provenance: black-box compatibility test.
// Rondi policy (RC-80): under -B the name is confined like the new file's
// (RC-31), and a file that is not a regular file is refused without
// blocking, where the reference waits on a FIFO.
fn open_input(shared: &Shared, name: &[u8], refused: &mut Option<Denied>) -> std::io::Result<File> {
    let joined = shared.names.join(name);
    let target = shared.names.locate(&joined).map_err(|denial| {
        *refused = Some(denial);
        std::io::Error::from(Errno::ACCESS)
    })?;
    let file = target.open(Access::Read)?;
    if !file.metadata()?.is_file() {
        return Err(Errno::INVAL.into());
    }
    Ok(file)
}

/// The directory part and the last component of a joined name.
fn split_name(joined: &[u8]) -> (&[u8], &[u8]) {
    let trimmed = joined
        .iter()
        .rposition(|&byte| byte != b'/')
        .map_or(&joined[..0], |end| &joined[..=end]);
    match trimmed.iter().rposition(|&byte| byte == b'/') {
        Some(at) => (&trimmed[..at], &trimmed[at + 1..]),
        None => (&b"."[..], trimmed),
    }
}

/// A name ending in `/` cannot be created.
// Compatibility: for a missing file or a regular file the reference
// reports `Cannot create temporary file`. Provenance: black-box
// compatibility test.
// Rondi policy: a directory is never replaced (as for `dir.rrd`).
fn trailing_slash(shared: &Shared, joined: &[u8]) -> Answer {
    let is_directory = shared.names.locate(joined).is_ok_and(|target| {
        target
            .status()
            .is_ok_and(|status| file_type(&status) == FileType::Directory)
    });
    if is_directory {
        let error = std::io::Error::from(Errno::ISDIR);
        return Answer::Failed(format!("RRD Error: I/O error: {error}").into_bytes());
    }
    Answer::Failed(b"RRD Error: Cannot create temporary file".to_vec())
}

/// Opens the directory a new file goes in, creating it with `-R`.
// Compatibility: a missing directory is refused with a two-line error
// naming it, unless the daemon runs with -R, which creates it with mode
// 0755 under umask 022 (RC-82). Provenance: rrdcached(1) and black-box
// compatibility test.
fn open_parent(shared: &Shared, joined: &[u8], parent: &[u8]) -> Result<std::fs::File, Answer> {
    let missing = || {
        let mut text = b"No permission to recursively create: ".to_vec();
        text.extend_from_slice(parent);
        text.extend_from_slice(b"\nDid you pass -R to the daemon?");
        Answer::Failed(text)
    };
    let failed = |error: std::io::Error| {
        Answer::Failed(
            [
                b"RRD Error: ".as_slice(),
                &super::service::opening(parent, &error),
            ]
            .concat(),
        )
    };
    let recursive = shared.settings.recursive_create;
    if !shared.names.confined() {
        let path = Path::new(OsStr::from_bytes(parent));
        return match super::files::open_directory_path(path) {
            Ok(directory) => Ok(directory),
            // The umask sets the mode, less group and other write (RCD-13).
            Err(error) if Errno::from_io_error(&error) == Some(Errno::NOENT) && recursive => {
                super::create_directories(path)
                    .and_then(|()| super::files::open_directory_path(path))
                    .map_err(failed)
            }
            Err(error) if Errno::from_io_error(&error) == Some(Errno::NOENT) => Err(missing()),
            Err(error) => Err(failed(error)),
        };
    }
    let locate = |create: bool| {
        if create {
            shared.names.locate_creating(joined)
        } else {
            shared.names.locate(joined)
        }
    };
    let target = locate(false).map_err(|Denied(text)| Answer::Failed(text))?;
    let target = match target {
        Target::Within(Err(error)) if Errno::from_io_error(&error) == Some(Errno::NOENT) => {
            if !recursive {
                return Err(missing());
            }
            locate(true).map_err(|Denied(text)| Answer::Failed(text))?
        }
        other => other,
    };
    match target {
        Target::Within(Ok(entry)) => Ok(entry.parent),
        Target::Within(Err(error)) => Err(failed(error)),
        Target::Path(_) => unreachable!("confined names are located below the base"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<Vec<u8>> {
        line.split(' ')
            .map(|word| word.as_bytes().to_vec())
            .collect()
    }

    // RC-16: input names that are not UTF-8 reach the opener and the
    // error text as sent; UTF-8 names pass unchanged.
    #[test]
    fn input_names_keep_their_bytes() {
        let mut inputs = InputNames::default();
        let plain = inputs.spell(b"a.rrd");
        let first = inputs.spell(b"\xe9.rrd");
        let second = inputs.spell(b"\xe8.rrd");
        assert_eq!(plain, "a.rrd");
        assert_eq!(inputs.raw(&plain), b"a.rrd");
        assert_eq!(inputs.raw(&first), b"\xe9.rrd");
        assert_eq!(inputs.raw(&second), b"\xe8.rrd");
        assert_eq!(inputs.raw("\x007\x00"), b"\x007\x00");
        assert_eq!(
            inputs.restore(format!("Cannot open source RRD {second} or {first}").as_bytes()),
            b"Cannot open source RRD \xe8.rrd or \xe9.rrd"
        );
    }

    #[test]
    fn options_read_like_the_reference() {
        let parsed = parse(&words("-bogus 1000000007x -step 60 -Ox DS:a RRA:b")).unwrap();
        assert_eq!(parsed.start, Some(1_000_000_007));
        assert_eq!(parsed.step, 60);
        assert!(parsed.no_overwrite);
        assert_eq!(parsed.definitions, ["DS:a", "RRA:b"]);
        let parsed = parse(&[b"DS:x\xe9".to_vec(), b"RRA:A:0.5:1:5\xe9".to_vec()]).unwrap();
        assert_eq!(parsed.definitions[0], "DS:");
        assert_eq!(
            raw_bytes(parsed.definitions[1].as_bytes()),
            b"RRA:A:0.5:1:5\xe9"
        );
        assert!(parsed.mapped);
        let parsed = parse(&["RRA:A:0.5:1:5\u{F7E9}".as_bytes().to_vec()]).unwrap();
        assert!(!parsed.mapped);
        let late = parse(&words("DS:a -b 100 RRA:b")).unwrap();
        assert_eq!(late.start, Some(100));
        assert_eq!(parse(&words("-s x DS:a")).unwrap().step, 0);
        let inputs = parse(&words("-r a.rrd -t t.rrd -r b.rrd -t u.rrd DS:a")).unwrap();
        assert_eq!(inputs.sources, [b"a.rrd", b"b.rrd"]);
        assert_eq!(inputs.template.as_deref(), Some(&b"u.rrd"[..]));
        assert_eq!(inputs.inputs, [b"a.rrd", b"t.rrd", b"b.rrd", b"u.rrd"]);
        // RC-83: the names read before a refused word are still known.
        let refused = parse(&words("-r a.rrd -t t.rrd -z -r b.rrd")).unwrap_err();
        assert_eq!(refused.inputs, [b"a.rrd", b"t.rrd"]);
        assert!(reads_inputs(&words("-b 1 -tx DS:a")));
        assert!(!reads_inputs(&words("-b 1 -s 2 -O DS:a RRA:b")));
        for refused in [
            "--step 60",
            "-z",
            "DS:a junk",
            "-b",
            "-b  1",
            "- DS:a",
            "DS:a ",
        ] {
            assert!(parse(&words(refused)).is_err(), "{refused}");
        }
        assert!(parse(&[]).is_ok());
    }

    #[test]
    fn names_split_at_the_last_slash() {
        assert_eq!(split_name(b"/b/x/n.rrd"), (&b"/b/x"[..], &b"n.rrd"[..]));
        assert_eq!(split_name(b"/b/a.rrd/"), (&b"/b"[..], &b"a.rrd"[..]));
        assert_eq!(split_name(b"n.rrd"), (&b"."[..], &b"n.rrd"[..]));
        assert_eq!(split_name(b"/b/"), (&b""[..], &b"b"[..]));
    }
}
