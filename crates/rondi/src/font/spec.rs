//! Font specifications: a family list, style words and a size
//! (graph-svg.md SV-128).
//!
//! The form is the one rrdgraph documents for `--font` names and
//! `RRD_DEFAULT_FONT`; the details were found by black-box runs of
//! RRDtool 1.11.0. Style words and sizes are taken from the end only, the
//! leftmost of several words of one kind wins, and what remains is a comma
//! list of families.

/// Upright or slanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slant {
    Upright,
    Italic,
    Oblique,
}

/// A parsed font specification. Fields a specification does not name are
/// `None`, so that markup can change one attribute of a text's font and
/// keep the rest (SV-133).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Description {
    /// The families, in order, without empty entries.
    pub families: Vec<String>,
    /// Weight on the OpenType scale (400 regular, 700 bold).
    pub weight: Option<u16>,
    pub slant: Option<Slant>,
    /// Width on the OpenType width-class scale (5 normal).
    pub width: Option<u16>,
    /// Size in points.
    pub size: Option<f64>,
}

/// Most families kept from one list.
pub const MAX_FAMILIES: usize = 1024;
/// Largest size accepted, in points or pixels.
const MAX_SIZE: f64 = 1_000_000.0;

/// What a trailing word sets.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Word {
    Weight(u16),
    Slant(Slant),
    Width(u16),
    /// A word the specification accepts but Rondi does not model: `Normal`,
    /// small capitals and the rotations (unsettled 13 of graph-svg.md).
    Ignored,
    Points(f64),
    Pixels(f64),
}

// Compatibility: these words are recognized at the end of a specification,
// without regard to ASCII case and with or without their hyphens; any other
// word ends the style part (`Semi-Heavy`, `Hairline`, `Natural` and
// `All-Small-Caps` are family words). Among several words of one kind the
// leftmost wins, and `Normal` changes nothing.
// Provenance: black-box compatibility test (EPS face names for
// `Helvetica Neue WORD` and `Sans WORD` on macOS; graph-svg.md SV-128).
const WORDS: &[(&str, Word)] = &[
    ("Thin", Word::Weight(100)),
    ("Ultra-Light", Word::Weight(200)),
    ("Extra-Light", Word::Weight(200)),
    ("Light", Word::Weight(300)),
    ("Semi-Light", Word::Weight(350)),
    ("Demi-Light", Word::Weight(350)),
    ("Book", Word::Weight(380)),
    ("Regular", Word::Weight(400)),
    ("Medium", Word::Weight(500)),
    ("Semi-Bold", Word::Weight(600)),
    ("Demi-Bold", Word::Weight(600)),
    ("Bold", Word::Weight(700)),
    ("Ultra-Bold", Word::Weight(800)),
    ("Extra-Bold", Word::Weight(800)),
    ("Heavy", Word::Weight(900)),
    ("Black", Word::Weight(900)),
    ("Ultra-Black", Word::Weight(1000)),
    ("Extra-Black", Word::Weight(1000)),
    ("Ultra-Heavy", Word::Weight(1000)),
    ("Extra-Heavy", Word::Weight(1000)),
    ("Roman", Word::Slant(Slant::Upright)),
    ("Italic", Word::Slant(Slant::Italic)),
    ("Oblique", Word::Slant(Slant::Oblique)),
    ("Ultra-Condensed", Word::Width(1)),
    ("Extra-Condensed", Word::Width(2)),
    ("Condensed", Word::Width(3)),
    ("Semi-Condensed", Word::Width(4)),
    ("Semi-Expanded", Word::Width(6)),
    ("Expanded", Word::Width(7)),
    ("Extra-Expanded", Word::Width(8)),
    ("Ultra-Expanded", Word::Width(9)),
    ("Normal", Word::Ignored),
    ("Small-Caps", Word::Ignored),
    ("Not-Rotated", Word::Ignored),
    ("South", Word::Ignored),
    ("Upside-Down", Word::Ignored),
    ("North", Word::Ignored),
    ("Rotated-Left", Word::Ignored),
    ("East", Word::Ignored),
    ("Rotated-Right", Word::Ignored),
    ("West", Word::Ignored),
];

/// White space between words: the ASCII space characters.
fn is_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r')
}

