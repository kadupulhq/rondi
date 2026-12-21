//! The SVG writer of `graph --imgformat SVG`.
//!
//! Written from docs/compatibility/graph-svg.md (SV-1 to SV-62) and
//! black-box runs of RRDtool 1.11.0. The writer knows nothing about graphs:
//! it turns a [`Scene`], the drawing [`super::graph_scene`] builds from the
//! layout, into the document RRDtool writes. Text is written as glyph
//! references, never as characters, so no user text reaches the document
//! as markup (SV-40); the only other text written is numbers and fixed
//! keywords.

use rondi::font::Face;
use std::collections::HashMap;
use std::fmt::Write as _;

/// A colour with channels and alpha from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rgba {
    pub(crate) red: f64,
    pub(crate) green: f64,
    pub(crate) blue: f64,
    pub(crate) alpha: f64,
}

impl Rgba {
    pub(crate) const fn new(red: f64, green: f64, blue: f64, alpha: f64) -> Self {
        Self {
            red,
            green,
            blue,
            alpha,
        }
    }

    /// A colour given as 8-bit channels (`--color`, element colours).
    pub(crate) fn from_bytes([red, green, blue, alpha]: [u8; 4]) -> Self {
        let unit = |channel: u8| f64::from(channel) / 255.0;
        Self::new(unit(red), unit(green), unit(blue), unit(alpha))
    }

    pub(crate) fn with_alpha(self, alpha: f64) -> Self {
        Self { alpha, ..self }
    }

    pub(crate) fn invisible(self) -> bool {
        self.alpha == 0.0
    }
}

/// One step of a path, in unzoomed image coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Segment {
    Move(f64, f64),
    Line(f64, f64),
    Close,
}

pub(crate) type Path = Vec<Segment>;

/// The closed rectangle path RRDtool writes for boxes: from `(x0, y0)`
/// through `(x0, y1)`, `(x1, y1)` and `(x1, y0)`.
pub(crate) fn box_path(x0: f64, y0: f64, x1: f64, y1: f64) -> Path {
    vec![
        Segment::Move(x0, y0),
        Segment::Line(x0, y1),
        Segment::Line(x1, y1),
        Segment::Line(x1, y0),
        Segment::Close,
    ]
}

