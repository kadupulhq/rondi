//! Text in characters the selected face lacks (graph-svg.md SV-141).
//!
//! RRDtool 1.11.0 on Linux takes such a character from another installed
//! face, or draws a box holding the character's code point in hexadecimal
//! digits when no face has it. This module is the model of that: which
//! source a character gets its glyph from ([`classify`], [`plan`]), what a
//! box measures ([`hex_box`]), and where a text breaks into lines
//! ([`split_lines`]). Nothing here reads font files: coverage is asked of
//! a [`Covers`], so the model is tested with stubs.
//!
//! Written from the black-box tables in SV-141; the numbers are measured,
//! not derived.

use super::itemize;
use std::ops::Range;

/// What can tell whether it has a glyph for a character.
pub trait Covers {
    fn covers(&self, ch: char) -> bool;

    /// Whether the face is bold (a weight of 550 or more).
    fn heavy(&self) -> bool {
        false
    }
}

/// Where one character gets its glyph, and so its advance, from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// The text's own face, or the shaper's stand-in for a space.
    Own,
    /// Candidate face number `n`, at the same size.
    Other(usize),
    /// A box of the code point's hexadecimal digits.
    Box,
    /// Nothing: no advance and no glyph.
    Zero,
}

// Compatibility: these characters have no width and no glyph, whether or
// not any face has them: the format characters and variation selectors
// that Unicode makes default-ignorable, and the characters that end a
// line, which break the text before it is measured ([`split_lines`]) and
// are nothing when they stay in a line. U+034F, U+115F, U+1160, U+3164 and
// U+FFA0 are not in the set: the first has the width of the face that has
// it, and the others are boxes.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
pub(super) fn is_zero_width(ch: char) -> bool {
    matches!(
        u32::from(ch),
        0x0A | 0x0D | 0xAD | 0x61C | 0x17B4 | 0x180B..=0x180F | 0x200B..=0x200F
            | 0x2028..=0x202E | 0x2060..=0x206F | 0xFE00..=0xFE0F | 0xFEFF
            | 0xFFF0..=0xFFF8 | 0x1D173..=0x1D17A | 0xE0000..=0xE0FFF
    )
}

// Compatibility: the box of a control character, of a private-use
// character or of a noncharacter is drawn before the text around it, the
// box of any other character where it stands. Unassigned code points
// that are not noncharacters (U+0378) draw early too but are not told
// apart here, as that takes the character database.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
/// Whether the box for `ch` is drawn before the rest of its text.
pub fn box_is_early(ch: char) -> bool {
    let code = u32::from(ch);
    ch.is_control()
        || matches!(code, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD)
        || matches!(code, 0xFDD0..=0xFDEF)
        || code & 0xFFFE == 0xFFFE
}

/// Whether `ch` is a combining mark, in the blocks the probes covered.
pub fn is_combining(ch: char) -> bool {
    matches!(
        u32::from(ch),
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD | 0x0610..=0x061A
            | 0x064B..=0x065F | 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E
            | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
    )
}

// Compatibility: control characters other than the tab are boxes, as
// are U+007F and the C1 controls.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
fn is_control(ch: char) -> bool {
    (ch < ' ' && ch != '\t') || ('\u{7f}'..='\u{9f}').contains(&ch)
}

// Compatibility: no installed face has the ideographic space or the ogham
// space mark, yet they advance like spaces, not like boxes: the shaper
// gives them the width of a space.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
fn is_shaper_space(ch: char) -> bool {
    matches!(ch, '\u{1680}' | '\u{3000}')
}

/// Whether `ch` has an emoji form. Approximate: the characters of the
/// blocks the emoji of the Basic Multilingual Plane come from, the digits
/// and the signs a keycap is made of.
fn is_emoji_capable(ch: char) -> bool {
    ch.is_ascii_digit()
        || matches!(
            u32::from(ch),
            0x23 | 0x2A
                | 0xA9
                | 0xAE
                | 0x203C
                | 0x2049
                | 0x2122
                | 0x2139
                | 0x2194..=0x21AA
                | 0x2300..=0x23FF
                | 0x2600..=0x27BF
                | 0x2900..=0x2BFF
        )
}

/// Whether `ch` is drawn as an emoji by default: Pango sets such a run
/// apart from the text around it.
fn is_emoji(ch: char) -> bool {
    matches!(u32::from(ch), 0x1F300..=0x1FAFF | 0x2600..=0x27BF)
}

/// Where `ch` gets its glyph, when the character after it is `next`.
pub fn classify<C: Covers>(ch: char, next: Option<char>, own: &C, others: &[C]) -> Class {
    if is_zero_width(ch) {
        return Class::Zero;
    }
    if ch == '\t' {
        return Class::Own;
    }
    if is_control(ch) {
        return Class::Box;
    }
    // Compatibility: a character that U+FE0F asks to be drawn as an emoji
    // comes from another face when one has it (a heart is 9 px wide then,
    // and 7 px in the monospaced face; the digit of a keycap is the other
    // face's too); U+FE0E asks for nothing, and other characters keep
    // their face.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
    let emoji = next == Some('\u{FE0F}') && is_emoji_capable(ch);
    let other = || {
        others
            .iter()
            .position(|face| face.covers(ch))
            .map(Class::Other)
    };
    if emoji && let Some(class) = other() {
        return class;
    }
    if own.covers(ch) {
        return Class::Own;
    }
    other().unwrap_or(if is_shaper_space(ch) {
        Class::Own
    } else {
        Class::Box
    })
}

/// Whether the character at `at` is drawn as an emoji, which sets it apart
/// from the text around it.
fn is_apart(text: &[char], at: usize) -> bool {
    is_emoji(text[at]) || text.get(at + 1) == Some(&'\u{FE0F}')
}

