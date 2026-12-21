//! Whether a text parses as markup, and the text a layout shows when one
//! does not (graph-svg.md SV-138).
//!
//! RRDtool hands every text to one layout. Markup that does not parse
//! leaves the layout as it was, so the text set before is measured and
//! drawn again, in the font of the item that failed.

use crate::ArgText;
use crate::layout::colors;

/// The tags markup knows. Only `span` takes attributes.
const TAGS: &[&str] = &[
    "b", "big", "i", "markup", "s", "small", "span", "sub", "sup", "tt", "u",
];

/// Whether the text of an argument parses as markup (SV-138): it is UTF-8
/// and [`parses`].
pub fn parses_arg(markup: &ArgText) -> bool {
    // Compatibility: a byte that is not part of a UTF-8 character is a
    // markup error.
    // Provenance: black-box; docs/compatibility/graph.md GR-129.
    markup.as_utf8().is_some_and(|text| parses(&text))
}

/// Whether `markup` parses (SV-138): every `&` starts an entity, every `<`
/// starts a known tag, a comment, a processing instruction or a marked
/// section, tags nest and are closed, and each `span` attribute is known,
/// given once and holds a value of its kind.
// Provenance: black-box compatibility test (the verdicts in
// `parses_vectors.txt`, recorded from RRDtool 1.11.0 on Linux and macOS).
pub fn parses(markup: &str) -> bool {
    let mut open: Vec<&str> = Vec::new();
    let mut rest = markup;
    while let Some(at) = rest.find('<') {
        if decode(&rest[..at]).is_none() {
            return false;
        }
        match element(&rest[at..], &mut open) {
            Some(after) => rest = after,
            None => return false,
        }
    }
    open.is_empty() && decode(rest).is_some()
}

/// The text the one layout shows.
///
/// [`Held::set`] replaces it with markup that parses and keeps it when the
/// markup does not, which is how RRDtool comes to draw an earlier text in
/// place of one it cannot read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Held(String);

impl Held {
    /// A layout that shows `markup`.
    pub fn new(markup: &str) -> Self {
        Self(markup.to_owned())
    }

    /// Hands `markup` to the layout and returns what it then shows.
    pub fn set(&mut self, markup: &str) -> &str {
        if parses_arg(&ArgText::from_pieces(markup.to_owned())) {
            markup.clone_into(&mut self.0);
        }
        &self.0
    }

    /// What the layout shows.
    pub fn shown(&self) -> &str {
        &self.0
    }
}

/// What follows a construct at the start of `text` that draws nothing: a
/// comment, a processing instruction, a `CDATA` section or a document
/// type. `None` when none starts there, `Some(None)` when one does not
/// end or is a declaration of another kind.
// Compatibility: the end may share characters with the start (`<!-->` and
// `<?>` are complete), and a `CDATA` section's content is not drawn.
// Provenance: black-box compatibility test (`parses_vectors.txt`; glyph
// counts of 21 such texts on Linux and macOS).
pub(super) fn skipped(text: &str) -> Option<Option<&str>> {
    let ending = |from: usize, end: &str| {
        text[from..]
            .find(end)
            .map(|at| &text[from + at + end.len()..])
    };
    if text.starts_with("<!--") {
        Some(ending(2, "-->"))
    } else if text.starts_with("<![CDATA[") {
        Some(ending(9, "]]>"))
    } else if text.starts_with("<?") {
        Some(ending(1, "?>"))
    } else if text.starts_with("<!DOCTYPE") {
        Some(ending(9, ">"))
    } else if text.starts_with("<!") {
        Some(None)
    } else {
        None
    }
}

/// Where the `>` lies that ends the tag at the start of `text`: the first
/// one outside a quoted attribute value.
pub(super) fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    for (at, byte) in text.bytes().enumerate() {
        match (quote, byte) {
            (None, b'>') => return Some(at),
            (None, b'"' | b'\'') => quote = Some(byte),
            (Some(open), _) if open == byte => quote = None,
            _ => {}
        }
    }
    None
}

