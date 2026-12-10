//! The runs a text is cut into before its characters are given faces:
//! the embedding level of each character (which way it runs) and its
//! script. Two neighbours are in the same run when both agree.
//!
//! RRDtool 1.11.0 gives a space the face of the characters beside it in
//! its run, not of the whole text (graph-svg.md SV-141, "Spaces"), so the
//! model needs the runs. The levels follow the rules of Unicode Standard
//! Annex 9 that matter for a line of plain text (W1 to W7, N1, N2, I1, I2,
//! and L1 for the tab only), without explicit embeddings, isolates or
//! paired brackets. The scripts are not the Unicode Script property: they
//! are the blocks the probes covered, each taken whole (see `SCRIPTS`),
//! and any other letter is told apart by its block of 256 code points.
//! Both were checked against the reference's output, not copied from it.

use super::fallback::{is_combining, is_zero_width};

/// What a character is to the algorithm: a letter of a left-to-right or
/// right-to-left script, a number or number mark, or a neutral.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    L,
    R,
    /// An Arabic letter: right to left, and it turns the digits after it
    /// into Arabic-Indic numbers.
    Al,
    En,
    An,
    Es,
    Et,
    Cs,
    /// A mark that takes the kind of the character before it.
    Nsm,
    /// A format character: it takes no part in the rules.
    Bn,
    /// White space, a separator or any other neutral.
    Neutral,
}

/// The kind of `ch`, for the characters of the scripts the probes
/// covered: any other letter is left to right and any other character a
/// neutral.
fn kind(ch: char) -> Kind {
    match ch {
        '\u{200E}' => return Kind::L,
        '\u{200F}' => return Kind::R,
        '\u{61C}' => return Kind::Al,
        _ if is_zero_width(ch) => return Kind::Bn,
        _ => {}
    }
    let code = u32::from(ch);
    if matches!(code, 0x5BF | 0x5C1 | 0x5C2 | 0x5C4 | 0x5C5 | 0x5C7 | 0x670)
        || matches!(code, 0x6D6..=0x6DC | 0x6DF..=0x6E4 | 0x6E7 | 0x6E8 | 0x6EA..=0x6ED)
        || is_combining(ch)
    {
        return Kind::Nsm;
    }
    number_kind(code)
        .or_else(|| right_to_left_kind(code))
        .unwrap_or(if ch.is_alphabetic() || matches!(code, 0x2800..=0x28FF) {
            Kind::L
        } else {
            Kind::Neutral
        })
}

/// The kind of a digit, a sign or a separator that works with numbers.
fn number_kind(code: u32) -> Option<Kind> {
    match code {
        0x30..=0x39
        | 0xB2
        | 0xB3
        | 0xB9
        | 0x6F0..=0x6F9
        | 0x2070
        | 0x2074..=0x2079
        | 0x2080..=0x2089
        | 0xFF10..=0xFF19 => Some(Kind::En),
        0x600..=0x605 | 0x660..=0x669 | 0x66B | 0x66C | 0x6DD | 0x8E2 => Some(Kind::An),
        0x2B | 0x2D | 0x207A | 0x207B | 0x208A | 0x208B | 0x2212 | 0xFB29 | 0xFE62 | 0xFE63
        | 0xFF0B | 0xFF0D => Some(Kind::Es),
        0x23..=0x25
        | 0xA2..=0xA5
        | 0xB0
        | 0xB1
        | 0x609
        | 0x60A
        | 0x66A
        | 0x2030..=0x2034
        | 0x20A0..=0x20CF
        | 0xFE5F
        | 0xFE69
        | 0xFE6A
        | 0xFF03..=0xFF05
        | 0xFFE0
        | 0xFFE1
        | 0xFFE5
        | 0xFFE6 => Some(Kind::Et),
        0x2C | 0x2E | 0x2F | 0x3A | 0xA0 | 0x60C | 0x202F | 0x2044 | 0xFE50 | 0xFE52 | 0xFE55
        | 0xFF0C | 0xFF0E | 0xFF0F | 0xFF1A => Some(Kind::Cs),
        _ => None,
    }
}