/// A two-point open path.
pub(crate) fn segment(from: (f64, f64), to: (f64, f64)) -> Path {
    vec![Segment::Move(from.0, from.1), Segment::Line(to.0, to.1)]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cap {
    Butt,
    Round,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Join {
    Miter,
    Round,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pen {
    pub(crate) width: f64,
    pub(crate) cap: Cap,
    pub(crate) join: Join,
    pub(crate) color: Rgba,
    /// Dash lengths; empty for a solid line.
    pub(crate) dashes: Vec<f64>,
    pub(crate) dash_offset: f64,
}

impl Pen {
    /// The 1-wide `butt`/`miter` pen of grid ticks, frames and rules.
    pub(crate) fn thin(width: f64, color: Rgba) -> Self {
        Self {
            width,
            cap: Cap::Butt,
            join: Join::Miter,
            color,
            dashes: Vec::new(),
            dash_offset: 0.0,
        }
    }
}

/// Which way a text run reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Orientation {
    Upright,
    /// Rotated a quarter turn clockwise: reads from top to bottom.
    Down,
    /// Rotated a quarter turn counter-clockwise: reads from bottom to top.
    Up,
    /// Rotated counter-clockwise by any other angle, in degrees from 0
    /// to 360 (the bits of the `f64`, so that fonts can be told apart).
    Turned(u64),
}

impl Orientation {
    /// The orientation of text rotated `degrees` counter-clockwise.
    pub(crate) fn from_degrees(degrees: f64) -> Self {
        let degrees = degrees.rem_euclid(360.0);
        if degrees == 0.0 {
            Self::Upright
        } else if degrees == 90.0 {
            Self::Up
        } else if degrees == 270.0 {
            Self::Down
        } else {
            Self::Turned(degrees.to_bits())
        }
    }

    /// The cosine and sine of the rotation, exact for quarter turns.
    pub(crate) fn turn(self) -> (f64, f64) {
        match self {
            Self::Upright => (1.0, 0.0),
            Self::Up => (0.0, 1.0),
            Self::Down => (0.0, -1.0),
            Self::Turned(bits) => {
                let degrees = f64::from_bits(bits);
                if degrees == 180.0 {
                    (-1.0, 0.0)
                } else {
                    let radians = degrees.to_radians();
                    (radians.cos(), radians.sin())
                }
            }
        }
    }

    /// Whether glyph positions go to 1/256 of a pixel: text turned by
    /// other than a multiple of a quarter turn is placed as computed.
    pub(crate) fn snaps(self) -> bool {
        match self {
            Self::Turned(bits) => f64::from_bits(bits) == 180.0,
            _ => true,
        }
    }
}

/// A face at a size and orientation (SV-41).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Font {
    pub(crate) face: Face,
    /// Points, at the output scale (`--zoom` included).
    pub(crate) size: f64,
    pub(crate) orientation: Orientation,
}

impl Font {
    pub(crate) fn key(&self) -> (Face, u64, Orientation) {
        (self.face.clone(), self.size.to_bits(), self.orientation)
    }
}

/// A glyph's origin on the baseline, in output coordinates.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Glyph {
    pub(crate) ch: char,
    /// The face the glyph is drawn from when it is not the text's own: the
    /// installed face a character the text's face lacks is taken from
    /// (SV-141).
    pub(crate) face: Option<Face>,
    /// The face's glyph for the character, when shaping gave one
    /// ([`rondi::font::Shaped::glyph`]); otherwise the glyph is the
    /// character's own.
    pub(crate) id: Option<u32>,
    pub(crate) x: f64,
    pub(crate) y: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Item {
    /// The whole image in one colour (SV-21).
    Paint(Rgba),
    Fill {
        path: Path,
        color: Rgba,
        clip: bool,
    },
    /// A fill with a linear gradient from `start` (offset 0) at `from` to
    /// `end` (offset 1) at `to` (SV-34).
    Gradient {
        path: Path,
        from: (f64, f64),
        to: (f64, f64),
        start: Rgba,
        end: Rgba,
        clip: bool,
    },
    Stroke {
        path: Path,
        pen: Pen,
        clip: bool,
    },
    /// The outline of the box standing for a character no face has
    /// (SV-141): a black stroke `width` thick of `rect` (left, top, right,
    /// bottom) from `origin`, in unzoomed pixels.
    Boxed {
        origin: (f64, f64),
        rect: (f64, f64, f64, f64),
        width: f64,
    },
    Text {
        font: Font,
        color: Rgba,
        glyphs: Vec<Glyph>,
        /// Glyph origins are written as placed, not rounded to 1/256 px:
        /// the runs of marked-up text (SV-136).
        exact: bool,
    },
}

/// Everything a graph draws, in drawing order (SV-20).
#[derive(Clone, Debug, Default)]
pub(crate) struct Scene {
    /// The unzoomed image size.
    pub(crate) width: f64,
    pub(crate) height: f64,
    pub(crate) zoom: f64,
    /// Whether the PNG writer fits points to the pixel grid (graph-png.md
    /// PN-5); the SVG document does not change with it.
    pub(crate) gridfit: bool,
    /// The rectangle data elements are clipped to, unzoomed (SV-13).
    pub(crate) clip: (f64, f64, f64, f64),
    pub(crate) items: Vec<Item>,
    /// The first drawing error that stopped the scene (SV-118, GR-24,
    /// GR-50, GR-54).
    pub(crate) cairo_error: Option<&'static str>,
    /// Width and height of each legend text as it was drawn, in the order
    /// of the frame's legend (SV-138).
    pub(crate) legend_boxes: Vec<(f64, f64)>,
}

/// SV-10: `%f` from 0.1 up, six significant digits below, then trailing
/// zeros and a trailing point removed.
pub(crate) fn number(value: f64) -> String {
    if value == 0.0 || !value.is_finite() {
        return if value.is_nan() {
            "nan".to_owned()
        } else if value.is_infinite() {
            if value > 0.0 { "inf" } else { "-inf" }.to_owned()
        } else {
            "0".to_owned()
        };
    }
    let magnitude = value.abs();
    let decimals = if magnitude >= 0.1 {
        6
    } else {
        // The zeros between the point and the first significant digit.
        let wide = format!("{magnitude:.40}");
        let fraction = wide.split_once('.').map_or("", |(_, fraction)| fraction);
        fraction.bytes().take_while(|&byte| byte == b'0').count() + 6
    };
    let mut text = format!("{value:.decimals$}");
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    if text == "-0" { "0".to_owned() } else { text }
}

/// SV-12: path coordinates go to the nearest 1/256 of an output pixel, and
/// one halfway between two goes to the even one.
pub(crate) fn snap(value: f64, zoom: f64) -> f64 {
    // Divergence: a coordinate too large to scale is far from any pixel
    // and kept as is, so that a finite coordinate never becomes infinite
    // or NaN; RRDtool's output there was not probed.
    let scaled = value * zoom * 256.0;
    if scaled.is_finite() {
        scaled.round_ties_even() / (zoom * 256.0)
    } else {
        value
    }
}

/// SV-11.
fn color(color: Rgba) -> String {
    format!(
        "rgb({}%, {}%, {}%)",
        number(color.red * 100.0),
        number(color.green * 100.0),
        number(color.blue * 100.0)
    )
}

fn path_data(path: &[Segment], scale: f64, zoom: f64) -> String {
    let mut out = String::new();
    let mut first = None;
    for segment in path {
        let point = |x: f64, y: f64| {
            (
                number(snap(x * scale, zoom / scale)),
                number(snap(y * scale, zoom / scale)),
            )
        };
        match *segment {
            Segment::Move(x, y) => {
                let (x, y) = point(x, y);
                let _ = write!(out, "M {x} {y} ");
                first = Some((x, y));
            }
            Segment::Line(x, y) => {
                let (x, y) = point(x, y);
                let _ = write!(out, "L {x} {y} ");
            }
            Segment::Close => {
                out.push_str("Z ");
                if let Some((x, y)) = &first {
                    let _ = write!(out, "M {x} {y} ");
                }
            }
        }
    }
    out
}

/// A rectangle in output pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rect {
    pub(crate) x0: f64,
    pub(crate) y0: f64,
    pub(crate) x1: f64,
    pub(crate) y1: f64,
}