/// Reads the construct that starts with the `<` at the start of `text`
/// and returns what follows it.
fn element<'a>(text: &'a str, open: &mut Vec<&'a str>) -> Option<&'a str> {
    if let Some(after) = skipped(text) {
        return after;
    }
    if let Some(closing) = text.strip_prefix("</") {
        let end = closing.find('>')?;
        let name = closing[..end].trim_end_matches(is_space);
        return (open.pop() == Some(name)).then(|| &closing[end + 1..]);
    }
    let body = &text[1..];
    let name_end = body.find(|ch: char| is_space(ch) || ch == '>' || ch == '/')?;
    let name = &body[..name_end];
    if !TAGS.contains(&name) {
        return None;
    }
    let mut rest = &body[name_end..];
    let mut seen: Vec<&'static str> = Vec::new();
    loop {
        rest = rest.trim_start_matches(is_space);
        if let Some(after) = rest.strip_prefix("/>") {
            return Some(after);
        }
        if let Some(after) = rest.strip_prefix('>') {
            open.push(name);
            return Some(after);
        }
        let (key, value, after) = attribute(rest)?;
        let kind = Kind::of(key).filter(|_| name == "span")?;
        if seen.contains(&kind.name) || !kind.accepts(&decode(value)?) {
            return None;
        }
        seen.push(kind.name);
        rest = after;
    }
}

/// One `key="value"` at the start of `text`, quoted with either quote,
/// with optional space around the `=`, and what follows it.
fn attribute(text: &str) -> Option<(&str, &str, &str)> {
    let key_end = text.find(|ch: char| is_space(ch) || matches!(ch, '=' | '>' | '/'))?;
    let after = text[key_end..]
        .trim_start_matches(is_space)
        .strip_prefix('=')?
        .trim_start_matches(is_space);
    let quote = after.chars().next().filter(|ch| matches!(ch, '"' | '\''))?;
    let end = after[1..].find(quote)?;
    (key_end > 0).then(|| (&text[..key_end], &after[1..=end], &after[end + 2..]))
}

fn is_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r')
}

/// `text` with its entities replaced, or `None` when an `&` does not start
/// one of the five named entities or a reference to a character by number.
pub(super) fn decode(text: &str) -> Option<String> {
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        decoded.push_str(&rest[..at]);
        let end = rest[at..].find(';')? + at;
        decoded.push(match &rest[at + 1..end] {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            name => numbered(name.strip_prefix('#')?)?,
        });
        rest = &rest[end + 1..];
    }
    decoded.push_str(rest);
    Some(decoded)
}

/// The character a reference names: decimal, or hexadecimal after a lower
/// case `x`. The number is read as C reads one, so space and a `+` may
/// come before it. The characters 0, U+FFFE and U+FFFF are refused.
pub(super) fn numbered(digits: &str) -> Option<char> {
    let (digits, radix) = match digits.strip_prefix('x') {
        Some(hex) => (hex, 16),
        None => (digits, 10),
    };
    let digits = digits.trim_start_matches(is_space);
    let digits = digits.strip_prefix('+').unwrap_or(digits);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let code = u32::from_str_radix(digits, radix).ok()?;
    char::from_u32(code).filter(|_| !matches!(code, 0 | 0xFFFE | 0xFFFF))
}

/// A kind of `span` attribute: its names, with `-` for `_` allowed in
/// each, and the values it takes.
struct Kind {
    name: &'static str,
    alias: &'static [&'static str],
    value: Value,
}

#[derive(Clone, Copy)]
enum Value {
    Any,
    /// One of these words, in any letter case.
    Word(&'static [&'static str]),
    /// One of these words as written on Linux and in any letter case on
    /// macOS.
    HostWord(&'static [&'static str]),
    /// A style word with `-` ignored, in any letter case.
    Style(&'static [&'static str]),
    Weight,
    Variant,
    Size,
    /// A colour, with an opacity channel when `true`.
    Color(bool),
    Alpha,
    Flag,
    /// A whole number; `true` allows a number of points instead.
    Units(bool),
    BaselineShift,
    Show,
}