/// The kind of a letter or sign of a right-to-left script.
fn right_to_left_kind(code: u32) -> Option<Kind> {
    match code {
        0x5BE
        | 0x5C0
        | 0x5C3
        | 0x5C6
        | 0x5D0..=0x5FF
        | 0x7C0..=0x85F
        | 0xFB1D..=0xFB4F
        | 0x10800..=0x10FFF
        | 0x1E800..=0x1EDFF
        | 0x1EF00..=0x1EFFF => Some(Kind::R),
        0x600..=0x7BF | 0x860..=0x8FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF | 0x1EE00..=0x1EEFF => {
            Some(Kind::Al)
        }
        _ => None,
    }
}

/// Whether the text runs right to left, which is whether its first strong
/// character does.
fn runs_right_to_left(kinds: &[Kind]) -> bool {
    kinds
        .iter()
        .find(|kind| matches!(kind, Kind::L | Kind::R | Kind::Al))
        .is_some_and(|&kind| kind != Kind::L)
}

/// Rules W1 to W3: marks take the kind before them, a digit after an
/// Arabic letter is an Arabic-Indic number, and Arabic letters become
/// right-to-left ones.
fn resolve_marks_and_arabic(kinds: &mut [Kind], start: Kind) {
    let mut before = start;
    let mut after_arabic = false;
    for kind in kinds {
        if *kind == Kind::Nsm {
            *kind = before;
        }
        before = *kind;
        match *kind {
            Kind::Al => {
                after_arabic = true;
                *kind = Kind::R;
            }
            Kind::L | Kind::R => after_arabic = false,
            Kind::En if after_arabic => *kind = Kind::An,
            _ => {}
        }
    }
}

/// Rule W4: a lone sign between two digits of one kind is one of them, and
/// a lone separator between two numbers of one kind is.
fn resolve_separators(kinds: &mut [Kind]) {
    for at in 1..kinds.len().saturating_sub(1) {
        let (before, after) = (kinds[at - 1], kinds[at + 1]);
        let joins = match kinds[at] {
            Kind::Es => before == Kind::En && after == Kind::En,
            Kind::Cs => before == after && matches!(before, Kind::En | Kind::An),
            _ => false,
        };
        if joins {
            kinds[at] = before;
        }
    }
}

/// Where the run of the kind at `at` ends.
fn run_end(kinds: &[Kind], at: usize) -> usize {
    at + kinds[at..]
        .iter()
        .take_while(|&&kind| kind == kinds[at])
        .count()
}

/// Rules W5 and W6: terminators beside a digit are digits, and the signs
/// and terminators left over are neutral.
fn resolve_terminators(kinds: &mut [Kind]) {
    let mut at = 0;
    while at < kinds.len() {
        if kinds[at] != Kind::Et {
            at += 1;
            continue;
        }
        let end = run_end(kinds, at);
        let beside_digit = (at > 0 && kinds[at - 1] == Kind::En)
            || kinds.get(end).is_some_and(|&kind| kind == Kind::En);
        let resolved = if beside_digit {
            Kind::En
        } else {
            Kind::Neutral
        };
        kinds[at..end].fill(resolved);
        at = end;
    }
    for kind in kinds {
        if matches!(kind, Kind::Es | Kind::Cs) {
            *kind = Kind::Neutral;
        }
    }
}

/// Rule W7: a digit after a left-to-right letter is a letter of that
/// direction.
fn resolve_european_digits(kinds: &mut [Kind], start: Kind) {
    let mut strong = start;
    for kind in kinds {
        match *kind {
            Kind::L | Kind::R => strong = *kind,
            Kind::En if strong == Kind::L => *kind = Kind::L,
            _ => {}
        }
    }
}

/// Whether `kind` counts as right to left when neutrals are resolved:
/// numbers count as right-to-left letters.
fn leans_right(kind: Kind) -> bool {
    matches!(kind, Kind::R | Kind::En | Kind::An)
}

