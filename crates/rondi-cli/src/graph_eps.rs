//! The Encapsulated PostScript writer of `graph --imgformat EPS`.
//!
//! Written from `docs/compatibility/graph-pdf.md` (PD-50 to PD-56, PD-64,
//! maintainer decisions D1 to D6) and the PostScript Language Reference
//! (third edition) and DSC 3.0 conventions. Opaque shapes, axial shadings
//! and text runs are emitted as vector PostScript with Type 3 fonts;
//! translucent regions are cut into horizontal bands and rasterized at
//! 300 pixels per inch over an opaque white page using [`Canvas`].
#![forbid(unsafe_code)]

use super::graph_glyphs::{self, Type3Glyph, type3_glyph};
use super::graph_pdf::{DrawItem, TextRun, collect_draw_items, pdf_num, write_text_run};
use super::graph_raster::{
    Canvas, Contour, PathOp, Point, Rect as RasterRect, Source, Stroke, flatten,
};
use super::graph_svg::{
    Cap, Clipping, Font, Item, Join, Orientation, Rect, Rgba, Scene, Segment, box_path, decide,
    snap,
};
use rondi::font::{Face, PIXELS_PER_POINT};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

const IMAGE_DPI: f64 = 300.0;
const POINTS_PER_INCH: f64 = 72.0;
const DPI_SCALE: f64 = IMAGE_DPI / POINTS_PER_INCH;
const MAX_IMAGE_SIDE: u32 = 32767;
const MITER_LIMIT: f64 = 10.0;
const BOX_MITER_LIMIT: f64 = 2.0;

