//! Command-line arguments that are not UTF-8.
//!
//! RRDtool treats an argument as a byte string, and `graph`, `graphv` and
//! `xport` keep those bytes in file names, legends, output and messages.
//! [`ArgText`] holds such a string. It is text with each byte that is not
//! part of a valid character spelled as one of the 128 characters U+10FF80
//! to U+10FFFF (byte `b` is U+10FF00 + `b`), so the graph code can split
//! and search it like any `String`. A valid character in that range is
//! spelled as the characters of its own UTF-8 bytes, so two byte strings
//! never share a spelling.
//!
//! The spelling is private to the type. A value is made from bytes, from
//! an operating-system string or from genuine text ([`ArgText::from_text`],
//! which spells such characters too), and leaves as bytes, as a path, as
//! UTF-8 when it is, or as the text to draw. Parsers that only cut it at
//! ASCII delimiters read it through [`ArgText::parse_str`] and give the
//! pieces back through [`ArgText::from_pieces`].
// Compatibility: arguments of `graph`, `graphv` and `xport` keep their bytes
// from the command line to the file names, legends and messages that use
// them.
// Provenance: black-box; docs/compatibility/graph.md GR-126.

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::PathBuf;

/// The character that stands for `byte`, which is 0x80 or more.
fn spelled(byte: u8) -> char {
    char::from_u32(0x10_FF00 + u32::from(byte)).expect("U+10FF80 to U+10FFFF are characters")
}

/// The byte a character stands for.
fn spelled_byte(character: char) -> Option<u8> {
    let code = u32::from(character);
    (0x10_FF80..=0x10_FFFF)
        .contains(&code)
        .then(|| u8::try_from(code - 0x10_FF00).expect("at most 0xFF"))
}

fn has_spelled(text: &str) -> bool {
    text.chars()
        .any(|character| spelled_byte(character).is_some())
}

/// A byte string that came from an argument: its characters where it is
/// UTF-8, and one spelled character for each byte where it is not.
#[derive(Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArgText(String);

impl ArgText {
    /// The text that carries `bytes`.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let mut text = String::with_capacity(bytes.len());
        for chunk in bytes.utf8_chunks() {
            Self::push_genuine(&mut text, chunk.valid());
            text.extend(chunk.invalid().iter().copied().map(spelled));
        }
        Self(text)
    }

    /// The text that carries an argument as the operating system holds it.
    pub fn from_os(argument: &OsStr) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            Self::from_bytes(argument.as_bytes())
        }
        #[cfg(not(unix))]
        {
            Self::from_text(&argument.to_string_lossy())
        }
    }

    /// The text that carries genuine text: a character of U+10FF80 to
    /// U+10FFFF is spelled as its UTF-8 bytes, like any other bytes.
    pub fn from_text(text: &str) -> Self {
        let mut spelling = String::with_capacity(text.len());
        Self::push_genuine(&mut spelling, text);
        Self(spelling)
    }

    fn push_genuine(into: &mut String, text: &str) {
        for character in text.chars() {
            if spelled_byte(character).is_some() {
                let mut buffer = [0; 4];
                into.extend(character.encode_utf8(&mut buffer).bytes().map(spelled));
            } else {
                into.push(character);
            }
        }
    }

    /// A text made of pieces of argument texts that a parser cut out at
    /// ASCII delimiters, read through [`ArgText::parse_str`]. It must not
    /// be given any other string: this is the only constructor that does
    /// not spell the characters it is given.
    pub fn from_pieces(pieces: String) -> Self {
        Self(pieces)
    }

    /// The text as the parsers read it: valid characters as themselves,
    /// every other byte as one spelled character. Only for cutting at ASCII
    /// delimiters and comparing with ASCII; the pieces go back through
    /// [`ArgText::from_pieces`].
    pub fn parse_str(&self) -> &str {
        &self.0
    }

    /// The bytes the text carries.
    pub fn to_bytes(&self) -> Cow<'_, [u8]> {
        if !has_spelled(&self.0) {
            return Cow::Borrowed(self.0.as_bytes());
        }
        let mut bytes = Vec::with_capacity(self.0.len());
        let mut buffer = [0; 4];
        for character in self.0.chars() {
            match spelled_byte(character) {
                Some(byte) => bytes.push(byte),
                None => bytes.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes()),
            }
        }
        Cow::Owned(bytes)
    }

    /// The number of bytes the text carries.
    pub fn byte_len(&self) -> usize {
        self.0
            .chars()
            .map(|character| {
                if spelled_byte(character).is_some() {
                    1
                } else {
                    character.len_utf8()
                }
            })
            .sum()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The text as UTF-8, when the bytes it carries are valid UTF-8.
    pub fn as_utf8(&self) -> Option<Cow<'_, str>> {
        if !has_spelled(&self.0) {
            return Some(Cow::Borrowed(&self.0));
        }
        String::from_utf8(self.to_bytes().into_owned())
            .ok()
            .map(Cow::Owned)
    }

    /// The operating system's string for the bytes the text carries.
    pub fn to_os_string(&self) -> OsString {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            OsString::from_vec(self.to_bytes().into_owned())
        }
        #[cfg(not(unix))]
        {
            OsString::from(self.drawn().into_owned())
        }
    }

    /// The file name the text carries.
    pub fn to_path(&self) -> PathBuf {
        PathBuf::from(self.to_os_string())
    }

    /// At most the first `most` bytes, cut inside a character where the cut
    /// falls there.
    pub fn cut(&self, most: usize) -> Self {
        if self.byte_len() <= most {
            return self.clone();
        }
        Self::from_bytes(&self.to_bytes()[..most])
    }

    /// The text to draw: each byte that is not part of a valid character
    /// draws as U+FFFD, and every valid character as itself.
    // Compatibility: each byte that is not part of a valid character draws
    // as one replacement character; a truncated sequence of n bytes draws
    // n.
    // Provenance: black-box; docs/compatibility/graph.md GR-129.
    pub fn drawn(&self) -> Cow<'_, str> {
        Self::drawn_pieces(&self.0)
    }

    /// [`ArgText::drawn`] of a piece of an argument text that a parser cut
    /// out at ASCII delimiters, read through [`ArgText::parse_str`].
    pub fn drawn_pieces(pieces: &str) -> Cow<'_, str> {
        if !has_spelled(pieces) {
            return Cow::Borrowed(pieces);
        }
        let bytes = Self::from_pieces(pieces.to_owned()).to_bytes().into_owned();
        let mut text = String::with_capacity(bytes.len());
        for chunk in bytes.utf8_chunks() {
            text.push_str(chunk.valid());
            text.extend(std::iter::repeat_n('\u{FFFD}', chunk.invalid().len()));
        }
        Cow::Owned(text)
    }

    /// The text of `self` followed by `other`.
    pub fn joined(&self, other: &Self) -> Self {
        Self(format!("{}{}", self.0, other.0))
    }
}