impl Description {
    /// Parses a specification. Every input gives a description; text that
    /// is not a style word or a size is part of the family list.
    pub fn parse(text: &str) -> Self {
        // Each step looks only at the word it removes, so the parse is
        // linear in the length of the text.
        let mut rest = text;
        let mut words = Vec::new();
        loop {
            let trimmed = rest.trim_end_matches(is_space);
            // A word ends at white space or at a comma, so `Sans,Bold` is
            // bold sans and `Sans Bold,` the family `Sans Bold`.
            let start = trimmed
                .rfind(|ch: char| is_space(ch) || ch == ',')
                .map_or(0, |at| at + 1);
            let Some(word) = Some(&trimmed[start..])
                .filter(|word| !word.is_empty())
                .and_then(classify)
            else {
                rest = trimmed;
                break;
            };
            words.push(word);
            rest = &trimmed[..start];
        }
        let mut description = Self {
            families: rest
                .split(',')
                .map(|family| family.trim_matches(is_space))
                .filter(|family| !family.is_empty())
                .take(MAX_FAMILIES)
                .map(str::to_owned)
                .collect(),
            ..Self::default()
        };
        // Words were collected from the right, so the leftmost is applied
        // last and wins.
        for word in words {
            match word {
                Word::Weight(weight) => description.weight = Some(weight),
                Word::Slant(slant) => description.slant = Some(slant),
                Word::Width(width) => description.width = Some(width),
                Word::Points(size) => description.size = Some(size),
                Word::Pixels(size) => description.size = Some(size * 72.0 / 100.0),
                Word::Ignored => {}
            }
        }
        description
    }

    /// The description with every field `other` names taken from it.
    pub fn merged(&self, other: &Self) -> Self {
        Self {
            families: if other.families.is_empty() {
                self.families.clone()
            } else {
                other.families.clone()
            },
            weight: other.weight.or(self.weight),
            slant: other.slant.or(self.slant),
            width: other.width.or(self.width),
            size: other.size.or(self.size),
        }
    }
}

fn classify(word: &str) -> Option<Word> {
    if let Some(&(_, kind)) = WORDS.iter().find(|(name, _)| {
        word.eq_ignore_ascii_case(name)
            || (name.contains('-')
                && word.len() + name.matches('-').count() == name.len()
                && word.eq_ignore_ascii_case(&name.replace('-', "")))
    }) {
        return Some(kind);
    }
    let (number, pixels) = match word.strip_suffix("px") {
        Some(number) => (number, true),
        None => (word, false),
    };
    // Compatibility: a size is a whole C-style number (decimal or
    // hexadecimal, with an exponent), finite, from 0 to 1000000; `-3`,
    // `1e`, `inf`, `5pt` and `5PX` are family words.
    // Provenance: black-box compatibility test (EPS face names for
    // `Sans Bold SIZE` on macOS; graph-svg.md SV-128).
    let value = c_number(number).filter(|value| (0.0..=MAX_SIZE).contains(value))?;
    Some(if pixels {
        Word::Pixels(value)
    } else {
        Word::Points(value)
    })
}

/// `text` read whole as a C floating-point number: an optional sign, then
/// decimal digits with an optional point and exponent, or `0x` and
/// hexadecimal digits with an optional point and binary exponent. Infinity
/// and NaN are not numbers here.
fn c_number(text: &str) -> Option<f64> {
    let (negative, unsigned) = match text.as_bytes().first()? {
        b'+' => (false, &text[1..]),
        b'-' => (true, &text[1..]),
        _ => (false, text),
    };
    // One sign only: `+-0` and `--0` are family words.
    if unsigned.starts_with(['+', '-']) {
        return None;
    }
    let magnitude = match unsigned
        .strip_prefix("0x")
        .or_else(|| unsigned.strip_prefix("0X"))
    {
        Some(hex) => hex_number(hex)?,
        None => {
            // Rust's parser also takes `inf` and `nan`, which C's does too
            // but the size check refuses; only digits, points and
            // exponents get this far.
            if !unsigned.bytes().all(|byte| {
                byte.is_ascii_digit() || matches!(byte, b'.' | b'e' | b'E' | b'+' | b'-')
            }) {
                return None;
            }
            unsigned.parse::<f64>().ok()?
        }
    };
    let value = if negative { -magnitude } else { magnitude };
    value.is_finite().then_some(value)
}