const KINDS: &[Kind] = &[
    kind("font", &["font_desc"], Value::Any),
    kind("font_family", &["face"], Value::Any),
    kind("size", &["font_size"], Value::Size),
    kind(
        "style",
        &["font_style"],
        Value::Word(&["normal", "oblique", "italic", "roman"]),
    ),
    kind("weight", &["font_weight"], Value::Weight),
    kind("variant", &["font_variant"], Value::Variant),
    kind(
        "stretch",
        &["font_stretch"],
        Value::Style(&[
            "ultracondensed",
            "extracondensed",
            "condensed",
            "semicondensed",
            "normal",
            "semiexpanded",
            "expanded",
            "extraexpanded",
            "ultraexpanded",
        ]),
    ),
    kind("foreground", &["fgcolor", "color"], Value::Color(true)),
    kind("background", &["bgcolor"], Value::Color(true)),
    kind("alpha", &["fgalpha"], Value::Alpha),
    kind("background_alpha", &["bgalpha"], Value::Alpha),
    kind(
        "underline",
        &[],
        Value::HostWord(&[
            "none",
            "single",
            "double",
            "low",
            "error",
            "single-line",
            "double-line",
            "error-line",
        ]),
    ),
    kind("underline_color", &[], Value::Color(false)),
    kind("overline", &[], Value::HostWord(&["none", "single"])),
    kind("overline_color", &[], Value::Color(false)),
    kind("rise", &[], Value::Units(true)),
    kind("baseline_shift", &[], Value::BaselineShift),
    kind(
        "font_scale",
        &[],
        Value::HostWord(&["superscript", "subscript", "small-caps", "none"]),
    ),
    kind("strikethrough", &[], Value::Flag),
    kind("strikethrough_color", &[], Value::Color(false)),
    kind("fallback", &[], Value::Flag),
    kind("lang", &[], Value::Any),
    kind("letter_spacing", &[], Value::Units(false)),
    kind(
        "gravity",
        &[],
        Value::HostWord(&["south", "east", "north", "west"]),
    ),
    kind(
        "gravity_hint",
        &[],
        Value::HostWord(&["natural", "strong", "line"]),
    ),
    kind("font_features", &[], Value::Any),
    kind("allow_breaks", &[], Value::Flag),
    kind("insert_hyphens", &[], Value::Flag),
    kind("show", &[], Value::Show),
    kind("line_height", &[], Value::Any),
    kind(
        "text_transform",
        &[],
        Value::HostWord(&["none", "lowercase", "uppercase", "capitalize"]),
    ),
    kind("segment", &[], Value::HostWord(&["word", "sentence"])),
];

const fn kind(name: &'static str, alias: &'static [&'static str], value: Value) -> Kind {
    Kind { name, alias, value }
}

impl Kind {
    fn of(key: &str) -> Option<&'static Kind> {
        let key = key.replace('-', "_");
        KINDS
            .iter()
            .find(|kind| kind.name == key || kind.alias.contains(&key.as_str()))
    }

    fn accepts(&self, value: &str) -> bool {
        let folded = value.to_ascii_lowercase();
        let unhyphenated = folded.replace('-', "");
        match self.value {
            Value::Any => true,
            Value::Word(words) => words.contains(&folded.as_str()),
            Value::HostWord(words) => {
                words.contains(&value)
                    || cfg!(target_os = "macos") && words.contains(&folded.as_str())
            }
            Value::Style(words) => words.contains(&unhyphenated.as_str()),
            Value::Weight => {
                WEIGHTS.contains(&unhyphenated.as_str())
                    || whole(value).is_some_and(|weight| weight >= 0)
            }
            Value::Variant => VARIANTS.contains(&unhyphenated.as_str()),
            Value::Size => size(value),
            Value::Color(alpha) => color(value, alpha),
            Value::Alpha => alpha(value),
            Value::Flag => matches!(
                value,
                "true" | "false" | "yes" | "no" | "y" | "n" | "t" | "f"
            ),
            Value::Units(points) => {
                value.is_empty()
                    || whole(value).is_some()
                    || points
                        && value
                            .strip_suffix("pt")
                            .is_some_and(|number| number.is_empty() || real(number).is_some())
            }
            Value::BaselineShift => {
                matches!(value, "superscript" | "subscript")
                    || cfg!(target_os = "macos")
                        && matches!(folded.as_str(), "superscript" | "subscript")
                    || whole(value).is_some_and(|shift| shift >= 0)
                    || value
                        .strip_suffix("pt")
                        .is_some_and(|number| real(number).is_some())
            }
            Value::Show => value
                .split('|')
                .all(|part| matches!(part, "" | "none" | "spaces" | "line-breaks" | "ignorables")),
        }
    }
}

