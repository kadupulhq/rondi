//! Text with markup (`--pango-markup`; graph.md GR-64, graph-svg.md SV-133
//! and SV-136).
//!
//! Markup splits a text into runs. Each run has its own face, size, colour
//! and height above the baseline, and the runs of one text share a line
//! whose height and baseline come from all of them.

use std::collections::HashMap;

use crate::font::{Description, Face, PIXELS_PER_POINT, Script, Slant, select};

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
}

/// One run of a line: text drawn in one face, size and colour.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub text: String,
    pub face: Face,
    /// Size in points.
    pub size: f64,
    /// Pixels the run's baseline lies above the line's.
    pub rise: f64,
    /// The `foreground` colour, when the markup names one.
    pub color: Option<[u8; 3]>,
    /// Pixels from the start of the line to the start of the run.
    pub left: f64,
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
    pub width: f64,
    /// Pixels from the top of the line to its baseline.
    pub ascent: f64,
    /// Whole pixels from the top of the line to its bottom.
    pub height: f64,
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
    let mut runs: Vec<Run> = Vec::new();
    let mut pen = 0.0_f64;
    let mut scripts: HashMap<usize, (f64, f64)> = HashMap::new();
    for span in spans(markup) {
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
        for (index, part) in span.text.split('\t').enumerate() {
            if index > 0 {
                // Without tab stops a tab advances like any character, as
                // it does in text without markup.
                pen = if tab > 0.0 {
                    ((pen.max(skip) / tab).floor() + 1.0) * tab
                } else {
                    pen + face.advances("\t", size).iter().sum::<f64>()
                };
            }
            if part.is_empty() {
                continue;
            }
            let width: f64 = face.advances(part, size).iter().sum();
            runs.push(Run {
                text: part.to_owned(),
                face: face.clone(),
                size,
                rise,
                color: span.style.color,
                left: pen,
            });
            pen += width;
        }
    }
    // Compatibility: the line reaches from the highest ascent to the lowest
    // descent of its runs, each moved by its rise, and never ends above the
    // baseline; its height is that reach rounded up. A text without runs
    // is as tall as its own font.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-136.
    let reach = |pick: fn(&Face, f64) -> f64, sign: f64| {
        runs.iter()
            .map(|run| pick(&run.face, run.size) + sign * run.rise)
            .reduce(f64::max)
    };
    let ascent = reach(Face::ascent, 1.0).unwrap_or_else(|| base.face.ascent(base.size));
    let descent =
        reach(Face::descent, -1.0).map_or_else(|| base.face.descent(base.size), |low| low.max(0.0));
    Line {
        runs,
        width: pen,
        ascent,
        height: (ascent + descent).ceil(),
    }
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
            '<' => match rest.find('>') {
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
        _ => name
            .strip_prefix("#x")
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .or_else(|| name.strip_prefix('#').and_then(|dec| dec.parse().ok()))
            .and_then(char::from_u32),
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
        "sub" | "sup" => style.steps.push(Step::Script {
            tag: number,
            up: name == "sup",
        }),
        "span" => {
            for (key, value) in pairs(attributes) {
                attribute(key, value, style);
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
                _ => value
                    .parse::<u16>()
                    .ok()
                    .filter(|weight| (1..=1000).contains(weight))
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
            if let Ok(units) = value.parse::<f64>()
                && units.is_finite()
            {
                style.steps.push(Step::Rise(units / UNITS));
            }
        }
        "foreground" | "fgcolor" | "color" => {
            if let Some(color) = hex_color(value) {
                style.color = Some(color);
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

/// A `size` value: thousandths-of-a-point units, a size name, or a step
/// up or down.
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
        _ => value
            .parse::<f64>()
            .ok()
            .filter(|units| units.is_finite() && *units > 0.0)
            .map(|units| Step::Points(units / UNITS)),
    }
}

/// `#rgb`, `#rrggbb` or `#rrrrggggbbbb`; colour names are not modelled.
fn hex_color(value: &str) -> Option<[u8; 3]> {
    let digits = value.strip_prefix('#')?;
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let each = match digits.len() {
        3 | 6 | 12 => digits.len() / 3,
        _ => return None,
    };
    let channel = |index: usize| {
        let text = &digits[index * each..(index + 1) * each];
        let value = u32::from_str_radix(text, 16).ok()?;
        // The most significant eight bits; one digit is repeated.
        Some(match each {
            1 => (value * 17) as u8,
            2 => value as u8,
            _ => (value >> 8) as u8,
        })
    };
    Some([channel(0)?, channel(1)?, channel(2)?])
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
        };
        line(markup, &base, 40.0, 16.0)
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
            assert_eq!(line.width, face.width(text, 8.0, 40.0, 16.0), "{text:?}");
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
        let style = |markup: &str| spans(markup).remove(0).style;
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
        assert_eq!(style("<span foreground=\"blue\">x</span>").color, None);
        assert_eq!(style("<u>x</u>"), Style::default());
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
            };
            assert_eq!(
                line(text, &base, 0.0, 16.0).width,
                face.width(text, 8.0, 0.0, 16.0),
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
}