#[derive(Debug)]
pub(crate) enum EpsError {
    /// A translucent band rectangle exceeds 32767 samples on a side (PD-56).
    TooBig,
    /// Allocation failure while creating a band canvas.
    Canvas(&'static str),
}

type GlyphKey = (Face, char, Option<u32>);
type BandGlyphKey = ((Face, u64, Orientation), char, Option<u32>);

#[allow(clippy::mutable_key_type)] // Face hashes by immutable Arc identity.
struct EpsFont {
    glyphs: Vec<(char, Type3Glyph)>,
    used_chars: HashSet<char>,
    lookup: HashMap<GlyphKey, u8>,
}

impl EpsFont {
    #[allow(clippy::mutable_key_type)]
    fn new() -> Self {
        Self {
            glyphs: Vec::new(),
            used_chars: HashSet::new(),
            lookup: HashMap::new(),
        }
    }
}

#[derive(Default)]
struct EpsFontBank {
    fonts: Vec<EpsFont>,
}

impl EpsFontBank {
    #[allow(clippy::mutable_key_type)]
    fn encode(&mut self, face: &Face, ch: char, id: Option<u32>) -> (usize, u8, f64) {
        let key: GlyphKey = (face.clone(), ch, id);
        for (font_idx, font) in self.fonts.iter().enumerate() {
            if let Some(&code) = font.lookup.get(&key) {
                let adv = font.glyphs[usize::from(code)].1.advance;
                return (font_idx, code, adv);
            }
        }
        let glyph = type3_glyph(ch, id, face);
        let adv = glyph.advance;
        let target_idx = self
            .fonts
            .iter()
            .position(|f| f.glyphs.len() < 256 && !f.used_chars.contains(&ch))
            .unwrap_or_else(|| {
                self.fonts.push(EpsFont::new());
                self.fonts.len() - 1
            });
        let font = &mut self.fonts[target_idx];
        let code = font.glyphs.len() as u8;
        font.glyphs.push((ch, glyph));
        font.used_chars.insert(ch);
        font.lookup.insert(key, code);
        (target_idx, code, adv)
    }
}

#[derive(Clone, Copy, Default)]
struct PsState {
    rgb: Option<[u64; 3]>,
    line_width: Option<u64>,
    cap: Option<u8>,
    join: Option<u8>,
    miter: Option<u64>,
}

/// Writes the EPS document for `scene`, stamping `%%CreationDate` with
/// `creation_date` (formatted in local `asctime` form, PD-50, D4).
pub(crate) fn write_document(scene: &Scene, creation_date: &str) -> Result<Vec<u8>, EpsError> {
    let zoom = scene.zoom;
    let (width, height) = (scene.width * zoom, scene.height * zoom);
    let clip_rect = Rect {
        x0: scene.clip.0 * zoom,
        y0: scene.clip.1 * zoom,
        x1: scene.clip.2 * zoom,
        y1: scene.clip.3 * zoom,
    };
    let image = Rect {
        x0: 0.0,
        y0: 0.0,
        x1: width.ceil(),
        y1: height.ceil(),
    };

    let mut draw_items = collect_draw_items(scene);
    // PD-54: a translucent background covering the whole page, drawn first,
    // is blended over white and painted as an opaque vector fill instead of
    // triggering a full-page fallback image.
    if let Some(DrawItem::Paint(back)) = draw_items.first_mut()
        && back.alpha < 1.0
    {
        let a = back.alpha.clamp(0.0, 1.0);
        let over_white = |c: f64| c * a + (1.0 - a);
        *back = Rgba::new(
            over_white(back.red),
            over_white(back.green),
            over_white(back.blue),
            1.0,
        );
    }

    let mut translucent_boxes: Vec<[i64; 4]> = Vec::new();
    let mut absorbed = vec![false; draw_items.len()];
    let mut has_opaque_gradients = false;
    for (idx, item) in draw_items.iter().enumerate() {
        match item {
            DrawItem::Paint(color) => {
                if color.alpha < 1.0 {
                    let w = width.ceil() as i64;
                    let h = height.ceil() as i64;
                    if w > 0 && h > 0 {
                        translucent_boxes.push([0, 0, w, h]);
                    }
                }
            }
            DrawItem::Fill { path, color, clip } => {
                let clipping = decide(*clip, path, 0.0, zoom, clip_rect, image);
                if color.alpha < 1.0 {
                    if let Some(b) = shape_translucent_box(path, None, zoom, clipping) {
                        translucent_boxes.push(b);
                    }
                } else if !translucent_boxes.is_empty()
                    && let Some(b) = shape_translucent_box(path, None, zoom, clipping)
                    && box_covered(b, &translucent_boxes)
                {
                    absorbed[idx] = true;
                }
            }
            DrawItem::Gradient {
                path,
                start,
                end,
                clip,
                ..
            } => {
                let clipping = decide(*clip, path, 0.0, zoom, clip_rect, image);
                if start.alpha < 1.0 || end.alpha < 1.0 {
                    if let Some(b) = shape_translucent_box(path, None, zoom, clipping) {
                        translucent_boxes.push(b);
                    }
                } else if !translucent_boxes.is_empty()
                    && let Some(b) = shape_translucent_box(path, None, zoom, clipping)
                    && box_covered(b, &translucent_boxes)
                {
                    absorbed[idx] = true;
                } else {
                    has_opaque_gradients = true;
                }
            }
            DrawItem::Stroke { path, pen, clip } => {
                let clipping = decide(*clip, path, pen.width / 2.0, zoom, clip_rect, image);
                if pen.color.alpha < 1.0 {
                    if let Some(b) = shape_translucent_box(
                        path,
                        Some((pen.width * zoom, pen.cap)),
                        zoom,
                        clipping,
                    ) {
                        translucent_boxes.push(b);
                    }
                } else if !translucent_boxes.is_empty()
                    && let Some(b) = shape_translucent_box(
                        path,
                        Some((pen.width * zoom, pen.cap)),
                        zoom,
                        clipping,
                    )
                    && box_covered(b, &translucent_boxes)
                {
                    absorbed[idx] = true;
                }
            }
            DrawItem::Boxed { .. } => {}
            DrawItem::Text(run) => {
                if run.color.alpha < 1.0
                    && let Some(b) = text_translucent_box(run, (width.ceil(), height.ceil()))
                {
                    translucent_boxes.push(b);
                } else if run.color.alpha >= 1.0
                    && !translucent_boxes.is_empty()
                    && let Some(b) = text_translucent_box(run, (width.ceil(), height.ceil()))
                    && box_covered(b, &translucent_boxes)
                {
                    absorbed[idx] = true;
                }
            }
        }
    }

    let bands = horizontal_bands(&translucent_boxes);
    let mut band_specs: Vec<([i64; 4], u32, u32)> = Vec::with_capacity(bands.len());
    for band in bands {
        let w_pt = band[0].abs_diff(band[2]) as f64;
        let h_pt = band[1].abs_diff(band[3]) as f64;
        let pw = (w_pt * DPI_SCALE).ceil();
        let ph = (h_pt * DPI_SCALE).ceil();
        if !pw.is_finite()
            || !ph.is_finite()
            || pw > f64::from(MAX_IMAGE_SIDE)
            || ph > f64::from(MAX_IMAGE_SIDE)
        {
            return Err(EpsError::TooBig);
        }
        let (pw, ph) = (pw as u32, ph as u32);
        if pw > 0 && ph > 0 {
            band_specs.push((band, pw, ph));
        }
    }

    let bbox_w = width.ceil() as i64;
    let bbox_h = height.ceil() as i64;
    let mut fonts = EpsFontBank::default();
    let mut page = String::with_capacity(4096);
    // Compatibility: EPS page coordinates flip around the integer BoundingBox
    // ceiling `bbox_h` (`read_eps` measures y down from BoundingBox[3]).
    // Provenance: black-box; docs/compatibility/graph-pdf.md PD-51.
    let _ = writeln!(page, "gsave\n[1 0 0 -1 0 {bbox_h}] concat");

    let mut active_clip: Option<Rect> = None;
    let mut state = PsState::default();
    let mut saved_before_clip = state;

    let close_clip =
        |buf: &mut String, clip: &mut Option<Rect>, st: &mut PsState, saved: PsState| {
            if clip.take().is_some() {
                buf.push_str("grestore\n");
                *st = saved;
            }
        };

    let ensure_clip = |buf: &mut String,
                       clipping: Clipping,
                       clip: &mut Option<Rect>,
                       st: &mut PsState,
                       saved: &mut PsState|
     -> bool {
        match clipping {
            Clipping::Hidden => false,
            Clipping::Whole => {
                if clip.take().is_some() {
                    buf.push_str("grestore\n");
                    *st = *saved;
                }
                true
            }
            Clipping::Within(rect) => {
                if *clip != Some(rect) {
                    if clip.take().is_some() {
                        buf.push_str("grestore\n");
                        *st = *saved;
                    }
                    *saved = *st;
                    let _ = writeln!(
                        buf,
                        "gsave\n{} {} {} {} rectclip",
                        pdf_num(rect.x0),
                        pdf_num(rect.y0),
                        pdf_num(rect.x1 - rect.x0),
                        pdf_num(rect.y1 - rect.y0)
                    );
                    *clip = Some(rect);
                }
                true
            }
        }
    };

    for (idx, item) in draw_items.iter().enumerate() {
        if absorbed[idx] {
            continue;
        }
        match item {
            DrawItem::Paint(paint) => {
                if paint.alpha < 1.0 {
                    continue;
                }
                close_clip(&mut page, &mut active_clip, &mut state, saved_before_clip);
                set_rgb(&mut page, *paint, &mut state);
                let _ = writeln!(page, "0 0 {} {} rectfill", pdf_num(width), pdf_num(height));
            }
            DrawItem::Fill { path, color, clip } => {
                if color.alpha < 1.0 {
                    continue;
                }
                let clipping = decide(*clip, path, 0.0, zoom, clip_rect, image);
                if !ensure_clip(
                    &mut page,
                    clipping,
                    &mut active_clip,
                    &mut state,
                    &mut saved_before_clip,
                ) {
                    continue;
                }
                set_rgb(&mut page, *color, &mut state);
                write_ps_path(&mut page, path, zoom);
                page.push_str("fill\n");
            }
            DrawItem::Gradient {
                path,
                from,
                to,
                start,
                end,
                clip,
            } => {
                if start.alpha < 1.0 || end.alpha < 1.0 {
                    continue;
                }
                let clipping = decide(*clip, path, 0.0, zoom, clip_rect, image);
                if !ensure_clip(
                    &mut page,
                    clipping,
                    &mut active_clip,
                    &mut state,
                    &mut saved_before_clip,
                ) {
                    continue;
                }
                page.push_str("gsave\n");
                write_ps_path(&mut page, path, zoom);
                page.push_str("clip newpath\n");
                let _ = writeln!(
                    page,
                    "<< /ShadingType 2 /ColorSpace /DeviceRGB \
                     /Coords [ {} {} {} {} ] /Extend [ true true ] \
                     /Function << /FunctionType 2 /Domain [ 0 1 ] \
                     /C0 [ {} {} {} ] /C1 [ {} {} {} ] /N 1 >> >> shfill\ngrestore",
                    pdf_num(from.0 * zoom),
                    pdf_num(from.1 * zoom),
                    pdf_num(to.0 * zoom),
                    pdf_num(to.1 * zoom),
                    pdf_num(start.red),
                    pdf_num(start.green),
                    pdf_num(start.blue),
                    pdf_num(end.red),
                    pdf_num(end.green),
                    pdf_num(end.blue),
                );
            }
            DrawItem::Stroke { path, pen, clip } => {
                if pen.color.alpha < 1.0 {
                    continue;
                }
                let clipping = decide(*clip, path, pen.width / 2.0, zoom, clip_rect, image);
                if !ensure_clip(
                    &mut page,
                    clipping,
                    &mut active_clip,
                    &mut state,
                    &mut saved_before_clip,
                ) {
                    continue;
                }
                set_rgb(&mut page, pen.color, &mut state);
                set_ps_stroke(
                    &mut page,
                    pen.width * zoom,
                    pen.cap,
                    pen.join,
                    MITER_LIMIT,
                    &pen.dashes,
                    pen.dash_offset,
                    zoom,
                    &mut state,
                );
                write_ps_path(&mut page, path, zoom);
                page.push_str("stroke\n");
            }
            DrawItem::Boxed {
                origin,
                rect,
                width: stroke_width,
            } => {
                close_clip(&mut page, &mut active_clip, &mut state, saved_before_clip);
                set_rgb(&mut page, Rgba::new(0.0, 0.0, 0.0, 1.0), &mut state);
                set_ps_stroke(
                    &mut page,
                    *stroke_width,
                    Cap::Butt,
                    Join::Miter,
                    BOX_MITER_LIMIT,
                    &[],
                    0.0,
                    1.0,
                    &mut state,
                );
                let path = box_path(
                    origin.0 + rect.0,
                    origin.1 + rect.1,
                    origin.0 + rect.2,
                    origin.1 + rect.3,
                );
                write_ps_path(&mut page, &path, 1.0);
                page.push_str("stroke\n");
            }
            DrawItem::Text(run) => {
                if run.color.alpha < 1.0 {
                    continue;
                }
                close_clip(&mut page, &mut active_clip, &mut state, saved_before_clip);
                set_rgb(&mut page, run.color, &mut state);
                write_text_run(&mut page, run, &mut |face, ch, id| {
                    fonts.encode(face, ch, id)
                });
            }
        }
    }
    close_clip(&mut page, &mut active_clip, &mut state, saved_before_clip);

    if !band_specs.is_empty() {
        let prepared = PreparedScene::new(scene);
        for &(band, pw, ph) in &band_specs {
            let canvas = prepared
                .render_band(band, pw, ph)
                .map_err(EpsError::Canvas)?;
            write_band_image(&mut page, band, pw, ph, &canvas);
        }
    }
    page.push_str("grestore\nshowpage\n");

    let level = if !band_specs.is_empty() || has_opaque_gradients {
        3
    } else {
        2
    };
    let mm_w = (width * 25.4 / POINTS_PER_INCH).round() as i64;
    let mm_h = (height * 25.4 / POINTS_PER_INCH).round() as i64;
    let media_w = (width + 0.5).floor() as i64;
    let media_h = (height + 0.5).floor() as i64;

    let mut out = String::with_capacity(page.len() + 4096);
    let _ = writeln!(out, "%!PS-Adobe-3.0");
    let _ = writeln!(out, "%%Creator: rondi {}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(out, "%%CreationDate: {creation_date}");
    let _ = writeln!(out, "%%Pages: 1");
    let _ = writeln!(out, "%%DocumentData: Clean7Bit");
    let _ = writeln!(out, "%%LanguageLevel: {level}");
    let _ = writeln!(
        out,
        "%%DocumentMedia: {mm_w}x{mm_h}mm {media_w} {media_h} 0 () ()"
    );
    let _ = writeln!(out, "%%BoundingBox: 0 0 {bbox_w} {bbox_h}");
    out.push_str("%%EndComments\n%%BeginProlog\n");
    if !fonts.fonts.is_empty() {
        out.push_str(
            "/BT { /_ua 1 def /_ub 0 def /_uc 0 def /_ud -1 def } bind def\n\
             /ET { } bind def\n\
             /Tf { /_fs exch def /_fn exch def _fn findfont _ua _fs mul _ub _fs mul _uc _fs mul _ud _fs mul 0 0 6 array astore makefont setfont } bind def\n\
             /Tm { moveto /_ud exch def /_uc exch def /_ub exch def /_ua exch def _fn findfont _ua _fs mul _ub _fs mul _uc _fs mul _ud _fs mul 0 0 6 array astore makefont setfont } bind def\n\
             /TJ { { dup type /stringtype eq { show } { -1000 div _fs mul dup _ua mul exch _ub mul rmoveto } ifelse } forall } bind def\n",
        );
    }
    out.push_str("%%EndProlog\n%%BeginSetup\n");
    for (f_idx, font) in fonts.fonts.iter().enumerate() {
        write_ps_type3_font(&mut out, f_idx, font);
    }
    let _ = writeln!(
        out,
        "%%EndSetup\n\
         %%Page: 1 1\n\
         %%BeginPageSetup\n\
         %%PageMedia: {mm_w}x{mm_h}mm\n\
         %%PageBoundingBox: 0 0 {bbox_w} {bbox_h}\n\
         %%EndPageSetup"
    );
    out.push_str(&page);
    out.push_str("%%Trailer\n%%EOF\n");
    Ok(out.into_bytes())
}

fn shape_translucent_box(
    path: &[Segment],
    stroke: Option<(f64, Cap)>,
    zoom: f64,
    clipping: Clipping,
) -> Option<[i64; 4]> {
    let active_clip = match clipping {
        Clipping::Hidden => return None,
        Clipping::Whole => None,
        Clipping::Within(rect) => Some(rect),
    };
    let mut pts = Vec::with_capacity(path.len());
    for seg in path {
        if let Segment::Move(x, y) | Segment::Line(x, y) = *seg {
            pts.push((snap(x * zoom, 1.0), snap(y * zoom, 1.0)));
        }
    }
    let &(first_x, first_y) = pts.first()?;
    let (mut x0, mut y0, mut x1, mut y1) = (first_x, first_y, first_x, first_y);
    for &(px, py) in &pts[1..] {
        x0 = x0.min(px);
        y0 = y0.min(py);
        x1 = x1.max(px);
        y1 = y1.max(py);
    }
    if let Some((width, cap)) = stroke {
        // Compatibility: hairline strokes thinner than 1 unzoomed pixel still
        // span a 1-pixel (zoomed) fallback box across the stroke (`eps-doc-001`,
        // `eps-size-017`).
        // Provenance: black-box compatibility test.
        let half = (width / 2.0).max(0.499 * zoom);
        let (mut gx, mut gy) = (half, half);
        if cap == Cap::Butt && pts.len() == 2 {
            if pts[0].1 == pts[1].1 {
                gx = 0.0;
            } else if pts[0].0 == pts[1].0 {
                gy = 0.0;
            }
        }
        x0 -= gx;
        y0 -= gy;
        x1 += gx;
        y1 += gy;
    }
    if let Some(c) = active_clip {
        x0 = x0.max(c.x0);
        y0 = y0.max(c.y0);
        x1 = x1.min(c.x1);
        y1 = y1.min(c.y1);
        if x0 > x1 || y0 > y1 {
            return None;
        }
    }
    if ![x0, y0, x1, y1].iter().all(|v| v.is_finite()) {
        return None;
    }
    let grown = [
        x0.floor() as i64,
        y0.floor() as i64,
        x1.ceil() as i64,
        y1.ceil() as i64,
    ];
    (grown[0] < grown[2] && grown[1] < grown[3]).then_some(grown)
}

fn text_translucent_box(run: &TextRun, (page_w, page_h): (f64, f64)) -> Option<[i64; 4]> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut see = |(x, y): (f64, f64)| {
        if x.is_finite() && y.is_finite() {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    };
    let font_size = run.em_size / PIXELS_PER_POINT;
    for g in &run.glyphs {
        let font = Font {
            face: g.face.clone(),
            size: font_size,
            orientation: run.orientation,
        };
        for op in graph_glyphs::path_ops(g.ch, g.id, &font) {
            match op {
                PathOp::Move((dx, dy)) | PathOp::Line((dx, dy)) => see((g.x + dx, g.y + dy)),
                PathOp::Cubic((x1, y1), (x2, y2), (x3, y3)) => {
                    see((g.x + x1, g.y + y1));
                    see((g.x + x2, g.y + y2));
                    see((g.x + x3, g.y + y3));
                }
                PathOp::Close => {}
            }
        }
    }
    if !min_x.is_finite() {
        return None;
    }
    let grown = [
        min_x.floor().max(0.0) as i64,
        min_y.floor().max(0.0) as i64,
        max_x.ceil().min(page_w) as i64,
        max_y.ceil().min(page_h) as i64,
    ];
    (grown[0] < grown[2] && grown[1] < grown[3]).then_some(grown)
}

/// Decomposes the union of integer-coordinate rectangles into horizontal
/// bands (PD-54 step 2).
fn horizontal_bands(rectangles: &[[i64; 4]]) -> Vec<[i64; 4]> {
    if rectangles.is_empty() {
        return Vec::new();
    }
    let mut y_edges = BTreeSet::new();
    for r in rectangles {
        if r[0] < r[2] && r[1] < r[3] {
            y_edges.insert(r[1]);
            y_edges.insert(r[3]);
        }
    }
    let edges: Vec<i64> = y_edges.into_iter().collect();
    let mut rows: Vec<(i64, i64, Vec<[i64; 2]>)> = Vec::new();
    for pair in edges.windows(2) {
        let (top, bottom) = (pair[0], pair[1]);
        let mut intervals: Vec<[i64; 2]> = rectangles
            .iter()
            .filter(|r| r[0] < r[2] && r[1] <= top && r[3] >= bottom)
            .map(|r| [r[0], r[2]])
            .collect();
        if intervals.is_empty() {
            continue;
        }
        intervals.sort_unstable();
        let mut spans: Vec<[i64; 2]> = Vec::with_capacity(intervals.len());
        for [left, right] in intervals {
            if let Some(last) = spans.last_mut()
                && left <= last[1]
            {
                last[1] = last[1].max(right);
            } else {
                spans.push([left, right]);
            }
        }
        if let Some(prev) = rows.last_mut()
            && prev.1 == top
            && prev.2 == spans
        {
            prev.1 = bottom;
        } else {
            rows.push((top, bottom, spans));
        }
    }
    let mut out = Vec::new();
    for (top, bottom, spans) in rows {
        for [left, right] in spans {
            out.push([left, top, right, bottom]);
        }
    }
    out
}

/// Whether `target` is completely covered by the union of `boxes` (`eps-draw-007`).
fn box_covered(target: [i64; 4], boxes: &[[i64; 4]]) -> bool {
    if target[0] >= target[2] || target[1] >= target[3] {
        return true;
    }
    let clipped: Vec<[i64; 4]> = boxes
        .iter()
        .filter_map(|b| {
            let c = [
                b[0].max(target[0]),
                b[1].max(target[1]),
                b[2].min(target[2]),
                b[3].min(target[3]),
            ];
            (c[0] < c[2] && c[1] < c[3]).then_some(c)
        })
        .collect();
    if clipped.is_empty() {
        return false;
    }
    let parts = horizontal_bands(&clipped);
    let rect_area =
        |r: &[i64; 4]| u128::from(r[0].abs_diff(r[2])) * u128::from(r[1].abs_diff(r[3]));
    let area = parts
        .iter()
        .map(rect_area)
        .fold(0_u128, u128::saturating_add);
    area >= rect_area(&target)
}

fn set_rgb(buf: &mut String, color: Rgba, state: &mut PsState) {
    let key = [
        color.red.to_bits(),
        color.green.to_bits(),
        color.blue.to_bits(),
    ];
    if state.rgb == Some(key) {
        return;
    }
    let _ = writeln!(
        buf,
        "{} {} {} setrgbcolor",
        pdf_num(color.red),
        pdf_num(color.green),
        pdf_num(color.blue)
    );
    state.rgb = Some(key);
}

#[allow(clippy::too_many_arguments)]
fn set_ps_stroke(
    buf: &mut String,
    width: f64,
    cap: Cap,
    join: Join,
    miter: f64,
    dashes: &[f64],
    dash_offset: f64,
    zoom: f64,
    state: &mut PsState,
) {
    if state.line_width != Some(width.to_bits()) {
        let _ = writeln!(buf, "{} setlinewidth", pdf_num(width));
        state.line_width = Some(width.to_bits());
    }
    let cap_code = match cap {
        Cap::Butt => 0,
        Cap::Round => 1,
    };
    if state.cap != Some(cap_code) {
        let _ = writeln!(buf, "{cap_code} setlinecap");
        state.cap = Some(cap_code);
    }
    let join_code = match join {
        Join::Miter => 0,
        Join::Round => 1,
    };
    if state.join != Some(join_code) {
        let _ = writeln!(buf, "{join_code} setlinejoin");
        state.join = Some(join_code);
    }
    if state.miter != Some(miter.to_bits()) {
        let _ = writeln!(buf, "{} setmiterlimit", pdf_num(miter));
        state.miter = Some(miter.to_bits());
    }
    if dashes.is_empty() {
        buf.push_str("[] 0 setdash\n");
    } else {
        buf.push('[');
        for (idx, &len) in dashes.iter().enumerate() {
            if idx > 0 {
                buf.push(' ');
            }
            buf.push_str(&pdf_num(len * zoom));
        }
        let _ = writeln!(buf, "] {} setdash", pdf_num(dash_offset * zoom));
    }
}

fn write_ps_path(buf: &mut String, path: &[Segment], zoom: f64) {
    let mut first = None;
    let mut closed = false;
    for segment in path {
        let pt = |x: f64, y: f64| (pdf_num(snap(x * zoom, 1.0)), pdf_num(snap(y * zoom, 1.0)));
        match *segment {
            Segment::Move(x, y) => {
                let (sx, sy) = pt(x, y);
                let _ = writeln!(buf, "{sx} {sy} moveto");
                first = Some((sx, sy));
                closed = false;
            }
            Segment::Line(x, y) => {
                if closed && let Some((fx, fy)) = &first {
                    let _ = writeln!(buf, "{fx} {fy} moveto");
                }
                closed = false;
                let (sx, sy) = pt(x, y);
                let _ = writeln!(buf, "{sx} {sy} lineto");
            }
            Segment::Close => {
                buf.push_str("closepath\n");
                closed = true;
            }
        }
    }
}

fn eps_glyph_name(ch: char) -> String {
    let cp = u32::from(ch);
    if cp <= 0xFFFF {
        format!("uni{cp:04X}")
    } else {
        format!("u{cp:X}")
    }
}

fn write_ps_type3_font(out: &mut String, font_idx: usize, font: &EpsFont) {
    let mut union_bbox: Option<[f64; 4]> = None;
    for (_, glyph) in &font.glyphs {
        if !glyph.ops.is_empty() {
            let b = glyph.bbox;
            union_bbox = Some(match union_bbox {
                None => b,
                Some(u) => [
                    u[0].min(b[0]),
                    u[1].min(b[1]),
                    u[2].max(b[2]),
                    u[3].max(b[3]),
                ],
            });
        }
    }
    let [bx0, by0, bx1, by1] = union_bbox.unwrap_or([0.0; 4]);
    let _ = writeln!(
        out,
        "%%BeginResource: font F{font_idx}\n\
         10 dict begin\n\
         /FontType 3 def\n\
         /FontName /F{font_idx} def\n\
         /FontMatrix [ 0.001 0 0 0.001 0 0 ] def\n\
         /FontBBox [ {} {} {} {} ] def\n\
         /Encoding 256 array def\n\
         0 1 255 {{ Encoding exch /.notdef put }} for",
        pdf_num(bx0),
        pdf_num(by0),
        pdf_num(bx1),
        pdf_num(by1)
    );
    for (code, &(ch, _)) in font.glyphs.iter().enumerate() {
        let _ = writeln!(out, "Encoding {code} /{} put", eps_glyph_name(ch));
    }
    let _ = writeln!(
        out,
        "/CharProcs {} dict dup begin\n\
         /.notdef {{ 0 0 setcharwidth }} bind def",
        font.glyphs.len() + 1
    );
    for &(ch, ref glyph) in &font.glyphs {
        let name = eps_glyph_name(ch);
        if glyph.ops.is_empty() {
            let _ = writeln!(
                out,
                "/{name} {{ {} 0 setcharwidth }} bind def",
                pdf_num(glyph.advance)
            );
        } else {
            let [gx0, gy0, gx1, gy1] = glyph.bbox;
            let _ = write!(
                out,
                "/{name} {{ {} 0 {} {} {} {} setcachedevice",
                pdf_num(glyph.advance),
                pdf_num(gx0),
                pdf_num(gy0),
                pdf_num(gx1),
                pdf_num(gy1)
            );
            for op in &glyph.ops {
                match *op {
                    PathOp::Move((x, y)) => {
                        let _ = write!(out, " {} {} moveto", pdf_num(x), pdf_num(y));
                    }
                    PathOp::Line((x, y)) => {
                        let _ = write!(out, " {} {} lineto", pdf_num(x), pdf_num(y));
                    }
                    PathOp::Cubic((x1, y1), (x2, y2), (x, y)) => {
                        let _ = write!(
                            out,
                            " {} {} {} {} {} {} curveto",
                            pdf_num(x1),
                            pdf_num(y1),
                            pdf_num(x2),
                            pdf_num(y2),
                            pdf_num(x),
                            pdf_num(y)
                        );
                    }
                    PathOp::Close => out.push_str(" closepath"),
                }
            }
            out.push_str(" fill } bind def\n");
        }
    }
    let _ = writeln!(
        out,
        "end def\n\
         /BuildGlyph {{ exch begin CharProcs exch get exec end }} bind def\n\
         /BuildChar {{ 1 index /Encoding get exch get 1 index /BuildGlyph get exec }} bind def\n\
         currentdict end\n\
         /F{font_idx} exch definefont pop\n\
         %%EndResource"
    );
}

fn write_band_image(out: &mut String, band: [i64; 4], pw: u32, ph: u32, canvas: &Canvas) {
    let (x0, y0) = (band[0], band[1]);
    let (w_pt, h_pt) = (band[0].abs_diff(band[2]), band[1].abs_diff(band[3]));
    let bw = f64::from(pw) * (POINTS_PER_INCH / IMAGE_DPI);
    let bh = f64::from(ph) * (POINTS_PER_INCH / IMAGE_DPI);
    let _ = writeln!(
        out,
        "% Fallback Image: x={x0} y={y0} w={w_pt} h={h_pt} res=300ppi\n\
         gsave\n\
         {x0} {y0} translate\n\
         {} {} scale\n\
         /DeviceRGB setcolorspace\n\
         /_ds currentfile /ASCIIHexDecode filter def\n\
         << /ImageType 1 /Width {pw} /Height {ph} /BitsPerComponent 8 \
         /Decode [ 0 1 0 1 0 1 ] /ImageMatrix [ {pw} 0 0 {ph} 0 0 ] \
         /DataSource _ds >> image",
        pdf_num(bw),
        pdf_num(bh)
    );
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut col = 0_usize;
    for y in 0..canvas.height() {
        let row = canvas.row(y);
        for px in row.as_chunks::<4>().0 {
            for &ch in &px[..3] {
                out.push(char::from(HEX[usize::from(ch >> 4)]));
                out.push(char::from(HEX[usize::from(ch & 0x0f)]));
                col += 2;
                if col >= 72 {
                    out.push('\n');
                    col = 0;
                }
            }
        }
    }
    out.push_str(">\ngrestore\n");
}

/// Pre-indexed scene items with output-point bounding boxes so each 300-ppi
/// band rasterizes only the items overlapping that band.
struct PreparedScene<'a> {
    scene: &'a Scene,
    bounds: Vec<Option<Rect>>,
}

impl<'a> PreparedScene<'a> {
    fn new(scene: &'a Scene) -> Self {
        let zoom = scene.zoom;
        let page = Rect {
            x0: 0.0,
            y0: 0.0,
            x1: (scene.width * zoom).ceil(),
            y1: (scene.height * zoom).ceil(),
        };
        let clip_rect = Rect {
            x0: scene.clip.0 * zoom,
            y0: scene.clip.1 * zoom,
            x1: scene.clip.2 * zoom,
            y1: scene.clip.3 * zoom,
        };
        let bounds = scene
            .items
            .iter()
            .map(|item| item_bounds(item, zoom, clip_rect, page))
            .collect();
        Self { scene, bounds }
    }