/// Hexadecimal digits with an optional point and `p` exponent. The
/// mantissa keeps its first 15 significant digits and the exponent is
/// counted apart, so a long mantissa with a negative exponent, or a zero
/// with a huge one, reads as C reads it.
fn hex_number(text: &str) -> Option<f64> {
    const KEPT_DIGITS: u32 = 15;
    let (mantissa, exponent) = match text.find(['p', 'P']) {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    let (mut value, mut kept, mut power) = (0_u64, 0_u32, 0_i64);
    for (digit, in_fraction) in whole
        .chars()
        .map(|digit| (digit, false))
        .chain(fraction.chars().map(|digit| (digit, true)))
    {
        let digit = u64::from(digit.to_digit(16)?);
        if kept < KEPT_DIGITS && (value != 0 || digit != 0) {
            value = value * 16 + digit;
            kept += 1;
            if in_fraction {
                power -= 4;
            }
        } else if value == 0 {
            // A leading zero.
            if in_fraction {
                power -= 4;
            }
        } else if !in_fraction {
            // A whole digit past the kept ones scales the value.
            power += 4;
        }
    }
    if let Some(exponent) = exponent {
        let digits = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        // Exponents beyond any finite result saturate.
        let given: i64 = exponent.parse().unwrap_or(if exponent.starts_with('-') {
            -100_000
        } else {
            100_000
        });
        power = power.saturating_add(given.clamp(-100_000, 100_000));
    }
    if value == 0 {
        return Some(0.0);
    }
    // Scaled in steps so that no step overflows or underflows early; the
    // size check refuses an infinite result.
    let mut result = value as f64;
    let mut left = power.clamp(-5000, 5000);
    while left != 0 && result != 0.0 && result.is_finite() {
        let step = left.clamp(-1000, 1000);
        result *= 2.0_f64.powi(step as i32);
        left -= step;
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn families(text: &str) -> Vec<String> {
        Description::parse(text).families
    }

    #[test]
    fn style_words_and_sizes_come_from_the_end() {
        let sans_bold = Description::parse("Sans Bold");
        assert_eq!(sans_bold.families, ["Sans"]);
        assert_eq!(sans_bold.weight, Some(700));
        assert_eq!(families("Bold Sans"), ["Bold Sans"]);
        assert_eq!(families("Sans Bold-Italic"), ["Sans Bold-Italic"]);
        let between = Description::parse("Sans 12px Bold");
        assert_eq!(between.weight, Some(700));
        assert_eq!(between.size, Some(12.0 * 0.72));
        assert_eq!(Description::parse("Arial Black").weight, Some(900));
        assert_eq!(families("Times New Roman"), ["Times New"]);
        assert_eq!(
            Description::parse("Times New Roman").slant,
            Some(Slant::Upright)
        );
        assert_eq!(families("Arial Narrow"), ["Arial Narrow"]);
    }

    #[test]
    fn words_ignore_case_and_hyphens_and_the_leftmost_wins() {
        for word in ["bold", "BOLD", "Bold"] {
            assert_eq!(
                Description::parse(&format!("Sans {word}")).weight,
                Some(700)
            );
        }
        for word in ["Ultrabold", "Ultra-bold", "Extrabold", "Extra-Bold"] {
            assert_eq!(
                Description::parse(&format!("Sans {word}")).weight,
                Some(800)
            );
        }
        assert_eq!(Description::parse("Sans semibold").weight, Some(600));
        for family_word in [
            "Ultr-abold",
            "Bo-ld",
            "Bold-",
            "-Bold",
            "Semi-Heavy",
            "Natural",
        ] {
            let text = format!("Sans {family_word}");
            assert_eq!(families(&text), [text.as_str()], "{family_word}");
        }
        assert_eq!(Description::parse("Sans Bold Light").weight, Some(700));
        assert_eq!(Description::parse("Sans Light Bold").weight, Some(300));
        assert_eq!(Description::parse("Sans Regular Bold").weight, Some(400));
        assert_eq!(Description::parse("Sans Normal Bold").weight, Some(700));
        let roman = Description::parse("Sans Roman Bold Italic");
        assert_eq!(
            (roman.slant, roman.weight),
            (Some(Slant::Upright), Some(700))
        );
        assert_eq!(Description::parse("Sans Condensed Bold").width, Some(3));
    }

    #[test]
    fn commas_separate_families() {
        assert_eq!(families("NoSuchFont, Serif"), ["NoSuchFont", "Serif"]);
        assert_eq!(families(" DejaVu Sans Mono"), ["DejaVu Sans Mono"]);
        assert_eq!(families(",Serif"), ["Serif"]);
        assert_eq!(families("Sans,"), ["Sans"]);
        let list = Description::parse("Sans,Serif Bold");
        assert_eq!(
            (list.families, list.weight),
            (vec!["Sans".into(), "Serif".into()], Some(700))
        );
        let inner = Description::parse("Sans Bold,Serif");
        assert_eq!(inner.families, ["Sans Bold", "Serif"]);
        assert_eq!(inner.weight, None);
        let comma = Description::parse("Sans,Bold");
        assert_eq!(
            (comma.families, comma.weight),
            (vec!["Sans".into()], Some(700))
        );
        assert_eq!(families("Sans Bold,"), ["Sans Bold"]);
        assert_eq!(families("Serif:Bold"), ["Serif:Bold"]);
        assert_eq!(families("Sans\tBold"), ["Sans"]);
    }

    #[test]
    fn sizes_are_whole_finite_numbers_in_range() {
        for (word, size) in [
            ("0", 0.0),
            ("-0", 0.0),
            ("+5", 5.0),
            (".5", 0.5),
            ("5.", 5.0),
            ("1e+2", 100.0),
            ("1E3", 1000.0),
            ("0x10", 16.0),
            ("0x1p3", 8.0),
            ("0x0p9999", 0.0),
            ("0x.8", 0.5),
            ("1e-400", 0.0),
            ("1000000", 1_000_000.0),
        ] {
            let parsed = Description::parse(&format!("Sans Bold {word}"));
            assert_eq!(parsed.size, Some(size), "{word}");
            assert_eq!(parsed.weight, Some(700), "{word}");
        }
        assert_eq!(Description::parse("Sans 10px").size, Some(7.2));
        for word in [
            "-3",
            "inf",
            "nan",
            "-",
            "1e",
            "1.5.",
            "px",
            "5pt",
            "5PX",
            "0x",
            "1e400",
            "10px10",
            "1pxpx",
            "1000000.001",
            "infinity",
            "-inf",
        ] {
            let text = format!("Sans Bold {word}");
            let parsed = Description::parse(&text);
            assert_eq!(parsed.weight, None, "{word}");
            assert_eq!(parsed.size, None, "{word}");
        }
        let long_hex = format!("0x{}p-2000", "f".repeat(300));
        assert_eq!(
            Description::parse(&format!("Sans Bold {long_hex}")).weight,
            Some(700)
        );
        // After a comma the size belongs to the list: `1` stays in the
        // family name.
        let comma = Description::parse("Sans Bold 1,5");
        assert_eq!(comma.families, ["Sans Bold 1"]);
        assert_eq!(comma.weight, None);
    }

    #[test]
    fn specifications_without_a_family() {
        // A list of commas alone differs (graph-svg.md Known divergences).
        for text in ["", "  ", "10", "12", "Bold", "Italic", ", "] {
            assert!(families(text).is_empty(), "{text:?}");
        }
        assert_eq!(Description::parse("Bold").weight, Some(700));
    }

    #[test]
    fn long_and_odd_input_is_bounded() {
        let long = "a,".repeat(10_000);
        assert_eq!(families(&long).len(), MAX_FAMILIES);
        let wide = "é".repeat(100_000);
        assert_eq!(families(&wide), [wide.as_str()]);
        let words = "Bold ".repeat(10_000);
        assert_eq!(Description::parse(&words).weight, Some(700));
    }

    #[test]
    fn merging_keeps_unnamed_fields() {
        let base = Description::parse("Serif Italic 10");
        let bold = base.merged(&Description::parse("Bold"));
        assert_eq!(bold.families, ["Serif"]);
        assert_eq!(bold.weight, Some(700));
        assert_eq!(bold.slant, Some(Slant::Italic));
        assert_eq!(bold.size, Some(10.0));
    }
}
