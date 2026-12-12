//! The PNG writer of `graph`: draws the [`Scene`] the SVG writer also
//! draws onto a [`Canvas`] and encodes it (docs/compatibility/graph-png.md).
//!
//! Every item is drawn as the SVG document describes it: path points on the
//! 1/256 pixel grid (SV-12), strokes with the pen's width, caps, joins and
//! dashes, data items clipped to the graph area (SV-13), glyphs as filled
//! outlines. Nothing here knows about graphs.

use super::graph_glyphs;
use super::graph_raster::{Canvas, Contour, PathOp, Point, Rect, Source, Stroke, flatten};
use super::graph_svg::{Cap, Font, Glyph, Item, Join, Orientation, Rgba, Scene, Segment, snap};
use rondi::font::Face;
use std::collections::HashMap;
use std::io::Write as _;

/// The miter limit of the pen of lines (SV-1, `stroke-miterlimit`).
const MITER_LIMIT: f64 = 10.0;
/// The miter limit of the outline of a box (SV-141).
const BOX_MITER_LIMIT: f64 = 2.0;

/// Draws `scene` on a canvas of `surface` pixels (the image size times the
/// zoom, truncated) and returns the PNG.
pub(crate) fn render(
    scene: &Scene,
    surface: (u32, u32),
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let zoom = scene.zoom;
    let mut painter = Painter {
        canvas: Canvas::new(surface.0, surface.1)?,
        zoom,
        gridfit: scene.gridfit,
        clip: Rect {
            x0: scene.clip.0 * zoom,
            y0: scene.clip.1 * zoom,
            x1: scene.clip.2 * zoom,
            y1: scene.clip.3 * zoom,
        },
        glyphs: HashMap::new(),
    };
    for item in &scene.items {
        painter.draw(item);
    }
    encode(&painter.canvas)
}

/// A glyph's face, size and orientation, character and variant.
type GlyphKey = ((Face, u64, Orientation), char, Option<u32>);

/// How the points of a path are fitted to the pixel grid (PN-5).
#[derive(Clone, Copy)]
enum Fit {
    Off,
    /// A stroke: each point goes to a pixel edge and in from it by `inset`
    /// on both axes. For an axis-aligned dashed hairline only the
    /// coordinate across the line is inset.
    Stroke {
        inset: f64,
        across: Across,
    },
    Fill,
}

/// Which coordinates of a stroke are fitted.
#[derive(Clone, Copy, PartialEq)]
enum Across {
    Both,
    /// A vertical stroke.
    X,
    /// A horizontal stroke.
    Y,
}

impl Fit {
    /// The fit of a stroke given its pen's width before zoom and as drawn.
    fn stroke(gridfit: bool, (pen_width, style): (f64, &Stroke), path: &[Segment]) -> Self {
        let width = style.width;
        if !gridfit || width.is_nan() || width <= 0.0 {
            return Self::Off;
        }
        let half = width / 2.0;
        let fraction = half - half.trunc();
        // Compatibility: a dashed stroke whose pen is thinner than 1 before
        // zoom (a grid line) is fitted across as any stroke, and along its
        // length to the pixel edge without the inset, so that its dashes
        // start on a pixel edge.
        // Provenance: black-box; docs/compatibility/graph-png.md PN-5.
        let across = if style.dashes.is_empty() || pen_width >= 1.0 {
            Across::Both
        } else {
            axis_of(path)
        };
        Self::Stroke {
            inset: if fraction == 0.0 { 1.0 } else { fraction },
            across,
        }
    }

    fn point(self, (x, y): Point) -> Point {
        match self {
            Self::Off => (x, y),
            Self::Stroke { inset, across } => {
                let fitted = ((x + 0.5).floor() - inset, (y - 0.5).ceil() + inset);
                match across {
                    Across::Both => fitted,
                    Across::X => (fitted.0, (y - 0.5).ceil()),
                    Across::Y => ((x + 0.5).floor(), fitted.1),
                }
            }
            Self::Fill => (x.floor(), y.ceil()),
        }
    }
}

