//! Text with markup (`--pango-markup`; graph.md GR-64, graph-svg.md SV-133
//! and SV-136).
//!
//! Markup splits a text into runs. Each run has its own face, size, colour
//! and height above the baseline, and the runs of one text share a line
//! whose height and baseline come from all of them. Lines under and
//! through runs are bars drawn between the runs (SV-137).

mod parses;

use std::collections::HashMap;

pub use parses::{Held, parses, parses_arg};

use super::colors;
use crate::ArgText;
use crate::font::{
    Description, Face, Layout, Lean, PIXELS_PER_POINT, Reach, Script, Shaped, Slant, Source,
    alone_reach, follows_feed, italic_extra, paragraph_edges, reach, select, split_lines,
};

/// Markup units in one point of size or one pixel of rise.
const UNITS: f64 = 1024.0;
/// The step between neighbouring sizes (`<big>`, `<small>`, the size names).
const STEP: f64 = 1.2;
/// A subscript or superscript with no run before it: the size is divided
/// by [`STEP`] and the baseline moves by this many pixels.
const LONE_SCRIPT_RISE: f64 = 5000.0 / UNITS;
/// On macOS the outermost subscript or superscript of a run comes out this
/// much larger than its scale says; one inside another does not, and on
/// Linux none does.
const SCRIPT_SCALE: f64 = if cfg!(target_os = "macos") {
    100.0 / 96.0
} else {
    1.0
};
/// Largest size a run is given, in points.
const MAX_POINTS: f64 = 1_000_000.0;
/// Largest rise a run is given, up or down, in pixels.
const MAX_RISE: f64 = 1_000_000.0;
/// Most size and baseline changes one run carries; further ones are
/// ignored, so that the work per run stays bounded.
const MAX_STEPS: usize = 256;
/// Deepest nesting of tags that still changes the style. Deeper tags are
/// read and ignored, so that the work per run stays bounded.
const MAX_DEPTH: usize = 64;

/// The font a text starts from.
#[derive(Clone, Copy, Debug)]
pub struct Base<'a> {
    pub face: &'a Face,
    /// What selected `face`, which a span changes parts of.
    pub font: &'a Description,
    /// Size in points.
    pub size: f64,
    /// The output's `--zoom`, which the bars under and through runs are
    /// measured at (SV-137); it changes nothing else here.
    pub zoom: f64,
}

/// One run of a line: text drawn in one face, size and colour.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub text: String,
    /// The text shaped as the layout measured it, so that it is drawn with
    /// the faces and advances it was measured with.
    pub shaped: Vec<Shaped>,
    pub face: Face,
    /// Size in points.
    pub size: f64,
    /// Pixels the run's baseline lies above the line's.
    pub rise: f64,
    /// How far the run's boxes and characters from other faces reach
    /// beyond its own face (SV-141).
    pub reach: Reach,
    /// Whether the run holds nothing but boxes, which reach as the boxes
    /// do and not as the face's line (SV-141).
    pub boxes_only: bool,
    /// Whether the run starts the whole text, where a mark with no base
    /// has room (SV-141).
    pub lead: bool,
    /// How the run is slanted, which widens its boxes (SV-141).
    pub lean: Lean,
    /// The `foreground` colour, when the markup names one.
    pub color: Option<[u8; 3]>,
    /// The opacity the markup gives, from 0 to 1, when it gives one.
    pub alpha: Option<f64>,
    /// Pixels from the start of the line to the start of the run.
    pub left: f64,
    /// The stretch of the line a line under or through the run covers:
    /// the run and any tab beside it inside the same tag.
    pub covers: (f64, f64),
    pub underline: Underline,
    pub strike: bool,
    /// The colours of those lines, when they are not the run's.
    pub underline_color: Option<[u8; 3]>,
    pub strike_color: Option<[u8; 3]>,
}

/// The line under a run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Underline {
    #[default]
    None,
    Single,
    Double,
}

/// A line under or through one or more runs: a filled rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    /// Pixels from the start of the text's line to the bar's ends.
    pub left: f64,
    pub right: f64,
    /// Pixels from the text's baseline down to the bar's top edge.
    pub top: f64,
    pub thickness: f64,
    pub color: Option<[u8; 3]>,
    pub alpha: Option<f64>,
}

/// One thing a line draws.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Piece {
    /// The run at this place in [`Line::runs`].
    Run(usize),
    Bar(Bar),
}

impl Run {
    /// Whether the run is drawn with its baseline at `y` in the image.
    /// Every run is measured.
    // Compatibility: a run of nothing but spaces is not drawn, unless it
    // has two or more and its baseline lies between pixel rows.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-136.
    pub fn drawn_at(&self, y: f64) -> bool {
        !self.text.chars().all(|ch| ch == ' ') || (self.text.len() >= 2 && y.fract() != 0.0)
    }
}

/// A text laid out on one line.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub runs: Vec<Run>,
    /// The runs and the bars under and through them, in drawing order.
    pub order: Vec<Piece>,
    pub width: f64,
    /// Pixels from the top of the line to its baseline.
    pub ascent: f64,
    /// Whole pixels from the top of the line to its bottom.
    pub height: f64,
    /// The height of this line alone: `height` for one line, and for a
    /// text with line breaks the first line's, `height` being all of them.
    pub own_height: f64,
    /// The width of this line alone, as `own_height` is its height.
    pub own_width: f64,
    /// Whether a line feed ends the line before this one.
    pub feed: bool,
    /// The lines after the first, each laid out on its own (SV-141).
    pub rest: Vec<Line>,
}

/// How a tag changes the size or the baseline.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    /// Times the size outside the tag.
    Scale(f64),
    /// Times the size of the text's own font.
    BaseScale(f64),
    Points(f64),
    /// Pixels above the baseline, replacing any rise outside the tag.
    Rise(f64),
    /// A `<sub>` or `<sup>`, numbered by its place among the text's tags:
    /// what it does is settled by the first run inside it.
    Script {
        tag: usize,
        up: bool,
    },
}

/// The style inside a tag.
#[derive(Clone, Debug, Default, PartialEq)]
struct Style {
    /// The font attributes named so far; the size is in `steps`.
    font: Description,
    steps: Vec<Step>,
    color: Option<[u8; 3]>,
    alpha: Option<f64>,
    underline: Underline,
    strike: bool,
    underline_color: Option<[u8; 3]>,
    strike_color: Option<[u8; 3]>,
}

/// A stretch of text between two tags.
#[derive(Clone, Debug, PartialEq)]
struct Span {
    text: String,
    style: Style,
}

/// The visible text of markup: tags removed and the five predefined and
/// numeric character entities decoded (GR-64).
pub fn markup_text(markup: &str) -> String {
    spans(markup).into_iter().map(|span| span.text).collect()
}

