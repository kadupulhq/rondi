//! The PDF 1.7 writer of `graph --imgformat PDF`.
//!
//! Written from `docs/compatibility/graph-pdf.md` (PD-10 to PD-40, PD-61 to
//! PD-63, maintainer decisions D1 to D4 and D7) and ISO 32000-1. Turns a
//! [`Scene`] into a single-page `%PDF-1.7` document with uncompressed
//! streams, a classic cross-reference table, axial shadings, luminosity
//! soft masks for translucent gradients, and Type 3 fonts with `/ToUnicode`
//! CMaps for selectable text.
#![forbid(unsafe_code)]

use super::graph_glyphs::{Type3Glyph, type3_glyph};
use super::graph_raster::PathOp;
use super::graph_svg::{
    Cap, Clipping, Font, Glyph, Item, Join, Orientation, Rect, Rgba, Scene, Segment, box_path,
    decide, drop_hidden_paints, number, snap,
};
use rondi::font::{Face, PIXELS_PER_POINT};
use std::collections::HashMap;
use std::fmt::Write as _;

const MITER_LIMIT: f64 = 10.0;
const BOX_MITER_LIMIT: f64 = 2.0;
/// Maximum baseline gap (in output points) across which adjacent text items
/// of identical style and orientation coalesce into one text run.
const TEXT_JOIN_TOLERANCE: f64 = 0.05;

/// Formats a finite real number for PDF and PostScript syntax (fixed-point,
/// never scientific notation, `-0`, `nan` or `inf`).
pub(crate) fn pdf_num(value: f64) -> String {
    if value.is_finite() {
        number(value)
    } else {
        "0".to_owned()
    }
}

/// The Pango-quantized em size in output user units (PD-30).
pub(crate) fn quantized_em_size(font_size: f64) -> f64 {
    let raw = font_size * PIXELS_PER_POINT;
    let scaled = raw * 1024.0;
    let quantized = if scaled.is_finite() {
        scaled.round() / 1024.0
    } else {
        raw
    };
    if quantized.is_finite() && quantized > 0.0 {
        quantized
    } else {
        1.0
    }
}

/// One placed glyph inside a coalesced [`TextRun`].
#[derive(Clone)]
pub(crate) struct PlacedGlyph {
    pub(crate) ch: char,
    pub(crate) face: Face,
    pub(crate) id: Option<u32>,
    pub(crate) x: f64,
    pub(crate) y: f64,
}

/// One or more consecutive [`Item::Text`] spans sharing the same baseline,
/// size, orientation and colour.
#[derive(Clone)]
pub(crate) struct TextRun {
    pub(crate) em_size: f64,
    pub(crate) orientation: Orientation,
    pub(crate) color: Rgba,
    pub(crate) glyphs: Vec<PlacedGlyph>,
    end_x: f64,
    end_y: f64,
}

impl TextRun {
    pub(crate) fn from_item(
        font: &Font,
        color: Rgba,
        glyphs: &[Glyph],
        exact: bool,
        zoom: f64,
        (page_w, page_h): (f64, f64),
    ) -> Option<Self> {
        if color.invisible() || glyphs.is_empty() {
            return None;
        }
        let em = quantized_em_size(font.size);
        // Compatibility: glyphs lying more than 10 em outside the page box are
        // culled before emission (`pdf-text-009`, PD-30).
        // Provenance: black-box compatibility test.
        let margin = 10.0 * em;
        let place = |value: f64| {
            if font.orientation.snaps() && !exact {
                snap(value, 1.0)
            } else {
                value
            }
        };
        let placed: Vec<PlacedGlyph> = glyphs
            .iter()
            .filter_map(|g| {
                let (x, y) = (place(g.x), place(g.y));
                let inside =
                    x >= -margin && x <= page_w + margin && y >= -margin && y <= page_h + margin;
                inside.then(|| PlacedGlyph {
                    ch: g.ch,
                    face: g.face.clone().unwrap_or_else(|| font.face.clone()),
                    id: g.id,
                    x,
                    y,
                })
            })
            .collect();
        let last = placed.last()?;
        let unzoomed_size = if zoom.is_finite() && zoom > 0.0 {
            font.size / zoom
        } else {
            font.size
        };
        let mut utf8 = [0_u8; 4];
        let adv = last
            .face
            .advances_text(last.ch.encode_utf8(&mut utf8), unzoomed_size)
            .first()
            .copied()
            .unwrap_or(0.0)
            * zoom;
        let (cos, sin) = font.orientation.turn();
        Some(Self {
            em_size: em,
            orientation: font.orientation,
            color,
            end_x: last.x + adv * cos,
            end_y: last.y - adv * sin,
            glyphs: placed,
        })
    }

    pub(crate) fn try_merge(&mut self, next: &Self) -> bool {
        let Some(first) = next.glyphs.first() else {
            return true;
        };
        let same_style = (self.em_size - next.em_size).abs() <= 1e-6
            && self.orientation == next.orientation
            && self.color == next.color;
        if !same_style {
            return false;
        }
        if (self.end_x - first.x).abs() <= TEXT_JOIN_TOLERANCE
            && (self.end_y - first.y).abs() <= TEXT_JOIN_TOLERANCE
        {
            self.glyphs.extend(next.glyphs.iter().cloned());
            self.end_x = next.end_x;
            self.end_y = next.end_y;
            true
        } else {
            false
        }
    }
}