impl Rect {
    pub(crate) fn intersect(self, other: Self) -> Self {
        Self {
            x0: self.x0.max(other.x0),
            y0: self.y0.max(other.y0),
            x1: self.x1.min(other.x1),
            y1: self.y1.min(other.y1),
        }
    }

    pub(crate) fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    pub(crate) fn within(self, outer: Self) -> bool {
        self.x0 >= outer.x0 && self.y0 >= outer.y0 && self.x1 <= outer.x1 && self.y1 <= outer.y1
    }
}

/// SV-13: the bounding box of a path's points as written, widened by
/// `spread` on every side and rounded outward to whole output pixels.
fn ink_box(path: &[Segment], spread: f64, zoom: f64) -> Option<Rect> {
    // Compatibility: the box is taken from the points after the 1/256 px
    // rounding of SV-12, so a point 0.0001 px above a whole pixel does not
    // widen it by a pixel.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-13.
    // The rounding of `snap`, kept in output pixels so that a point on a
    // whole pixel stays exactly on it.
    let output = |value: f64| {
        let scaled = value * zoom * 256.0;
        if scaled.is_finite() {
            scaled.round() / 256.0
        } else {
            value * zoom
        }
    };
    let mut points = path.iter().filter_map(|segment| match *segment {
        Segment::Move(x, y) | Segment::Line(x, y) => Some((output(x), output(y))),
        Segment::Close => None,
    });
    let (x, y) = points.next()?;
    let mut bounds = Rect {
        x0: x,
        y0: y,
        x1: x,
        y1: y,
    };
    for (x, y) in points {
        bounds.x0 = bounds.x0.min(x);
        bounds.y0 = bounds.y0.min(y);
        bounds.x1 = bounds.x1.max(x);
        bounds.y1 = bounds.y1.max(y);
    }
    let spread = spread * zoom;
    Some(Rect {
        x0: (bounds.x0 - spread).floor(),
        y0: (bounds.y0 - spread).floor(),
        x1: (bounds.x1 + spread).ceil(),
        y1: (bounds.y1 + spread).ceil(),
    })
}

/// What the clip rule decides for one element.
pub(crate) enum Clipping {
    Whole,
    Hidden,
    Within(Rect),
}

/// A glyph definition's character and, when shaping gave one, the face's
/// glyph for it.
type GlyphSource = (char, Option<u32>);