/// Lays `markup` out on one line (SV-136). A tab ends a run and advances
/// to the next multiple of `tab` pixels from the start of the line that
/// lies beyond `skip` (GR-64).
pub fn line(markup: &str, base: &Base<'_>, tab: f64, skip: f64) -> Line {
    let mut first = true;
    let mut lines = by_lines(spans(markup)).into_iter().map(|(feed, spans)| {
        let mut line = one_line(spans, base, tab, skip, std::mem::take(&mut first));
        line.feed = feed;
        line
    });
    let mut block = lines
        .next()
        .unwrap_or_else(|| one_line(Vec::new(), base, tab, skip, true));
    // Compatibility: a text with line breaks is as wide as its widest line
    // and as tall as all of them; its lines are drawn one under the other,
    // each starting at the text's left edge.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
    block.own_height = block.height;
    block.own_width = block.width;
    for next in lines {
        block.width = block.width.max(next.width);
        block.height += next.height;
        block.rest.push(next);
    }
    block
}

/// `spans` cut into the lines of their text (SV-141).
fn by_lines(spans: Vec<Span>) -> Vec<(bool, Vec<Span>)> {
    let text: String = spans.iter().map(|span| span.text.as_str()).collect();
    let ranges = split_lines(&text);
    if matches!(ranges.as_slice(), [only] if *only == (0..text.len())) {
        return vec![(false, spans)];
    }
    ranges
        .into_iter()
        .map(|range| {
            let feed = follows_feed(&text, range.start);
            let mut from = 0;
            let mut line = Vec::new();
            for span in &spans {
                let (start, end) = (from, from + span.text.len());
                from = end;
                let (start, end) = (start.max(range.start), end.min(range.end));
                if start < end {
                    line.push(Span {
                        text: text[start..end].to_owned(),
                        style: span.style.clone(),
                    });
                }
            }
            (feed, line)
        })
        .collect()
}

impl Line {
    /// The left edge of this line and of each of the lines after it when
    /// the text is centred on `middle` (SV-141).
    pub fn edges(&self, middle: f64) -> Vec<f64> {
        let widths: Vec<(f64, bool)> = std::iter::once((self.own_width, false))
            .chain(self.rest.iter().map(|line| (line.width, line.feed)))
            .collect();
        paragraph_edges(&widths, middle)
    }
}

/// One line of text laid out (SV-136).
fn one_line(spans: Vec<Span>, base: &Base<'_>, tab: f64, skip: f64, first_line: bool) -> Line {
    let mut runs: Vec<Run> = Vec::new();
    let mut pen = 0.0_f64;
    let mut scripts: HashMap<usize, (f64, f64)> = HashMap::new();
    // Whether the markup holds no character at all, not even a tab.
    let mut blank = true;
    let layout = if spans.len() == 1 {
        Layout::Parts
    } else {
        Layout::Spans
    };
    for span in spans {
        blank &= span.text.is_empty();
        let previous = runs.last().map(|run| (run.face.clone(), run.size));
        let (size, rise) = resolve(
            &span.style.steps,
            base.size,
            previous.as_ref(),
            &mut scripts,
        );
        let face = if span.style.font == Description::default() {
            base.face.clone()
        } else {
            select(&base.font.merged(&span.style.font))
        };
        // A face that is italic by itself does not widen its boxes.
        let slanted = span
            .style
            .font
            .slant
            .is_some_and(|slant| slant != Slant::Upright);
        let lean = match (slanted, span.style.font.weight) {
            (false, _) => Lean::None,
            (true, Some(weight)) if weight >= 550 => Lean::BoldItalic,
            (true, _) => Lean::Italic,
        };
        // A line under or through the span runs on over its tabs.
        let (first, mut covered) = (runs.len(), pen);
        // The parts between tabs are faced as one text, so that a space
        // after a tab has the face of the character before it.
        let drawn_parts: Vec<_> = span.text.split('\t').map(ArgText::drawn_pieces).collect();
        let whole: Vec<char> = drawn_parts.join("\t").chars().collect();
        let plan = face.plan_span(&whole, layout);
        let mut start = 0;
        for (index, part) in span.text.split('\t').enumerate() {
            if index > 0 {
                // Without tab stops a tab advances like any character, as
                // it does in text without markup.
                pen = if tab > 0.0 {
                    ((pen.max(skip) / tab).floor() + 1.0) * tab
                } else {
                    pen + face.advances_text("\t", size).iter().sum::<f64>()
                };
            }
            let range = start..start + drawn_parts[index].chars().count();
            start = range.end + 1;
            if part.is_empty() {
                continue;
            }
            let lead = first_line && index == 0 && runs.is_empty() && pen == 0.0;
            let shaped = if lead {
                face.shape_lead_part(&plan, &whole, range, size)
            } else {
                face.shape_part(&plan, &whole, range, size)
            };
            let alone = alone_reach(&shaped, size);
            let wider: f64 = shaped
                .iter()
                .filter_map(|one| match one.source {
                    Source::Box(ch) => Some(italic_extra(ch, size, lean)),
                    _ => None,
                })
                .sum();
            let width: f64 = shaped.iter().map(|one| one.advance).sum::<f64>() + wider;
            let reached = alone.unwrap_or_else(|| reach(&shaped, size));
            runs.push(Run {
                text: part.to_owned(),
                shaped,
                face: face.clone(),
                size,
                rise,
                reach: reached,
                boxes_only: alone.is_some(),
                lead,
                lean,
                color: span.style.color,
                alpha: span.style.alpha,
                left: pen,
                covers: (covered, pen + width),
                underline: span.style.underline,
                strike: span.style.strike,
                underline_color: span.style.underline_color,
                strike_color: span.style.strike_color,
            });
            pen += width;
            covered = pen;
        }
        if runs.len() > first
            && let Some(last) = runs.last_mut()
        {
            last.covers.1 = pen;
        }
    }
    // Compatibility: the line reaches from the highest ascent to the lowest
    // descent of its runs, each moved by its rise, and never ends above the
    // baseline; its height is that reach rounded up. A text without runs
    // is as tall as its own font, and one without any character as tall
    // as an empty line of it.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-136,
    // SV-138.
    let span = |pick: &dyn Fn(&Run) -> f64, sign: f64| {
        runs.iter()
            .map(|run| pick(run) + sign * run.rise)
            .reduce(f64::max)
    };
    // A line of boxes alone is as tall as they are, without the face's line.
    let only_boxes = !runs.is_empty() && runs.iter().all(|run| run.boxes_only);
    let ascent = span(
        &|run| {
            let own = if only_boxes {
                0.0
            } else {
                run.face.ascent(run.size)
            };
            own.max(run.reach.ascent)
        },
        1.0,
    )
    .unwrap_or_else(|| base.face.ascent(base.size));
    let descent = span(
        &|run| {
            let own = if only_boxes {
                0.0
            } else {
                run.face.descent(run.size)
            };
            own.max(run.reach.descent)
        },
        -1.0,
    )
    .map_or_else(|| base.face.descent(base.size), |low| low.max(0.0));
    let height = if blank {
        base.face.empty_line_height(base.size)
    } else {
        (ascent + descent).ceil()
    };
    Line {
        order: order(&runs, base.zoom),
        width: pen,
        ascent,
        height,
        own_height: height,
        own_width: pen,
        feed: false,
        rest: Vec::new(),
        runs,
    }
}

