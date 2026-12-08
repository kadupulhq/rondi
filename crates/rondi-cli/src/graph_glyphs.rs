//! Glyph outlines for SVG graphs, drawn from the built-in 8×8 bitmap face.
//!
//! RRDtool's outlines come from the host's font files and rasterizer
//! (graph-svg.md SV-43); the comparison masks them (SV-60). Until Rondi
//! reads font files (docs/plans/graph-rendering.md phase 4) every glyph is
//! drawn from the bitmap face the PNG renderer uses, scaled to the glyph's
//! advance and line height, each run of set pixels a rectangle. A blank
//! glyph has an empty outline.

use super::graph_svg::{Font, number};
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

/// The outline of `ch` in `font`, relative to its origin on the baseline,
/// as SVG path data; empty for a blank glyph.
pub(crate) fn outline(ch: char, font: Font) -> String {
    let rows = bitmap(ch);
    let advance = rondi::layout::advance(font.size);
    let ascent = rondi::layout::ascent(font.size);
    let height = rondi::layout::line_height(font.size);
    let (cell_width, cell_height) = (advance / 8.0, height / 8.0);
    let (cos, sin) = font.orientation.turn();
    // A point of the upright glyph, turned counter-clockwise about the
    // origin (y grows downwards).
    let place = |x: f64, y: f64| -> (f64, f64) { (x * cos + y * sin, y * cos - x * sin) };
    let mut out = String::new();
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
            let corners = [place(x0, y0), place(x1, y0), place(x1, y1), place(x0, y1)];
            let (first_x, first_y) = (number(corners[0].0), number(corners[0].1));
            let _ = write!(out, "M {first_x} {first_y} ");
            for (x, y) in &corners[1..] {
                let _ = write!(out, "L {} {} ", number(*x), number(*y));
            }
            let _ = write!(out, "Z M {first_x} {first_y} ");
        }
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
            size: 8.0,
            orientation: Orientation::Upright,
        };
        assert!(outline(' ', font).is_empty());
        assert!(outline('A', font).starts_with("M "));
        // Markup characters are drawn, not written.
        assert!(!outline('<', font).contains('<'));
    }
}
