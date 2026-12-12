//! Glyph outlines for SVG and PNG graphs.
//!
//! RRDtool's outlines come from the host's font files and rasterizer
//! (graph-svg.md SV-43); the comparison masks them (SV-60). Glyphs are
//! drawn unhinted from the host's default face when Rondi found it
//! ([`rondi::font`]). A character that face cannot draw, or every
//! character when there is no face, is drawn from the built-in 8×8 bitmap
//! face, scaled to the glyph's advance and line height, each run of set
//! pixels a rectangle. A blank glyph has an empty outline.

use super::graph_raster::PathOp;
use super::graph_svg::{Font, number, snap};
use rondi::font::Segment;
use std::fmt::Write as _;

/// The bitmap of `ch`, or of `?` when the face lacks it.
fn bitmap(ch: char) -> [u8; 8] {
    use font8x8::{BASIC_FONTS, BLOCK_FONTS, BOX_FONTS, GREEK_FONTS, LATIN_FONTS, UnicodeFonts};
    BASIC_FONTS
        .get(ch)
        .or_else(|| LATIN_FONTS.get(ch))
        .or_else(|| GREEK_FONTS.get(ch))
        .or_else(|| BOX_FONTS.get(ch))
        .or_else(|| BLOCK_FONTS.get(ch))
        .or_else(|| BASIC_FONTS.get('?'))
        .unwrap_or([0; 8])
}

/// The outline of `ch` in `font`, drawn from the face's glyph `id` when
/// shaping gave one, relative to its origin on the baseline, as SVG path
/// data; empty for a blank glyph.
pub(crate) fn outline(ch: char, id: Option<u32>, font: &Font) -> String {
    match face_segments(ch, id, font) {
        Some(segments) => face_outline(&segments, font),
        None => bitmap_svg(ch, font),
    }
}

/// The outline of `ch` as drawing steps relative to its origin on the
/// baseline, for the PNG renderer; a blank glyph has none. Points are
/// placed as the SVG outline places them.
pub(crate) fn path_ops(ch: char, id: Option<u32>, font: &Font) -> Vec<PathOp> {
    match face_segments(ch, id, font) {
        Some(segments) => face_ops(&segments, font),
        None => bitmap_rectangles(ch, font)
            .into_iter()
            .flat_map(|corners| {
                [
                    PathOp::Move(corners[0]),
                    PathOp::Line(corners[1]),
                    PathOp::Line(corners[2]),
                    PathOp::Line(corners[3]),
                    PathOp::Close,
                ]
            })
            .collect(),
    }
}

fn face_segments(ch: char, id: Option<u32>, font: &Font) -> Option<Vec<Segment>> {
    match id {
        Some(id) => font.face.glyph_outline(id, font.size),
        None => font.face.outline(ch, font.size),
    }
}

/// A point of the upright glyph, turned counter-clockwise about the origin
/// (y grows downwards) and placed on the 1/256 pixel grid as path points
/// are (SV-12).
fn turned(font: &Font) -> impl Fn(f64, f64) -> (f64, f64) {
    let (cos, sin) = font.orientation.turn();
    move |x, y| (snap(x * cos + y * sin, 1.0), snap(y * cos - x * sin, 1.0))
}

/// A face's outline as moves, lines and cubic curves (a quadratic one as
/// the same curve in cubic form: each control point two thirds of the way
/// from an end to the quadratic's control point).
fn face_ops(segments: &[Segment], font: &Font) -> Vec<PathOp> {
    let place = turned(font);
    let at = |(x, y): (f64, f64)| place(x, y);
    let mut current = (0.0, 0.0);
    let mut start = current;
    let mut ops = Vec::with_capacity(segments.len());
    for segment in segments {
        match *segment {
            Segment::MoveTo(x, y) => {
                ops.push(PathOp::Move(at((x, y))));
                (start, current) = ((x, y), (x, y));
            }
            Segment::LineTo(x, y) => {
                ops.push(PathOp::Line(at((x, y))));
                current = (x, y);
            }
            Segment::QuadTo(cx, cy, x, y) => {
                let (x0, y0) = current;
                let first = (x0 + 2.0 / 3.0 * (cx - x0), y0 + 2.0 / 3.0 * (cy - y0));
                let second = (x + 2.0 / 3.0 * (cx - x), y + 2.0 / 3.0 * (cy - y));
                ops.push(PathOp::Cubic(at(first), at(second), at((x, y))));
                current = (x, y);
            }
            Segment::CurveTo(cx0, cy0, cx1, cy1, x, y) => {
                ops.push(PathOp::Cubic(at((cx0, cy0)), at((cx1, cy1)), at((x, y))));
                current = (x, y);
            }
            Segment::Close => {
                ops.push(PathOp::Close);
                current = start;
            }
        }
    }
    ops
}