/// The axis a path runs along: vertical when its points share x,
/// horizontal when they share y, otherwise neither.
fn axis_of(path: &[Segment]) -> Across {
    let mut points = path.iter().filter_map(|segment| match *segment {
        Segment::Move(x, y) | Segment::Line(x, y) => Some((x, y)),
        Segment::Close => None,
    });
    let Some((x0, y0)) = points.next() else {
        return Across::Both;
    };
    let (mut vertical, mut horizontal) = (true, true);
    for (x, y) in points {
        vertical &= x == x0;
        horizontal &= y == y0;
    }
    match (vertical, horizontal) {
        (true, false) => Across::X,
        (false, true) => Across::Y,
        _ => Across::Both,
    }
}

/// A glyph's outline relative to its origin, flattened.
type Outline = Vec<Contour>;

struct Painter {
    canvas: Canvas,
    zoom: f64,
    /// Whether points are fitted to the pixel grid (PN-5).
    gridfit: bool,
    /// The rectangle data items are clipped to, in pixels.
    clip: Rect,
    /// Outlines by font, character and the face's glyph.
    glyphs: HashMap<GlyphKey, Outline>,
}

impl Painter {
    fn draw(&mut self, item: &Item) {
        match item {
            Item::Paint(color) => self.canvas.paint(*color),
            Item::Fill { path, color, clip } => {
                let source = Source::Solid(*color);
                self.fill(path, source, *clip);
            }
            Item::Gradient {
                path,
                from,
                to,
                start,
                end,
                clip,
            } => {
                let source = Source::Linear {
                    from: (from.0 * self.zoom, from.1 * self.zoom),
                    to: (to.0 * self.zoom, to.1 * self.zoom),
                    start: *start,
                    end: *end,
                };
                self.fill(path, source, *clip);
            }
            Item::Stroke { path, pen, clip } => {
                let style = Stroke {
                    width: pen.width * self.zoom,
                    cap: pen.cap,
                    join: pen.join,
                    miter_limit: MITER_LIMIT,
                    dashes: pen.dashes.iter().map(|length| length * self.zoom).collect(),
                    dash_offset: pen.dash_offset * self.zoom,
                };
                let fit = Fit::stroke(self.gridfit, (pen.width, &style), path);
                let contours = flatten(self.device_ops(path, fit));
                let clip = clip.then_some(self.clip);
                self.canvas.stroke(&contours, &style, pen.color, clip);
            }
            Item::Boxed {
                origin,
                rect,
                width,
            } => self.boxed(*origin, *rect, *width),
            Item::Text {
                font,
                color,
                glyphs,
                exact,
            } => self.text(font, *color, glyphs, *exact),
        }
    }

    fn fill(&mut self, path: &[Segment], source: Source, clip: bool) {
        let fit = if self.gridfit { Fit::Fill } else { Fit::Off };
        let contours = flatten(self.device_ops(path, fit));
        let clip = clip.then_some(self.clip);
        self.canvas.fill(&contours, source, clip);
    }

    /// The path in pixels of the image, its points fitted and then on the
    /// 1/256 grid.
    fn device_ops(&self, path: &[Segment], fit: Fit) -> Vec<PathOp> {
        let point = |x: f64, y: f64| {
            let (x, y) = fit.point((x * self.zoom, y * self.zoom));
            (snap(x, 1.0), snap(y, 1.0))
        };
        path.iter()
            .map(|segment| match *segment {
                Segment::Move(x, y) => PathOp::Move(point(x, y)),
                Segment::Line(x, y) => PathOp::Line(point(x, y)),
                Segment::Close => PathOp::Close,
            })
            .collect()
    }

    /// The black outline of a box (SV-141); boxes are drawn unzoomed only.
    fn boxed(
        &mut self,
        (ox, oy): Point,
        (left, top, right, bottom): (f64, f64, f64, f64),
        width: f64,
    ) {
        let corner = |x: f64, y: f64| (ox + x, oy + y);
        let contours = flatten([
            PathOp::Move(corner(left, top)),
            PathOp::Line(corner(right, top)),
            PathOp::Line(corner(right, bottom)),
            PathOp::Line(corner(left, bottom)),
            PathOp::Close,
        ]);
        let style = Stroke {
            width,
            cap: Cap::Butt,
            join: Join::Miter,
            miter_limit: BOX_MITER_LIMIT,
            dashes: Vec::new(),
            dash_offset: 0.0,
        };
        let black = Rgba::new(0.0, 0.0, 0.0, 1.0);
        self.canvas.stroke(&contours, &style, black, None);
    }