    fn render_band(&self, band: [i64; 4], pw: u32, ph: u32) -> Result<Canvas, &'static str> {
        let mut canvas = Canvas::new(pw, ph)?;
        // EPS paper is opaque white underneath all scene paints.
        canvas.paint(Rgba::new(1.0, 1.0, 1.0, 1.0));
        let origin = (band[0] as f64, band[1] as f64);
        let band_rect = Rect {
            x0: origin.0,
            y0: origin.1,
            x1: origin.0 + f64::from(pw) / DPI_SCALE,
            y1: origin.1 + f64::from(ph) / DPI_SCALE,
        };
        let zoom = self.scene.zoom;
        let clip = RasterRect {
            x0: (self.scene.clip.0 * zoom - origin.0) * DPI_SCALE,
            y0: (self.scene.clip.1 * zoom - origin.1) * DPI_SCALE,
            x1: (self.scene.clip.2 * zoom - origin.0) * DPI_SCALE,
            y1: (self.scene.clip.3 * zoom - origin.1) * DPI_SCALE,
        };
        #[allow(clippy::mutable_key_type)]
        let mut glyph_cache: HashMap<BandGlyphKey, Vec<Contour>> = HashMap::new();
        for (item, maybe_box) in self.scene.items.iter().zip(&self.bounds) {
            let Some(item_box) = maybe_box else {
                continue;
            };
            if item_box.intersect(band_rect).is_empty() {
                continue;
            }
            draw_band_item(&mut canvas, item, zoom, origin, clip, &mut glyph_cache);
        }
        Ok(canvas)
    }
}