/// Rules N1 and N2: neutrals between two characters of one direction take
/// it, and any others take the direction of the text.
fn resolve_neutrals(kinds: &mut [Kind], right: bool) {
    let mut at = 0;
    while at < kinds.len() {
        if kinds[at] != Kind::Neutral {
            at += 1;
            continue;
        }
        let end = run_end(kinds, at);
        let before = if at > 0 {
            leans_right(kinds[at - 1])
        } else {
            right
        };
        let after = kinds.get(end).map_or(right, |&kind| leans_right(kind));
        let resolved = if before == after { before } else { right };
        kinds[at..end].fill(if resolved { Kind::R } else { Kind::L });
        at = end;
    }
}

/// Rules I1 and I2: the level each resolved kind is at.
fn level(kind: Kind, right: bool) -> u8 {
    match (right, kind) {
        (false, Kind::L) => 0,
        (false, Kind::R) => 1,
        (false, _) => 2,
        (true, Kind::R) => 1,
        (true, _) => 2,
    }
}

/// The embedding level of each character of one paragraph: 0, 1 or 2.
/// Format characters take the level of the character before them.
pub(super) fn levels(text: &[char]) -> Vec<u8> {
    let all: Vec<Kind> = text.iter().map(|&ch| kind(ch)).collect();
    let right = runs_right_to_left(&all);
    let mut kinds: Vec<Kind> = all
        .iter()
        .copied()
        .filter(|&kind| kind != Kind::Bn)
        .collect();
    let start = if right { Kind::R } else { Kind::L };
    resolve_marks_and_arabic(&mut kinds, start);
    resolve_separators(&mut kinds);
    resolve_terminators(&mut kinds);
    resolve_european_digits(&mut kinds, start);
    resolve_neutrals(&mut kinds, right);
    let mut resolved = kinds.into_iter().map(|kind| level(kind, right));
    let mut previous = u8::from(right);
    let paragraph = u8::from(right);
    text.iter()
        .zip(&all)
        .map(|(&ch, &kind)| {
            if kind != Kind::Bn {
                previous = resolved.next().unwrap_or(previous);
            }
            // Compatibility: a tab is at the level of the text, but the
            // spaces before it keep theirs; UAX 9 rule L1 would reset those
            // as well, and the reference's widths show that it does not.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
            if ch == '\t' { paragraph } else { previous }
        })
        .collect()
}

/// The blocks of the scripts the probes covered, as first and last code
/// point and a number for the script. Letters of any other script are told
/// apart by their block of 256.
#[rustfmt::skip]
const SCRIPTS: &[(u32, u32, u32)] = &[
    (0x41, 0x2AF, 1), (0x1E00, 0x1EFF, 1), // Latin
    (0x370, 0x3FF, 2), (0x1F00, 0x1FFF, 2), // Greek
    (0x400, 0x52F, 3), // Cyrillic
    (0x530, 0x58F, 4), // Armenian
    (0x590, 0x5FF, 5), (0xFB1D, 0xFB4F, 5), // Hebrew
    (0x600, 0x6FF, 6), (0x750, 0x77F, 6), (0xFB50, 0xFDFF, 6), (0xFE70, 0xFEFF, 6), // Arabic
    (0x700, 0x74F, 7), // Syriac
    (0x780, 0x7BF, 8), // Thaana
    (0xE00, 0xE7F, 9), // Thai
    (0x10A0, 0x10FF, 10), // Georgian
    (0x1100, 0x11FF, 11), (0xAC00, 0xD7FF, 11), // Hangul
    (0x1200, 0x139F, 12), // Ethiopic
    (0x16A0, 0x16FF, 13), // Runic
    (0x2800, 0x28FF, 14), // Braille
    (0x2C80, 0x2CFF, 15), // Coptic
    (0x2D30, 0x2D7F, 16), // Tifinagh
    (0x3041, 0x30FF, 17), // Hiragana and Katakana
    (0x3400, 0x4DBF, 18), (0x4E00, 0x9FFF, 18), // Han
    (0x20000, 0x3FFFF, 18),
];