/// Pixels from a run's baseline down to the top of its underline and of
/// its strike-through line, each with the line's thickness, in the
/// unzoomed image.
// Compatibility: on macOS the figures are taken at the size the run has in
// the output, in whole 1/1024 px: the underline is where the face's `post`
// table puts it, and the strike-through line has the underline's thickness
// with its top a third of the face's ascent above the baseline. Each
// figure is cut to whole 1/1024 px there and again once divided by the
// zoom. On Linux both lines lie on whole pixels of the unzoomed image: a
// thickness is rounded up, the underline's top is the face's underline
// position rounded down (towards the baseline), and the strike-through's
// top is the face's strike-out position rounded up.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-137.
fn rules(face: &Face, size: f64, zoom: f64) -> ((f64, f64), (f64, f64)) {
    // A figure that is a whole number is not to fall below it by the
    // error of the arithmetic.
    const SLACK: f64 = 1e-6;
    let rules = face.rules();
    let down = |value: f64| (value + SLACK).floor();
    if cfg!(target_os = "macos") {
        let zoom = if zoom.is_finite() && zoom > 0.0 {
            zoom
        } else {
            1.0
        };
        let em = (size * zoom * PIXELS_PER_POINT * UNITS).round();
        let unzoomed = |units: f64| down(units / zoom) / UNITS;
        let thickness = unzoomed(down(rules.underline.1 * em));
        (
            (unzoomed(down(rules.underline.0 * em)), thickness),
            (-unzoomed(down(down(rules.ascent * em) / 3.0)), thickness),
        )
    } else {
        let pixels = size * PIXELS_PER_POINT;
        let up = |value: f64| (value - SLACK).ceil();
        (
            (
                down(rules.underline.0 * pixels),
                up(rules.underline.1 * pixels).max(1.0),
            ),
            (
                -up(rules.strike.0 * pixels),
                up(rules.strike.1 * pixels).max(1.0),
            ),
        )
    }
}

/// The runs and their bars in drawing order (SV-137).
// Compatibility: a bar is held back while the runs after it carry the same
// line at the same height, thickness and colour, and grows over them. It
// is drawn after the first run that does not, or before a run whose
// colours differ from those of the run before it, or at the end of the
// text; an underline held back is drawn before a strike-through line.
// Provenance: black-box; docs/compatibility/graph-svg.md SV-137.
fn order(runs: &[Run], zoom: f64) -> Vec<Piece> {
    let mut pieces = Vec::with_capacity(runs.len());
    let mut under: Option<(Bar, Underline)> = None;
    let mut through: Option<Bar> = None;
    let mut colors = None;
    for (index, run) in runs.iter().enumerate() {
        let now = (run.color, run.alpha, run.underline_color, run.strike_color);
        if colors.is_some_and(|before| before != now) {
            draw_underline(under.take(), &mut pieces);
            pieces.extend(through.take().map(Piece::Bar));
        }
        colors = Some(now);
        pieces.push(Piece::Run(index));

        let (below, above) = rules(&run.face, run.size, zoom);
        let bar = |(top, thickness): (f64, f64), color: Option<[u8; 3]>| Bar {
            left: run.covers.0,
            right: run.covers.1,
            top: top - run.rise,
            thickness,
            color: color.or(run.color),
            alpha: run.alpha,
        };
        let joins = |held: &Bar, next: &Bar| {
            (held.top, held.thickness, held.right) == (next.top, next.thickness, next.left)
        };
        // A run without a size has no lines, and neither has one whose
        // figures are out of range.
        let drawable = |(top, thickness): (f64, f64)| {
            run.size > 0.0 && top.is_finite() && thickness.is_finite() && thickness > 0.0
        };
        let wanted = (run.underline != Underline::None && drawable(below))
            .then(|| (bar(below, run.underline_color), run.underline));
        match (&mut under, wanted) {
            (Some((held, kind)), Some((next, wanted))) if *kind == wanted && joins(held, &next) => {
                held.right = next.right;
            }
            (_, wanted) => {
                draw_underline(under.take(), &mut pieces);
                under = wanted;
            }
        }
        let wanted = (run.strike && drawable(above)).then(|| bar(above, run.strike_color));
        match (&mut through, wanted) {
            (Some(held), Some(next)) if joins(held, &next) => held.right = next.right,
            (_, wanted) => {
                pieces.extend(through.take().map(Piece::Bar));
                through = wanted;
            }
        }
    }
    draw_underline(under, &mut pieces);
    pieces.extend(through.map(Piece::Bar));
    pieces
}

/// A double underline is two bars one thickness apart, the lower first.
fn draw_underline(held: Option<(Bar, Underline)>, pieces: &mut Vec<Piece>) {
    let Some((bar, kind)) = held else { return };
    if kind == Underline::Double {
        pieces.push(Piece::Bar(Bar {
            top: bar.top + 2.0 * bar.thickness,
            ..bar
        }));
    }
    pieces.push(Piece::Bar(bar));
}

/// The size in points and the rise in pixels the steps give, outermost
/// first. `previous` is the face and size of the run before this one;
/// `scripts` keeps the scale and offset each script tag settled on.
fn resolve(
    steps: &[Step],
    base: f64,
    previous: Option<&(Face, f64)>,
    scripts: &mut HashMap<usize, (f64, f64)>,
) -> (f64, f64) {
    // A `rise` replaces the one outside it; script offsets add up beside
    // it.
    let (mut size, mut rise, mut shift) = (base, 0.0, 0.0);
    let mut outermost = SCRIPT_SCALE;
    for step in steps {
        match *step {
            Step::Scale(factor) => size = whole_units(size * factor),
            Step::BaseScale(factor) => size = whole_units(base * factor),
            Step::Points(points) => size = points,
            Step::Rise(pixels) => rise = pixels,
            Step::Script { tag, up } => {
                // Compatibility: after another run, the size and the offset
                // are the ones that run's face gives for scripts, the
                // offset in ems of that run and a whole number of markup
                // units. With no run before it, or a face that gives none,
                // both are fixed. The run is the one before the tag's
                // first text, also for text further inside the tag.
                // Provenance: black-box; docs/compatibility/graph-svg.md
                // SV-136. A face without script figures was not probed.
                let (scale, offset) = *scripts.entry(tag).or_insert_with(|| {
                    previous
                        .and_then(|(face, points)| {
                            let script: Option<Script> = if up {
                                face.superscript()
                            } else {
                                face.subscript()
                            };
                            let script = script?;
                            // The run's em and the offset at that size
                            // are whole numbers of markup units.
                            let em = (points * PIXELS_PER_POINT * UNITS).round();
                            let offset = (script.offset * em).round() / UNITS;
                            Some((script.scale, offset))
                        })
                        .unwrap_or((1.0 / STEP, LONE_SCRIPT_RISE))
                });
                size = whole_units(size * scale * std::mem::replace(&mut outermost, 1.0));
                shift += if up { offset } else { -offset };
            }
        }
    }
    (
        size.clamp(0.0, MAX_POINTS),
        (rise + shift).clamp(-MAX_RISE, MAX_RISE),
    )
}