// Compatibility: a space takes the face of the characters beside it in its
// run, not the text's. The run is the characters of one script and one
// embedding level (a character without a script takes the one before it).
// The spaces of one stretch (the characters between two others) are the
// face of a neighbour of their run that another face has, unless a
// neighbour of their run is in the text's own face: then they are its
// spaces. A neighbour of another run, an emoji and a box count for nothing,
// and a stretch with no neighbour in its run is in the text's face. A
// combining mark is a neighbour like any character (`a` U+034F and two
// spaces at the end of a text are narrow); it only looks passed over when
// a character of another markup span follows the stretch, which the
// reference sees and the span-at-a-time plan does not (unsettled 27). So the
// spaces after a Hebrew word that a digit, a letter or the end follows are
// 4 px at 8 points when the word and they run right to left (the digit and
// the letter are a level up), and the spaces before a full stop, a
// comma or another character of the text's face are 7.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
fn spaces_face<C: Covers>(
    text: &[char],
    classes: &[Class],
    runs: &[(u32, u8)],
    stretch: &Range<usize>,
    others: &[C],
) -> Option<usize> {
    let before = stretch.start.checked_sub(1);
    // After a tab only the character before it counts.
    let after = Some(stretch.end)
        .filter(|&at| at < text.len())
        .filter(|_| before.is_none() || !text[stretch.clone()].contains(&'\t'));
    let beside = [before, after];
    let mut face = None;
    for at in beside.into_iter().flatten() {
        if runs[at] != runs[stretch.start] {
            continue;
        }
        match classes[at] {
            Class::Own => return None,
            Class::Other(number)
                if face.is_none() && !is_apart(text, at) && others[number].covers(' ') =>
            {
                face = Some(number);
            }
            _ => {}
        }
    }
    face
}

/// Whether `ch` is a space or a tab, which take the face of their neighbours.
fn is_blank(ch: char) -> bool {
    ch == ' ' || ch == '\t'
}

/// Gives the spaces of `text` the faces of their neighbours.
fn narrow_spaces<C: Covers>(text: &[char], classes: &mut [Class], others: &[C]) {
    let runs = itemize::runs(text);
    let mut at = 0;
    while at < text.len() {
        if !is_blank(text[at]) {
            at += 1;
            continue;
        }
        let end = (at..text.len())
            .take_while(|&next| is_blank(text[next]) && runs[next] == runs[at])
            .count();
        let stretch = at..at + end;
        if let Some(number) = spaces_face(text, classes, &runs, &stretch, others) {
            for space in stretch.clone().filter(|&at| text[at] == ' ') {
                classes[space] = Class::Other(number);
            }
        }
        at = stretch.end;
    }
}

/// How a text is laid out, which decides what its plan can know of the text
/// around the part being shaped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Shaped as a whole.
    Whole,
    /// The whole paragraph, shaped one part between tabs at a time.
    Parts,
    /// One of several markup spans of a paragraph, shaped one part between
    /// tabs at a time: the spans around it are not seen.
    Spans,
}

/// The source of each character of `text`.
pub fn plan<C: Covers>(text: &[char], own: &C, others: &[C], layout: Layout) -> Vec<Class> {
    let mut classes: Vec<Class> = text
        .iter()
        .enumerate()
        .map(|(at, &ch)| classify(ch, text.get(at + 1).copied(), own, others))
        .collect();
    if itemized_spaces(text, own, layout) {
        narrow_spaces(text, &mut classes, others);
    } else {
        narrow_edge_spaces(text, &mut classes, others, layout);
    }
    classes
}

// Compatibility: the rule for the spaces beside a character of another face
// was probed in regular faces, on a text of one piece, and without Arabic
// letters, emoji modifiers or a tab after right-to-left text. Text split
// into several markup spans, a bold face, text with an Arabic letter or an
// emoji modifier, and text with a space and then a tab after
// right-to-left text did not reproduce the reference's widths in every
// probe (unsettled 27), so they keep the earlier rule, which narrows the
// spaces that start the text and those after its first run of another
// face.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
fn itemized_spaces<C: Covers>(text: &[char], own: &C, layout: Layout) -> bool {
    layout != Layout::Spans
        && !own.heavy()
        && !text
            .iter()
            .any(|&ch| is_arabic(ch) || is_emoji_modifier(ch))
        && !tab_after_right_to_left(text)
}

fn is_emoji_modifier(ch: char) -> bool {
    matches!(u32::from(ch), 0x1F3FB..=0x1F3FF)
}

fn is_arabic(ch: char) -> bool {
    matches!(u32::from(ch), 0x600..=0x6FF | 0x750..=0x77F | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF)
}

/// Whether a tab follows right-to-left text and a space before it, which
/// changes where the tab lands.
fn tab_after_right_to_left(text: &[char]) -> bool {
    let Some(tab) = text.iter().rposition(|&ch| ch == '\t') else {
        return false;
    };
    let levels = itemize::levels(text);
    levels[..tab].iter().any(|level| level % 2 == 1) && text[..tab].contains(&' ')
}

/// The earlier rule, for each part between tabs when the text is drawn
/// part by part (markup): the spaces that start it,
/// and those after its first run of another face, are that face's.
fn narrow_edge_spaces<C: Covers>(
    text: &[char],
    classes: &mut [Class],
    others: &[C],
    layout: Layout,
) {
    if layout == Layout::Whole {
        narrow_edge_part(text, classes, others);
        return;
    }
    let mut start = 0;
    for part in text.split(|&ch| ch == '\t') {
        let end = start + part.len();
        narrow_edge_part(part, &mut classes[start..end], others);
        start = end + 1;
    }
}

fn narrow_edge_part<C: Covers>(text: &[char], classes: &mut [Class], others: &[C]) {
    let lead = text.iter().take_while(|&&ch| ch == ' ').count();
    let Some(&Class::Other(face)) = classes.get(lead) else {
        return;
    };
    if is_apart(text, lead) || !others[face].covers(' ') {
        return;
    }
    let run = classes[lead..]
        .iter()
        .take_while(|&&class| class == Class::Other(face))
        .count();
    let after = text[lead + run..]
        .iter()
        .take_while(|&&ch| ch == ' ')
        .count();
    classes[..lead].fill(Class::Other(face));
    classes[lead + run..lead + run + after].fill(Class::Other(face));
}