/// The glyphs and definitions a document needs, numbered as first used.
#[derive(Default)]
struct Definitions {
    /// Fonts in order of first use, each with its glyphs in order of first
    /// use.
    fonts: Vec<(Font, Vec<GlyphSource>)>,
    font_numbers: HashMap<(Face, u64, Orientation), usize>,
    /// Glyphs are told apart by the face's glyph where there is one, so
    /// that `e` and a composed `é` differ, and by character otherwise.
    glyph_numbers: HashMap<(usize, Result<u32, char>), usize>,
    /// Clip paths and gradients, in order of first use.
    shapes: String,
    clips: usize,
    gradients: usize,
}

impl Definitions {
    /// The number of `font`, given the next one if it has none.
    fn font(&mut self, font: &Font) -> usize {
        let next_font = self.fonts.len();
        let font_number = *self.font_numbers.entry(font.key()).or_insert(next_font);
        if font_number == next_font {
            self.fonts.push((font.clone(), Vec::new()));
        }
        font_number
    }

    fn glyph(&mut self, font: &Font, ch: char, id: Option<u32>) -> (usize, usize) {
        let font_number = self.font(font);
        let glyphs = &mut self.fonts[font_number].1;
        let next_glyph = glyphs.len();
        let glyph_number = *self
            .glyph_numbers
            .entry((font_number, id.ok_or(ch)))
            .or_insert(next_glyph);
        if glyph_number == next_glyph {
            glyphs.push((ch, id));
        }
        (font_number, glyph_number)
    }

    fn clip(&mut self, rect: Rect) -> usize {
        let id = self.clips;
        self.clips += 1;
        let (x0, y0, x1, y1) = (
            number(rect.x0),
            number(rect.y0),
            number(rect.x1),
            number(rect.y1),
        );
        let _ = write!(
            self.shapes,
            "<clipPath id=\"clip-{id}\">\n<path clip-rule=\"nonzero\" d=\"M {x0} {y0} L {x1} {y0} L {x1} {y1} L {x0} {y1} Z M {x0} {y0} \"/>\n</clipPath>\n"
        );
        id
    }

    fn gradient(
        &mut self,
        from: (f64, f64),
        to: (f64, f64),
        zoom: f64,
        start: Rgba,
        end: Rgba,
    ) -> usize {
        let id = self.gradients;
        self.gradients += 1;
        // Compatibility: the ends of a gradient are written unscaled, and
        // under `--zoom` the gradient carries the zoom as its transform.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-125.
        let transform = if zoom == 1.0 {
            String::new()
        } else {
            let z = number(zoom);
            format!(" gradientTransform=\"matrix({z}, 0, 0, {z}, 0, 0)\"")
        };
        let _ = write!(
            self.shapes,
            "<linearGradient id=\"linear-pattern-{id}\" gradientUnits=\"userSpaceOnUse\" x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"{transform}>\n<stop offset=\"0\" stop-color=\"{}\" stop-opacity=\"{}\"/>\n<stop offset=\"1\" stop-color=\"{}\" stop-opacity=\"{}\"/>\n</linearGradient>\n",
            number(from.0),
            number(from.1),
            number(to.0),
            number(to.1),
            color(start),
            number(start.alpha),
            color(end),
            number(end.alpha),
        );
        id
    }
}

/// The drawing part of the document, with the clip group it has open.
#[derive(Default)]
struct Body {
    text: String,
    /// The rectangle of the open `<g clip-path>` group.
    group: Option<Rect>,
}

impl Body {
    /// Writes `line` for an element the clip rule of SV-13 decided on: in
    /// the clip group of its rectangle, as is, or not at all.
    fn element(&mut self, defs: &mut Definitions, clipping: &Clipping, line: &str) {
        match clipping {
            Clipping::Hidden => return,
            Clipping::Whole => self.unclip(),
            Clipping::Within(rect) => self.clip_to(defs, *rect),
        }
        self.text.push_str(line);
    }

    /// Puts what is written next in the clip group of `rect`.
    fn clip_to(&mut self, defs: &mut Definitions, rect: Rect) {
        // Compatibility: consecutive clipped elements with the same
        // rectangle share one definition and one group; only an element
        // written unclipped ends the group, not one left out.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-13.
        if self.group == Some(rect) {
            return;
        }
        self.unclip();
        let number = defs.clip(rect);
        let _ = writeln!(self.text, "<g clip-path=\"url(#clip-{number})\">");
        self.group = Some(rect);
    }