/// A scaled size, cut to a whole number of markup units as every size a
/// tag computes is. The margin keeps a product that is whole from falling
/// short.
fn whole_units(points: f64) -> f64 {
    (points * UNITS + 1e-6).floor() / UNITS
}

/// Splits markup at its tags. Text that is not inside a readable tag is
/// kept as it is written.
fn spans(markup: &str) -> Vec<Span> {
    let mut done: Vec<Span> = Vec::new();
    let mut stack: Vec<Style> = vec![Style::default()];
    // Tags open beyond the depth limit; they change nothing.
    let mut ignored = 0_usize;
    let mut tags = 0_usize;
    let mut text = String::new();
    let mut rest = markup;
    while let Some(ch) = rest.chars().next() {
        match ch {
            // A comment or another construct that draws nothing.
            '<' if matches!(parses::skipped(rest), Some(Some(_))) => {
                if let Some(Some(after)) = parses::skipped(rest) {
                    rest = after;
                }
            }
            '<' => match parses::tag_end(rest) {
                Some(end) => {
                    if !text.is_empty() {
                        done.push(Span {
                            text: std::mem::take(&mut text),
                            style: stack.last().cloned().unwrap_or_default(),
                        });
                    }
                    let tag = &rest[1..end];
                    if tag.starts_with('/') {
                        if ignored > 0 {
                            ignored -= 1;
                        } else if stack.len() > 1 {
                            stack.pop();
                        }
                    } else if !tag.ends_with('/') {
                        if stack.len() > MAX_DEPTH {
                            ignored += 1;
                        } else {
                            let mut style = stack.last().cloned().unwrap_or_default();
                            tags += 1;
                            open(tag, tags, &mut style);
                            style.steps.truncate(MAX_STEPS);
                            stack.push(style);
                        }
                    }
                    rest = &rest[end + 1..];
                }
                None => {
                    text.push_str(rest);
                    break;
                }
            },
            '&' => match entity(rest) {
                Some((decoded, used)) => {
                    text.push(decoded);
                    rest = &rest[used..];
                }
                None => {
                    text.push('&');
                    rest = &rest[1..];
                }
            },
            _ => {
                text.push(ch);
                rest = &rest[ch.len_utf8()..];
            }
        }
    }
    if !text.is_empty() {
        done.push(Span {
            text,
            style: stack.pop().unwrap_or_default(),
        });
    }
    done
}

/// The character an entity at the start of `text` stands for, and the
/// entity's length.
fn entity(text: &str) -> Option<(char, usize)> {
    let end = text.find(';')?;
    let name = &text[1..end];
    let ch = match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => name.strip_prefix('#').and_then(parses::numbered),
    }?;
    Some((ch, end + 1))
}

/// Applies an opening tag (SV-133). A tag or attribute Rondi does not
/// model changes nothing.
fn open(tag: &str, number: usize, style: &mut Style) {
    let (name, attributes) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
    match name {
        "b" => style.font.weight = Some(700),
        "i" => style.font.slant = Some(Slant::Italic),
        "tt" => style.font.families = vec!["monospace".to_owned()],
        "big" => style.steps.push(Step::Scale(STEP)),
        "small" => style.steps.push(Step::Scale(1.0 / STEP)),
        "u" => style.underline = Underline::Single,
        "s" => style.strike = true,
        "sub" | "sup" => style.steps.push(Step::Script {
            tag: number,
            up: name == "sup",
        }),
        "span" => {
            // Compatibility: a value's entities are read before the
            // value is, and a name may have `-` for `_`.
            // Provenance: black-box; docs/compatibility/graph-svg.md
            // SV-138 (`size="&#50;&#48;480"`, `foreground="&#35;f00"`).
            for (key, value) in pairs(attributes) {
                let value = parses::decode(value).unwrap_or_else(|| value.to_owned());
                attribute(&key.replace('-', "_"), &value, style);
            }
        }
        _ => {}
    }
}

/// The `key="value"` pairs of a tag, quoted with either quote.
fn pairs(mut text: &str) -> Vec<(&str, &str)> {
    let mut found = Vec::new();
    while let Some((key, after)) = text.split_once('=') {
        let after = after.trim_start();
        let Some(quote) = after.chars().next().filter(|ch| matches!(ch, '"' | '\'')) else {
            break;
        };
        let Some(end) = after[1..].find(quote) else {
            break;
        };
        found.push((key.trim(), &after[1..=end]));
        text = &after[end + 2..];
    }
    found
}

/// Applies one attribute of a `<span>`.
fn attribute(key: &str, value: &str, style: &mut Style) {
    match key {
        "font" | "font_desc" => {
            let named = Description::parse(value);
            if let Some(size) = named.size {
                style.steps.push(Step::Points(size));
            }
            style.font = style.font.merged(&Description {
                size: None,
                ..named
            });
        }
        "font_family" | "face" => {
            let families: Vec<String> = value
                .split(',')
                .map(str::trim)
                .filter(|family| !family.is_empty())
                .map(str::to_owned)
                .collect();
            if !families.is_empty() {
                style.font.families = families;
            }
        }
        "weight" | "font_weight" => {
            let weight = match value {
                "normal" => Some(400),
                _ => parses::whole(value)
                    .filter(|&weight| weight >= 0)
                    .map(|weight| weight.clamp(1, 1000) as u16)
                    .or_else(|| word(value).weight),
            };
            if weight.is_some() {
                style.font.weight = weight;
            }
        }
        "style" | "font_style" => {
            let slant = match value {
                "normal" => Some(Slant::Upright),
                _ => word(value).slant,
            };
            if slant.is_some() {
                style.font.slant = slant;
            }
        }
        "stretch" | "font_stretch" => {
            if let Some(width) = word(value).width {
                style.font.width = Some(width);
            }
        }
        "size" | "font_size" => {
            if let Some(step) = size(value) {
                style.steps.push(step);
            }
        }
        "rise" => {
            if let Some(step) = rise(value) {
                style.steps.push(step);
            }
        }
        "foreground" | "fgcolor" | "color" => {
            if let Some((color, alpha)) = color(value) {
                style.color = Some(color);
                style.alpha = alpha.or(style.alpha);
            }
        }
        "alpha" | "fgalpha" => {
            if let Some(alpha) = parses::alpha_value(value) {
                style.alpha = Some(alpha);
            }
        }
        // Divergence: `low` is drawn as a single underline and `error`
        // is not drawn (graph-svg.md, Known divergences).
        "underline" => {
            let folded;
            let key = if cfg!(target_os = "macos") {
                folded = value.to_ascii_lowercase();
                folded.as_str()
            } else {
                value
            };
            match key {
                "none" | "error" | "error-line" => style.underline = Underline::None,
                "single" | "single-line" | "low" => style.underline = Underline::Single,
                "double" | "double-line" => style.underline = Underline::Double,
                _ => {}
            }
        }
        "strikethrough" => match value {
            "true" | "yes" | "y" | "t" => style.strike = true,
            "false" | "no" | "n" | "f" => style.strike = false,
            _ => {}
        },
        "underline_color" => {
            if let Some((color, _)) = color(value) {
                style.underline_color = Some(color);
            }
        }
        "strikethrough_color" => {
            if let Some((color, _)) = color(value) {
                style.strike_color = Some(color);
            }
        }
        _ => {}
    }
}