// Compatibility: a space of the text's own face that stands right after a
// box, or in the spaces that start a text whose first other character is a
// box, keeps its width and is not drawn. Spaces anywhere else are drawn.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
/// Which characters of `text` are spaces that take room and are not drawn.
pub fn unseen_spaces(text: &[char], classes: &[Class]) -> Vec<bool> {
    let lead = text.iter().take_while(|&&ch| ch == ' ').count();
    let starts_with_box = classes.get(lead) == Some(&Class::Box);
    let mut after_box = false;
    text.iter()
        .enumerate()
        .map(|(at, &ch)| {
            let own_space = ch == ' ' && classes[at] == Class::Own;
            let unseen = own_space && (after_box || (at < lead && starts_with_box));
            after_box = classes[at] == Class::Box || (after_box && own_space);
            unseen
        })
        .collect()
}

/// `classes` cut into runs of one class, each as the characters it spans.
pub fn runs(classes: &[Class]) -> Vec<(Class, Range<usize>)> {
    let mut runs: Vec<(Class, Range<usize>)> = Vec::new();
    for (at, &class) in classes.iter().enumerate() {
        match runs.last_mut() {
            Some((last, span)) if *last == class => span.end = at + 1,
            _ => runs.push((class, at..at + 1)),
        }
    }
    runs
}

/// How far a line reaches above and below its baseline, in whole pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reach {
    pub ascent: f64,
    pub descent: f64,
}

impl Reach {
    /// The reach that holds both.
    pub fn union(self, other: Self) -> Self {
        Self {
            ascent: self.ascent.max(other.ascent),
            descent: self.descent.max(other.descent),
        }
    }
}

/// What a box measures at one size, in whole pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HexBox {
    /// How far the box moves the pen.
    pub advance: f64,
    /// How far the line holding the box reaches above and below its
    /// baseline: as far as the box, or as far as the face when that is
    /// more.
    pub reach: Reach,
    /// How far a line reaches when it holds nothing but boxes: the face's
    /// own line does not count then.
    pub alone: Reach,
}

/// One measured size.
struct Row {
    /// The size in points.
    points: f64,
    /// The advance of a box of four digits and of six.
    advance: (f64, f64),
    /// What a line with a box reaches above and below its baseline.
    reach: (f64, f64),
    /// The distance between digits and between their rows, and the
    /// height of the outline.
    digit: f64,
    rows: f64,
    height: f64,
    /// How far the outline's bottom is above the line's bottom.
    inset: f64,
    /// Whether the size is one of the large ones, whose boxes have more
    /// room around the digits.
    wide: bool,
}

// Compatibility: the advance of a box is its outline's width plus the room
// at its sides: two columns of digits for a code point up to U+FFFF, three
// above it. A line with a box reaches as far up and down from its baseline
// as the figures say, or as far as the face when that is more. Measured at
// these sizes for the monospaced default face; any face gives the same
// box. The rule behind the digit geometry is not known, and sizes between
// the rows take the nearest.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
#[rustfmt::skip]
const BOXES: [Row; 18] = [
    Row { points:  4.0, advance: (11.0, 14.0), reach: (10.0,  5.0), digit:  3.0, rows:  5.0, height: 12.0, inset: 1.5, wide: false },
    Row { points:  5.0, advance: (13.0, 17.0), reach: (11.0,  4.0), digit:  4.0, rows:  5.0, height: 12.0, inset: 1.5, wide: false },
    Row { points:  6.0, advance: (13.0, 17.0), reach: (11.0,  4.0), digit:  4.0, rows:  5.0, height: 12.0, inset: 1.5, wide: false },
    Row { points:  7.0, advance: (13.0, 17.0), reach: (12.0,  5.0), digit:  4.0, rows:  6.0, height: 14.0, inset: 1.5, wide: false },
    Row { points:  8.0, advance: (15.0, 20.0), reach: (14.0,  5.0), digit:  5.0, rows:  7.0, height: 16.0, inset: 1.5, wide: false },
    Row { points:  9.0, advance: (15.0, 20.0), reach: (14.0,  5.0), digit:  5.0, rows:  7.0, height: 16.0, inset: 1.5, wide: false },
    Row { points: 10.0, advance: (17.0, 23.0), reach: (15.0,  6.0), digit:  6.0, rows:  8.0, height: 18.0, inset: 1.5, wide: false },
    Row { points: 11.0, advance: (17.0, 23.0), reach: (16.0,  5.0), digit:  6.0, rows:  8.0, height: 18.0, inset: 1.5, wide: false },
    Row { points: 12.0, advance: (17.0, 23.0), reach: (16.0,  4.0), digit:  6.0, rows:  7.0, height: 16.0, inset: 1.5, wide: false },
    Row { points: 13.0, advance: (19.0, 26.0), reach: (17.0,  5.0), digit:  7.0, rows:  8.0, height: 18.0, inset: 1.5, wide: false },
    Row { points: 14.0, advance: (19.0, 26.0), reach: (19.0,  5.0), digit:  7.0, rows:  8.0, height: 18.0, inset: 3.5, wide: false },
    Row { points: 16.0, advance: (21.0, 29.0), reach: (21.0,  6.0), digit:  8.0, rows:  9.0, height: 20.0, inset: 4.5, wide: false },
    Row { points: 18.0, advance: (23.0, 32.0), reach: (24.0,  6.0), digit:  9.0, rows: 10.0, height: 22.0, inset: 4.5, wide: false },
    Row { points: 20.0, advance: (23.0, 32.0), reach: (26.0,  7.0), digit:  9.0, rows: 10.0, height: 22.0, inset: 5.5, wide: false },
    Row { points: 24.0, advance: (27.0, 38.0), reach: (31.0,  8.0), digit: 11.0, rows: 13.0, height: 28.0, inset: 6.5, wide: false },
    Row { points: 28.0, advance: (36.0, 49.0), reach: (37.0, 10.0), digit: 13.0, rows: 15.0, height: 34.0, inset: 7.0, wide: true },
    Row { points: 32.0, advance: (40.0, 55.0), reach: (42.0, 11.0), digit: 15.0, rows: 17.0, height: 38.0, inset: 8.0, wide: true },
    Row { points: 40.0, advance: (46.0, 64.0), reach: (52.0, 14.0), digit: 18.0, rows: 21.0, height: 46.0, inset: 11.0, wide: true },
];