    /// Closes the open clip group, if any, before unclipped output.
    fn unclip(&mut self) {
        if self.group.take().is_some() {
            self.text.push_str("</g>\n");
        }
    }
}

/// Writes the document for `scene` (SV-1 to SV-50).
pub(crate) fn write_document(scene: &Scene) -> Vec<u8> {
    let zoom = scene.zoom;
    let (width, height) = (scene.width * zoom, scene.height * zoom);
    let (w, h) = (number(width), number(height));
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
    let mut defs = Definitions::default();
    let mut body = Body::default();
    let whole = width.fract() == 0.0 && height.fract() == 0.0;
    let mut paints = 0;
    let items = drop_hidden_paints(&scene.items, whole);
    for item in items {
        match item {
            Item::Paint(paint) => {
                if paint.invisible() {
                    continue;
                }
                body.unclip();
                write_paint(&mut body.text, *paint, (width, height), whole, paints);
                paints += 1;
            }
            Item::Fill { path, color, clip } => {
                if color.invisible() {
                    continue;
                }
                let attributes = format!(
                    "fill-rule=\"nonzero\" fill=\"{}\" fill-opacity=\"{}\"",
                    self::color(*color),
                    number(color.alpha)
                );
                let line = format!(
                    "<path {attributes} d=\"{}\"/>\n",
                    path_data(path, zoom, zoom)
                );
                let clipping = decide(*clip, path, 0.0, zoom, clip_rect, image);
                body.element(&mut defs, &clipping, &line);
            }
            Item::Gradient {
                path,
                from,
                to,
                start,
                end,
                clip,
            } => {
                let clipping = decide(*clip, path, 0.0, zoom, clip_rect, image);
                // The clip definition, when a group starts here, comes
                // before the gradient's (SV-2).
                match clipping {
                    Clipping::Hidden => continue,
                    Clipping::Whole => body.unclip(),
                    Clipping::Within(rect) => body.clip_to(&mut defs, rect),
                }
                let number = defs.gradient(*from, *to, zoom, *start, *end);
                let line = format!(
                    "<path fill-rule=\"nonzero\" fill=\"url(#linear-pattern-{number})\" d=\"{}\"/>\n",
                    path_data(path, zoom, zoom)
                );
                body.text.push_str(&line);
            }
            Item::Stroke { path, pen, clip } => {
                if pen.color.invisible() {
                    continue;
                }
                let line = stroke_line(path, pen, zoom);
                let clipping = decide(*clip, path, pen.width / 2.0, zoom, clip_rect, image);
                body.element(&mut defs, &clipping, &line);
            }
            Item::Boxed {
                origin,
                rect,
                width,
            } => {
                body.unclip();
                body.text.push_str(&box_line(*origin, *rect, *width));
            }
            Item::Text {
                font,
                color,
                glyphs,
                exact,
            } => {
                if color.invisible() || glyphs.is_empty() {
                    continue;
                }
                body.unclip();
                let _ = writeln!(
                    body.text,
                    "<g fill=\"{}\" fill-opacity=\"{}\">",
                    self::color(*color),
                    number(color.alpha)
                );
                // Compatibility: glyph origins are rounded like path
                // points, except in text turned by an angle that is not a
                // multiple of 90 degrees and in marked-up text.
                // Provenance: black-box; docs/compatibility/graph-svg.md
                // SV-12, SV-111, SV-136.
                let place = |value: f64| {
                    if font.orientation.snaps() && !exact {
                        snap(value, 1.0)
                    } else {
                        value
                    }
                };
                for glyph in glyphs {
                    let other = glyph.face.as_ref().map(|face| Font {
                        face: face.clone(),
                        ..font.clone()
                    });
                    let (font_number, glyph_number) =
                        defs.glyph(other.as_ref().unwrap_or(font), glyph.ch, glyph.id);
                    let _ = writeln!(
                        body.text,
                        "<use xlink:href=\"#glyph-{font_number}-{glyph_number}\" x=\"{}\" y=\"{}\"/>",
                        number(place(glyph.x)),
                        number(place(glyph.y))
                    );
                }
                body.text.push_str("</g>\n");
            }
        }
    }
    body.unclip();
    let body = body.text;
    let mut out = String::with_capacity(body.len() + 4096);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let _ = writeln!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">"
    );
    if !defs.fonts.is_empty() || !defs.shapes.is_empty() {
        out.push_str("<defs>\n");
        if !defs.fonts.is_empty() {
            out.push_str("<g>\n");
            for (font_number, (font, glyphs)) in defs.fonts.iter().enumerate() {
                for (glyph_number, &(ch, id)) in glyphs.iter().enumerate() {
                    let _ = writeln!(out, "<g id=\"glyph-{font_number}-{glyph_number}\">");
                    let outline = super::graph_glyphs::outline(ch, id, font);
                    if !outline.is_empty() {
                        let _ = writeln!(out, "<path d=\"{outline}\"/>");
                    }
                    out.push_str("</g>\n");
                }
            }
            out.push_str("</g>\n");
        }
        out.push_str(&defs.shapes);
        out.push_str("</defs>\n");
    }
    out.push_str(&body);
    out.push_str("</svg>\n");
    out.into_bytes()
}