/// What a single style word names, when it is one. A word that is not a
/// style word would be a family name; it then names nothing.
fn word(value: &str) -> Description {
    let named = Description::parse(value);
    if named.families.is_empty() {
        named
    } else {
        Description::default()
    }
}

/// A `size` value: thousandths-of-a-point units, points (`pt`), a percentage
/// of the base size (`%`), a size name, or a step up or down.
fn size(value: &str) -> Option<Step> {
    let named = |steps: i32| Some(Step::BaseScale(STEP.powi(steps)));
    match value {
        "xx-small" => named(-3),
        "x-small" => named(-2),
        "small" => named(-1),
        "medium" => named(0),
        "large" => named(1),
        "x-large" => named(2),
        "xx-large" => named(3),
        "smaller" => Some(Step::Scale(1.0 / STEP)),
        "larger" => Some(Step::Scale(STEP)),
        _ => {
            if let Some(pt) = value.strip_suffix("pt").and_then(parses::real) {
                return (pt > 0.0).then_some(Step::Points(whole_units(pt)));
            }
            if let Some(pct) = value.strip_suffix('%').and_then(parses::real) {
                return (pct > 0.0).then_some(Step::BaseScale(pct / 100.0));
            }
            parses::whole(value)
                .filter(|&units| units > 0)
                .map(|units| Step::Points(f64::from(units) / UNITS))
                .or_else(|| {
                    value
                        .parse::<f64>()
                        .ok()
                        .filter(|units| units.is_finite() && *units > 0.0)
                        .map(|units| Step::Points(units / UNITS))
                })
        }
    }
}

/// A `rise` value: whole 1/1024-pixel units, points (`pt`), or empty (`0`).
fn rise(value: &str) -> Option<Step> {
    if value.is_empty() {
        return Some(Step::Rise(0.0));
    }
    if let Some(pt_str) = value.strip_suffix("pt") {
        if pt_str.is_empty() {
            return Some(Step::Rise(0.0));
        }
        return parses::real(pt_str).map(Step::Rise);
    }
    parses::whole(value)
        .map(|units| Step::Rise(f64::from(units) / UNITS))
        .or_else(|| {
            value
                .parse::<f64>()
                .ok()
                .filter(|units| units.is_finite())
                .map(|units| Step::Rise(units / UNITS))
        })
}