/// Items of a scene with hidden full-page paints dropped, invisible items
/// omitted, and adjacent compatible text items coalesced.
pub(crate) enum DrawItem<'a> {
    Paint(Rgba),
    Fill {
        path: &'a [Segment],
        color: Rgba,
        clip: bool,
    },
    Gradient {
        path: &'a [Segment],
        from: (f64, f64),
        to: (f64, f64),
        start: Rgba,
        end: Rgba,
        clip: bool,
    },
    Stroke {
        path: &'a [Segment],
        pen: &'a super::graph_svg::Pen,
        clip: bool,
    },
    Boxed {
        origin: (f64, f64),
        rect: (f64, f64, f64, f64),
        width: f64,
    },
    Text(TextRun),
}

pub(crate) fn collect_draw_items(scene: &Scene) -> Vec<DrawItem<'_>> {
    let page_size = (scene.width * scene.zoom, scene.height * scene.zoom);
    let kept = drop_hidden_paints(&scene.items, true);
    let mut out: Vec<DrawItem<'_>> = Vec::with_capacity(kept.len());
    for item in kept {
        match item {
            Item::Paint(color) => {
                if !color.invisible() {
                    out.push(DrawItem::Paint(*color));
                }
            }
            Item::Fill { path, color, clip } => {
                if !color.invisible() {
                    out.push(DrawItem::Fill {
                        path,
                        color: *color,
                        clip: *clip,
                    });
                }
            }
            Item::Gradient {
                path,
                from,
                to,
                start,
                end,
                clip,
            } => {
                if !start.invisible() || !end.invisible() {
                    out.push(DrawItem::Gradient {
                        path,
                        from: *from,
                        to: *to,
                        start: *start,
                        end: *end,
                        clip: *clip,
                    });
                }
            }
            Item::Stroke { path, pen, clip } => {
                if !pen.color.invisible() {
                    out.push(DrawItem::Stroke {
                        path,
                        pen,
                        clip: *clip,
                    });
                }
            }
            Item::Boxed {
                origin,
                rect,
                width,
            } => {
                out.push(DrawItem::Boxed {
                    origin: *origin,
                    rect: *rect,
                    width: *width,
                });
            }
            Item::Text {
                font,
                color,
                glyphs,
                exact,
            } => {
                let Some(run) =
                    TextRun::from_item(font, *color, glyphs, *exact, scene.zoom, page_size)
                else {
                    continue;
                };
                if let Some(DrawItem::Text(prev)) = out.last_mut()
                    && prev.try_merge(&run)
                {
                    continue;
                }
                out.push(DrawItem::Text(run));
            }
        }
    }
    out
}

type GlyphKey = (Face, char, Option<u32>);

#[allow(clippy::mutable_key_type)] // Face hashes by immutable Arc identity.
struct PdfFont {
    glyphs: Vec<(char, Type3Glyph)>,
    lookup: HashMap<GlyphKey, u8>,
}

impl PdfFont {
    #[allow(clippy::mutable_key_type)]
    fn new() -> Self {
        Self {
            glyphs: Vec::new(),
            lookup: HashMap::new(),
        }
    }
}

#[derive(Default)]
struct FontBank {
    fonts: Vec<PdfFont>,
}

impl FontBank {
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
        if self.fonts.last().is_none_or(|f| f.glyphs.len() >= 256) {
            self.fonts.push(PdfFont::new());
        }
        let font_idx = self.fonts.len() - 1;
        let font = &mut self.fonts[font_idx];
        let code = font.glyphs.len() as u8;
        font.glyphs.push((ch, glyph));
        font.lookup.insert(key, code);
        (font_idx, code, adv)
    }
}

struct ShadingSpec {
    coords: [f64; 4],
    c0: [f64; 3],
    c1: [f64; 3],
}

struct SoftMaskSpec {
    coords: [f64; 4],
    a0: f64,
    a1: f64,
}

#[derive(Clone, Copy, Default)]
struct GState {
    fill_rgb: Option<[u64; 3]>,
    stroke_rgb: Option<[u64; 3]>,
    alpha_bits: Option<u64>,
    line_width: Option<u64>,
    cap: Option<u8>,
    join: Option<u8>,
    miter: Option<u64>,
}