    fn text(&mut self, font: &Font, color: Rgba, glyphs: &[Glyph], exact: bool) {
        // Glyph origins are rounded like path points, except in text turned
        // by an angle that is not a multiple of 90 degrees and in marked-up
        // text (SV-12, SV-111, SV-136).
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
            let font = other.as_ref().unwrap_or(font);
            let outline = self
                .glyphs
                .entry((font.key(), glyph.ch, glyph.id))
                .or_insert_with(|| flatten(graph_glyphs::path_ops(glyph.ch, glyph.id, font)));
            let shape = moved(outline, (place(glyph.x), place(glyph.y)));
            self.canvas.fill(&shape, Source::Solid(color), None);
        }
    }
}

/// `outline` with every point moved by `by`.
fn moved(outline: &[Contour], by: Point) -> Vec<Contour> {
    outline
        .iter()
        .map(|contour| Contour {
            points: contour
                .points
                .iter()
                .map(|&(x, y)| (x + by.0, y + by.1))
                .collect(),
            closed: contour.closed,
        })
        .collect()
}

/// Writes the canvas as RRDtool does: 8-bit RGB when no pixel is
/// transparent and RGBA otherwise, with a white `bKGD` chunk before the
/// image data (graph-png.md PN-1, PN-2).
fn encode(canvas: &Canvas) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let width = canvas.width();
    let height = canvas.height();
    let opaque = (0..height)
        .filter(|&y| y == 0 || canvas.row(y) != canvas.row(y - 1))
        .all(|y| {
            canvas
                .row(y)
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 255)
        });
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width as u32, height as u32);
        encoder.set_color(if opaque {
            png::ColorType::Rgb
        } else {
            png::ColorType::Rgba
        });
        encoder.set_depth(png::BitDepth::Eight);
        // The adaptive filter costs most of the time on a large image (its
        // trial filters per row) for a file up to 12% smaller than the fixed
        // Up filter's, which stays within 6% of RRDtool's file sizes.
        encoder.set_filter(png::Filter::Up);
        let mut writer = encoder.write_header()?;
        writer.write_chunk(png::chunk::bKGD, &[0, 255, 0, 255, 0, 255])?;
        let mut stream = writer.stream_writer()?;
        let mut row = Vec::with_capacity(width * 4);
        for y in 0..height {
            // Rows that repeat the one above (the flat areas of a graph)
            // keep its encoding.
            if y == 0 || canvas.row(y) != canvas.row(y - 1) {
                row.clear();
                for pixel in canvas.row(y).as_chunks::<4>().0 {
                    let straight = unpremultiplied(pixel);
                    row.extend_from_slice(if opaque { &straight[..3] } else { &straight });
                }
            }
            stream.write_all(&row)?;
        }
        stream.finish()?;
    }
    Ok(output)
}