const WEIGHTS: &[&str] = &[
    "thin",
    "ultralight",
    "extralight",
    "light",
    "semilight",
    "demilight",
    "book",
    "normal",
    "regular",
    "medium",
    "semibold",
    "demibold",
    "bold",
    "ultrabold",
    "extrabold",
    "heavy",
    "black",
    "ultraheavy",
    "ultrablack",
    "extrablack",
];

const VARIANTS: &[&str] = &[
    "normal",
    "smallcaps",
    "allsmallcaps",
    "petitecaps",
    "allpetitecaps",
    "unicase",
    "titlecaps",
];

/// A whole number as C reads one from the start of a text, when it is the
/// whole text: space and a sign may come first, nothing may follow.
pub(super) fn whole(text: &str) -> Option<i32> {
    let digits = text.trim_start_matches(is_space);
    let unsigned = digits.strip_prefix(['+', '-']).unwrap_or(digits);
    if unsigned.is_empty() || !unsigned.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.strip_prefix('+').unwrap_or(digits).parse().ok()
}

/// A decimal number that is the whole text.
pub(super) fn real(text: &str) -> Option<f64> {
    let plain = text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'e' | b'E' | b'+' | b'-'));
    text.parse::<f64>()
        .ok()
        .filter(|value| plain && value.is_finite())
}

/// A size: a name, a positive whole number of units, or a positive number
/// of points or percent.
fn size(value: &str) -> bool {
    const NAMES: &[&str] = &[
        "xx-small", "x-small", "small", "medium", "large", "x-large", "xx-large", "smaller",
        "larger",
    ];
    NAMES.contains(&value)
        || whole(value).is_some_and(|units| units > 0)
        || value
            .strip_suffix("pt")
            .or_else(|| value.strip_suffix('%'))
            .and_then(real)
            .is_some_and(|number| number > 0.0)
}

/// A colour: a name that does not end in a space, or `#` and three
/// channels of one to four hexadecimal digits each; with `alpha`, a fourth
/// channel may follow channels of one, two or four digits.
fn color(value: &str, alpha: bool) -> bool {
    match value.strip_prefix('#') {
        Some(digits) => {
            digits.bytes().all(|byte| byte.is_ascii_hexdigit())
                && (matches!(digits.len(), 3 | 6 | 9 | 12)
                    || alpha && matches!(digits.len(), 4 | 8 | 16))
        }
        None => !value.is_empty() && !value.ends_with(' ') && colors::named(value).is_some(),
    }
}

/// An opacity: a whole number from 1 to 65535, or from 1 to 100 followed
/// by `%` and anything.
pub(super) fn alpha_value(value: &str) -> Option<f64> {
    let digits = value.trim_start_matches(is_space);
    let digits = digits.strip_prefix('+').unwrap_or(digits);
    let end = digits
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(digits.len());
    let number = digits.get(..end)?.parse::<u32>().ok()?;
    let parts = match &digits[end..] {
        "" if (1..=65535).contains(&number) => number,
        rest if rest.starts_with('%') && (1..=100).contains(&number) => number * 65535 / 100,
        _ => return None,
    };
    Some(f64::from(parts) / 65535.0)
}

fn alpha(value: &str) -> bool {
    alpha_value(value).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each line is the Linux verdict, the macOS verdict and a markup
    /// text, in which `\t` and `\n` stand for a tab and a line feed.
    const VECTORS: &str = include_str!("parses_vectors.txt");

    #[test]
    fn verdicts_match_the_recorded_ones() {
        let mut wrong = Vec::new();
        for line in VECTORS.lines() {
            let (linux, rest) = line.split_once(' ').unwrap();
            let (macos, text) = rest.split_once(' ').unwrap();
            let verdict = if cfg!(target_os = "macos") {
                macos
            } else {
                linux
            };
            let markup = text.replace("\\t", "\t").replace("\\n", "\n");
            if parses(&markup) != (verdict == "ok") {
                wrong.push(line);
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn a_layout_keeps_its_text_when_markup_does_not_parse() {
        let mut held = Held::default();
        assert_eq!(held.set("a &amp; b"), "a &amp; b");
        assert_eq!(held.set("a & b"), "a &amp; b");
        assert_eq!(held.set("<b>x"), "a &amp; b");
        assert_eq!(held.set(""), "");
        assert_eq!(held.set("1 < 2"), "");
        assert_eq!(Held::new("o").shown(), "o");
    }
}