/// The script of `ch`, or `None` when it has none of its own: the digits,
/// punctuation, symbols and spaces, the mathematical letters, and the marks
/// that join any script, which take the script of the text around them.
/// A character in a listed block from U+0590 on has the block's script,
/// the punctuation of that block included.
fn script(ch: char) -> Option<u32> {
    let code = u32::from(ch);
    let listed = SCRIPTS
        .iter()
        .find(|&&(first, last, _)| (first..=last).contains(&code));
    // Below U+0590 the blocks also hold digits, signs and punctuation.
    if let Some(&(_, _, number)) = listed.filter(|_| code >= 0x590 || ch.is_alphabetic()) {
        return Some(number);
    }
    if matches!(code, 0x1D400..=0x1D7FF) || is_combining(ch) || !ch.is_alphabetic() {
        return None;
    }
    // Compatibility: a letter of a script that is not listed is in a run
    // with the letters of its block of 256 code points, which is as close
    // as the probes got to the reference's script boundaries.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
    Some(0x1000 + code / 256)
}

/// The script of each character: a character without one takes the script
/// of the nearest character before it that has one, or after it when none
/// is before.
fn scripts(text: &[char]) -> Vec<u32> {
    let own: Vec<Option<u32>> = text.iter().map(|&ch| script(ch)).collect();
    let mut taken = Vec::with_capacity(own.len());
    let mut last = own.iter().flatten().next().copied();
    for found in own {
        last = found.or(last);
        taken.push(last.unwrap_or(0));
    }
    taken
}