/// SV-21: in the rectangle form an opaque paint covers the ones before it,
/// which are then not written.
pub(crate) fn drop_hidden_paints(items: &[Item], whole: bool) -> Vec<&Item> {
    let last_opaque = whole
        .then(|| {
            items
                .iter()
                .rposition(|item| matches!(item, Item::Paint(paint) if paint.alpha >= 1.0))
        })
        .flatten();
    items
        .iter()
        .enumerate()
        .filter(|(index, item)| {
            !matches!(item, Item::Paint(_)) || last_opaque.is_none_or(|last| *index >= last)
        })
        .map(|(_, item)| item)
        .collect()
}

fn write_paint(
    body: &mut String,
    paint: Rgba,
    (width, height): (f64, f64),
    whole: bool,
    earlier: usize,
) {
    let fill = format!(
        "fill=\"{}\" fill-opacity=\"{}\"",
        color(paint),
        number(paint.alpha)
    );
    if whole {
        let _ = writeln!(
            body,
            "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" {fill}/>",
            number(-0.1 * width),
            number(-0.1 * height),
            number(1.2 * width),
            number(1.2 * height)
        );
    } else {
        let (w, h) = (number(width), number(height));
        let d = if earlier == 0 {
            format!("M 0 0 L 0 {h} L {w} {h} L {w} 0 Z M 0 0 ")
        } else {
            format!("M 0 {h} L {w} {h} L {w} 0 L 0 0 Z M 0 {h} ")
        };
        let _ = writeln!(body, "<path fill-rule=\"nonzero\" {fill} d=\"{d}\"/>");
    }
}

/// SV-141: the outline of a box, as the reference writes it: the corners
/// relative to `origin`, which a transform moves into place.
fn box_line(
    (ox, oy): (f64, f64),
    (left, top, right, bottom): (f64, f64, f64, f64),
    width: f64,
) -> String {
    let [left, top, right, bottom] = [left, top, right, bottom].map(number);
    format!(
        "<path fill=\"none\" stroke-width=\"{}\" stroke-linecap=\"butt\" stroke-linejoin=\"miter\" stroke=\"rgb(0%, 0%, 0%)\" stroke-opacity=\"1\" stroke-miterlimit=\"2\" d=\"M {left} {top} L {right} {top} L {right} {bottom} L {left} {bottom} Z M {left} {top} \" transform=\"matrix(1, 0, 0, 1, {}, {})\"/>\n",
        number(width),
        number(ox),
        number(oy)
    )
}

fn stroke_line(path: &[Segment], pen: &Pen, zoom: f64) -> String {
    let cap = match pen.cap {
        Cap::Butt => "butt",
        Cap::Round => "round",
    };
    let join = match pen.join {
        Join::Miter => "miter",
        Join::Round => "round",
    };
    let mut line = format!(
        "<path fill=\"none\" stroke-width=\"{}\" stroke-linecap=\"{cap}\" stroke-linejoin=\"{join}\" stroke=\"{}\" stroke-opacity=\"{}\"",
        number(pen.width),
        color(pen.color),
        number(pen.color.alpha)
    );
    if !pen.dashes.is_empty() {
        let lengths: Vec<String> = pen.dashes.iter().map(|&length| number(length)).collect();
        let _ = write!(line, " stroke-dasharray=\"{}\"", lengths.join(" "));
        if pen.dash_offset != 0.0 {
            let _ = write!(line, " stroke-dashoffset=\"{}\"", number(pen.dash_offset));
        }
    }
    let _ = write!(
        line,
        " stroke-miterlimit=\"10\" d=\"{}\"",
        path_data(path, 1.0, zoom)
    );
    if zoom != 1.0 {
        let z = number(zoom);
        let _ = write!(line, " transform=\"matrix({z}, 0, 0, {z}, 0, 0)\"");
    }
    line.push_str("/>\n");
    line
}