/// The row of the nearest measured size, the larger one when two are
/// equally near, and the first or last row beyond the ends.
fn row(size: f64) -> &'static Row {
    BOXES
        .iter()
        .min_by(|a, b| {
            let (near_a, near_b) = ((a.points - size).abs(), (b.points - size).abs());
            near_a
                .total_cmp(&near_b)
                .then(b.points.total_cmp(&a.points))
        })
        .unwrap_or(&BOXES[0])
}

/// The code point of `ch` in the digits a box shows: four, or six above
/// U+FFFF.
fn digits(ch: char) -> String {
    let code = u32::from(ch);
    if code > 0xFFFF {
        format!("{code:06X}")
    } else {
        format!("{code:04X}")
    }
}

/// The box for `ch` at `size` points.
pub fn hex_box(ch: char, size: f64) -> HexBox {
    let row = row(size);
    let (four, six) = row.advance;
    // Compatibility: a line of boxes alone is as tall as a box plus 3 px
    // (6 at 28 points and above), with the same room under the baseline;
    // any other character, a space too, gives it the face's line again.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
    let total = row.height + if row.wide { 6.0 } else { 3.0 };
    HexBox {
        advance: if u32::from(ch) > 0xFFFF { six } else { four },
        reach: Reach {
            ascent: row.reach.0,
            descent: row.reach.1,
        },
        alone: Reach {
            ascent: total - row.reach.1,
            descent: row.reach.1,
        },
    }
}

/// How a box is drawn, in pixels from the pen where the box starts and the
/// baseline of its line, y growing downwards.
#[derive(Clone, Debug, PartialEq)]
pub struct BoxDrawing {
    /// The outline, one pixel thick and black: left, top, right, bottom of
    /// the line the stroke follows.
    pub outline: (f64, f64, f64, f64),
    /// Each digit and where its baseline starts, left to right and top to
    /// bottom.
    pub digits: Vec<(char, f64, f64)>,
    /// How thick the outline's stroke is: 1 px, 2 px in the largest sizes.
    pub stroke: f64,
    /// The size in points of the face the digits are drawn in (the
    /// monospaced default face).
    pub digit_size: f64,
    /// How far the line's bottom is below the baseline, which the outline
    /// is measured from in the reference's output.
    pub line_bottom: f64,
}

// Compatibility: the outline is a box of the digits' columns, 2.5 px from
// the pen, and its bottom `inset` above the line's bottom; the digits
// start 1.5 px inside its left side and the last row stands 1.5 px above
// its bottom (large sizes: 5 px, 4 px inside and 3 px above, and 2 px more
// width). The shape of the digits is not known; they are drawn in the
// monospaced face at 1.3 times their distance in pixels.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
/// How the text a box stands in is slanted, which widens the box.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lean {
    /// Upright, or in a face that is italic by itself.
    #[default]
    None,
    Italic,
    /// Italic in a weight of 550 or more.
    BoldItalic,
}

// Compatibility: in italic markup a box is wider, by 2 px for four digits
// and 3 for six, but only in some sizes; in a weight of 550 or more it is
// wider in other sizes. The sizes were measured one whole point at a time
// up to 52 and follow no rule found; a size with a fraction is taken as the
// whole point nearest, and the sizes above 52 are not modelled.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
const ITALIC_SIZES: [u32; 21] = [
    3, 4, 5, 6, 7, 8, 9, 12, 15, 16, 17, 20, 23, 26, 27, 28, 31, 34, 42, 45, 50,
];
#[rustfmt::skip]
const BOLD_ITALIC_SIZES: [u32; 41] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 20, 21, 22, 23, 24, 25, 26, 27, 28, 31,
    32, 33, 34, 35, 36, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49,
];

/// How many pixels wider the box for `ch` at `size` points is with `lean`.
pub fn italic_extra(ch: char, size: f64, lean: Lean) -> f64 {
    let whole = size.round().clamp(0.0, 52.0) as u32;
    let widens = match lean {
        Lean::None => false,
        Lean::Italic => ITALIC_SIZES.contains(&whole),
        Lean::BoldItalic => BOLD_ITALIC_SIZES.contains(&whole) || whole >= 50,
    };
    match (widens, u32::from(ch) > 0xFFFF) {
        (false, _) => 0.0,
        (true, false) => 2.0,
        (true, true) => 3.0,
    }
}

/// How the box for `ch` at `size` points is drawn, `extra` pixels wider
/// (see [`italic_extra`]), the digits' columns spread over the extra,
/// and for a line that holds nothing else when `alone`.
pub fn draw_box(ch: char, size: f64, extra: f64, alone: bool) -> BoxDrawing {
    let row = row(size);
    let text = digits(ch);
    let columns = text.len() / 2;
    let (left, pad, inside, above) = if row.wide {
        (5.0, 4.0, 3.0, 3.0)
    } else {
        (2.5, 2.0, 1.5, 1.5)
    };
    let width = columns as f64 * row.digit + pad + extra;
    // A line of boxes alone is as tall as its box and the room around it.
    let bottom = row.reach.1 - if alone { above } else { row.inset };
    let last = bottom - above;
    let digits = text
        .chars()
        .enumerate()
        .map(|(at, digit)| {
            let (line, column) = (at / columns, at % columns);
            (
                digit,
                left + inside + column as f64 * (row.digit + extra / columns as f64),
                last - (1 - line) as f64 * row.rows,
            )
        })
        .collect();
    BoxDrawing {
        outline: (left, bottom - row.height, left + width, bottom),
        digits,
        stroke: if row.wide { 2.0 } else { 1.0 },
        digit_size: 1.3 * row.digit / crate::font::PIXELS_PER_POINT,
        line_bottom: row.reach.1,
    }
}