/// SVG path data for a face's outline, in the form the reference writes:
/// moves, lines and cubic curves, with a move back to a closed contour's
/// start unless another contour begins there.
fn face_outline(segments: &[Segment], font: &Font) -> String {
    let mut out = String::new();
    let point = |out: &mut String, command: &str, points: &[(f64, f64)]| {
        out.push_str(command);
        for &(x, y) in points {
            let _ = write!(out, " {} {}", number(x), number(y));
        }
        out.push(' ');
    };
    let mut start = (0.0, 0.0);
    // The point a closed contour returns to, written only if the path
    // continues from it rather than with a move of its own.
    let mut reopen = None;
    for op in face_ops(segments, font) {
        if !matches!(op, PathOp::Move(..))
            && let Some(at) = reopen.take()
        {
            point(&mut out, "M", &[at]);
        }
        match op {
            PathOp::Move(at) => {
                reopen = None;
                point(&mut out, "M", &[at]);
                start = at;
            }
            PathOp::Line(at) => point(&mut out, "L", &[at]),
            PathOp::Cubic(first, second, at) => point(&mut out, "C", &[first, second, at]),
            PathOp::Close => {
                out.push_str("Z ");
                reopen = Some(start);
            }
        }
    }
    if let Some(at) = reopen {
        point(&mut out, "M", &[at]);
    }
    out
}

/// The rectangles, as four corners each, of the runs of set pixels of the
/// bitmap of `ch` scaled to the glyph's advance and line height.
fn bitmap_rectangles(ch: char, font: &Font) -> Vec<[(f64, f64); 4]> {
    let rows = bitmap(ch);
    let advance = rondi::layout::advance(font.size);
    let ascent = rondi::layout::ascent(font.size);
    let height = rondi::layout::line_height(font.size);
    let (cell_width, cell_height) = (advance / 8.0, height / 8.0);
    let (cos, sin) = font.orientation.turn();
    // A point of the upright glyph, turned counter-clockwise about the
    // origin (y grows downwards).
    let place = |x: f64, y: f64| -> (f64, f64) { (x * cos + y * sin, y * cos - x * sin) };
    let mut rectangles = Vec::new();
    for (row, bits) in rows.iter().enumerate() {
        let mut column = 0;
        while column < 8 {
            if bits & (1 << column) == 0 {
                column += 1;
                continue;
            }
            let start = column;
            while column < 8 && bits & (1 << column) != 0 {
                column += 1;
            }
            let x0 = start as f64 * cell_width;
            let x1 = column as f64 * cell_width;
            let y0 = row as f64 * cell_height - ascent;
            let y1 = y0 + cell_height;
            rectangles.push([place(x0, y0), place(x1, y0), place(x1, y1), place(x0, y1)]);
        }
    }
    rectangles
}

fn bitmap_svg(ch: char, font: &Font) -> String {
    let mut out = String::new();
    for corners in bitmap_rectangles(ch, font) {
        let (first_x, first_y) = (number(corners[0].0), number(corners[0].1));
        let _ = write!(out, "M {first_x} {first_y} ");
        for (x, y) in &corners[1..] {
            let _ = write!(out, "L {} {} ", number(*x), number(*y));
        }
        let _ = write!(out, "Z M {first_x} {first_y} ");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::graph_svg::Orientation;
    use super::*;

    #[test]
    fn blank_glyphs_have_no_outline() {
        let font = Font {
            face: rondi::font::default_face().clone(),
            size: 8.0,
            orientation: Orientation::Upright,
        };
        assert!(outline(' ', None, &font).is_empty());
        assert!(outline('A', None, &font).starts_with("M "));
        // Markup characters are drawn, not written.
        assert!(!outline('<', None, &font).contains('<'));
    }

    #[test]
    fn face_outlines_move_back_only_after_the_last_contour() {
        let font = Font {
            face: rondi::font::Face::builtin(),
            size: 8.0,
            orientation: Orientation::Upright,
        };
        let square = |x: f64| {
            [
                Segment::MoveTo(x, 0.0),
                Segment::LineTo(x + 1.0, 0.0),
                Segment::QuadTo(x + 1.0, -1.0, x, -1.0),
                Segment::Close,
            ]
        };
        let segments: Vec<Segment> = square(0.0).into_iter().chain(square(3.0)).collect();
        assert_eq!(
            face_outline(&segments, &font),
            "M 0 0 L 1 0 C 1 -0.667969 0.667969 -1 0 -1 Z M 3 0 L 4 0 C 4 -0.667969 3.667969 -1 3 -1 Z M 3 0 "
        );
        let turned = Font {
            face: rondi::font::Face::builtin(),
            size: 8.0,
            orientation: Orientation::Up,
        };
        assert_eq!(
            face_outline(
                &[Segment::MoveTo(1.0, 0.0), Segment::LineTo(1.0, -2.0)],
                &turned
            ),
            "M 0 -1 L -2 -1 "
        );
    }
}