/// A colour and, when the value carries one, its opacity: a name
/// (SV-137), or `#` and three channels of one to four hexadecimal digits
/// each (or four channels of one, two or four digits, the fourth being the
/// opacity).
fn color(value: &str) -> Option<([u8; 3], Option<f64>)> {
    let Some(digits) = value.strip_prefix('#') else {
        return (!value.is_empty() && !value.ends_with(' '))
            .then(|| colors::named(value))
            .flatten()
            .map(|color| (color, None));
    };
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let (channels, each) = match digits.len() {
        3 | 6 | 9 | 12 => (3, digits.len() / 3),
        4 | 8 | 16 => (4, digits.len() / 4),
        _ => return None,
    };
    // A channel as sixteen bits: a shorter one is repeated to fill them.
    let channel = |index: usize| {
        let value = u32::from_str_radix(&digits[index * each..(index + 1) * each], 16).ok()?;
        Some(match each {
            1 => value * 0x1111,
            2 => value * 0x101,
            3 => (value << 4) | (value >> 8),
            _ => value,
        })
    };
    let byte = |index: usize| channel(index).map(|value| (value >> 8) as u8);
    let alpha = if channels == 4 {
        Some(f64::from(channel(3)?) / 65535.0)
    } else {
        None
    };
    Some(([byte(0)?, byte(1)?, byte(2)?], alpha))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_line(markup: &str) -> Line {
        let face = Face::builtin();
        let font = Description::default();
        let base = Base {
            face: &face,
            font: &font,
            size: 8.0,
            zoom: 1.0,
        };
        line(markup, &base, 40.0, 16.0)
    }

    #[test]
    fn text_with_line_breaks_is_as_wide_as_a_line_and_as_tall_as_all() {
        // Cells are 7 px and lines 14 px at 8 points.
        let one = base_line("<span foreground=\"#f00\">AA</span>B");
        assert_eq!((one.width, one.height), (21.0, 14.0));
        let two = base_line("<span foreground=\"#f00\">AA</span>\r<u>BBBB</u>");
        assert_eq!((two.width, two.height), (28.0, 28.0));
        // The runs are those of the first line; the lines after it are
        // laid out in `rest`, with their own width and place.
        let texts: Vec<&str> = two.runs.iter().map(|run| run.text.as_str()).collect();
        assert_eq!(texts, ["AA"]);
        assert_eq!((two.own_width, two.rest.len()), (14.0, 1));
        let later: Vec<&str> = two.rest[0]
            .runs
            .iter()
            .map(|run| run.text.as_str())
            .collect();
        assert_eq!(later, ["BBBB"]);
        assert!(!two.rest[0].feed);
        // A line feed starts a paragraph, centred on its own widest line;
        // a carriage return does not.
        let feed = base_line("AA\nBBBB");
        assert_eq!(feed.edges(50.0), [43.0, 36.0]);
        assert_eq!(two.edges(50.0), [36.0, 36.0]);
        // A feed or a carriage return at the end adds an empty line.
        assert_eq!(base_line("AA\n").height, 28.0);
        assert_eq!(base_line("AA\r\n").height, 28.0);
        assert_eq!(base_line("A\nBB\nC").height, 42.0);
        // A break inside a tag cuts the span in two.
        assert_eq!(base_line("<u>A\nBBB</u>").width, 21.0);
    }

    #[test]
    fn a_run_reaches_as_far_as_its_boxes() {
        let line = base_line("AB");
        assert_eq!(line.runs[0].reach, Reach::default());
        assert_eq!(line.ascent, line.runs[0].face.ascent(8.0));
    }

    /// The style of a markup's first stretch of text.
    fn style(markup: &str) -> Style {
        spans(markup).remove(0).style
    }

    fn close(left: f64, right: f64) -> bool {
        (left - right).abs() < 1e-5
    }

    #[test]
    fn tags_are_removed_and_entities_decoded() {
        assert_eq!(markup_text("<b>bold</b> &amp; x"), "bold & x");
        assert_eq!(
            markup_text("a &lt;&gt;&quot;&apos;&#65;&#x42; b"),
            "a <>\"'AB b"
        );
        assert_eq!(markup_text("a & b &nosuch; <c"), "a & b &nosuch; <c");
        assert_eq!(markup_text("&#65;&#x42;&bogus;&"), "AB&bogus;&");
        assert_eq!(markup_text("<span size=\"20000\">x</span>"), "x");
    }

    #[test]
    fn every_tag_ends_a_run() {
        let line = base_line("  a<u>b</u>c");
        let texts: Vec<&str> = line.runs.iter().map(|run| run.text.as_str()).collect();
        assert_eq!(texts, ["  a", "b", "c"]);
        let lefts: Vec<f64> = line.runs.iter().map(|run| run.left).collect();
        assert_eq!(lefts, [0.0, 21.0, 28.0]);
        assert_eq!((line.width, line.ascent, line.height), (35.0, 11.0, 14.0));
    }

    #[test]
    fn plain_text_measures_as_without_markup() {
        let face = Face::builtin();
        for text in ["", "abc", "a\tb", "\t\tx", "  two  words"] {
            let line = base_line(text);
            assert_eq!(
                line.width,
                face.width_text(text, 8.0, 40.0, 16.0),
                "{text:?}"
            );
            assert_eq!((line.ascent, line.height), (11.0, 14.0), "{text:?}");
        }
    }

    // The positions below are the ones RRDtool draws for these legends
    // with the line's bottom at 108 (SV-136); the built-in face has the
    // metrics of the faces they were read with.
    fn baselines(markup: &str) -> Vec<f64> {
        let line = base_line(markup);
        line.runs
            .iter()
            .map(|run| 108.0 - line.height + line.ascent - run.rise)
            .zip(&line.runs)
            .filter(|(y, run)| run.drawn_at(*y))
            .map(|(y, _)| y)
            .collect()
    }

    fn assert_baselines(markup: &str, expected: &[f64]) {
        let found = baselines(markup);
        assert!(
            found.len() == expected.len() && found.iter().zip(expected).all(|(a, b)| close(*a, *b)),
            "{markup}: {found:?} is not {expected:?}"
        );
    }

    #[test]
    fn scripts_after_a_run_follow_its_face() {
        assert_baselines("  x<sub>x</sub>", &[104.0, 105.551758]);
        assert_baselines("  x<sup>x</sup>", &[104.333008, 99.0]);
        assert_baselines("  <sup>x</sup>", &[104.333008, 99.0]);
        assert_baselines("  <sub>x</sub>", &[105.551758]);
        // The second script is offset in ems of the first, whose size
        // differs between the hosts.
        let second = if cfg!(target_os = "macos") {
            1158.0 / UNITS
        } else {
            1112.0 / UNITS
        };
        assert_baselines(
            "  x<sub>y<sub>z</sub></sub>",
            &[103.0, 104.551758, 104.551758 + second],
        );
        assert_baselines(
            "  x<sup>y</sup><sub>z</sub>",
            &[104.333008, 99.0, 104.333008 + second],
        );
        assert_baselines("  <big>x</big><sub>x</sub>", &[104.0, 105.862305]);
        assert_baselines("  <big>x<sub>y</sub></big>", &[103.0, 104.862305]);
        assert_baselines(
            "  <big>x</big><sup>y</sup>",
            &[103.399414, 103.399414, 97.0],
        );
        assert_baselines(
            "  <small>x</small><sup>y</sup>",
            &[104.444336, 104.444336, 100.0],
        );
    }

    #[test]
    fn scripts_that_start_a_line_are_fixed() {
        assert_baselines("<sup>x</sup>", &[103.0]);
        assert_baselines("<sub>x</sub>", &[105.0]);
        assert_baselines("<sup>x</sup>y", &[100.0, 104.882812]);
        assert_baselines("y<sup>x</sup>", &[104.333008, 99.0]);
    }

    #[test]
    fn rise_and_sizes_move_the_baseline() {
        assert_baselines("x", &[105.0]);
        assert_baselines("<big>x</big>", &[104.0]);
        assert_baselines("<small>x</small>", &[105.0]);
        assert_baselines("<span size=\"20000\">x</span>", &[101.0]);
        assert_baselines("<span rise=\"2048\">x</span>", &[105.0]);
        assert_baselines("<span rise=\"4096\">x</span>", &[104.0]);
        assert_baselines("<span rise=\"8192\">x</span>", &[100.0]);
        assert_baselines("<span rise=\"-8192\">x</span>", &[105.0]);
        assert_baselines("<small><span rise=\"5461\">x</span></small>", &[102.0]);
        assert_baselines("  <span rise=\"2048\">x</span>y", &[103.0, 105.0]);
        // A rise inside or outside a script adds to the script's offset;
        // a rise inside a rise replaces it.
        assert_baselines("  <sub><span rise=\"2048\">x</span></sub>", &[104.551758]);
        assert_baselines("  <span rise=\"2048\"><sub>x</sub></span>", &[104.551758]);
        assert_baselines(
            "  <span rise=\"8192\"><span rise=\"2048\">x</span></span>y",
            &[103.0, 105.0],
        );
    }

    #[test]
    fn runs_of_spaces_are_drawn_only_between_pixel_rows() {
        let drawn = |markup: &str| -> Vec<bool> {
            let line = base_line(markup);
            line.runs
                .iter()
                .map(|run| run.drawn_at(108.0 - line.height + line.ascent - run.rise))
                .collect()
        };
        assert_eq!(drawn("  <b>x</b>  <i>y</i>"), [false, true, false, true]);
        assert_eq!(drawn("  a<b> </b>b"), [true, false, true]);
        assert_eq!(drawn("  <b>y</b> <sup>x</sup>"), [true, true, false, true]);
        assert_eq!(drawn("  <b>y</b>  <sup>x</sup>"), [true, true, true, true]);
        assert_eq!(drawn("  <span rise=\"-341\">x</span>"), [false, true]);
        assert_eq!(drawn("  <span rise=\"341\">x</span>"), [true, true]);
    }

    #[test]
    fn heights_and_widths_match_measured_boxes() {
        // graphv legend boxes with left 16 and bottom 108: (right, top).
        let boxed = |markup: &str| {
            let line = base_line(markup);
            (16.0 + line.width, 108.0 - line.height)
        };
        assert_eq!(boxed("  x"), (37.0, 94.0));
        assert_eq!(boxed("  <span size=\"20000\">x</span>"), (46.0, 75.0));
        assert_eq!(boxed("  <sup>x</sup>"), (35.0, 91.0));
        let wide = format!("  <big>{}</big>", "x".repeat(25));
        assert_eq!(boxed(&wide), (230.0, 91.0));
    }

    #[test]
    fn attributes_change_what_they_name() {
        let bold = style("<span weight=\"bold\" style='italic'>x</span>");
        assert_eq!(
            (bold.font.weight, bold.font.slant),
            (Some(700), Some(Slant::Italic))
        );
        assert_eq!(
            style("<span weight=\"600\">x</span>").font.weight,
            Some(600)
        );
        assert_eq!(
            style("<span weight=\"normal\">x</span>").font.weight,
            Some(400)
        );
        assert_eq!(
            style("<span weight=\"nonsense\">x</span>").font.weight,
            None
        );
        assert_eq!(
            style("<span style=\"normal\">x</span>").font.slant,
            Some(Slant::Upright)
        );
        let font = style("<span font=\"Serif Bold 12\">x</span>");
        assert_eq!(font.font.families, ["Serif"]);
        assert_eq!((font.font.weight, font.font.size), (Some(700), None));
        assert_eq!(font.steps, [Step::Points(12.0)]);
        assert_eq!(style("<span font=\"Bold\">x</span>").font.families.len(), 0);
        assert_eq!(style("<tt>x</tt>").font.families, ["monospace"]);
        assert_eq!(
            style("<span face=\"Serif, Sans\">x</span>").font.families,
            ["Serif", "Sans"]
        );
        assert_eq!(
            style("<span size=\"x-large\">x</span>").steps,
            [Step::BaseScale(STEP * STEP)]
        );
        assert_eq!(
            style("<span foreground=\"#00f\">x</span>").color,
            Some([0, 0, 255])
        );
        assert_eq!(
            style("<span color=\"#102030\">x</span>").color,
            Some([16, 32, 48])
        );
        assert_eq!(
            style("<span foreground=\"Light Blue\">x</span>").color,
            Some([173, 216, 230])
        );
        assert_eq!(style("<span foreground=\"nosuch\">x</span>").color, None);
        assert_eq!(style("<span background=\"red\">x</span>"), Style::default());
    }

    #[test]
    fn colours_carry_an_opacity_when_they_have_a_fourth_channel() {
        let paint = |markup: &str| {
            let style = style(markup);
            (style.color, style.alpha)
        };
        assert_eq!(
            paint("<span color=\"#0f08\">x</span>"),
            (Some([0, 255, 0]), Some(0x8888 as f64 / 65535.0))
        );
        assert_eq!(
            paint("<span color=\"#ff000080\">x</span>"),
            (Some([255, 0, 0]), Some(0x8080 as f64 / 65535.0))
        );
        assert_eq!(
            paint("<span color=\"#ffff000000004000\">x</span>"),
            (Some([255, 0, 0]), Some(0x4000 as f64 / 65535.0))
        );
        assert_eq!(
            paint("<span color=\"#f00\">x</span>"),
            (Some([255, 0, 0]), None)
        );
        assert_eq!(paint("<span color=\"#ff0000f\">x</span>"), (None, None));
        assert_eq!(
            paint("<span alpha=\"50%\">x</span>"),
            (None, Some(32767.0 / 65535.0))
        );
        assert_eq!(
            paint("<span fgalpha=\"32768\">x</span>"),
            (None, Some(32768.0 / 65535.0))
        );
        assert_eq!(paint("<span alpha=\"0\">x</span>"), (None, None));
        assert_eq!(
            paint("<span alpha=\"+5\">x</span>"),
            (None, Some(5.0 / 65535.0))
        );
        assert_eq!(
            paint("<span alpha=\"+50%\">x</span>"),
            (None, Some(32767.0 / 65535.0))
        );
        assert_eq!(paint("<span alpha=\"101%\">x</span>"), (None, None));
        assert_eq!(
            paint("<span foreground=\"#f00800400\">x</span>"),
            (Some([0xf0, 0x80, 0x40]), None)
        );
        // An opacity outside the colour stays when the colour has none.
        assert_eq!(
            paint("<span alpha=\"25%\"><span color=\"red\">x</span></span>"),
            (Some([255, 0, 0]), Some(16383.0 / 65535.0))
        );
    }

    #[test]
    fn tags_and_attributes_ask_for_lines() {
        let lines = |markup: &str| {
            let style = style(markup);
            (style.underline, style.strike)
        };
        assert_eq!(lines("<u>x</u>"), (Underline::Single, false));
        assert_eq!(lines("<s>x</s>"), (Underline::None, true));
        assert_eq!(lines("<u><s>x</s></u>"), (Underline::Single, true));
        assert_eq!(
            lines("<span underline=\"double\">x</span>"),
            (Underline::Double, false)
        );
        assert_eq!(
            lines("<span underline=\"low\">x</span>"),
            (Underline::Single, false)
        );
        assert_eq!(
            lines("<u><span underline=\"none\">x</span></u>"),
            (Underline::None, false)
        );
        assert_eq!(
            lines("<span underline=\"none\"><u>x</u></span>"),
            (Underline::Single, false)
        );
        assert_eq!(
            lines("<s><span strikethrough=\"false\">x</span></s>"),
            (Underline::None, false)
        );
        assert_eq!(
            lines("<span strikethrough=\"true\">x</span>"),
            (Underline::None, true)
        );
        let style = style("<span underline_color=\"#f00\" strikethrough_color=\"blue\">x</span>");
        assert_eq!(style.underline_color, Some([255, 0, 0]));
        assert_eq!(style.strike_color, Some([0, 0, 255]));
    }

    /// The drawing order of a line: a digit for each run, `-` for a bar.
    fn drawn(markup: &str) -> String {
        base_line(markup)
            .order
            .iter()
            .map(|piece| match piece {
                Piece::Run(index) => index.to_string(),
                Piece::Bar(_) => "-".to_owned(),
            })
            .collect()
    }

    fn bars(line: &Line) -> Vec<Bar> {
        line.order
            .iter()
            .filter_map(|piece| match piece {
                Piece::Bar(bar) => Some(*bar),
                Piece::Run(_) => None,
            })
            .collect()
    }

    /// Where the built-in face has its lines at 8 points: top and
    /// thickness of the underline, then of the strike-through line.
    const LINES: ((f64, f64), (f64, f64)) = if cfg!(target_os = "macos") {
        (
            (722.0 / 1024.0, 500.0 / 1024.0),
            (-3520.0 / 1024.0, 500.0 / 1024.0),
        )
    } else {
        ((0.0, 1.0), (-3.0, 1.0))
    };

    #[test]
    fn bars_are_drawn_after_the_run_that_ends_them() {
        // After the first run without the line, and at the end.
        assert_eq!(drawn("a<u>b</u>c<u>d</u>e"), "012-34-");
        assert_eq!(drawn("<u>a</u>"), "0-");
        // Neighbouring runs share a bar.
        assert_eq!(drawn("a<u>b</u><u>c</u>d"), "0123-");
        // The underline comes before the strike-through line.
        assert_eq!(drawn("a<u>b<s>c</s></u>d"), "0123--");
        assert_eq!(drawn("<s>a</s><u>b</u>c"), "01-2-");
        // A run on another baseline or of another size ends the bar.
        assert_eq!(drawn("<u>a<sup>b</sup>c</u>"), "01-2--");
        // Where both sizes put the line on the same pixels, as Linux does
        // here, the bar goes on.
        let across_sizes = if cfg!(target_os = "macos") {
            "01--"
        } else {
            "01-"
        };
        assert_eq!(drawn("<u>a<big>b</big></u>"), across_sizes);
    }

    #[test]
    fn a_change_of_colour_draws_the_bars_first() {
        assert_eq!(drawn("<span foreground=\"#f00\"><u>ab</u></span>cd"), "0-1");
        assert_eq!(
            drawn("<u>a<span foreground=\"#f00\">b</span>c</u>"),
            "0-1-2-"
        );
        assert_eq!(
            drawn("<span underline=\"single\" underline_color=\"#f00\">a</span>b"),
            "0-1"
        );
        assert_eq!(
            drawn("<span strikethrough=\"true\" strikethrough_color=\"#00f\">a</span>b"),
            "0-1"
        );
        // A colour change with nothing held back draws nothing.
        assert_eq!(drawn("a<span foreground=\"#f00\">b</span>"), "01");
    }

    #[test]
    fn bars_cover_their_runs_and_the_tabs_inside_the_tag() {
        let ends = |markup: &str| -> Vec<(f64, f64)> {
            bars(&base_line(markup))
                .iter()
                .map(|bar| (bar.left, bar.right))
                .collect()
        };
        // The built-in face advances 7 px at 8 points; tab stops are 40 px apart.
        assert_eq!(ends("a<u>b</u><u>c</u>d"), [(7.0, 21.0)]);
        assert_eq!(ends("a<u>b<s>c</s></u>d"), [(7.0, 21.0), (14.0, 21.0)]);
        assert_eq!(ends("<u>a\tb</u>c"), [(0.0, 47.0)]);
        assert_eq!(ends("<u>a\t</u>c"), [(0.0, 40.0)]);
        assert_eq!(ends("<u>a</u>\tc"), [(0.0, 7.0)]);
        // A run of spaces alone is underlined even where it is not drawn.
        assert_eq!(ends("<u>  </u>x"), [(0.0, 14.0)]);
    }

    #[test]
    fn bars_lie_where_the_host_puts_them() {
        let (under, through) = LINES;
        let places = |markup: &str| -> Vec<(f64, f64)> {
            bars(&base_line(markup))
                .iter()
                .map(|bar| (bar.top, bar.thickness))
                .collect()
        };
        assert_eq!(places("<u>a</u>"), [under]);
        assert_eq!(places("<s>a</s>"), [through]);
        // The lower bar of a double underline comes first, two
        // thicknesses down.
        assert_eq!(
            places("<span underline=\"double\">a</span>"),
            [(under.0 + 2.0 * under.1, under.1), under]
        );
        // A bar moves with its run's baseline.
        assert_eq!(
            places("<span rise=\"2048\"><u>a</u></span>"),
            [(under.0 - 2.0, under.1)]
        );
    }

    #[test]
    fn bars_take_the_colour_named_for_them_or_the_runs() {
        let colors = |markup: &str| -> Vec<(Option<[u8; 3]>, Option<f64>)> {
            bars(&base_line(markup))
                .iter()
                .map(|bar| (bar.color, bar.alpha))
                .collect()
        };
        assert_eq!(colors("<u>a</u>"), [(None, None)]);
        assert_eq!(
            colors("<span color=\"#f00\"><u>a</u></span>"),
            [(Some([255, 0, 0]), None)]
        );
        assert_eq!(
            colors("<span color=\"#f00\" underline_color=\"#00f\"><u><s>a</s></u></span>"),
            [(Some([0, 0, 255]), None), (Some([255, 0, 0]), None)]
        );
        assert_eq!(
            colors("<span alpha=\"50%\"><u>a</u></span>"),
            [(None, Some(32767.0 / 65535.0))]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bars_are_measured_at_the_zoomed_size() {
        let face = Face::builtin();
        let font = Description::default();
        let thickness = |size: f64, zoom: f64| {
            let base = Base {
                face: &face,
                font: &font,
                size,
                zoom,
            };
            bars(&line("<u>a</u>", &base, 40.0, 16.0))[0].thickness * 1024.0
        };
        // 90/2048 of the em, which is a whole number of 1/1024 px.
        assert_eq!(thickness(8.0, 1.0), 500.0);
        assert_eq!(thickness(14.0, 1.0), 874.0);
        assert_eq!(thickness(8.0, 4.0), 499.0);
        assert_eq!(thickness(8.0, 2.0), 500.0);
    }

    #[test]
    fn a_tab_without_stops_advances_like_a_character() {
        let face = Face::builtin();
        for text in ["a\tb", "\t", "a\t\tb"] {
            let font = Description::default();
            let base = Base {
                face: &face,
                font: &font,
                size: 8.0,
                zoom: 1.0,
            };
            assert_eq!(
                line(text, &base, 0.0, 16.0).width,
                face.width_text(text, 8.0, 0.0, 16.0),
                "{text:?}"
            );
        }
    }

    #[test]
    fn hostile_numbers_stay_in_bounds() {
        for markup in [
            "<span rise=\"1e308\">x</span>",
            "<span rise=\"-1e308\">x</span>",
            "<span size=\"1e308\">x</span>",
            "<span size=\"nan\" rise=\"inf\">x</span>",
        ] {
            let line = base_line(markup);
            let run = &line.runs[0];
            assert!(
                run.size <= MAX_POINTS && run.rise.abs() <= MAX_RISE,
                "{markup}"
            );
            assert!(
                line.height.is_finite() && line.ascent.is_finite(),
                "{markup}"
            );
        }
        let many = format!("<span {}>x</span>", "size=\"larger\" ".repeat(5000));
        assert!(spans(&many)[0].style.steps.len() <= MAX_STEPS);
    }

    #[test]
    fn deep_nesting_is_bounded() {
        let deep = format!("{}x{}", "<big>".repeat(5000), "</big>".repeat(5000));
        let line = base_line(&deep);
        assert_eq!(line.runs.len(), 1);
        assert!(line.runs[0].size.is_finite());
        assert_eq!(base_line(&format!("{deep}y")).runs[1].size, 8.0);
    }

    #[test]
    fn markup_applies_pango_pt_percent_flag_and_underline_variants() {
        let pt = base_line("<span size=\"24pt\" rise=\"12pt\">x</span>");
        assert_eq!((pt.runs[0].size, pt.runs[0].rise), (24.0, 12.0));
        let pct = base_line("<span size=\"200%\" rise=\" +2048\">x</span>");
        assert_eq!((pct.runs[0].size, pct.runs[0].rise), (16.0, 2.0));
        let s = &spans(
            "<span underline=\"double-line\" strikethrough=\"yes\" weight=\" +750\">x</span>",
        )[0]
        .style;
        assert_eq!(s.underline, Underline::Double);
        assert!(s.strike);
        assert_eq!(s.font.weight, Some(750));
        let cleared =
            &spans("<s><u><span underline=\"error-line\" strikethrough=\"n\">x</span></u></s>")[0]
                .style;
        assert_eq!(cleared.underline, Underline::None);
        assert!(!cleared.strike);
    }
}