// Compatibility: a text is lines. CR, LF, CR LF and U+2029 end a line;
// U+2028 ends one too, except before the end of the text or another
// break, so `A\n`, `A\r` and `A\r\n` are two lines (the second empty) and
// `A\n\n` three. Each line is measured on its own: the text is as wide as
// its widest line and as tall as all of them.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
/// The byte ranges of the lines of `text`, without the characters that end
/// them. Always at least one, empty for empty text.
pub fn split_lines(text: &str) -> Vec<Range<usize>> {
    let body = text;
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = body.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        let mut after = at + ch.len_utf8();
        let ends = match ch {
            '\r' => {
                if chars.next_if(|&(_, next)| next == '\n').is_some() {
                    after += 1;
                }
                true
            }
            '\n' | '\u{2029}' => true,
            '\u{2028}' => {
                !body[after..].is_empty() && !body[after..].starts_with(['\r', '\n', '\u{2029}'])
            }
            _ => false,
        };
        if ends {
            lines.push(start..at);
            start = after;
        }
    }
    lines.push(start..body.len());
    lines
}

// Compatibility: in a centred text each line feed starts a paragraph that
// is centred on its own, by its widest line; the other breaks keep the
// lines of a paragraph at the paragraph's left edge.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
/// The left edge of each line of a text centred on `middle`, given each
/// line's width and whether a line feed ends the line before it.
pub fn paragraph_edges(lines: &[(f64, bool)], middle: f64) -> Vec<f64> {
    let mut edges = Vec::with_capacity(lines.len());
    let mut start = 0;
    while start < lines.len() {
        let end = lines[start + 1..]
            .iter()
            .position(|&(_, feed)| feed)
            .map_or(lines.len(), |next| start + 1 + next);
        let widest = lines[start..end]
            .iter()
            .fold(0.0_f64, |most, &(width, _)| most.max(width));
        let edge = middle - (widest / 2.0).floor();
        edges.extend(std::iter::repeat_n(edge, end - start));
        start = end;
    }
    edges
}