fn item_bounds(item: &Item, zoom: f64, clip_rect: Rect, page: Rect) -> Option<Rect> {
    match item {
        Item::Paint(c) => (!c.invisible()).then_some(page),
        Item::Fill { path, color, clip } => {
            if color.invisible() {
                return None;
            }
            let b = path_extent(path, 0.0, zoom)?;
            Some(if *clip { b.intersect(clip_rect) } else { b })
        }
        Item::Gradient {
            path,
            start,
            end,
            clip,
            ..
        } => {
            if start.invisible() && end.invisible() {
                return None;
            }
            let b = path_extent(path, 0.0, zoom)?;
            Some(if *clip { b.intersect(clip_rect) } else { b })
        }
        Item::Stroke { path, pen, clip } => {
            if pen.color.invisible() {
                return None;
            }
            let b = path_extent(path, pen.width * zoom, zoom)?;
            Some(if *clip { b.intersect(clip_rect) } else { b })
        }
        Item::Boxed {
            origin,
            rect,
            width,
        } => Some(Rect {
            x0: origin.0 + rect.0 - width,
            y0: origin.1 + rect.1 - width,
            x1: origin.0 + rect.2 + width,
            y1: origin.1 + rect.3 + width,
        }),
        Item::Text {
            font,
            color,
            glyphs,
            ..
        } => {
            if color.invisible() || glyphs.is_empty() {
                return None;
            }
            let reach = font.size * PIXELS_PER_POINT * 2.0 + 4.0;
            let (mut x0, mut y0, mut x1, mut y1) = (
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            );
            for g in glyphs {
                x0 = x0.min(g.x - reach);
                y0 = y0.min(g.y - reach);
                x1 = x1.max(g.x + reach);
                y1 = y1.max(g.y + reach);
            }
            Some(Rect { x0, y0, x1, y1 })
        }
    }
}