/// Whether the text is the genuine text `other`.
impl PartialEq<str> for ArgText {
    fn eq(&self, other: &str) -> bool {
        *self == Self::from_text(other)
    }
}

impl PartialEq<&str> for ArgText {
    fn eq(&self, other: &&str) -> bool {
        *self == **other
    }
}

impl From<&str> for ArgText {
    fn from(text: &str) -> Self {
        Self::from_text(text)
    }
}

impl fmt::Debug for ArgText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.to_bytes().escape_ascii().to_string(), f)
    }
}

/// The text to draw, so a message quoting an argument shows it as the
/// drawing does.
impl fmt::Display for ArgText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.drawn())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_round_trip_through_text() {
        let samples: [&[u8]; 8] = [
            b"",
            b"plain",
            b"\xff\xfe",
            b"caf\xc3\xa9",
            b"ab\xc3",
            b"\xf4\x8f\xbf\xbf",
            b"\xf4\x8f\xbe\x80\xff",
            b"\xef\xbf\xbd",
        ];
        for bytes in samples {
            assert_eq!(&*ArgText::from_bytes(bytes).to_bytes(), bytes);
        }
    }

    #[test]
    fn spellings_differ_for_different_bytes() {
        let text = |bytes: &[u8]| ArgText::from_bytes(bytes);
        assert_ne!(text(b"\xff"), text("\u{fffd}".as_bytes()));
        assert_ne!(text(b"\xff"), text("\u{10FFFF}".as_bytes()));
        assert_eq!(text("caf\u{e9}".as_bytes()).parse_str(), "caf\u{e9}");
    }

    #[test]
    fn genuine_text_is_not_mistaken_for_bytes() {
        for text in ["\u{10FFFF}", "a\u{10FF80}b", "\u{10FEFF}", "\u{fffd}"] {
            let carried = ArgText::from_text(text);
            assert_eq!(&*carried.to_bytes(), text.as_bytes());
            assert_eq!(carried.as_utf8().as_deref(), Some(text));
            assert_eq!(carried.drawn(), text);
            assert_eq!(carried, ArgText::from_bytes(text.as_bytes()));
        }
    }

    #[test]
    fn utf8_is_told_from_other_bytes() {
        assert!(
            ArgText::from_bytes("\u{10FFFF}".as_bytes())
                .as_utf8()
                .is_some()
        );
        assert!(ArgText::from_bytes(b"a\xc3").as_utf8().is_none());
    }

    #[test]
    fn a_cut_may_fall_inside_a_character() {
        let text = ArgText::from_bytes("a\u{e9}\u{e9}".as_bytes());
        assert_eq!(&*text.cut(4).to_bytes(), b"a\xc3\xa9\xc3");
        assert_eq!(text.cut(5), text);
        let genuine = ArgText::from_text("a\u{10FFFF}");
        assert_eq!(genuine.byte_len(), 5);
        assert_eq!(&*genuine.cut(3).to_bytes(), b"a\xf4\x8f");
    }

    #[test]
    fn invalid_bytes_draw_one_replacement_each() {
        let drawn = |bytes: &[u8]| ArgText::from_bytes(bytes).drawn().into_owned();
        assert_eq!(drawn(b"T\xe2\x82T"), "T\u{fffd}\u{fffd}T");
        assert_eq!(drawn(b"\xf0\x9f\x98"), "\u{fffd}\u{fffd}\u{fffd}");
        assert_eq!(drawn("caf\u{e9}".as_bytes()), "caf\u{e9}");
    }
}