/// Whether a line feed ends the line before the one that starts at `at`
/// in `text`.
pub fn follows_feed(text: &str, at: usize) -> bool {
    text[..at].ends_with('\n')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// A face that covers the characters of a string.
    struct Stub(HashSet<char>);

    impl Stub {
        fn of(chars: &str) -> Self {
            Self(chars.chars().collect())
        }
    }

    impl Covers for Stub {
        fn covers(&self, ch: char) -> bool {
            self.0.contains(&ch)
        }
    }

    fn classes(text: &str, own: &Stub, others: &[Stub]) -> Vec<Class> {
        let chars: Vec<char> = text.chars().collect();
        plan(&chars, own, others, Layout::Whole)
    }

    fn mono() -> Stub {
        Stub::of("AB ,\u{2764}\u{2600}\u{0301}")
    }

    #[test]
    fn a_character_takes_the_first_face_that_has_it() {
        let others = [Stub::of("\u{5d0}\u{5d1}"), Stub::of("\u{5d1}\u{1d400}")];
        let got = classes("A\u{5d0}\u{5d1}\u{1d400}", &mono(), &others);
        assert_eq!(
            got,
            [
                Class::Own,
                Class::Other(0),
                Class::Other(0),
                Class::Other(1)
            ]
        );
    }

    #[test]
    fn a_character_no_face_has_is_a_box() {
        let got = classes("A\u{65e5}\u{20000}", &mono(), &[Stub::of("\u{5d0}")]);
        assert_eq!(got, [Class::Own, Class::Box, Class::Box]);
    }

    #[test]
    fn controls_are_boxes_and_format_characters_are_nothing() {
        let own = mono();
        for ch in [
            '\u{1}', '\u{b}', '\u{1f}', '\u{7f}', '\u{80}', '\u{85}', '\u{9f}',
        ] {
            assert_eq!(
                classify(ch, None, &own, &[] as &[Stub]),
                Class::Box,
                "{ch:?}"
            );
        }
        for ch in [
            '\u{ad}',
            '\u{61c}',
            '\u{200b}',
            '\u{200d}',
            '\u{200f}',
            '\u{2028}',
            '\u{202c}',
            '\u{2060}',
            '\u{2065}',
            '\u{206f}',
            '\u{fe00}',
            '\u{fe0f}',
            '\u{feff}',
            '\u{fff0}',
            '\u{1d173}',
            '\u{e0001}',
            '\u{e0080}',
            '\u{e0100}',
            '\n',
            '\r',
        ] {
            assert_eq!(
                classify(ch, None, &own, &[] as &[Stub]),
                Class::Zero,
                "{ch:?}"
            );
        }
        // These are not: the first is the width of whichever face has it.
        for ch in ['\u{34f}', '\u{115f}', '\u{3164}', '\u{ffa0}', '\u{a0}'] {
            assert_ne!(
                classify(ch, None, &own, &[] as &[Stub]),
                Class::Zero,
                "{ch:?}"
            );
        }
    }

    #[test]
    fn a_tab_and_the_shaper_spaces_are_not_boxes() {
        let own = mono();
        assert_eq!(classify('\t', None, &own, &[] as &[Stub]), Class::Own);
        assert_eq!(classify('\u{3000}', None, &own, &[] as &[Stub]), Class::Own);
        assert_eq!(classify('\u{1680}', None, &own, &[] as &[Stub]), Class::Own);
    }

    #[test]
    fn an_emoji_selector_prefers_another_face_for_a_symbol() {
        let others = [Stub::of("\u{2764}\u{2600}1")];
        let own = mono();
        let heart = classify('\u{2764}', Some('\u{FE0F}'), &own, &others);
        assert_eq!(heart, Class::Other(0));
        assert_eq!(classify('\u{2764}', None, &own, &others), Class::Own);
        assert_eq!(
            classify('\u{2600}', Some('\u{FE0E}'), &own, &others),
            Class::Own
        );
        // Without another face that has it the symbol stays as it was.
        assert_eq!(
            classify('\u{2764}', Some('\u{FE0F}'), &own, &[] as &[Stub]),
            Class::Own
        );
        // Letters are not affected, the digit of a keycap is.
        assert_eq!(classify('A', Some('\u{FE0F}'), &own, &others), Class::Own);
        assert_eq!(
            classify('1', Some('\u{FE0F}'), &own, &others),
            Class::Other(0)
        );
    }

    /// The classes of a text whose own face has "A1.," and the space and
    /// the tab, and the other face Hebrew, Tifinagh and an emoji.
    fn spaced(text: &str) -> Vec<Class> {
        let own = Stub::of("A1., \t");
        let others = [Stub::of(" \u{5d0}\u{2d30}\u{1f600}\u{34f}\u{5b0}")];
        classes(text, &own, &others)
    }

    #[test]
    fn spaces_beside_a_run_of_another_face_are_its_spaces() {
        let alef = Class::Other(0);
        // At the start and the end, and between words.
        assert_eq!(spaced("  \u{5d0}"), [alef; 3]);
        assert_eq!(spaced("\u{5d0}  "), [alef; 3]);
        assert_eq!(spaced("\u{5d0} \u{5d0} \u{5d0}"), [alef; 5]);
        // A left-to-right letter of the other face has them as well.
        assert_eq!(spaced("\u{2d30}  "), [alef; 3]);
        assert_eq!(spaced("\u{2d30}  A"), [alef, alef, alef, Class::Own]);
        // After an ordinary character the spaces before the run are its
        // own; those after the run, when nothing of the text's face is
        // beside them, are the run's.
        assert_eq!(spaced("A \u{2d30} "), [Class::Own, Class::Own, alef, alef]);
    }

    #[test]
    fn spaces_beside_a_character_of_the_text_s_face_in_their_run_are_its_own() {
        let alef = Class::Other(0);
        // A full stop of the text's face is in the run of a Hebrew word in
        // a right-to-left text, and a digit in that of a Tifinagh word.
        assert_eq!(
            spaced("\u{5d0}  ."),
            [alef, Class::Own, Class::Own, Class::Own]
        );
        assert_eq!(
            spaced("\u{5d0} . \u{5d0}"),
            [alef, Class::Own, Class::Own, Class::Own, alef]
        );
        assert_eq!(
            spaced("\u{2d30}  1"),
            [alef, Class::Own, Class::Own, Class::Own]
        );
        // A digit after a Hebrew word in a left-to-right text is a level
        // up, so the spaces stay with the word.
        assert_eq!(
            spaced("A \u{5d0}  1"),
            [Class::Own, Class::Own, alef, alef, alef, Class::Own]
        );
        // A letter after it is a level down: the spaces are the text's.
        assert_eq!(
            spaced("A \u{5d0}  A"),
            [
                Class::Own,
                Class::Own,
                alef,
                Class::Own,
                Class::Own,
                Class::Own
            ]
        );
        // The same text read right to left puts the letter a level up.
        assert_eq!(spaced("\u{5d0}  A"), [alef, alef, alef, Class::Own]);
    }

    #[test]
    fn spaces_after_a_tab_follow_the_character_before_it() {
        let alef = Class::Other(0);
        assert_eq!(
            spaced("\u{2d30}\t  A"),
            [alef, Class::Own, alef, alef, Class::Own]
        );
        // Not when that is the text's, nor from another level.
        assert_eq!(
            spaced("A\t  \u{5d0}"),
            [Class::Own, Class::Own, Class::Own, Class::Own, alef]
        );
        assert_eq!(
            spaced("A \u{5d0}\t  1"),
            [
                Class::Own,
                Class::Own,
                alef,
                Class::Own,
                Class::Own,
                Class::Own,
                Class::Own
            ]
        );
    }

    #[test]
    fn an_emoji_and_a_keycap_are_runs_of_their_own() {
        let alef = Class::Other(0);
        // A digit the emoji selector sent to the other face, and an emoji,
        // are not neighbours of the spaces.
        let own = Stub::of("A1 ");
        let keycap = classes("  1\u{fe0f}", &own, &[Stub::of(" 1")]);
        assert_eq!(keycap, [Class::Own, Class::Own, alef, Class::Zero]);
        assert_eq!(
            spaced(" \u{1f600} A"),
            [Class::Own, alef, Class::Own, Class::Own]
        );
        assert_eq!(spaced("\u{1f600}  "), [alef, Class::Own, Class::Own]);
        assert_eq!(
            spaced("\u{2d30} \u{1f600} "),
            [alef, alef, alef, Class::Own]
        );
    }

    #[test]
    fn a_combining_mark_is_a_neighbour_in_the_script_before_it() {
        let alef = Class::Other(0);
        // U+034F inherits the script of the letter after it at the start
        // of a text, so a letter of the text's face is in its run.
        assert_eq!(
            spaced("\u{34f}  A"),
            [alef, Class::Own, Class::Own, Class::Own]
        );
        assert_eq!(spaced("\u{34f}  "), [alef; 3]);
        // After a base it is in the base's run, and it is another face's
        // character, so the spaces at the end of the text are narrow.
        assert_eq!(spaced("A\u{34f}  "), [Class::Own, alef, alef, alef]);
        // Not when a character of the text's face follows the spaces.
        assert_eq!(
            spaced("A\u{34f}  A"),
            [Class::Own, alef, Class::Own, Class::Own, Class::Own]
        );
    }

    #[test]
    fn a_hebrew_point_is_a_neighbour_of_the_spaces_after_it() {
        let alef = Class::Other(0);
        // The point is Hebrew itself, so it is in the run of the spaces
        // that follow it and not of the letter before.
        assert_eq!(spaced("A\u{5b0}  "), [Class::Own, alef, alef, alef]);
    }

    #[test]
    fn a_tab_after_right_to_left_text_keeps_the_earlier_rule_where_it_can_move_the_tab() {
        let alef = Class::Other(0);
        // Spaces only after the tab: they follow the letter before it.
        assert_eq!(
            spaced("\u{5d0}\t  A"),
            [alef, Class::Own, alef, alef, Class::Own]
        );
        // A space before the tab as well, or a text laid out by parts
        // (markup), which has not the text around it: the earlier rule
        // narrows the space after the first run of the other face and
        // leaves the rest.
        assert_eq!(
            spaced("\u{5d0} \u{5d0} \t  A"),
            [
                alef,
                alef,
                alef,
                Class::Own,
                Class::Own,
                Class::Own,
                Class::Own,
                Class::Own
            ]
        );
        let own = Stub::of("A1., \t");
        let others = [Stub::of(" \u{5d0}\u{2d30}")];
        let chars: Vec<char> = "\u{5d0}\t  A".chars().collect();
        assert_eq!(
            plan(&chars, &own, &others, Layout::Spans),
            [alef, Class::Own, Class::Own, Class::Own, Class::Own]
        );
        // The whole paragraph laid out by parts sees the text around it.
        assert_eq!(
            plan(&chars, &own, &others, Layout::Parts),
            [alef, Class::Own, alef, alef, Class::Own]
        );
    }

    #[test]
    fn arabic_letters_and_an_emoji_modifier_keep_the_earlier_rule() {
        let alef = Class::Other(0);
        let own = Stub::of("A1., \t\u{627}");
        let others = [Stub::of(" \u{5d0}\u{1f3fd}")];
        // Under the new rule the spaces after the Hebrew letter are its
        // own; the earlier rule leaves a text that starts with the text's
        // face alone.
        let plain = classes("A \u{5d0}  1", &own, &others);
        assert_eq!(plain[3], alef);
        for added in ["\u{627}", "\u{1f3fd}"] {
            let text = format!("A \u{5d0}  1{added}");
            assert_eq!(classes(&text, &own, &others)[3], Class::Own, "{added:?}");
        }
    }

    #[test]
    fn a_bold_face_keeps_the_earlier_rule() {
        struct Face(Stub, bool);
        impl Covers for Face {
            fn covers(&self, ch: char) -> bool {
                self.0.covers(ch)
            }
            fn heavy(&self) -> bool {
                self.1
            }
        }
        let chars: Vec<char> = "A \u{5d0}  1".chars().collect();
        for (heavy, third) in [(false, Class::Other(0)), (true, Class::Own)] {
            let own = Face(Stub::of("A1., \t"), heavy);
            let others = [Face(Stub::of(" \u{5d0}"), heavy)];
            assert_eq!(
                plan(&chars, &own, &others, Layout::Whole)[3],
                third,
                "{heavy}"
            );
        }
    }

    #[test]
    fn a_face_without_a_space_leaves_the_spaces_alone() {
        let others = [Stub::of("\u{5d0}")];
        let got = classes(" \u{5d0} ", &mono(), &others);
        assert_eq!(got, [Class::Own, Class::Other(0), Class::Own]);
    }

    #[test]
    fn runs_group_equal_neighbours() {
        let got = runs(&[Class::Own, Class::Own, Class::Box, Class::Box, Class::Own]);
        assert_eq!(
            got,
            [(Class::Own, 0..2), (Class::Box, 2..4), (Class::Own, 4..5)]
        );
        assert!(runs(&[]).is_empty());
    }

    #[test]
    fn boxes_have_the_measured_advance_and_reach() {
        let at = |ch, size| hex_box(ch, size);
        let reach = |ascent, descent| Reach { ascent, descent };
        assert_eq!(
            at('\u{65e5}', 8.0),
            HexBox {
                advance: 15.0,
                reach: reach(14.0, 5.0),
                alone: reach(14.0, 5.0)
            }
        );
        // A line of boxes alone is a box and 3 px (6 at 28 points and
        // above) tall, with the same room under the baseline.
        assert_eq!(at('\u{65e5}', 16.0).alone, reach(17.0, 6.0));
        assert_eq!(at('\u{65e5}', 28.0).alone, reach(30.0, 10.0));
        assert_eq!(at('\u{20000}', 8.0).advance, 20.0);
        assert_eq!(at('\u{ffff}', 6.0).advance, 13.0);
        assert_eq!(at('\u{10000}', 12.0).advance, 23.0);
        assert_eq!(at('\u{65e5}', 20.0).reach, reach(26.0, 7.0));
        assert_eq!(at('\u{65e5}', 40.0).advance, 46.0);
        // Between rows the nearer size, the larger on a tie; beyond the
        // ends the end row.
        assert_eq!(at('\u{65e5}', 9.6).advance, 17.0);
        assert_eq!(at('\u{65e5}', 6.67).advance, 13.0);
        assert_eq!(at('\u{65e5}', 15.0).advance, 21.0);
        assert_eq!(at('\u{65e5}', 1.0).advance, 11.0);
        assert_eq!(at('\u{65e5}', 400.0).advance, 46.0);
    }

    #[test]
    fn the_rows_rise_with_the_size() {
        let sizes: Vec<f64> = BOXES.iter().map(|row| row.points).collect();
        assert!(sizes.windows(2).all(|pair| pair[0] < pair[1]));
        for row in &BOXES {
            assert!(row.advance.0 < row.advance.1);
            // A box reaches into the line by its height plus the inset
            // below it and 1.5 px above it.
            let total = row.reach.0 + row.reach.1;
            assert!(total >= row.height + row.inset, "{}", row.points);
        }
    }

    #[test]
    fn a_box_is_drawn_as_the_reference_draws_it() {
        // `A日A` at 8 points, the line's bottom at 98 and its baseline at
        // 93, the pen at 37: the outline runs from x 39.5 to 51.5 and from
        // y 80.5 to 96.5, the digits 65 over E5 start at x 41 and 46 on
        // baselines 88 and 95.
        let drawing = draw_box('\u{65e5}', 8.0, 0.0, false);
        assert_eq!(drawing.outline, (2.5, -12.5, 14.5, 3.5));
        assert_eq!(
            drawing.digits,
            [
                ('6', 4.0, -5.0),
                ('5', 9.0, -5.0),
                ('E', 4.0, 2.0),
                ('5', 9.0, 2.0)
            ]
        );
        assert_eq!(drawing.line_bottom, 5.0);
    }

    #[test]
    fn an_italic_box_is_wider_and_its_columns_further_apart() {
        let plain = draw_box('\u{65e5}', 8.0, 0.0, false);
        let italic = draw_box('\u{65e5}', 8.0, 2.0, false);
        assert_eq!(italic.outline.2 - plain.outline.2, 2.0);
        assert_eq!(italic.digits[0].1, plain.digits[0].1);
        assert_eq!(italic.digits[1].1 - plain.digits[1].1, 1.0);
    }

    #[test]
    fn a_box_alone_in_its_line_sits_1_5_px_above_the_bottom() {
        // At 16 points the line of a box alone is 23 px, 6 of them under
        // the baseline: the outline ends 1.5 px above the line's bottom.
        let alone = draw_box('\u{65e5}', 16.0, 0.0, true);
        assert_eq!(alone.outline.3, alone.line_bottom - 1.5);
        assert_eq!(alone.outline.3 - alone.outline.1, 20.0);
        let mixed = draw_box('\u{65e5}', 16.0, 0.0, false);
        assert_eq!(mixed.outline.3, mixed.line_bottom - 4.5);
        let wide = draw_box('\u{65e5}', 28.0, 0.0, true);
        assert_eq!(wide.outline.3, wide.line_bottom - 3.0);
    }

    #[test]
    fn six_digits_make_a_wider_box_in_three_columns() {
        let drawing = draw_box('\u{20000}', 8.0, 0.0, false);
        let text: String = drawing.digits.iter().map(|digit| digit.0).collect();
        assert_eq!(text, "020000");
        assert_eq!(drawing.outline.2 - drawing.outline.0, 17.0);
        let xs: Vec<f64> = drawing.digits.iter().map(|digit| digit.1).collect();
        assert_eq!(xs, [4.0, 9.0, 14.0, 4.0, 9.0, 14.0]);
        // The large sizes have more room around the digits.
        let large = draw_box('\u{65e5}', 28.0, 0.0, false);
        assert_eq!(large.outline.2 - large.outline.0, 30.0);
        assert_eq!(large.digits[0].1, 8.0);
        assert_eq!(large.line_bottom, 10.0);
    }

    fn pieces(text: &str) -> Vec<&str> {
        split_lines(text)
            .into_iter()
            .map(|range| &text[range])
            .collect()
    }

    #[test]
    fn italic_boxes_are_wider_in_the_sizes_measured() {
        let wide = |ch, size, lean| italic_extra(ch, size, lean);
        // Four digits 2 px, six 3, only in some sizes, in every other size
        // when the weight is 550 or more.
        assert_eq!(wide('\u{65e5}', 8.0, Lean::Italic), 2.0);
        assert_eq!(wide('\u{20000}', 8.0, Lean::Italic), 3.0);
        assert_eq!(wide('\u{65e5}', 10.0, Lean::Italic), 0.0);
        assert_eq!(wide('\u{65e5}', 10.0, Lean::BoldItalic), 2.0);
        assert_eq!(wide('\u{65e5}', 18.0, Lean::BoldItalic), 0.0);
        assert_eq!(wide('\u{65e5}', 8.0, Lean::None), 0.0);
        // The stroke is thick only in the largest rows.
        assert_eq!(draw_box('\u{65e5}', 8.0, 0.0, false).stroke, 1.0);
        assert_eq!(draw_box('\u{65e5}', 28.0, 0.0, false).stroke, 2.0);
    }

    #[test]
    fn lines_break_at_every_line_end() {
        assert_eq!(pieces("A"), ["A"]);
        assert_eq!(pieces(""), [""]);
        assert_eq!(pieces("A\nB"), ["A", "B"]);
        assert_eq!(pieces("A\r\nB"), ["A", "B"]);
        assert_eq!(pieces("A\rB\u{2029}C"), ["A", "B", "C"]);
        assert_eq!(pieces("A\n"), ["A", ""]);
        assert_eq!(pieces("A\n\n"), ["A", "", ""]);
        assert_eq!(pieces("A\r\n"), ["A", ""]);
        assert_eq!(pieces("A\r\r"), ["A", "", ""]);
        assert_eq!(pieces("A\n\r"), ["A", "", ""]);
        assert_eq!(pieces("A\u{2029}"), ["A", ""]);
        assert_eq!(pieces("\nA"), ["", "A"]);
    }

    #[test]
    fn spaces_beside_a_box_are_not_drawn() {
        let own = Stub::of("A ");
        let chars = |text: &str| -> Vec<char> { text.chars().collect() };
        let unseen = |text: &str| {
            let text = chars(text);
            let classes = plan(&text, &own, &[], Layout::Whole);
            unseen_spaces(&text, &classes)
        };
        assert_eq!(unseen("  \u{65e5}A"), [true, true, false, false]);
        assert_eq!(unseen("\u{65e5} A"), [false, true, false]);
        assert_eq!(unseen("A \u{65e5}  "), [false, false, false, true, true]);
        assert_eq!(unseen("A  A"), [false; 4]);
        assert_eq!(unseen("  A"), [false; 3]);
    }

    #[test]
    fn paragraphs_are_centred_on_their_own() {
        // Each feed starts a paragraph; a carriage return does not.
        let lines = [(7.0, false), (21.0, true), (14.0, false), (7.0, true)];
        assert_eq!(paragraph_edges(&lines, 100.0), [97.0, 90.0, 90.0, 97.0]);
        assert!(paragraph_edges(&[], 100.0).is_empty());
        assert!(follows_feed("A\nB", 2));
        assert!(follows_feed("A\r\nB", 3));
        assert!(!follows_feed("A\rB", 2));
        assert!(!follows_feed("AB", 0));
    }

    #[test]
    fn a_line_separator_breaks_only_before_more_text() {
        assert_eq!(pieces("A\u{2028}B"), ["A", "B"]);
        assert_eq!(pieces("A\u{2028}"), ["A\u{2028}"]);
        assert_eq!(pieces("A\u{2028}\u{2028}"), ["A", "\u{2028}"]);
        assert_eq!(pieces("A\u{2028}\n"), ["A\u{2028}", ""]);
        assert_eq!(pieces("A\u{2028}\r"), ["A\u{2028}", ""]);
    }
}