fn path_extent(path: &[Segment], pad: f64, zoom: f64) -> Option<Rect> {
    let mut pts = path.iter().filter_map(|s| match *s {
        Segment::Move(x, y) | Segment::Line(x, y) => Some((x * zoom, y * zoom)),
        Segment::Close => None,
    });
    let (fx, fy) = pts.next()?;
    let (mut x0, mut y0, mut x1, mut y1) = (fx, fy, fx, fy);
    for (x, y) in pts {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    Some(Rect {
        x0: x0 - pad,
        y0: y0 - pad,
        x1: x1 + pad,
        y1: y1 + pad,
    })
}

#[allow(clippy::mutable_key_type)]
fn draw_band_item(
    canvas: &mut Canvas,
    item: &Item,
    zoom: f64,
    origin: (f64, f64),
    clip_rect: RasterRect,
    glyph_cache: &mut HashMap<BandGlyphKey, Vec<Contour>>,
) {
    let to_band = |(x, y): Point| ((x - origin.0) * DPI_SCALE, (y - origin.1) * DPI_SCALE);
    let band_ops = |path: &[Segment], scale: f64| -> Vec<PathOp> {
        path.iter()
            .map(|seg| match *seg {
                Segment::Move(x, y) => {
                    PathOp::Move(to_band((snap(x * scale, 1.0), snap(y * scale, 1.0))))
                }
                Segment::Line(x, y) => {
                    PathOp::Line(to_band((snap(x * scale, 1.0), snap(y * scale, 1.0))))
                }
                Segment::Close => PathOp::Close,
            })
            .collect()
    };

    match item {
        Item::Paint(color) => canvas.paint(*color),
        Item::Fill { path, color, clip } => {
            let contours = flatten(band_ops(path, zoom));
            canvas.fill(&contours, Source::Solid(*color), clip.then_some(clip_rect));
        }
        Item::Gradient {
            path,
            from,
            to,
            start,
            end,
            clip,
        } => {
            let contours = flatten(band_ops(path, zoom));
            let source = Source::Linear {
                from: to_band((from.0 * zoom, from.1 * zoom)),
                to: to_band((to.0 * zoom, to.1 * zoom)),
                start: *start,
                end: *end,
            };
            canvas.fill(&contours, source, clip.then_some(clip_rect));
        }
        Item::Stroke { path, pen, clip } => {
            let contours = flatten(band_ops(path, zoom));
            let style = Stroke {
                width: pen.width * zoom * DPI_SCALE,
                cap: pen.cap,
                join: pen.join,
                miter_limit: MITER_LIMIT,
                dashes: pen
                    .dashes
                    .iter()
                    .map(|len| len * zoom * DPI_SCALE)
                    .collect(),
                dash_offset: pen.dash_offset * zoom * DPI_SCALE,
            };
            canvas.stroke(&contours, &style, pen.color, clip.then_some(clip_rect));
        }
        Item::Boxed {
            origin: box_origin,
            rect,
            width,
        } => {
            let path = box_path(
                box_origin.0 + rect.0,
                box_origin.1 + rect.1,
                box_origin.0 + rect.2,
                box_origin.1 + rect.3,
            );
            let contours = flatten(band_ops(&path, 1.0));
            let style = Stroke {
                width: *width * DPI_SCALE,
                cap: Cap::Butt,
                join: Join::Miter,
                miter_limit: BOX_MITER_LIMIT,
                dashes: Vec::new(),
                dash_offset: 0.0,
            };
            canvas.stroke(&contours, &style, Rgba::new(0.0, 0.0, 0.0, 1.0), None);
        }
        Item::Text {
            font,
            color,
            glyphs,
            exact,
        } => {
            let place = |v: f64| {
                if font.orientation.snaps() && !*exact {
                    snap(v, 1.0)
                } else {
                    v
                }
            };
            for g in glyphs {
                let glyph_font = Font {
                    face: g.face.clone().unwrap_or_else(|| font.face.clone()),
                    size: font.size * DPI_SCALE,
                    orientation: font.orientation,
                };
                let key = (glyph_font.key(), g.ch, g.id);
                let outline = glyph_cache
                    .entry(key)
                    .or_insert_with(|| flatten(graph_glyphs::path_ops(g.ch, g.id, &glyph_font)));
                if outline.is_empty() {
                    continue;
                }
                let (bx, by) = to_band((place(g.x), place(g.y)));
                let shifted: Vec<Contour> = outline
                    .iter()
                    .map(|c| Contour {
                        points: c
                            .points
                            .iter()
                            .map(|&(dx, dy)| (bx + dx, by + dy))
                            .collect(),
                        closed: c.closed,
                    })
                    .collect();
                canvas.fill(&shifted, Source::Solid(*color), None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::graph_svg::{Glyph, Pen, segment};
    use super::*;

    #[test]
    fn opaque_and_gradient_eps_are_clean_7bit_and_select_language_level() {
        let font = Font {
            face: Face::builtin(),
            size: 8.0,
            orientation: Orientation::Upright,
        };
        let mut scene = Scene {
            width: 120.0,
            height: 60.0,
            zoom: 1.0,
            clip: (10.0, 10.0, 100.0, 50.0),
            items: vec![
                Item::Paint(Rgba::new(1.0, 1.0, 1.0, 1.0)),
                Item::Stroke {
                    path: segment((10.0, 20.0), (90.0, 20.0)),
                    pen: Pen::thin(1.0, Rgba::new(1.0, 0.0, 0.0, 1.0)),
                    clip: true,
                },
                Item::Text {
                    font,
                    color: Rgba::new(0.0, 0.0, 0.0, 1.0),
                    glyphs: vec![Glyph {
                        ch: 'Z',
                        face: None,
                        id: None,
                        x: 15.0,
                        y: 30.0,
                    }],
                    exact: false,
                },
            ],
            ..Scene::default()
        };
        let level2 = write_document(&scene, "Wed Jul 15 12:00:00 2026").expect("opaque EPS");
        assert!(level2.iter().all(|&b| b < 128));
        let text2 = std::str::from_utf8(&level2).unwrap();
        assert!(text2.starts_with("%!PS-Adobe-3.0\n"));
        assert!(text2.contains("%%LanguageLevel: 2\n"));
        assert!(text2.contains("%%BoundingBox: 0 0 120 60\n"));
        assert!(text2.ends_with("showpage\n%%Trailer\n%%EOF\n"));

        scene.items.push(Item::Gradient {
            path: box_path(10.0, 10.0, 50.0, 40.0),
            from: (10.0, 10.0),
            to: (10.0, 40.0),
            start: Rgba::new(1.0, 0.0, 0.0, 1.0),
            end: Rgba::new(0.0, 0.0, 1.0, 1.0),
            clip: false,
        });
        let level3 = write_document(&scene, "Wed Jul 15 12:00:00 2026").expect("gradient EPS");
        let text3 = std::str::from_utf8(&level3).unwrap();
        assert!(text3.contains("%%LanguageLevel: 3\n"));
        assert!(text3.contains("shfill\n"));
    }

    #[test]
    fn translucent_background_blends_white_and_later_translucent_absorbs_covered_opaque() {
        // Translucent BACK alone blends over white as an opaque vector fill (0 images).
        let bg_only = Scene {
            width: 80.0,
            height: 40.0,
            zoom: 1.0,
            clip: (0.0, 0.0, 80.0, 40.0),
            items: vec![Item::Paint(Rgba::new(1.0, 0.0, 0.0, 0.5))],
            ..Scene::default()
        };
        let eps_bg =
            write_document(&bg_only, "Wed Jul 15 12:00:00 2026").expect("translucent BACK");
        let bg_str = std::str::from_utf8(&eps_bg).unwrap();
        assert!(!bg_str.contains("/ASCIIHexDecode"));
        assert!(bg_str.contains("1 0.5 0.5 setrgbcolor"));

        // Translucent fill followed by an opaque fill completely inside it omits the
        // covered opaque vector fill and emits a 300-ppi fallback image instead.
        let layered = Scene {
            width: 80.0,
            height: 40.0,
            zoom: 1.0,
            clip: (0.0, 0.0, 80.0, 40.0),
            items: vec![
                Item::Paint(Rgba::new(1.0, 1.0, 1.0, 1.0)),
                Item::Fill {
                    path: box_path(10.0, 10.0, 40.0, 30.0),
                    color: Rgba::new(0.0, 1.0, 0.0, 0.5),
                    clip: false,
                },
                Item::Fill {
                    path: box_path(15.0, 15.0, 25.0, 25.0),
                    color: Rgba::new(0.0, 0.0, 1.0, 1.0),
                    clip: false,
                },
            ],
            ..Scene::default()
        };
        let eps_layered =
            write_document(&layered, "Wed Jul 15 12:00:00 2026").expect("layered EPS");
        let layered_str = std::str::from_utf8(&eps_layered).unwrap();
        assert!(layered_str.contains("/ASCIIHexDecode filter def"));
        assert!(!layered_str.contains("0 0 1 setrgbcolor"));
    }

    #[test]
    fn horizontal_bands_and_32767_sample_limit_follow_pd54_and_pd56() {
        assert_eq!(
            horizontal_bands(&[[0, 0, 10, 2], [4, 1, 6, 5], [5, 0, 5, 2], [3, 0, 1, 2]]),
            vec![[0, 0, 10, 2], [4, 2, 6, 5]]
        );
        assert!(box_covered([2, 0, 5, 2], &[[0, 0, 10, 2], [2, 2, 6, 5]]));
        assert!(!box_covered([2, 0, 7, 4], &[[0, 0, 10, 2], [2, 2, 6, 5]]));

        let make_wide = |width: f64| Scene {
            width,
            height: 4.0,
            zoom: 1.0,
            clip: (0.0, 0.0, width, 4.0),
            items: vec![Item::Stroke {
                path: segment((0.0, 2.0), (width, 2.0)),
                pen: Pen::thin(1.0, Rgba::new(0.0, 1.0, 0.0, 0.5)),
                clip: false,
            }],
            ..Scene::default()
        };
        // 7864 pt * 300 / 72 = 32766.67 -> 32767 samples (accepted).
        assert!(write_document(&make_wide(7864.0), "Wed Jul 15 12:00:00 2026").is_ok());
        // 7865 pt * 300 / 72 = 32770.83 -> 32771 samples (refused with TooBig).
        assert!(matches!(
            write_document(&make_wide(7865.0), "Wed Jul 15 12:00:00 2026"),
            Err(EpsError::TooBig)
        ));

        // Extreme coordinates and huge zooms never overflow i64 in box_covered or band_specs.
        let extreme = [i64::MIN / 2, -1_000_000_000, i64::MAX / 2, 1_000_000_000];
        assert!(box_covered(extreme, &[extreme]));
        let huge_zoom = Scene {
            width: 400.0,
            height: 100.0,
            zoom: 1.0e8,
            clip: (0.0, 0.0, 400.0, 100.0),
            items: vec![
                Item::Stroke {
                    path: segment((-1.0e12, 2.0), (1.0e12, 2.0)),
                    pen: Pen::thin(1.0, Rgba::new(0.0, 1.0, 0.0, 0.5)),
                    clip: false,
                },
                Item::Fill {
                    path: box_path(-5.0e11, 1.0, 5.0e11, 3.0),
                    color: Rgba::new(1.0, 0.0, 0.0, 1.0),
                    clip: false,
                },
            ],
            ..Scene::default()
        };
        assert!(matches!(
            write_document(&huge_zoom, "Wed Jul 15 12:00:00 2026"),
            Err(EpsError::TooBig)
        ));
    }
}