pub(crate) fn decide(
    clip: bool,
    path: &[Segment],
    spread: f64,
    zoom: f64,
    clip_rect: Rect,
    image: Rect,
) -> Clipping {
    let Some(ink) = ink_box(path, spread, zoom) else {
        return if clip {
            Clipping::Hidden
        } else {
            Clipping::Whole
        };
    };
    let ink = ink.intersect(image);
    // Compatibility: a stroke or fill whose ink box does not overlap the
    // image is not written, clipped or not, whatever the clip rectangle
    // (`--only-graph` puts the rectangle around the image and a little
    // beyond it, and a graph pushed past the right edge of a narrow
    // `--full-size-mode` image has its grid and axis there).
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-142.
    if ink.is_empty() {
        return Clipping::Hidden;
    }
    if !clip {
        return Clipping::Whole;
    }
    if ink.within(clip_rect) {
        return Clipping::Whole;
    }
    let inside = ink.intersect(clip_rect);
    if inside.is_empty() {
        Clipping::Hidden
    } else {
        Clipping::Within(inside)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_follow_sv_10() {
        for (value, text) in [
            (0.0, "0"),
            (-0.0, "0"),
            (1.0, "1"),
            (-48.1, "-48.1"),
            (0.01171875, "0.0117188"),
            (-0.06640625, "-0.0664062"),
            (1.0 / 255.0, "0.00392157"),
            (0.000001234567, "0.00000123457"),
            (0.00000049, "0.00000049"),
            (94.43359375, "94.433594"),
            (0.1, "0.1"),
            (241.2, "241.2"),
            (-20.1, "-20.1"),
        ] {
            assert_eq!(number(value), text, "{value}");
        }
    }

    #[test]
    fn colors_follow_sv_11() {
        let rgba = Rgba::from_bytes([0x10, 0x20, 0x30, 0x80]);
        assert_eq!(color(rgba), "rgb(6.27451%, 12.54902%, 18.823529%)");
        assert_eq!(number(rgba.alpha), "0.501961");
        assert_eq!(
            color(Rgba::new(0.95, 0.95, 0.95, 1.0)),
            "rgb(95%, 95%, 95%)"
        );
    }

    #[test]
    fn coordinates_snap_to_256ths() {
        assert_eq!(number(snap(94.43359375, 1.0)), "94.433594");
        // Halfway between two steps goes to the even one: an underline 722
        // to 1222 units below a baseline at 105 (SV-137).
        assert_eq!(number(snap(105.705078125, 1.0)), "105.703125");
        assert_eq!(number(snap(106.193359375, 1.0)), "106.195312");
        assert_eq!(number(snap(114.439453125, 1.0)), "114.4375");
        assert_eq!(number(snap(90.1777, 2.0)), "90.177734");
        // Coordinates too large to scale stay finite.
        assert_eq!(snap(-1e308, 1.0), -1e308);
        assert_eq!(snap(f64::MAX, 2.0), f64::MAX);
        assert_eq!(snap(5.0, f64::INFINITY), 5.0);
    }

    #[test]
    fn orientations_follow_the_angle() {
        assert_eq!(Orientation::from_degrees(90.0), Orientation::Up);
        assert_eq!(Orientation::from_degrees(-90.0), Orientation::Down);
        assert_eq!(Orientation::from_degrees(360.0), Orientation::Upright);
        let half = Orientation::from_degrees(180.0);
        assert_eq!(half.turn(), (-1.0, 0.0));
        assert!(half.snaps());
        let eighth = Orientation::from_degrees(45.0);
        assert!(!eighth.snaps());
        let (cos, sin) = eighth.turn();
        assert!((cos - sin).abs() < 1e-15 && (cos - 0.5_f64.sqrt()).abs() < 1e-15);
    }

    #[test]
    fn clip_rule_follows_sv_13() {
        let clip = Rect {
            x0: 51.0,
            y0: 14.0,
            x1: 291.0,
            y1: 96.0,
        };
        let image = Rect {
            x0: 0.0,
            y0: 0.0,
            x1: 400.0,
            y1: 200.0,
        };
        let path = vec![Segment::Move(54.0, 95.0), Segment::Line(244.0, 17.05)];
        match decide(true, &path, 1.25, 1.0, clip, image) {
            Clipping::Within(rect) => assert_eq!(
                rect,
                Rect {
                    x0: 52.0,
                    y0: 15.0,
                    x1: 246.0,
                    y1: 96.0
                }
            ),
            _ => panic!("expected a clip"),
        }
    }

    #[test]
    fn elements_outside_the_image_are_not_written() {
        // The clip rectangle of `--only-graph` reaches one pixel beyond the
        // image, but an ink box that only touches the image is not drawn.
        let image = Rect {
            x0: 0.0,
            y0: 0.0,
            x1: 100.0,
            y1: 60.0,
        };
        let clip = Rect {
            x0: 0.0,
            y0: -1.0,
            x1: 100.0,
            y1: 61.0,
        };
        let line = |y: f64| vec![Segment::Move(10.0, y), Segment::Line(90.0, y)];
        // A one pixel wide line at y 60.5 has the box 60..61, touching.
        assert!(matches!(
            decide(true, &line(60.5), 0.5, 1.0, clip, image),
            Clipping::Hidden
        ));
        assert!(matches!(
            decide(true, &line(60.25), 0.5, 1.0, clip, image),
            Clipping::Whole
        ));
        assert!(matches!(
            decide(true, &line(-0.5), 0.5, 1.0, clip, image),
            Clipping::Hidden
        ));
        assert!(matches!(
            decide(true, &line(-0.25), 0.5, 1.0, clip, image),
            Clipping::Whole
        ));
        // Unclipped strokes follow the same rule (a grid line past the
        // right edge of a narrow `--full-size-mode` image).
        let vertical = |x: f64| vec![Segment::Move(x, 5.0), Segment::Line(x, 50.0)];
        assert!(matches!(
            decide(false, &vertical(100.5), 0.3, 1.0, clip, image),
            Clipping::Hidden
        ));
        assert!(matches!(
            decide(false, &vertical(99.5), 0.3, 1.0, clip, image),
            Clipping::Whole
        ));
    }

    #[test]
    fn consecutive_clips_share_a_group() {
        let rect = |x0| Rect {
            x0,
            y0: 14.0,
            x1: 167.0,
            y1: 76.0,
        };
        let mut defs = Definitions::default();
        let mut body = Body::default();
        for clipping in [
            Clipping::Within(rect(51.0)),
            Clipping::Hidden,
            Clipping::Within(rect(51.0)),
            Clipping::Within(rect(58.0)),
            Clipping::Whole,
            Clipping::Within(rect(58.0)),
        ] {
            body.element(&mut defs, &clipping, "e\n");
        }
        body.unclip();
        assert_eq!(
            body.text,
            "<g clip-path=\"url(#clip-0)\">\ne\ne\n</g>\n<g clip-path=\"url(#clip-1)\">\ne\n</g>\ne\n<g clip-path=\"url(#clip-2)\">\ne\n</g>\n"
        );
        assert_eq!(defs.clips, 3);
    }

    #[test]
    fn ink_box_uses_rounded_points() {
        // 50.4999 is written as 50.5 (SV-12), so the box starts at 50.
        let path = vec![Segment::Move(51.0, 50.4999), Segment::Line(170.0, 50.4999)];
        let ink = ink_box(&path, 0.5, 1.0).unwrap();
        assert_eq!((ink.y0, ink.y1), (50.0, 51.0));
        let ink = ink_box(&path, 0.5, 1.5).unwrap();
        assert_eq!((ink.y0, ink.y1), (75.0, 77.0));
    }

    #[test]
    fn a_box_outline_is_one_closed_path_moved_into_place() {
        // SV-141: the corners are relative to the origin the transform
        // gives, and the path is closed and returns to its start.
        let line = box_line((39.0, 93.0), (2.5, -12.5, 14.5, 3.5), 1.0);
        assert!(
            line.contains("d=\"M 2.5 -12.5 L 14.5 -12.5 L 14.5 3.5 L 2.5 3.5 Z M 2.5 -12.5 \"")
        );
        assert!(line.contains("stroke-miterlimit=\"2\""));
        assert!(line.contains("transform=\"matrix(1, 0, 0, 1, 39, 93)\""));
        assert!(line.ends_with("/>\n"));
    }
}