/// The run each character is in: its script and its level. Neighbours are
/// in one run when these are equal.
pub(super) fn runs(text: &[char]) -> Vec<(u32, u8)> {
    scripts(text).into_iter().zip(levels(text)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels_of(text: &str) -> Vec<u8> {
        levels(&text.chars().collect::<Vec<_>>())
    }

    fn scripts_of(text: &str) -> Vec<u32> {
        scripts(&text.chars().collect::<Vec<_>>())
    }

    #[test]
    fn a_left_to_right_text_with_one_hebrew_word() {
        // The space between the word and the digits goes with the word,
        // the digits are one level up, and the spaces before and after
        // belong to the text.
        assert_eq!(levels_of("a \u{5d0}\u{5d1} 12"), [0, 0, 1, 1, 1, 2, 2]);
        assert_eq!(levels_of("a \u{5d0}\u{5d1} b"), [0, 0, 1, 1, 0, 0]);
        assert_eq!(levels_of("a \u{5d0}\u{5d1} ."), [0, 0, 1, 1, 0, 0]);
    }

    #[test]
    fn a_text_that_starts_with_hebrew_runs_right_to_left() {
        // Neutrals at the end take the direction of the text; letters of
        // the other direction and digits are a level up.
        assert_eq!(levels_of("\u{5d0} ."), [1, 1, 1]);
        assert_eq!(levels_of("\u{5d0} a"), [1, 1, 2]);
        assert_eq!(levels_of("\u{5d0} 1"), [1, 1, 2]);
        assert_eq!(levels_of("1 \u{5d0}"), [2, 1, 1]);
    }

    #[test]
    fn digits_after_left_to_right_letters_stay_at_their_level() {
        assert_eq!(levels_of("a 12"), [0, 0, 0, 0]);
        assert_eq!(levels_of("\u{5d0} a 12"), [1, 1, 2, 2, 2, 2]);
    }

    #[test]
    fn arabic_letters_and_their_digits() {
        // An Arabic letter runs right to left, and a digit after it is an
        // Arabic-Indic number, which counts as right to left as well.
        assert_eq!(levels_of("a \u{627}1"), [0, 0, 1, 2]);
        assert_eq!(levels_of("\u{627} 1"), [1, 1, 2]);
    }

    #[test]
    fn separators_and_terminators_join_numbers() {
        assert_eq!(levels_of("\u{5d0} 1,2"), [1, 1, 2, 2, 2]);
        assert_eq!(levels_of("\u{5d0} 1%"), [1, 1, 2, 2]);
        assert_eq!(levels_of("\u{5d0} +1"), [1, 1, 1, 2]);
    }

    #[test]
    fn a_mark_and_a_format_character_take_the_level_before_them() {
        assert_eq!(levels_of("\u{5d0}\u{5b0}"), [1, 1]);
        assert_eq!(levels_of("a\u{200b}\u{5d0}"), [0, 0, 1]);
        assert_eq!(levels_of(""), Vec::<u8>::new());
    }

    #[test]
    fn a_character_without_a_script_takes_the_one_before_it() {
        let (latin, hebrew) = (scripts_of("a")[0], scripts_of("\u{5d0}")[0]);
        assert_ne!(latin, hebrew);
        assert_eq!(
            scripts_of("a 1\u{5d0}. "),
            [latin, latin, latin, hebrew, hebrew, hebrew]
        );
        // At the start it takes the first script of the text.
        assert_eq!(scripts_of(" 1\u{5d0}"), [hebrew; 3]);
        // A mark joins the letter before it, but a Hebrew point is Hebrew.
        assert_eq!(scripts_of("a\u{301}"), [latin; 2]);
        assert_eq!(scripts_of("\u{5b0}a"), [hebrew, latin]);
    }

    #[test]
    fn mathematical_letters_have_no_script_and_unlisted_ones_a_block() {
        let latin = scripts_of("a")[0];
        assert_eq!(scripts_of("a\u{1d400}"), [latin; 2]);
        let (first, second) = (scripts_of("\u{a000}")[0], scripts_of("\u{a100}")[0]);
        assert_ne!(first, second);
    }

    #[test]
    fn scripts_are_told_apart_and_a_block_is_one_script() {
        // Thaana, Armenian, Georgian, Hangul and Thai each have a script
        // of their own, the same for every letter of the block.
        let each = [
            ("\u{78b}", "\u{787}"),
            ("\u{562}", "\u{561}"),
            ("\u{10d0}", "\u{10d1}"),
            ("\u{d55c}", "\u{ac00}"),
            ("\u{e22}", "\u{e01}"),
        ];
        let mut seen = vec![scripts_of("a")[0], scripts_of("\u{5d0}")[0]];
        for (one, other) in each {
            let (first, second) = (scripts_of(one)[0], scripts_of(other)[0]);
            assert_eq!(first, second, "{one:?} and {other:?}");
            assert!(!seen.contains(&first), "{one:?}");
            seen.push(first);
        }
    }

    #[test]
    fn every_listed_script_differs_from_the_others() {
        // One letter of each: Latin, Greek, Cyrillic, Armenian, Hebrew,
        // Arabic, Syriac, Thaana, Thai, Georgian, Hangul, Ethiopic, Runic,
        // Braille, Coptic, Tifinagh, Hiragana and Han.
        let letters = "a\u{3b1}\u{431}\u{562}\u{5d0}\u{628}\u{710}\u{78b}\u{e01}\u{10d0}\u{d55c}\u{1200}\u{16a0}\u{2801}\u{2c81}\u{2d30}\u{3042}\u{4e2d}";
        let found: Vec<u32> = letters
            .chars()
            .map(|ch| script(ch).unwrap_or_default())
            .collect();
        for (at, one) in found.iter().enumerate() {
            assert!(!found[..at].contains(one), "letter {at} repeats a script");
        }
    }

    #[test]
    fn nko_runs_right_to_left() {
        assert_eq!(levels_of("\u{7cf} a"), [1, 1, 2]);
        assert_eq!(levels_of("a \u{7cf}"), [0, 0, 1]);
    }

    #[test]
    fn a_no_break_space_is_a_separator_between_digits_only() {
        assert_eq!(levels_of("\u{5d0} 1\u{a0}2"), [1, 1, 2, 2, 2]);
        assert_eq!(levels_of("\u{5d0} a\u{a0}b"), [1, 1, 2, 2, 2]);
        assert_eq!(levels_of("\u{5d0}\u{a0}a"), [1, 1, 2]);
    }

    #[test]
    fn currency_signs_join_the_digits_beside_them() {
        assert_eq!(levels_of("\u{5d0} $1"), [1, 1, 2, 2]);
        assert_eq!(levels_of("\u{5d0} 1\u{20ac}"), [1, 1, 2, 2]);
        assert_eq!(levels_of("\u{5d0} \u{a3}1"), [1, 1, 2, 2]);
        // Beside a letter they are neutral and take the text's direction.
        assert_eq!(levels_of("\u{5d0} $a"), [1, 1, 1, 2]);
    }

    #[test]
    fn arabic_indic_digits_are_a_level_up_in_either_direction() {
        assert_eq!(levels_of("a \u{660}"), [0, 0, 2]);
        assert_eq!(levels_of("\u{627} \u{660}"), [1, 1, 2]);
        // The extended digits are European, as the Latin ones are.
        assert_eq!(levels_of("a \u{6f0}"), [0, 0, 0]);
    }

    #[test]
    fn arabic_indic_numbers_join_a_separator_but_not_a_terminator_or_sign() {
        // W4: a separator between two such digits is one of them.
        assert_eq!(levels_of("\u{627} \u{661}\u{60c}\u{662}"), [1, 1, 2, 2, 2]);
        // W5 and the sign rule are for European digits only: the percent
        // sign and the plus take the text's direction.
        assert_eq!(levels_of("\u{627} \u{661}%"), [1, 1, 2, 1]);
        assert_eq!(levels_of("\u{627} \u{661}+\u{662}"), [1, 1, 2, 1, 2]);
    }

    #[test]
    fn script_blocks_end_where_the_probes_put_them() {
        // A letter at the first and the last code point of a block is one
        // script, and the code points just outside are others.
        let script_of = |code: u32| scripts_of(&char::from_u32(code).unwrap().to_string())[0];
        for (first, last, before, after) in [
            (0x780, 0x7BF, 0x77F, 0x7C0),     // Thaana
            (0xAC00, 0xD7FF, 0xABFF, 0xE000), // Hangul syllables
            (0x1100, 0x11FF, 0x10FF, 0x1200), // Hangul jamo
            (0xE01, 0xE30, 0xDFF, 0xE80),     // Thai
            (0x2800, 0x28FF, 0x27FF, 0x2900), // Braille
            (0x10A0, 0x10FA, 0x109F, 0x1100), // Georgian
            (0x531, 0x586, 0x52F, 0x590),     // Armenian
        ] {
            let inside = script_of(first);
            assert_eq!(inside, script_of(last), "{first:x}");
            assert_ne!(inside, script_of(before), "{before:x}");
            assert_ne!(inside, script_of(after), "{after:x}");
        }
    }

    #[test]
    fn braille_is_a_strong_left_to_right_script() {
        assert_eq!(levels_of("\u{5d0} \u{2801}"), [1, 1, 2]);
        assert_eq!(levels_of("\u{2801} \u{5d0}"), [0, 0, 1]);
    }

    #[test]
    fn a_tab_is_at_the_level_of_the_text_and_the_spaces_before_it_keep_theirs() {
        // Left to right text: the tab is at level 0 after a Hebrew word,
        // and the space before it, between the word and the tab, too.
        assert_eq!(levels_of("a \u{5d0}\t"), [0, 0, 1, 0]);
        // Right to left text: the tab is at level 1 after a Latin word
        // (level 2).
        assert_eq!(levels_of("\u{5d0} a\t"), [1, 1, 2, 1]);
        // Between two letters of the other direction the spaces on both
        // sides of the tab keep that level; only the tab is reset (rule L1
        // would reset the spaces before it as well).
        assert_eq!(levels_of("\u{5d0} a \t a"), [1, 1, 2, 2, 1, 2, 2]);
    }

    #[test]
    fn runs_pair_the_script_with_the_level() {
        let got = runs(&"a \u{5d0} b".chars().collect::<Vec<_>>());
        assert_eq!(got[0], got[1]);
        assert_ne!(got[1], got[2]);
        assert_ne!(got[2], got[3]);
    }
}