/// The straight RGBA of a premultiplied pixel, rounded.
fn unpremultiplied(pixel: &[u8]) -> [u8; 4] {
    let alpha = u32::from(pixel[3]);
    if alpha == 0 || alpha == 255 {
        return if alpha == 0 {
            [0; 4]
        } else {
            [pixel[0], pixel[1], pixel[2], 255]
        };
    }
    let channel = |value: u8| ((u32::from(value) * 255 + alpha / 2) / alpha).min(255) as u8;
    [
        channel(pixel[0]),
        channel(pixel[1]),
        channel(pixel[2]),
        pixel[3],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(items: Vec<Item>) -> Scene {
        Scene {
            width: 8.0,
            height: 4.0,
            zoom: 1.0,
            clip: (0.0, 0.0, 8.0, 4.0),
            items,
            ..Scene::default()
        }
    }

    /// The color type and the chunk names of a PNG.
    fn chunks(png: &[u8]) -> (u8, Vec<String>) {
        let mut names = Vec::new();
        let mut at = 8;
        while at + 8 <= png.len() {
            let length = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
            names.push(String::from_utf8_lossy(&png[at + 4..at + 8]).into_owned());
            at += 12 + length;
        }
        (png[25], names)
    }

    fn decode(png: &[u8]) -> Vec<u8> {
        let mut reader = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .unwrap();
        let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
        let frame = reader.next_frame(&mut buffer).unwrap();
        buffer.truncate(frame.buffer_size());
        buffer
    }

    #[test]
    fn an_opaque_image_is_rgb_with_a_white_background_chunk() {
        let paint = Item::Paint(Rgba::new(0.95, 0.5, 0.0, 1.0));
        let png = render(&scene(vec![paint]), (8, 4)).unwrap();
        let (color, mut names) = chunks(&png);
        names.dedup();
        assert_eq!(color, 2);
        assert_eq!(names, ["IHDR", "bKGD", "IDAT", "IEND"]);
        assert_eq!(&decode(&png)[..3], [243, 128, 0]);
    }

    #[test]
    fn a_transparent_pixel_makes_the_image_rgba_and_unpremultiplied() {
        let fill = Item::Fill {
            path: vec![
                Segment::Move(0.0, 0.0),
                Segment::Line(4.0, 0.0),
                Segment::Line(4.0, 4.0),
                Segment::Line(0.0, 4.0),
                Segment::Close,
            ],
            color: Rgba::new(1.0, 0.0, 0.0, 128.0 / 255.0),
            clip: false,
        };
        let png = render(&scene(vec![fill]), (8, 4)).unwrap();
        assert_eq!(chunks(&png).0, 6);
        let pixels = decode(&png);
        assert_eq!(&pixels[..4], [255, 0, 0, 128]);
        assert_eq!(&pixels[16..20], [0, 0, 0, 0]);
    }

    #[test]
    fn data_items_are_clipped_and_zoom_scales_the_drawing() {
        let square = |clip| Item::Fill {
            path: vec![
                Segment::Move(0.0, 0.0),
                Segment::Line(8.0, 0.0),
                Segment::Line(8.0, 4.0),
                Segment::Line(0.0, 4.0),
                Segment::Close,
            ],
            color: Rgba::new(0.0, 0.0, 0.0, 1.0),
            clip,
        };
        let mut clipped = scene(vec![
            Item::Paint(Rgba::new(1.0, 1.0, 1.0, 1.0)),
            square(true),
        ]);
        clipped.clip = (2.0, 0.0, 4.0, 4.0);
        let pixels = decode(&render(&clipped, (8, 4)).unwrap());
        let red_of = |x: usize| pixels[x * 3];
        assert_eq!(
            [red_of(1), red_of(2), red_of(3), red_of(4)],
            [255, 0, 0, 255]
        );
        let mut zoomed = scene(vec![
            Item::Paint(Rgba::new(1.0, 1.0, 1.0, 1.0)),
            square(false),
        ]);
        zoomed.zoom = 2.0;
        zoomed.width = 4.0;
        zoomed.height = 2.0;
        let pixels = decode(&render(&zoomed, (8, 4)).unwrap());
        assert!(
            pixels
                .as_chunks::<3>()
                .0
                .iter()
                .all(|pixel| *pixel == [0, 0, 0])
        );
    }

    #[test]
    fn a_stroke_uses_the_pens_width_and_dashes() {
        let line = |dashes: Vec<f64>| Item::Stroke {
            path: vec![Segment::Move(0.0, 2.0), Segment::Line(8.0, 2.0)],
            pen: super::super::graph_svg::Pen {
                dashes,
                ..super::super::graph_svg::Pen::thin(2.0, Rgba::new(0.0, 0.0, 0.0, 1.0))
            },
            clip: false,
        };
        let white = Item::Paint(Rgba::new(1.0, 1.0, 1.0, 1.0));
        let pixels = decode(&render(&scene(vec![white.clone(), line(vec![])]), (8, 4)).unwrap());
        let column = |x: usize, y: usize| pixels[(y * 8 + x) * 3];
        assert_eq!(
            [column(3, 0), column(3, 1), column(3, 2), column(3, 3)],
            [255, 0, 0, 255]
        );
        let pixels = decode(&render(&scene(vec![white, line(vec![2.0, 2.0])]), (8, 4)).unwrap());
        let row: Vec<u8> = (0..8).map(|x| pixels[(8 + x) * 3]).collect();
        assert_eq!(row, [0, 0, 255, 255, 0, 0, 255, 255]);
    }
}