/// Writes the PDF 1.7 document for `scene`, stamping `/CreationDate` with
/// `creation_date` (formatted per ISO 32000-1 7.9.4, PD-13).
pub(crate) fn write_document(scene: &Scene, creation_date: &str) -> Vec<u8> {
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

    let mut content = String::with_capacity(4096);
    let _ = writeln!(content, "1 0 0 -1 0 {} cm", pdf_num(height));

    let mut fonts = FontBank::default();
    let mut alphas: Vec<f64> = Vec::new();
    let mut alpha_map: HashMap<u64, usize> = HashMap::new();
    let mut shadings: Vec<ShadingSpec> = Vec::new();
    let mut soft_masks: Vec<SoftMaskSpec> = Vec::new();

    let mut active_clip: Option<Rect> = None;
    let mut state = GState {
        alpha_bits: Some(1.0_f64.to_bits()),
        ..GState::default()
    };
    let mut saved_before_clip = state;

    let close_clip = |buf: &mut String, clip: &mut Option<Rect>, st: &mut GState, saved: GState| {
        if clip.take().is_some() {
            buf.push_str("Q\n");
            *st = saved;
        }
    };

    let ensure_clip = |buf: &mut String,
                       clipping: Clipping,
                       clip: &mut Option<Rect>,
                       st: &mut GState,
                       saved: &mut GState|
     -> bool {
        match clipping {
            Clipping::Hidden => false,
            Clipping::Whole => {
                if clip.take().is_some() {
                    buf.push_str("Q\n");
                    *st = *saved;
                }
                true
            }
            Clipping::Within(rect) => {
                if *clip != Some(rect) {
                    if clip.take().is_some() {
                        buf.push_str("Q\n");
                        *st = *saved;
                    }
                    *saved = *st;
                    let _ = writeln!(
                        buf,
                        "q\n{} {} {} {} re W n",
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

    let mut set_alpha = |buf: &mut String, alpha: f64, st: &mut GState| {
        let clamped = alpha.clamp(0.0, 1.0);
        let bits = clamped.to_bits();
        if st.alpha_bits == Some(bits) {
            return;
        }
        let idx = *alpha_map.entry(bits).or_insert_with(|| {
            let next = alphas.len();
            alphas.push(clamped);
            next
        });
        let _ = writeln!(buf, "/GS{idx} gs");
        st.alpha_bits = Some(bits);
    };

    for item in collect_draw_items(scene) {
        match item {
            DrawItem::Paint(paint) => {
                close_clip(
                    &mut content,
                    &mut active_clip,
                    &mut state,
                    saved_before_clip,
                );
                set_alpha(&mut content, paint.alpha, &mut state);
                set_fill_rgb(&mut content, paint, &mut state);
                let _ = writeln!(content, "0 0 {} {} re f", pdf_num(width), pdf_num(height));
            }
            DrawItem::Fill { path, color, clip } => {
                let clipping = decide(clip, path, 0.0, zoom, clip_rect, image);
                if !ensure_clip(
                    &mut content,
                    clipping,
                    &mut active_clip,
                    &mut state,
                    &mut saved_before_clip,
                ) {
                    continue;
                }
                set_alpha(&mut content, color.alpha, &mut state);
                set_fill_rgb(&mut content, color, &mut state);
                write_pdf_path(&mut content, path, zoom);
                content.push_str("f\n");
            }
            DrawItem::Gradient {
                path,
                from,
                to,
                start,
                end,
                clip,
            } => {
                let clipping = decide(clip, path, 0.0, zoom, clip_rect, image);
                if !ensure_clip(
                    &mut content,
                    clipping,
                    &mut active_clip,
                    &mut state,
                    &mut saved_before_clip,
                ) {
                    continue;
                }
                let coords = [from.0 * zoom, from.1 * zoom, to.0 * zoom, to.1 * zoom];
                let sh_idx = shadings.len();
                shadings.push(ShadingSpec {
                    coords,
                    c0: [start.red, start.green, start.blue],
                    c1: [end.red, end.green, end.blue],
                });
                content.push_str("q\n");
                write_pdf_path(&mut content, path, zoom);
                content.push_str("W n\n");
                if start.alpha < 1.0 || end.alpha < 1.0 {
                    let sm_idx = soft_masks.len();
                    soft_masks.push(SoftMaskSpec {
                        coords,
                        a0: start.alpha.clamp(0.0, 1.0),
                        a1: end.alpha.clamp(0.0, 1.0),
                    });
                    let _ = writeln!(content, "/GSm{sm_idx} gs");
                } else if state.alpha_bits != Some(1.0_f64.to_bits()) {
                    let mut inner_state = state;
                    set_alpha(&mut content, 1.0, &mut inner_state);
                }
                let _ = writeln!(content, "/Sh{sh_idx} sh\nQ");
            }
            DrawItem::Stroke { path, pen, clip } => {
                let clipping = decide(clip, path, pen.width / 2.0, zoom, clip_rect, image);
                if !ensure_clip(
                    &mut content,
                    clipping,
                    &mut active_clip,
                    &mut state,
                    &mut saved_before_clip,
                ) {
                    continue;
                }
                set_alpha(&mut content, pen.color.alpha, &mut state);
                set_stroke_rgb(&mut content, pen.color, &mut state);
                set_stroke_style(
                    &mut content,
                    pen.width * zoom,
                    pen.cap,
                    pen.join,
                    MITER_LIMIT,
                    &pen.dashes,
                    pen.dash_offset,
                    zoom,
                    &mut state,
                );
                write_pdf_path(&mut content, path, zoom);
                content.push_str("S\n");
            }
            DrawItem::Boxed {
                origin,
                rect,
                width: stroke_width,
            } => {
                close_clip(
                    &mut content,
                    &mut active_clip,
                    &mut state,
                    saved_before_clip,
                );
                let black = Rgba::new(0.0, 0.0, 0.0, 1.0);
                set_alpha(&mut content, 1.0, &mut state);
                set_stroke_rgb(&mut content, black, &mut state);
                set_stroke_style(
                    &mut content,
                    stroke_width,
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
                write_pdf_path(&mut content, &path, 1.0);
                content.push_str("S\n");
            }
            DrawItem::Text(run) => {
                close_clip(
                    &mut content,
                    &mut active_clip,
                    &mut state,
                    saved_before_clip,
                );
                set_alpha(&mut content, run.color.alpha, &mut state);
                set_fill_rgb(&mut content, run.color, &mut state);
                write_text_run_with_bank(&mut content, &run, &mut fonts);
            }
        }
    }
    close_clip(
        &mut content,
        &mut active_clip,
        &mut state,
        saved_before_clip,
    );

    assemble_pdf(
        (width, height),
        creation_date,
        content.as_bytes(),
        &fonts.fonts,
        &alphas,
        &shadings,
        &soft_masks,
    )
}

fn set_fill_rgb(buf: &mut String, color: Rgba, state: &mut GState) {
    let key = [
        color.red.to_bits(),
        color.green.to_bits(),
        color.blue.to_bits(),
    ];
    if state.fill_rgb == Some(key) {
        return;
    }
    let _ = writeln!(
        buf,
        "{} {} {} rg",
        pdf_num(color.red),
        pdf_num(color.green),
        pdf_num(color.blue)
    );
    state.fill_rgb = Some(key);
}

fn set_stroke_rgb(buf: &mut String, color: Rgba, state: &mut GState) {
    let key = [
        color.red.to_bits(),
        color.green.to_bits(),
        color.blue.to_bits(),
    ];
    if state.stroke_rgb == Some(key) {
        return;
    }
    let _ = writeln!(
        buf,
        "{} {} {} RG",
        pdf_num(color.red),
        pdf_num(color.green),
        pdf_num(color.blue)
    );
    state.stroke_rgb = Some(key);
}

#[allow(clippy::too_many_arguments)]
fn set_stroke_style(
    buf: &mut String,
    width: f64,
    cap: Cap,
    join: Join,
    miter: f64,
    dashes: &[f64],
    dash_offset: f64,
    zoom: f64,
    state: &mut GState,
) {
    if state.line_width != Some(width.to_bits()) {
        let _ = writeln!(buf, "{} w", pdf_num(width));
        state.line_width = Some(width.to_bits());
    }
    let cap_code = match cap {
        Cap::Butt => 0,
        Cap::Round => 1,
    };
    if state.cap != Some(cap_code) {
        let _ = writeln!(buf, "{cap_code} J");
        state.cap = Some(cap_code);
    }
    let join_code = match join {
        Join::Miter => 0,
        Join::Round => 1,
    };
    if state.join != Some(join_code) {
        let _ = writeln!(buf, "{join_code} j");
        state.join = Some(join_code);
    }
    if state.miter != Some(miter.to_bits()) {
        let _ = writeln!(buf, "{} M", pdf_num(miter));
        state.miter = Some(miter.to_bits());
    }
    if dashes.is_empty() {
        buf.push_str("[] 0 d\n");
    } else {
        buf.push('[');
        for (idx, &len) in dashes.iter().enumerate() {
            if idx > 0 {
                buf.push(' ');
            }
            buf.push_str(&pdf_num(len * zoom));
        }
        let _ = writeln!(buf, "] {} d", pdf_num(dash_offset * zoom));
    }
}

/// Writes `path` snapped to the 1/256 output pixel grid (SV-12, PD-20).
fn write_pdf_path(buf: &mut String, path: &[Segment], zoom: f64) {
    let mut first = None;
    let mut closed = false;
    for segment in path {
        let pt = |x: f64, y: f64| (pdf_num(snap(x * zoom, 1.0)), pdf_num(snap(y * zoom, 1.0)));
        match *segment {
            Segment::Move(x, y) => {
                let (sx, sy) = pt(x, y);
                let _ = writeln!(buf, "{sx} {sy} m");
                first = Some((sx, sy));
                closed = false;
            }
            Segment::Line(x, y) => {
                if closed && let Some((fx, fy)) = &first {
                    let _ = writeln!(buf, "{fx} {fy} m");
                }
                closed = false;
                let (sx, sy) = pt(x, y);
                let _ = writeln!(buf, "{sx} {sy} l");
            }
            Segment::Close => {
                buf.push_str("h\n");
                closed = true;
            }
        }
    }
}

/// Emits one `BT ... ET` text block using `Tm = (cos, -sin, -sin, -cos, x0, y0)`
/// inside the top-down `[1 0 0 -1 0 H]` page matrix (PD-30, PD-63).
pub(crate) fn write_text_run(
    buf: &mut String,
    run: &TextRun,
    fonts: &mut impl FnMut(&Face, char, Option<u32>) -> (usize, u8, f64),
) {
    let Some(first) = run.glyphs.first() else {
        return;
    };
    let (x0, y0) = (first.x, first.y);
    let (cos, sin) = run.orientation.turn();
    let em = run.em_size;
    let encoded: Vec<(usize, u8, f64, f64)> = run
        .glyphs
        .iter()
        .map(|g| {
            let (font_idx, code, adv) = fonts(&g.face, g.ch, g.id);
            let along = (g.x - x0) * cos - (g.y - y0) * sin;
            (font_idx, code, adv, along)
        })
        .collect();

    let em_printed = pdf_num(em).parse::<f64>().unwrap_or(em);
    buf.push_str("BT\n");
    let mut current_font: Option<usize> = None;
    let mut tm_written = false;
    let mut cursor_em: Option<f64> = None;
    let mut idx = 0;
    while idx < encoded.len() {
        let font_idx = encoded[idx].0;
        if current_font != Some(font_idx) {
            let _ = writeln!(buf, "/F{font_idx} {} Tf", pdf_num(em));
            current_font = Some(font_idx);
        }
        if !tm_written {
            let _ = writeln!(
                buf,
                "{} {} {} {} {} {} Tm",
                pdf_num(cos),
                pdf_num(-sin),
                pdf_num(-sin),
                pdf_num(-cos),
                pdf_num(x0),
                pdf_num(y0)
            );
            tm_written = true;
        }
        buf.push('[');
        while idx < encoded.len() && encoded[idx].0 == font_idx {
            let (_, code, adv, along) = encoded[idx];
            let adv_printed = pdf_num(adv).parse::<f64>().unwrap_or(adv);
            let placed_em = if let Some(cur_em) = cursor_em {
                // Compatibility: each inter-glyph adjustment in TJ is rounded
                // to an integer number of thousandths of the text size while
                // tracking the running text-space cursor so rounding error
                // never accumulates across a run (PD-30).
                // Provenance: black-box; docs/compatibility/graph-pdf.md PD-30.
                let target_em = 1000.0 * along / em_printed;
                let raw_adj = cur_em - target_em;
                let adj_int = if raw_adj.is_finite() {
                    raw_adj.round() as i64
                } else {
                    0
                };
                if adj_int != 0 {
                    let _ = write!(buf, "{adj_int}");
                }
                cur_em - (adj_int as f64)
            } else {
                0.0
            };
            let _ = write!(buf, "<{code:02X}>");
            cursor_em = Some(placed_em + adv_printed);
            idx += 1;
        }
        buf.push_str("] TJ\n");
    }
    buf.push_str("ET\n");
}

fn write_text_run_with_bank(buf: &mut String, run: &TextRun, bank: &mut FontBank) {
    write_text_run(buf, run, &mut |face, ch, id| bank.encode(face, ch, id));
}

fn charproc_stream(glyph: &Type3Glyph) -> Vec<u8> {
    let mut s = String::new();
    if glyph.ops.is_empty() {
        let _ = writeln!(s, "{} 0 d0", pdf_num(glyph.advance));
        return s.into_bytes();
    }
    let [x0, y0, x1, y1] = glyph.bbox;
    let _ = writeln!(
        s,
        "{} 0 {} {} {} {} d1",
        pdf_num(glyph.advance),
        pdf_num(x0),
        pdf_num(y0),
        pdf_num(x1),
        pdf_num(y1)
    );
    for op in &glyph.ops {
        match *op {
            PathOp::Move((x, y)) => {
                let _ = writeln!(s, "{} {} m", pdf_num(x), pdf_num(y));
            }
            PathOp::Line((x, y)) => {
                let _ = writeln!(s, "{} {} l", pdf_num(x), pdf_num(y));
            }
            PathOp::Cubic((x1, y1), (x2, y2), (x, y)) => {
                let _ = writeln!(
                    s,
                    "{} {} {} {} {} {} c",
                    pdf_num(x1),
                    pdf_num(y1),
                    pdf_num(x2),
                    pdf_num(y2),
                    pdf_num(x),
                    pdf_num(y)
                );
            }
            PathOp::Close => s.push_str("h\n"),
        }
    }
    s.push_str("f\n");
    s.into_bytes()
}

fn tounicode_stream(glyphs: &[(char, Type3Glyph)]) -> Vec<u8> {
    let mut s = String::from(
        "/CIDInit /ProcSet findresource begin\n\
         12 dict begin\n\
         begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n\
         /CMapType 2 def\n\
         1 begincodespacerange\n\
         <00> <FF>\n\
         endcodespacerange\n",
    );
    for (chunk_idx, chunk) in glyphs.chunks(100).enumerate() {
        let base = chunk_idx * 100;
        let _ = writeln!(s, "{} beginbfchar", chunk.len());
        for (offset, &(ch, _)) in chunk.iter().enumerate() {
            let code = (base + offset) as u8;
            let mut utf16 = [0_u16; 2];
            let units = ch.encode_utf16(&mut utf16);
            let _ = write!(s, "<{code:02X}> <");
            for u in units {
                let _ = write!(s, "{u:04X}");
            }
            s.push_str(">\n");
        }
        s.push_str("endbfchar\n");
    }
    s.push_str(
        "endcmap\n\
         CMapName currentdict /CMap defineresource pop\n\
         end\n\
         end\n",
    );
    s.into_bytes()
}

struct PdfBuilder {
    objects: Vec<Vec<u8>>,
}

impl PdfBuilder {
    fn new() -> Self {
        Self {
            objects: Vec::new(),
        }
    }

    fn reserve(&mut self) -> usize {
        self.objects.push(Vec::new());
        self.objects.len()
    }

    fn set(&mut self, number: usize, body: Vec<u8>) {
        self.objects[number - 1] = body;
    }

    fn add(&mut self, body: Vec<u8>) -> usize {
        let id = self.reserve();
        self.set(id, body);
        id
    }

    fn add_stream(&mut self, dict_entries: &str, data: &[u8]) -> usize {
        let header = if dict_entries.is_empty() {
            format!("<< /Length {} >>\nstream\n", data.len())
        } else {
            format!("<< {dict_entries} /Length {} >>\nstream\n", data.len())
        };
        let mut out = Vec::with_capacity(header.len() + data.len() + 12);
        out.extend_from_slice(header.as_bytes());
        out.extend_from_slice(data);
        out.push(b'\n');
        out.extend_from_slice(b"endstream");
        self.add(out)
    }

    fn finish(self, root_id: usize, info_id: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(8192);
        out.extend_from_slice(b"%PDF-1.7\n%\xb5\xed\xae\xfb\n");
        let mut offsets = Vec::with_capacity(self.objects.len());
        for (idx, body) in self.objects.iter().enumerate() {
            offsets.push(out.len());
            let obj_num = idx + 1;
            let _ = write_ascii(&mut out, &format!("{obj_num} 0 obj\n"));
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref_offset = out.len();
        let total = self.objects.len() + 1;
        let _ = write_ascii(&mut out, &format!("xref\n0 {total}\n0000000000 65535 f \n"));
        for off in offsets {
            let _ = write_ascii(&mut out, &format!("{off:010} 00000 n \n"));
        }
        let _ = write_ascii(
            &mut out,
            &format!(
                "trailer\n<< /Size {total} /Root {root_id} 0 R /Info {info_id} 0 R >>\n\
                 startxref\n{xref_offset}\n%%EOF\n"
            ),
        );
        out
    }
}

fn write_ascii(out: &mut Vec<u8>, s: &str) -> Result<(), ()> {
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

fn pdf_escape_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'(' => out.push_str("\\("),
            b')' => out.push_str("\\)"),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            _ => out.push(char::from(b)),
        }
    }
    out
}

fn assemble_pdf(
    (width, height): (f64, f64),
    creation_date: &str,
    content: &[u8],
    fonts: &[PdfFont],
    alphas: &[f64],
    shadings: &[ShadingSpec],
    soft_masks: &[SoftMaskSpec],
) -> Vec<u8> {
    let mut pdf = PdfBuilder::new();
    let catalog_id = pdf.reserve();
    let pages_id = pdf.reserve();
    let page_id = pdf.reserve();
    let content_id = pdf.add_stream("", content);
    let info_id = pdf.add(
        format!(
            "<< /Producer (rondi {}) /CreationDate ({}) >>",
            pdf_escape_literal(env!("CARGO_PKG_VERSION")),
            pdf_escape_literal(creation_date)
        )
        .into_bytes(),
    );

    pdf.set(
        catalog_id,
        format!("<< /Type /Catalog /Pages {pages_id} 0 R >>").into_bytes(),
    );
    pdf.set(
        pages_id,
        format!("<< /Type /Pages /Kids [ {page_id} 0 R ] /Count 1 >>").into_bytes(),
    );

    // Build Type 3 font resources.
    let mut font_res = String::new();
    for (f_idx, font) in fonts.iter().enumerate() {
        let mut charprocs = String::new();
        let mut diffs = String::from("0");
        let mut widths = String::new();
        let mut union_bbox: Option<[f64; 4]> = None;

        for (code, (_, glyph)) in font.glyphs.iter().enumerate() {
            let proc_id = pdf.add_stream("", &charproc_stream(glyph));
            let _ = write!(charprocs, " /g{code} {proc_id} 0 R");
            let _ = write!(diffs, " /g{code}");
            if code > 0 {
                widths.push(' ');
            }
            widths.push_str(&pdf_num(glyph.advance));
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
        let cmap_id = pdf.add_stream("", &tounicode_stream(&font.glyphs));
        let last_char = font.glyphs.len().saturating_sub(1);
        let font_id = pdf.add(
            format!(
                "<< /Type /Font /Subtype /Type3 /FontBBox [ {} {} {} {} ] \
                 /FontMatrix [ 0.001 0 0 0.001 0 0 ] \
                 /CharProcs <<{charprocs} >> \
                 /Encoding << /Type /Encoding /Differences [ {diffs} ] >> \
                 /FirstChar 0 /LastChar {last_char} \
                 /Widths [ {widths} ] \
                 /ToUnicode {cmap_id} 0 R >>",
                pdf_num(bx0),
                pdf_num(by0),
                pdf_num(bx1),
                pdf_num(by1)
            )
            .into_bytes(),
        );
        let _ = write!(font_res, " /F{f_idx} {font_id} 0 R");
    }

    // Build ExtGState resources (opacity states + luminosity soft masks).
    let mut gs_res = String::new();
    for (a_idx, &alpha) in alphas.iter().enumerate() {
        let a = pdf_num(alpha);
        let gs_id = pdf.add(format!("<< /Type /ExtGState /CA {a} /ca {a} >>").into_bytes());
        let _ = write!(gs_res, " /GS{a_idx} {gs_id} 0 R");
    }
    for (sm_idx, sm) in soft_masks.iter().enumerate() {
        let gray_sh_id = pdf.add(
            format!(
                "<< /ShadingType 2 /ColorSpace /DeviceGray \
                 /Coords [ {} {} {} {} ] /Extend [ true true ] \
                 /Function << /FunctionType 2 /Domain [ 0 1 ] /C0 [ {} ] /C1 [ {} ] /N 1 >> >>",
                pdf_num(sm.coords[0]),
                pdf_num(sm.coords[1]),
                pdf_num(sm.coords[2]),
                pdf_num(sm.coords[3]),
                pdf_num(sm.a0),
                pdf_num(sm.a1)
            )
            .into_bytes(),
        );
        let form_dict = format!(
            "/Type /XObject /Subtype /Form /BBox [ 0 0 {} {} ] \
             /Group << /Type /Group /S /Transparency /CS /DeviceGray >> \
             /Resources << /Shading << /ShM {gray_sh_id} 0 R >> >>",
            pdf_num(width),
            pdf_num(height)
        );
        let form_id = pdf.add_stream(&form_dict, b"/ShM sh\n");
        let gs_id = pdf.add(
            format!(
                "<< /Type /ExtGState /CA 1 /ca 1 \
                 /SMask << /Type /Mask /S /Luminosity /G {form_id} 0 R >> >>"
            )
            .into_bytes(),
        );
        let _ = write!(gs_res, " /GSm{sm_idx} {gs_id} 0 R");
    }

    // Build Shading resources.
    let mut sh_res = String::new();
    for (sh_idx, sh) in shadings.iter().enumerate() {
        let sh_id = pdf.add(
            format!(
                "<< /ShadingType 2 /ColorSpace /DeviceRGB \
                 /Coords [ {} {} {} {} ] /Extend [ true true ] \
                 /Function << /FunctionType 2 /Domain [ 0 1 ] \
                 /C0 [ {} {} {} ] /C1 [ {} {} {} ] /N 1 >> >>",
                pdf_num(sh.coords[0]),
                pdf_num(sh.coords[1]),
                pdf_num(sh.coords[2]),
                pdf_num(sh.coords[3]),
                pdf_num(sh.c0[0]),
                pdf_num(sh.c0[1]),
                pdf_num(sh.c0[2]),
                pdf_num(sh.c1[0]),
                pdf_num(sh.c1[1]),
                pdf_num(sh.c1[2]),
            )
            .into_bytes(),
        );
        let _ = write!(sh_res, " /Sh{sh_idx} {sh_id} 0 R");
    }

    let mut resources = String::from("<<");
    if !font_res.is_empty() {
        let _ = write!(resources, " /Font <<{font_res} >>");
    }
    if !gs_res.is_empty() {
        let _ = write!(resources, " /ExtGState <<{gs_res} >>");
    }
    if !sh_res.is_empty() {
        let _ = write!(resources, " /Shading <<{sh_res} >>");
    }
    resources.push_str(" >>");

    pdf.set(
        page_id,
        format!(
            "<< /Type /Page /Parent {pages_id} 0 R \
             /MediaBox [ 0 0 {} {} ] \
             /Group << /Type /Group /S /Transparency /I true /CS /DeviceRGB >> \
             /Resources {resources} \
             /Contents {content_id} 0 R >>",
            pdf_num(width),
            pdf_num(height)
        )
        .into_bytes(),
    );

    pdf.finish(catalog_id, info_id)
}

#[cfg(test)]
mod tests {
    use super::super::graph_svg::{Pen, segment};
    use super::*;

    fn sample_font() -> Font {
        Font {
            face: Face::builtin(),
            size: 8.0,
            orientation: Orientation::Upright,
        }
    }

    #[test]
    fn xref_offsets_and_tounicode_surrogates_are_valid() {
        let font = sample_font();
        let scene = Scene {
            width: 120.0,
            height: 60.0,
            zoom: 1.0,
            clip: (10.0, 10.0, 100.0, 50.0),
            items: vec![
                Item::Paint(Rgba::new(1.0, 1.0, 1.0, 1.0)),
                Item::Fill {
                    path: box_path(5.0, 5.0, 50.0, 30.0),
                    color: Rgba::new(1.0, 0.0, 0.0, 0.5),
                    clip: true,
                },
                Item::Gradient {
                    path: box_path(20.0, 15.0, 80.0, 40.0),
                    from: (20.0, 15.0),
                    to: (20.0, 40.0),
                    start: Rgba::new(0.0, 1.0, 0.0, 0.8),
                    end: Rgba::new(0.0, 0.0, 1.0, 0.3),
                    clip: true,
                },
                Item::Stroke {
                    path: segment((0.0, 25.0), (110.0, 25.0)),
                    pen: Pen {
                        width: 1.5,
                        cap: Cap::Round,
                        join: Join::Round,
                        color: Rgba::new(0.2, 0.3, 0.4, 1.0),
                        dashes: vec![4.0, 2.0, 1.0],
                        dash_offset: 1.0,
                    },
                    clip: true,
                },
                Item::Boxed {
                    origin: (12.0, 12.0),
                    rect: (0.0, 0.0, 6.0, 8.0),
                    width: 1.0,
                },
                Item::Text {
                    font,
                    color: Rgba::new(0.0, 0.0, 0.0, 1.0),
                    glyphs: vec![
                        Glyph {
                            ch: 'A',
                            face: None,
                            id: None,
                            x: 15.0,
                            y: 20.0,
                        },
                        Glyph {
                            ch: ' ',
                            face: None,
                            id: None,
                            x: 21.0,
                            y: 20.0,
                        },
                        Glyph {
                            ch: '\u{1D11E}',
                            face: None,
                            id: None,
                            x: 27.0,
                            y: 20.0,
                        },
                    ],
                    exact: false,
                },
            ],
            ..Scene::default()
        };
        let bytes = write_document(&scene, "D:20260715120000-07'00");
        assert!(bytes.starts_with(b"%PDF-1.7\n%"));
        let second_line = bytes[9..]
            .split(|&b| b == b'\n')
            .next()
            .expect("binary comment");
        assert!(second_line.iter().filter(|&&b| b >= 128).count() >= 4);
        assert!(bytes.ends_with(b"%%EOF\n"));

        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("nan") && !text.contains("inf"));
        // Surrogate pair for U+1D11E in /ToUnicode and soft mask for translucent gradient.
        assert!(text.contains("<D834DD1E>"));
        assert!(text.contains("/SMask << /Type /Mask /S /Luminosity"));
        assert!(text.contains("[4 2 1] 1 d"));

        // Verify startxref and every in-use cross-reference entry offset.
        let marker = "startxref\n";
        let sx_pos = text.rfind(marker).expect("startxref");
        let xref_offset: usize = text[sx_pos + marker.len()..]
            .lines()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(&bytes[xref_offset..xref_offset + 5], b"xref\n");
        let xref_text = std::str::from_utf8(&bytes[xref_offset..]).unwrap();
        let mut lines = xref_text.lines();
        assert_eq!(lines.next(), Some("xref"));
        let header = lines.next().unwrap();
        let count: usize = header.split_whitespace().nth(1).unwrap().parse().unwrap();
        assert_eq!(lines.next(), Some("0000000000 65535 f "));
        for obj_id in 1..count {
            let line = lines.next().unwrap();
            assert_eq!(line.len(), 19); // 19 bytes + LF = 20-byte xref entry (ISO 32000-1 7.5.4)
            let off: usize = line[..10].parse().unwrap();
            let prefix = format!("{obj_id} 0 obj\n");
            assert!(
                bytes[off..].starts_with(prefix.as_bytes()),
                "object {obj_id} missing at offset {off}"
            );
        }
    }

    #[test]
    fn font_bank_splits_past_256_distinct_glyphs_and_escapes_strings() {
        let mut bank = FontBank::default();
        let face = Face::builtin();
        for code in 0..260_u32 {
            let ch = char::from_u32(0x0100 + code).unwrap();
            let (font_idx, slot, _) = bank.encode(&face, ch, None);
            assert_eq!(font_idx, (code / 256) as usize);
            assert_eq!(slot, (code % 256) as u8);
        }
        assert_eq!(bank.fonts.len(), 2);
        assert_eq!(pdf_escape_literal(r"a(b)c\d"), r"a\(b\)c\\d");
        assert_eq!(pdf_num(f64::NAN), "0");
    }

    #[test]
    fn off_page_glyphs_beyond_ten_ems_are_culled() {
        let font = sample_font();
        let scene = Scene {
            width: 100.0,
            height: 50.0,
            zoom: 1.0,
            clip: (0.0, 0.0, 100.0, 50.0),
            items: vec![Item::Text {
                font,
                color: Rgba::new(0.0, 0.0, 0.0, 1.0),
                glyphs: vec![
                    Glyph {
                        ch: 'X',
                        face: None,
                        id: None,
                        x: 10.0,
                        y: 20.0,
                    },
                    Glyph {
                        ch: 'Y',
                        face: None,
                        id: None,
                        x: 500.0,
                        y: 20.0,
                    },
                ],
                exact: false,
            }],
            ..Scene::default()
        };
        let bytes = write_document(&scene, "D:20260101000000Z");
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("<0058>"));
        assert!(!text.contains("<0059>"));
    }
}
