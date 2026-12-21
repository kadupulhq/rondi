//! Builds the drawing of a graph for the SVG writer from the layout the
//! PNG renderer also uses: the frame, the value range and the placed
//! legend. Written from docs/compatibility/graph-svg.md (SV-13 to SV-36,
//! SV-119 to SV-125) and black-box runs of RRDtool 1.11.0.

use super::graph_args::{ColorTag, GraphArgs, LegendPlacement, YGrid};
use super::graph_grid;
use super::graph_svg::{
    Cap, Font, Glyph, Item, Join, Orientation, Path, Pen, Rgba, Scene, Segment, box_path, segment,
    snap,
};
use rondi::ArgText;
use rondi::font::{
    Face, Lean, Shaped, Source, alone_reach, box_is_early, default_face, draw_box, follows_feed,
    italic_extra, paragraph_edges, split_lines,
};
use rondi::graph::{Graph, Kind};
use rondi::layout::{Faces, Frame, Sizes, ValueRange};

/// The width of `text`, a piece of argument text, as the drawing measures
/// it.
fn text_width(
    face: impl std::borrow::Borrow<Face>,
    text: &str,
    size: f64,
    tab: f64,
    skip: f64,
) -> f64 {
    face.borrow()
        .width_text(&ArgText::drawn_pieces(text), size, tab, skip)
}

/// The items of a box: its outline, written from `(x - run, y + down)`,
/// then each digit as a text of its own, for a text whose baseline starts at
/// `(x, y)` with the box's pen `step` along it (SV-141).
fn box_items(
    drawing: &rondi::font::BoxDrawing,
    (x, y): (f64, f64),
    (run, step, down): (f64, f64, f64),
    orientation: Orientation,
    color: Rgba,
) -> Vec<Item> {
    let (left, top, right, bottom) = drawing.outline;
    let mut items = vec![Item::Boxed {
        origin: (x - run, y + down),
        rect: (
            run + step + left,
            top - down,
            run + step + right,
            bottom - down,
        ),
        width: drawing.stroke,
    }];
    let font = Font {
        face: default_face().clone(),
        size: drawing.digit_size,
        orientation,
    };
    for &(digit, dx, dy) in &drawing.digits {
        items.push(Item::Text {
            font: font.clone(),
            color,
            glyphs: vec![Glyph {
                ch: digit,
                face: None,
                id: None,
                x: x + step + dx,
                y: y + dy,
            }],
            exact: false,
        });
    }
    items
}

/// The width and height of `text`, a piece of argument text, as a block of
/// lines as the drawing measures it.
fn block_size(face: &Face, text: &str, size: f64, tab: f64, skip: f64) -> (f64, f64) {
    face.block(&ArgText::drawn_pieces(text), size, tab, skip)
}

/// The colours of the graph parts (SV-11): RRDtool's defaults, then
/// `--color`.
struct Palette {
    back: Rgba,
    canvas: Rgba,
    shade_a: Rgba,
    shade_b: Rgba,
    grid: Rgba,
    major_grid: Rgba,
    font: Rgba,
    axis: Rgba,
    frame: Rgba,
    arrow: Rgba,
}

impl Palette {
    fn new(colors: &[(ColorTag, [u8; 4])]) -> Self {
        // Compatibility: the default colours as fractions, not bytes.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-11.
        let mut palette = Self {
            back: Rgba::new(0.95, 0.95, 0.95, 1.0),
            canvas: Rgba::new(1.0, 1.0, 1.0, 1.0),
            shade_a: Rgba::new(0.81, 0.81, 0.81, 1.0),
            shade_b: Rgba::new(0.62, 0.62, 0.62, 1.0),
            grid: Rgba::new(0.56, 0.56, 0.56, 0.75),
            major_grid: Rgba::new(0.87, 0.31, 0.31, 0.6),
            font: Rgba::new(0.0, 0.0, 0.0, 1.0),
            axis: Rgba::new(0.12, 0.12, 0.12, 1.0),
            frame: Rgba::new(0.0, 0.0, 0.0, 1.0),
            arrow: Rgba::new(0.5, 0.12, 0.12, 1.0),
        };
        for &(tag, bytes) in colors {
            let color = Rgba::from_bytes(bytes);
            let slot = match tag {
                ColorTag::Back => &mut palette.back,
                ColorTag::Canvas => &mut palette.canvas,
                ColorTag::ShadeA => &mut palette.shade_a,
                ColorTag::ShadeB => &mut palette.shade_b,
                ColorTag::Grid => &mut palette.grid,
                ColorTag::MajorGrid => &mut palette.major_grid,
                ColorTag::Font => &mut palette.font,
                ColorTag::Axis => &mut palette.axis,
                ColorTag::Frame => &mut palette.frame,
                ColorTag::Arrow => &mut palette.arrow,
            };
            *slot = color;
        }
        palette
    }
}

/// The plot rectangle and value scale in image pixels.
#[derive(Clone, Copy)]
struct Plot {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    width: i64,
    start: i64,
    end: i64,
    min: f64,
    max: f64,
    /// The larger magnitude of the bounds before rounding (the y labels).
    extent: f64,
    /// `--logarithmic`: values are placed by their logarithm.
    logarithmic: bool,
    /// The logarithmic scale, when the range has one.
    log_scale: Option<graph_grid::LogScale>,
}

impl Plot {
    /// The pixel row of a value; on a logarithmic scale 0 lies infinitely
    /// low and a negative value is NaN.
    fn y(&self, value: f64) -> f64 {
        if !self.logarithmic {
            return self.bottom
                - (value - self.min) * (self.bottom - self.top) / (self.max - self.min);
        }
        self.log_scale
            .map_or(f64::NAN, |scale| self.bottom - scale.offset(value))
    }

    /// The pixel row of a data value (LINE, AREA): as [`Self::y`], except
    /// that the value is first limited to nine range spans beyond either
    /// end, and that a logarithmic graph puts every value below its range,
    /// 0 and negative values included, on the bottom edge. An infinite
    /// value lies on the top or bottom edge.
    fn data_y(&self, value: f64) -> f64 {
        // Compatibility: a data value is limited to min − 9·span ..
        // max + 9·span (span = max − min) before it is placed, on either
        // scale, so that far values lie nine graph heights outside it on a
        // linear scale and at the position of that limit on a logarithmic
        // one.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-126.
        // Compatibility: an infinite value lies on the top edge (positive)
        // or the bottom edge (negative) on either scale, whatever the range.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-135.
        if value == f64::INFINITY {
            return self.top;
        }
        if value == f64::NEG_INFINITY {
            return self.bottom;
        }
        let span = self.max - self.min;
        let (low, high) = (self.min - 9.0 * span, self.max + 9.0 * span);
        // Compatibility: the upper limit is applied first and the lower one
        // after it, so on a range that stays inverted (lower limit above
        // the upper one) every value ends at the lower limit.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-126.
        // Comparisons keep NaN (an unknown value) and a NaN limit as they are.
        let mut value = value;
        if value > high {
            value = high;
        }
        if value < low {
            value = low;
        }
        // Compatibility: under `--logarithmic` values below the range lie
        // on the bottom edge, not below it.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-124.
        if self.logarithmic && value < self.min {
            self.bottom
        } else {
            self.y(value)
        }
    }

    /// The pixel column of a time (SV-100).
    fn x(&self, time: f64) -> f64 {
        // Compatibility: the time is scaled by the pixels of a second and
        // added to the left edge before the fraction is cut off; the
        // aarch64 reference fuses the two steps, which decides the column
        // of a time that falls on the edge of a pixel.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-100.
        let per_second = self.width as f64 / (self.end - self.start) as f64;
        let elapsed = time - self.start as f64;
        #[cfg(target_arch = "aarch64")]
        let column = per_second.mul_add(elapsed, self.left);
        #[cfg(not(target_arch = "aarch64"))]
        let column = per_second * elapsed + self.left;
        // A graph of no seconds has no pixels per second; the aarch64
        // reference then puts every time in column 0.
        if column.is_nan() {
            return 0.0;
        }
        column.trunc()
    }
}

/// The side of the graph a y label is on.
#[derive(Clone, Copy)]
enum Side {
    Left,
    Right,
}

/// What builds the scene, kept together to pass around.
/// One line of a text without markup and how far it reaches from its
/// baseline.
struct LineBox {
    text: String,
    width: f64,
    /// Whether a line feed ends the line before this one.
    feed: bool,
    ascent: f64,
    descent: f64,
}

/// Where the box of a character is and how its line is made.
struct BoxAt {
    ch: char,
    size: f64,
    /// The run's start on its baseline.
    origin: (f64, f64),
    /// How far along the run the box's pen is.
    step: f64,
    /// Whether the run holds nothing but boxes.
    alone: bool,
}

struct Builder<'a> {
    im: &'a Graph,
    options: &'a GraphArgs,
    sizes: Sizes,
    faces: Faces,
    /// The legend tab stop distance, as the layout measures it.
    tab: f64,
    palette: Palette,
    plot: Plot,
    zoom: f64,
    /// The room of the right axis (graph.md GR-61), 0 without one.
    right_axis_width: f64,
    items: Vec<Item>,
    /// How many items were drawn when drawing stopped, and the message it
    /// latched (SV-118, GR-24, GR-50, GR-54).
    halted_at: Option<(usize, &'static str)>,
    /// With `--pango-markup`, the text the one layout shows: a text that
    /// does not parse as markup is drawn as this instead (SV-138).
    held: rondi::layout::markup::Held,
    /// Where the marked-up line being drawn starts, which the boxes in its
    /// runs are placed from (SV-141).
    line_start: Option<f64>,
    /// The middle a text with line breaks is centred on, for the next
    /// `runs()` (SV-141).
    centre: Option<f64>,
    /// How far the bottom of the text is below the baseline of the line
    /// being drawn, when it is not the last line: the outlines of its
    /// boxes are written from there (SV-141).
    later: Option<f64>,
    /// Whether the text being drawn may start the whole text (SV-141).
    lead_allowed: bool,
    /// Whether the next `glyphs()` call starts the whole text.
    lead: bool,
    /// The shaping of the run being drawn, when its layout has it.
    preshaped: Option<Vec<Shaped>>,
    /// Whether the marked-up line being drawn holds nothing but boxes, as
    /// its runs say one by one (SV-141).
    line_alone: Option<bool>,
    /// Whether the marked-up line being drawn has a box as its last
    /// character so far (SV-141).
    after_box: Option<bool>,
    /// How the next run is slanted (SV-141).
    lean: Lean,
    /// How far apart the baselines of that text's lines are, when it is
    /// not by the lines' own heights.
    pitch: Option<f64>,
    legend_boxes: Vec<(f64, f64)>,
}

/// Builds the scene of a laid-out graph.
pub(crate) fn build(
    im: &Graph,
    options: &GraphArgs,
    layout: &rondi::layout::Options,
    frame: &Frame,
    range: &ValueRange,
) -> Scene {
    let left = frame.graph_left as f64;
    let top = frame.graph_top as f64;
    let plot = Plot {
        left,
        top,
        right: left + frame.graph_width as f64,
        bottom: top + frame.graph_height as f64,
        width: frame.graph_width,
        start: im.start,
        end: im.end,
        min: range.min,
        max: range.max,
        extent: range.extent,
        logarithmic: options.logarithmic,
        log_scale: options
            .logarithmic
            .then(|| graph_grid::LogScale::new(range.min, range.max, frame.graph_height as f64))
            .flatten(),
    };
    let mut builder = Builder {
        im,
        options,
        sizes: layout.sizes,
        faces: layout.faces.clone(),
        tab: if layout.tab_margin {
            (layout.tab_width + 2.0 * layout.sizes.legend).floor()
        } else {
            layout.tab_width
        },
        palette: Palette::new(&options.colors),
        plot,
        zoom: options.zoom,
        right_axis_width: rondi::layout::right_axis_width(layout) as f64,
        items: Vec::new(),
        halted_at: None,
        held: rondi::layout::markup::Held::new(&frame.held),
        line_start: None,
        centre: None,
        later: None,
        lead_allowed: true,
        lead: false,
        after_box: None,
        line_alone: None,
        preshaped: None,
        lean: Lean::None,
        pitch: None,
        legend_boxes: Vec::new(),
    };
    let (width, height) = (frame.image_width as f64, frame.image_height as f64);
    builder.items.push(Item::Paint(builder.palette.back));
    if options.only_graph {
        builder.items.push(Item::Paint(builder.palette.canvas));
    } else {
        builder.canvas();
    }
    builder.data();
    if !options.only_graph {
        builder.shading(width, height);
        builder.x_grid();
        builder.y_grid();
        builder.vertical_labels();
        builder.title(width);
        builder.tag_and_watermark(width, height);
        builder.legend(&frame.legend);
        builder.axis();
    }
    builder.rules();
    let mut items = builder.items;
    let cairo_error = builder.halted_at.map(|(drawn, error)| {
        items.truncate(drawn);
        error
    });
    Scene {
        width,
        height,
        zoom: options.zoom,
        gridfit: options.gridfit,
        clip: (plot.left, plot.top - 1.0, plot.right, plot.bottom + 1.0),
        items,
        cairo_error,
        legend_boxes: builder.legend_boxes,
    }
}

/// Whether a non-empty dash list is rejected: any length is negative or
/// NaN, or every length is zero (GR-24, GR-50, GR-54).
fn is_invalid_dash(dashes: &[f64]) -> bool {
    !dashes.is_empty()
        && (dashes.iter().any(|&d| d.is_nan() || d < 0.0) || dashes.iter().all(|&d| d == 0.0))
}

fn polygon(points: &[(f64, f64)]) -> Path {
    let mut path: Path = points
        .iter()
        .enumerate()
        .map(|(index, &(x, y))| {
            if index == 0 {
                Segment::Move(x, y)
            } else {
                Segment::Line(x, y)
            }
        })
        .collect();
    path.push(Segment::Close);
    path
}

fn open_path(points: &[(f64, f64)]) -> Path {
    let mut path = polygon(points);
    path.pop();
    path
}

/// Each run of known values: its first column and the pixel heights of
/// its columns.
fn runs(heights: &[Option<f64>]) -> Vec<(usize, Vec<f64>)> {
    let mut runs = Vec::new();
    let mut column = 0;
    while column < heights.len() {
        if heights[column].is_none() {
            column += 1;
            continue;
        }
        let first = column;
        let mut run = Vec::new();
        while let Some(Some(height)) = heights.get(column) {
            run.push(*height);
            column += 1;
        }
        runs.push((first, run));
    }
    runs
}

/// The step outline of `heights` from column `first`, as points from its
/// first column to the end of its last (SV-30, SV-32).
fn steps(left: f64, first: usize, heights: &[f64], slope: bool) -> Vec<(f64, f64)> {
    let x = |column: usize| left + column as f64;
    let rise = if slope { 1.0 } else { 0.0 };
    let mut points = vec![(x(first) + rise, heights[0])];
    for (offset, pair) in heights.windows(2).enumerate() {
        if pair[0] != pair[1] {
            let at = x(first + offset + 1);
            points.push((at, pair[0]));
            points.push((at + rise, pair[1]));
        }
    }
    points.push((x(first + heights.len()), heights[heights.len() - 1]));
    points
}

/// A point as it is written, in 1/256 of an output pixel (SV-12).
fn written((x, y): (f64, f64), zoom: f64) -> (f64, f64) {
    (snap(x, zoom) * zoom * 256.0, snap(y, zoom) * zoom * 256.0)
}

/// The points of the outline of a line or area that are written (SV-32):
/// a point that repeats the one before it is left out, and so is one that
/// lies on the straight line from the point before it to the point after
/// it.
fn written_points(points: &[(f64, f64)], zoom: f64) -> Vec<(f64, f64)> {
    // Compatibility: both tests are made on the coordinates as written.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-32.
    let written = |point: (f64, f64)| written(point, zoom);
    let mut kept: Vec<(f64, f64)> = Vec::with_capacity(points.len());
    for &point in points {
        let to = written(point);
        while let Some(&last) = kept.last() {
            let at = written(last);
            let before = kept.len().checked_sub(2).map(|index| written(kept[index]));
            if at == to || before.is_some_and(|from| continues(from, at, to)) {
                kept.pop();
            } else {
                break;
            }
        }
        kept.push(point);
    }
    kept
}

/// The points of a closed outline that are written, or `None` for an
/// outline that encloses nothing (SV-32).
fn written_outline(points: &[(f64, f64)], zoom: f64) -> Option<Vec<(f64, f64)>> {
    let mut points = written_points(points, zoom);
    // Compatibility: the outline closes itself, so a last point on its
    // first, or on the straight line back to its first, is not written.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-32.
    let written = |point: (f64, f64)| written(point, zoom);
    while let [first, .., before, last] = points[..] {
        let closes = written(last) == written(first)
            || continues(written(before), written(last), written(first));
        if !closes {
            break;
        }
        points.pop();
    }
    (points.len() >= 3).then_some(points)
}

/// Whether the step from `at` to `to` goes on in the direction of the
/// step from `from` to `at`.
fn continues(from: (f64, f64), at: (f64, f64), to: (f64, f64)) -> bool {
    let (ax, ay) = (at.0 - from.0, at.1 - from.1);
    let (bx, by) = (to.0 - at.0, to.1 - at.1);
    ax * by == ay * bx && ax * bx + ay * by > 0.0
}

/// The closed outline of a run of an `AREA` from column `first` (SV-33):
/// down the first column, along the lower edge, then back along the upper
/// edge.
fn area_outline(
    left: f64,
    first: usize,
    upper: &[f64],
    lower: &[f64],
    slope: bool,
) -> Vec<(f64, f64)> {
    let forward = steps(left, first, lower, slope);
    let backward = steps(left, first, upper, slope);
    let mut points = vec![backward[0]];
    points.extend(forward);
    points.extend(backward.iter().skip(1).rev());
    points
}

/// Drops the points at the end of a closed outline that return to its first
/// point as written.
fn leave_start(points: &mut Vec<(f64, f64)>, zoom: f64) {
    // Compatibility: a gradient area's outline does not end on its first
    // point, as a plain area's does not (SV-32); points on the straight
    // line back to it stay, since each slope is a quad of its own.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-125.
    while points.len() > 1 && written(points[points.len() - 1], zoom) == written(points[0], zoom) {
        points.pop();
    }
}

/// One gradient fill of an `AREA`: its path and the ends of its gradient.
#[derive(Clone, Debug, PartialEq)]
struct Quad {
    path: Path,
    from: (f64, f64),
    to: (f64, f64),
}

/// The gradient fills cut from one closed outline of an `AREA`, every
/// point of it and not only the points as written (SV-34, SV-125).
fn gradient_quads(outline: &[(f64, f64)], gradient: f64, zoom: f64) -> Vec<Quad> {
    // A point that repeats the one before it takes no part.
    let mut points = outline.to_vec();
    points.dedup();
    let (Some(&start), Some(&(_, reference))) = (points.first(), points.get(1)) else {
        return Vec::new();
    };
    // Divergence: a gradient height that is not finite (`gradheight=inf`
    // or `nan`) is taken as the largest double or 0, and gradient ends are
    // kept finite, so that no end point is infinite or NaN; RRDtool's
    // output there was not probed.
    let gradient = if gradient.is_nan() {
        0.0
    } else {
        gradient.clamp(-f64::MAX, f64::MAX)
    };
    let finite = |y: f64| y.clamp(-f64::MAX, f64::MAX);
    // Compatibility: each segment of the outline after its first point,
    // closed back to one pixel right of that point, that is not upright
    // and does not end, as written, on the height of the outline's second point is a
    // quad hanging from that height, with its own gradient anchored at the
    // segment's middle height.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-125.
    let closing = (start.0 + 1.0, start.1);
    let ends = points[2.min(points.len())..]
        .iter()
        .copied()
        .chain(std::iter::once(closing));
    ends.clone()
        .zip(ends.skip(1))
        .filter(|&((xa, _), (xb, yb))| {
            xa != xb && written((xb, yb), zoom).1 != written((xb, reference), zoom).1
        })
        .map(|((xa, ya), (xb, yb))| {
            let centre = (ya + yb) / 2.0;
            let (y1, y2) = if gradient > 0.0 {
                (centre + gradient, centre)
            } else if gradient == 0.0 {
                (reference, centre)
            } else {
                (reference, reference + gradient)
            };
            Quad {
                path: polygon(&[(xa, reference), (xa, yb), (xb, yb), (xb, reference)]),
                from: (xa, finite(y1)),
                to: (xb, finite(y2)),
            }
        })
        .collect()
}

impl Builder<'_> {
    fn halt(&mut self, error: &'static str) {
        self.halted_at.get_or_insert((self.items.len(), error));
    }

    fn text_font(&self, face: &Face, size: f64, orientation: Orientation) -> Font {
        Font {
            face: face.clone(),
            size: size * self.zoom,
            orientation,
        }
    }

    /// A run of text in `face` from `(x, y)` on the baseline, in image
    /// pixels.
    fn text(
        &mut self,
        text: &str,
        face: &Face,
        size: f64,
        start: (f64, f64),
        orientation: Orientation,
        color: Rgba,
    ) {
        self.text_block(text, face, size, start, orientation, color, (None, None));
    }

    /// `text()` for a text that may have line breaks. The lines hang one
    /// under the other from the baseline of the first, each starting at
    /// the same edge, `pitch` pixels apart when it is given and by their
    /// own heights otherwise.
    // Compatibility: axis labels and the tag pass through the layout that
    // markup texts use, so they are what a later text that does not parse
    // is drawn as.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-138,
    // SV-141.
    #[allow(clippy::too_many_arguments)]
    fn text_block(
        &mut self,
        text: &str,
        face: &Face,
        size: f64,
        (x, y): (f64, f64),
        orientation: Orientation,
        color: Rgba,
        (pitch, centre): (Option<f64>, Option<f64>),
    ) {
        if self.options.pango_markup {
            self.held.set(text);
        }
        if split_lines(text).len() == 1 && centre.is_none() {
            self.lead = self.lead_allowed;
            self.glyphs(text, face, size, (x, y), orientation, color);
            return;
        }
        let (cos, sin) = orientation.turn();
        let lines = self.line_boxes(text, face, size);
        let edges = centre.map(|middle| {
            let widths: Vec<(f64, bool)> = lines.iter().map(|l| (l.width, l.feed)).collect();
            paragraph_edges(&widths, middle)
        });
        let mut baselines = vec![0.0];
        let mut across = 0.0;
        for (index, line) in lines.iter().enumerate() {
            if index > 0 {
                across += line.ascent;
                let baseline = match pitch {
                    Some(pitch) if line.feed => baselines[index - 1] + pitch,
                    _ => across,
                };
                across = baseline;
                baselines.push(baseline);
            }
            across += line.descent;
        }
        let bottom = baselines.last().copied().unwrap_or(0.0)
            + lines.last().map_or(0.0, |line| line.descent);
        let count = lines.len();
        for (index, line) in lines.into_iter().enumerate() {
            let baseline = baselines[index];
            let left = edges.as_ref().map_or(x, |edges| edges[index]);
            let start = (left + baseline * sin, y + baseline * cos);
            self.later = (index + 1 < count).then_some(bottom - baseline);
            self.lead = index == 0 && self.lead_allowed;
            self.glyphs(&line.text, face, size, start, orientation, color);
        }
        self.later = None;
    }

    /// The glyphs of `text()`, for a run of a line that is already laid
    /// out.
    fn glyphs(
        &mut self,
        text: &str,
        face: &Face,
        size: f64,
        (x, y): (f64, f64),
        orientation: Orientation,
        color: Rgba,
    ) {
        let (cos, sin) = orientation.turn();
        // Each glyph starts where the advances of the ones before it end
        // (SV-40, SV-134), measured as the layout measures them. A
        // character the shaper merged into the glyph before it, or made
        // invisible, gets no glyph of its own.
        let text = ArgText::drawn_pieces(text);
        let preshaped = self.preshaped.take();
        let shaped =
            if let Some(shaped) = preshaped.filter(|shaped| shaped.len() == text.chars().count()) {
                self.lead = false;
                shaped
            } else if std::mem::take(&mut self.lead) {
                face.shape_lead(&text, size)
            } else {
                face.shape_text(&text, size)
            };
        let alone = self
            .line_alone
            .unwrap_or_else(|| alone_reach(&shaped, size).is_some());
        let mut step = 0.0;
        let mut pending = Vec::new();
        let mut early = Vec::new();
        let mut after_box = self.after_box.unwrap_or(false);
        for (ch, mut one) in text.chars().zip(shaped) {
            // Compatibility: spaces right after a box are not drawn, in
            // the run of the box or the runs that follow it.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
            let own_space = ch == ' ' && matches!(one.source, Source::Own);
            if own_space && after_box {
                one.drawn = false;
            }
            after_box = matches!(one.source, Source::Box(_)) || (after_box && own_space);
            // Compatibility: a character no face has is a box. The box of
            // a control character is drawn before the text around it,
            // which stays one group; any other box is drawn where it
            // stands, the text before it a group of its own.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
            if let Source::Box(code) = one.source {
                let at = BoxAt {
                    ch: code,
                    size,
                    origin: (x, y),
                    step,
                    alone,
                };
                let boxed = self.hex_box(at, orientation, color);
                if box_is_early(ch) {
                    early.extend(boxed);
                } else {
                    // A box that stands where it is comes after the boxes
                    // of the controls before it.
                    self.items.extend(std::mem::take(&mut early));
                    self.finish_glyphs(face, size, orientation, color, &mut pending);
                    self.items.extend(boxed);
                }
            } else {
                let pen = (x + step * cos, y - step * sin);
                pending.extend(self.placed(ch, &one, pen, (cos, sin)));
            }
            step += one.advance;
            if let Source::Box(code) = one.source {
                step += italic_extra(code, size, self.lean);
            }
        }
        if self.after_box.is_some() {
            self.after_box = Some(after_box);
        }
        self.items.extend(early);
        self.finish_glyphs(face, size, orientation, color, &mut pending);
    }

    /// The glyphs of one shaped character with its pen at `pen`, turned by
    /// `(cos, sin)`.
    fn placed(
        &self,
        ch: char,
        shaped: &Shaped,
        pen: (f64, f64),
        (cos, sin): (f64, f64),
    ) -> Vec<Glyph> {
        // Compatibility: a character the text's face lacks is drawn from
        // the installed face it was measured in.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
        let other = match &shaped.source {
            Source::Fallback(face) => Some(face.clone()),
            _ => None,
        };
        if !shaped.drawn {
            return Vec::new();
        }
        // A glyph `dx` along and `dy` below the pen, turned with the text.
        let place = |id: Option<u32>, dx: f64, dy: f64| Glyph {
            ch,
            face: other.clone(),
            id,
            x: (pen.0 + dx * cos + dy * sin) * self.zoom,
            y: (pen.1 + dy * cos - dx * sin) * self.zoom,
        };
        if shaped.glyphs.is_empty() {
            return vec![place(None, 0.0, 0.0)];
        }
        // Glyph 0 is the face's glyph for a missing character, which is
        // drawn from the character instead.
        shaped
            .glyphs
            .iter()
            .map(|glyph| place((glyph.id != 0).then_some(glyph.id), glyph.x, glyph.y))
            .collect()
    }

    /// Writes the glyphs gathered so far as one text.
    fn finish_glyphs(
        &mut self,
        face: &Face,
        size: f64,
        orientation: Orientation,
        color: Rgba,
        glyphs: &mut Vec<Glyph>,
    ) {
        if glyphs.is_empty() {
            return;
        }
        let font = self.text_font(face, size, orientation);
        self.items.push(Item::Text {
            font,
            color,
            glyphs: std::mem::take(glyphs),
            exact: false,
        });
    }

    /// The box of `ch`, whose pen is `step` along a text that starts at
    /// `(x, y)` on its baseline (SV-141): its outline, then each digit as
    /// a text of its own, to be put in place by the caller.
    // Compatibility: nothing is drawn for a box in turned text or under
    // `--zoom`, where the reference's box keeps its unzoomed size and
    // the turned boxes were not probed. The box still takes its room.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
    fn hex_box(&mut self, at: BoxAt, orientation: Orientation, color: Rgba) -> Vec<Item> {
        let BoxAt {
            ch,
            size,
            origin: (x, y),
            step,
            alone,
        } = at;
        if orientation != Orientation::Upright || self.zoom != 1.0 {
            return Vec::new();
        }
        let drawing = draw_box(ch, size, italic_extra(ch, size, self.lean), alone);
        // The outline is written from the start of the line, not of the
        // run its box is in.
        let run = x - self.line_start.unwrap_or(x);
        // Compatibility: the outline of a box in an earlier line is
        // written from the bottom of the text's last line.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
        let down = self.later.unwrap_or(drawing.line_bottom);
        box_items(&drawing, (x, y), (run, step, down), orientation, color)
    }

    fn stroke(&mut self, path: Path, width: f64, color: Rgba) {
        self.items.push(Item::Stroke {
            path,
            pen: Pen::thin(width, color),
            clip: false,
        });
    }

    fn fill(&mut self, path: Path, color: Rgba) {
        self.items.push(Item::Fill {
            path,
            color,
            clip: false,
        });
    }

    /// SV-22.
    fn canvas(&mut self) {
        let Plot {
            left,
            top,
            right,
            bottom,
            ..
        } = self.plot;
        let path = polygon(&[(left, bottom), (right, bottom), (right, top), (left, top)]);
        self.fill(path, self.palette.canvas);
    }

    /// SV-23.
    fn shading(&mut self, width: f64, height: f64) {
        let border = f64::from(self.options.border);
        if border == 0.0 {
            return;
        }
        let (w, h, b) = (width, height, border);
        let a = polygon(&[
            (0.0, h),
            (b, h - b),
            (b, b),
            (w - b, b),
            (w, 0.0),
            (0.0, 0.0),
        ]);
        let c = polygon(&[
            (b, h - b),
            (w - b, h - b),
            (w - b, b),
            (w, 0.0),
            (w, h),
            (0.0, h),
        ]);
        self.fill(a, self.palette.shade_a);
        self.fill(c, self.palette.shade_b);
    }

    /// The value each pixel column draws for a drawing element, unknown as
    /// NaN (SV-100).
    ///
    /// The values begin one column before the graph, at the graph's start
    /// time: a tick is drawn there (SV-35), and under `--slope-mode` a
    /// slope into the first column begins there (SV-32).
    fn column_values(&self, index: usize) -> Vec<f64> {
        let element = &self.im.elements[index];
        let plot = self.plot;
        let span = (plot.end - plot.start) as f64;
        // Compatibility: the last column draws nothing, so a run that
        // reaches it ends at R - 1.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-100.
        (-1..plot.width - 1)
            .map(|column| {
                // Compatibility: column k shows the row whose interval,
                // closed at its start, holds start + (k + 1) seconds per
                // pixel.
                // Provenance: black-box; docs/compatibility/graph-svg.md SV-100.
                let sampled = plot.start as f64 + (column + 1) as f64 * span / plot.width as f64;
                let second = sampled.floor() as i64;
                match element
                    .source
                    .map(|source| (source, &self.im.elements[source]))
                {
                    Some((_, source)) if source.kind == Kind::Vdef => source.vdef.value,
                    Some((source, _)) => self.im.value_at_column(source, second),
                    None => element.value,
                }
            })
            .collect()
    }

    /// How many of the data values a line or area leaves out at their
    /// start: the column before the graph, except under `--slope-mode`.
    fn skipped(&self) -> usize {
        usize::from(!self.options.slope_mode)
    }

    /// The x of the first value a line or area takes.
    fn data_left(&self) -> f64 {
        self.plot.left - 1.0 + self.skipped() as f64
    }

    /// Upper bound on materialized pixel columns per data series (`pdf-size-001`
    /// exercises `50_000` and `graph-limit-017` exercises `100_000`).
    const MAX_SCENE_COLUMNS: i64 = 1 << 20;

    /// LINE, AREA and TICK elements in order (SV-30 to SV-35).
    fn data(&mut self) {
        if self.plot.width > Self::MAX_SCENE_COLUMNS {
            self.halt(
                "invalid value (typically too big) for the size of the input (surface, pattern, etc.)",
            );
            return;
        }
        let mut below: Option<Vec<f64>> = None;
        for index in 0..self.im.elements.len() {
            let element = &self.im.elements[index];
            if !matches!(element.kind, Kind::Line | Kind::Area | Kind::Tick) {
                continue;
            }
            let raw = self.column_values(index);
            let known = |value: f64| (!value.is_nan()).then_some(value);
            let (values, bases): (Vec<Option<f64>>, Vec<Option<f64>>) =
                match (&below, element.stack) {
                    // Compatibility: a stacked column is unknown when its
                    // own value is; an unknown value below counts as 0.
                    // Provenance: black-box; docs/compatibility/graph-svg.md SV-33.
                    (Some(base), true) => raw
                        .iter()
                        .zip(base)
                        .map(|(&value, &base)| {
                            let base = known(base).unwrap_or(0.0);
                            (known(value).map(|value| base + value), Some(base))
                        })
                        .unzip(),
                    _ => raw.iter().map(|&value| (known(value), None)).unzip(),
                };
            match element.kind {
                Kind::Line => self.line(index, &values),
                Kind::Area => self.area(index, &values, &bases),
                _ => self.ticks(index, &values),
            }
            if matches!(element.kind, Kind::Line | Kind::Area) {
                below = Some(
                    values
                        .iter()
                        .map(|value| value.unwrap_or(f64::NAN))
                        .collect(),
                );
            }
        }
    }

    fn heights(&self, values: &[Option<f64>]) -> Vec<Option<f64>> {
        values
            .iter()
            .map(|value| value.map(|v| self.plot.data_y(v)).filter(|y| y.is_finite()))
            .collect()
    }

    fn line(&mut self, index: usize, values: &[Option<f64>]) {
        let element = &self.im.elements[index];
        let Some(color) = element.color else { return };
        // Compatibility: an invalid dash pattern on a coloured LINE stops
        // drawing before the width or data check and reports Cairo's dash
        // message once on standard error while exiting 0.
        // Provenance: black-box; docs/compatibility/graph.md GR-50.
        if is_invalid_dash(&element.dashes) {
            self.halt("invalid value for a dash setting");
            return;
        }
        if element.line_width <= 0.0 {
            return;
        }
        let mut path = Path::new();
        let slope = self.options.slope_mode;
        for (first, heights) in runs(&self.heights(values)[self.skipped()..]) {
            let mut points = steps(self.data_left(), first, &heights, slope);
            points = written_points(&points, self.zoom);
            // Compatibility: a run that comes to a single point is not
            // written.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-32.
            if points.len() < 2 {
                continue;
            }
            path.extend(open_path(&points));
        }
        if path.is_empty() {
            return;
        }
        self.items.push(Item::Stroke {
            path,
            pen: Pen {
                width: element.line_width,
                cap: Cap::Round,
                join: Join::Round,
                color: Rgba::from_bytes(color),
                dashes: element.dashes.clone(),
                dash_offset: element.dash_offset,
            },
            clip: true,
        });
    }

    fn area(&mut self, index: usize, values: &[Option<f64>], bases: &[Option<f64>]) {
        let element = &self.im.elements[index];
        let Some(color) = element.color else { return };
        let (color2, gradient_height) = (element.color2, element.gradient_height);
        let plot = self.plot;
        // The base is 0 kept within the graph; a scale that cannot place a
        // value (0 on a logarithmic one) puts it at the bottom.
        let at = |value: f64| {
            let y = plot.data_y(value);
            if y.is_nan() {
                plot.bottom
            } else {
                y.clamp(plot.top, plot.bottom)
            }
        };
        let zero = at(0.0);
        let mut heights = self.heights(values);
        let base_heights: Vec<f64> = bases
            .iter()
            .map(|base| {
                base.map_or(zero, |value| {
                    let y = plot.data_y(value);
                    if y.is_finite() { y } else { plot.bottom }
                })
            })
            .collect();
        // Compatibility: a column whose value lies on its base is left out
        // wherever it is in the run, which splits the area there; under
        // `--logarithmic` that includes columns whose value and base both
        // lie below the range.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-33, SV-124.
        for (height, base) in heights.iter_mut().zip(&base_heights) {
            if *height == Some(*base) {
                *height = None;
            }
        }
        let slope = self.options.slope_mode;
        let color = Rgba::from_bytes(color);
        // Compatibility: an `AREA` with a second color is cut from the
        // outline of the same `AREA` without it, the column in front of
        // the graph included, but with every point, not the written ones
        // (SV-125).
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-125.
        let plain = color2.is_none();
        // Compatibility: a gradient area whose first color is fully
        // transparent is not drawn at all, whatever its second color.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-125.
        if !plain && color.invisible() {
            return;
        }
        let lead = self.skipped();
        let left = plot.left - 1.0 + lead as f64;
        for (first, run) in runs(&heights[lead..]) {
            let base = &base_heights[lead + first..lead + first + run.len()];
            let upper: Vec<f64> = run.iter().zip(base).map(|(v, b)| v.min(*b)).collect();
            let lower: Vec<f64> = run.iter().zip(base).map(|(v, b)| v.max(*b)).collect();
            let mut points = area_outline(left, first, &upper, &lower, slope);
            if plain {
                match written_outline(&points, self.zoom) {
                    Some(written) => points = written,
                    None => continue,
                }
            } else {
                leave_start(&mut points, self.zoom);
            }
            match color2 {
                Some(second) => {
                    let second = Rgba::from_bytes(second);
                    for quad in gradient_quads(&points, gradient_height, self.zoom) {
                        self.items.push(Item::Gradient {
                            path: quad.path,
                            from: quad.from,
                            to: quad.to,
                            start: second,
                            end: color,
                            clip: true,
                        });
                    }
                }
                None => self.items.push(Item::Fill {
                    path: polygon(&points),
                    color,
                    clip: true,
                }),
            }
        }
    }

    /// SV-35.
    fn ticks(&mut self, index: usize, values: &[Option<f64>]) {
        let element = &self.im.elements[index];
        let Some(color) = element.color else { return };
        let fraction = element.value;
        if fraction == 0.0 {
            return;
        }
        let plot = self.plot;
        let height = plot.bottom - plot.top;
        for (column, value) in values.iter().enumerate() {
            if !value.is_some_and(|value| value != 0.0) {
                continue;
            }
            // Compatibility: the column before the graph has a tick too,
            // on the graph's left edge.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-35.
            let x = plot.left + column as f64;
            let (from, to) = if fraction > 0.0 {
                (plot.bottom + 1.0, plot.bottom - fraction * height)
            } else {
                (plot.top - 1.0, plot.top - fraction * height)
            };
            self.items.push(Item::Stroke {
                path: segment((x, from), (x, to)),
                pen: Pen::thin(1.0, Rgba::from_bytes(color)),
                clip: true,
            });
        }
    }

    fn grid_dash(&self) -> Vec<f64> {
        let (on, off) = self.options.grid_dash;
        if off == 0.0 {
            Vec::new()
        } else {
            vec![on, off]
        }
    }

    /// The three strokes of one grid line (SV-24).
    fn grid_line(&mut self, ticks: [Path; 2], dashed: Path, major: bool) {
        let (width, color) = if major {
            (0.6, self.palette.major_grid)
        } else {
            (0.4, self.palette.grid)
        };
        for tick in ticks {
            self.stroke(tick, width, color);
        }
        let dashes = self.grid_dash();
        // Compatibility: an invalid `--grid-dash` stops drawing after the
        // first grid line's two outer ticks and reports Cairo's dash message.
        // Provenance: black-box; docs/compatibility/graph.md GR-24.
        if is_invalid_dash(&dashes) {
            self.halt("invalid value for a dash setting");
            return;
        }
        let mut pen = Pen::thin(width, color);
        pen.dashes = dashes;
        self.items.push(Item::Stroke {
            path: dashed,
            pen,
            clip: false,
        });
    }

    fn axis_size(&self) -> f64 {
        self.sizes.axis
    }

    /// SV-24, SV-101.
    fn x_grid(&mut self) {
        if self.options.hide_x_grid {
            return;
        }
        let plot = self.plot;
        let options = self.options;
        let grid = graph_grid::x_grid(&graph_grid::XAxis {
            start: plot.start,
            end: plot.end,
            width: plot.width,
            spec: options.x_grid.as_ref(),
            week_format: options.week_format.as_ref().map(ArgText::parse_str),
            utc: options.utc,
        });
        let (top, bottom) = (plot.top, plot.bottom);
        if !self.options.no_minor {
            for &time in &grid.minor {
                let x = plot.x(time as f64);
                self.grid_line(
                    [
                        segment((x, top - 2.0), (x, top)),
                        segment((x, bottom), (x, bottom + 2.0)),
                    ],
                    segment((x, bottom + 1.0), (x, top - 1.0)),
                    false,
                );
            }
        }
        for &time in &grid.major {
            let x = plot.x(time as f64);
            self.grid_line(
                [
                    segment((x, top - 2.0), (x, top)),
                    segment((x, bottom), (x, bottom + 3.0)),
                ],
                segment((x, bottom + 3.0), (x, top - 2.0)),
                true,
            );
        }
        for (time, text) in grid.labels {
            self.x_label(plot.x(time), &text);
        }
    }

    /// One x label centred on `centre`, hanging 3 pixels below the graph
    /// (SV-104, SV-140).
    fn x_label(&mut self, centre: f64, text: &str) {
        let size = self.axis_size();
        let face = self.faces.axis.clone();
        let top = self.plot.bottom + 3.0;
        if let Some(line) = self.axis_line(text) {
            // Compatibility: a marked-up label is centred by its whole
            // width and hangs from the top a plain label has, so a taller
            // run moves its baseline down.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-140.
            let start = (centre - (line.width / 2.0).floor(), top + line.ascent);
            self.runs(&line, start, Orientation::Upright, self.palette.font);
            return;
        }
        let width = block_size(&face, text, size, 0.0, 0.0).0;
        // Compatibility: labels are centred on their time, starting at
        // a whole pixel.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-104.
        let x = centre - (width / 2.0).floor();
        self.text(
            text,
            &face,
            size,
            (x, top + face.ascent(size)),
            Orientation::Upright,
            self.palette.font,
        );
    }

    /// SV-24, SV-102, SV-103, SV-105 to SV-110, SV-112 to SV-116.
    fn y_grid(&mut self) {
        if self.options.y_grid == Some(YGrid::Hidden) {
            return;
        }
        if self.options.logarithmic {
            self.logarithmic_y_grid();
            return;
        }
        let options = self.options;
        let plot = self.plot;
        let size = self.axis_size();
        let explicit = match options.y_grid {
            Some(YGrid::Step { step, factor }) => Some((step, factor)),
            _ => None,
        };
        let base = f64::from(options.base);
        let axis = graph_grid::YAxis {
            min: plot.min,
            max: plot.max,
            extent: plot.extent,
            top: plot.top,
            height: plot.bottom - plot.top,
            axis_size: size,
            explicit,
            alternative: options.alt_y_grid,
            base,
            units_exponent: options.units_exponent,
            left_format: options.left_labels.format.as_deref(),
            markup: options.pango_markup,
        };
        let Some(grid) = graph_grid::y_grid(&axis) else {
            return;
        };
        let right_labels = match options.right_axis {
            Some((scale, shift)) => graph_grid::RightAxis {
                scale,
                shift,
                base,
                range: options.right_axis_range,
                formatter: options.right_labels.formatter,
                format: options.right_labels.format.as_deref(),
                markup: options.pango_markup,
            }
            .labels(&grid, plot.min, plot.max),
            None => vec![None; grid.lines.len()],
        };
        for (line, right_label) in grid.lines.iter().zip(right_labels) {
            let y = plot.y(line.at);
            // Compatibility: right labels come before the left label, both
            // before their line.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-20, SV-105.
            self.y_labels(y, right_label.as_deref(), line.label.as_deref());
            if line.major || !options.no_minor {
                self.y_line(y, line.major);
            }
        }
    }

    /// SV-119 to SV-123: the logarithmic y grid.
    fn logarithmic_y_grid(&mut self) {
        let options = self.options;
        let plot = self.plot;
        // Compatibility: `--alt-y-grid`, `--units-exponent`, `--no-minor`,
        // `--y-grid step:factor`, `--base` and `--left-axis-format` change
        // nothing on a logarithmic grid.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-122.
        let axis = graph_grid::LogAxis {
            min: plot.min,
            max: plot.max,
            height: plot.bottom - plot.top,
            si: options.si_units,
        };
        let Some(lines) = graph_grid::log_grid(&axis) else {
            return;
        };
        let right_axis = options
            .right_axis
            .map(|(scale, shift)| graph_grid::RightAxis {
                scale,
                shift,
                base: f64::from(options.base),
                range: options.right_axis_range,
                formatter: options.right_labels.formatter,
                format: options.right_labels.format.as_deref(),
                markup: options.pango_markup,
            });
        for line in &lines {
            let y = plot.y(line.at);
            // Compatibility: each label follows its line, the right label
            // first.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-20, SV-121, SV-123.
            self.y_line(y, line.major);
            let right_label = right_axis
                .as_ref()
                .filter(|_| line.major)
                .map(|right| right.logarithmic_label(line.at, options.si_units));
            self.y_labels(y, right_label.as_deref(), line.label.as_deref());
        }
    }

    /// The three strokes of a y grid line at `y` (SV-24).
    fn y_line(&mut self, y: f64, major: bool) {
        // Compatibility: minor lines reach one pixel past the ticks, major
        // lines two.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-24.
        let (left, right) = (self.plot.left, self.plot.right);
        let ticks = [
            segment((left - 2.0, y), (left, y)),
            segment((right, y), (right + 2.0, y)),
        ];
        let reach = if major { 2.0 } else { 1.0 };
        self.grid_line(ticks, segment((left - reach, y), (right + reach, y)), major);
    }

    /// The right and then the left label of a y grid line at `y` (SV-25,
    /// SV-105).
    fn y_labels(&mut self, y: f64, right_label: Option<&str>, left_label: Option<&str>) {
        if let Some(label) = right_label {
            self.y_label(label, y, Side::Right);
        }
        if let Some(label) = left_label {
            self.y_label(label, y, Side::Left);
        }
    }

    /// One y label beside the grid line at `y`, which a left label ends 7
    /// pixels before and a right label starts 7 pixels after (SV-105,
    /// SV-140).
    fn y_label(&mut self, text: &str, y: f64, side: Side) {
        let size = self.axis_size();
        let face = self.faces.axis.clone();
        let font = self.palette.font;
        let (left, right) = (self.plot.left, self.plot.right);
        // Compatibility: right labels start 7 pixels right of the graph,
        // whatever their width; left labels end 7 pixels left of it.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-105.
        let x_for = |width: f64| match side {
            Side::Right => right + 7.0,
            Side::Left => left - size - width,
        };
        if let Some(line) = self.axis_line(text) {
            // Compatibility: a marked-up label hangs from half its height
            // above its line, rounded like a path point before the runs
            // are placed, and a left one is aligned by its whole width.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-140.
            let top = snap(y - (line.height / 2.0).floor(), self.zoom);
            let baseline = top + line.ascent;
            self.runs(
                &line,
                (x_for(line.width), baseline),
                Orientation::Upright,
                font,
            );
            return;
        }
        let (block_width, block_height) = block_size(&face, text, size, 0.0, 0.0);
        let first = self.line_boxes(text, &face, size);
        let ascent = first.first().map_or(face.ascent(size), |line| line.ascent);
        let height = block_height.max(face.line_height(size));
        let baseline = y - (height / 2.0).floor() + ascent;
        let x = x_for(block_width);
        self.text(text, &face, size, (x, baseline), Orientation::Upright, font);
    }

    /// The left vertical label, then the right one (SV-20, SV-25, SV-111).
    fn vertical_labels(&mut self) {
        let options = self.options;
        // Compatibility: a north legend moves both vertical labels 17
        // pixels down from the middle of the graph.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-111.
        let shift = if options.legend_placement == LegendPlacement::North {
            17.0
        } else {
            0.0
        };
        let middle = ((self.plot.top + self.plot.bottom) / 2.0).floor() + shift;
        if let Some(text) = options.vertical_label.as_ref().map(ArgText::parse_str) {
            self.turned_label(text, (10.0, middle), options.vertical_label_angle);
        }
        if let Some(text) = options.right_axis_label.as_ref().map(ArgText::parse_str) {
            // Compatibility: the right label is centred 10 pixels right of
            // the right axis room, and turned by its own angle.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-111.
            let x = self.plot.right + self.right_axis_width + 10.0;
            self.turned_label(text, (x, middle), options.right_axis_label_angle);
        }
    }

    /// A vertical label in the UNIT font, turned `degrees` about `(x, y)`.
    // Compatibility: a character no face has is not modelled as a box in
    // a turned label, which keeps the drawing of the font's missing glyph
    // that Rondi had before (SV-141); the boxes there were not probed.
    // Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
    fn turned_label(&mut self, text: &str, at: (f64, f64), degrees: f64) {
        rondi::font::with_boxes(false, || self.turned_label_text(text, at, degrees));
    }

    fn turned_label_text(&mut self, text: &str, (x, y): (f64, f64), degrees: f64) {
        if text.is_empty() {
            return;
        }
        // Compatibility: a label turned by a NaN or infinite angle stops
        // the drawing there; what was drawn before is written and the
        // command reports an invalid matrix and succeeds.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-118.
        if !degrees.is_finite() {
            self.halt("invalid matrix (not invertible)");
            return;
        }
        let size = self.sizes.unit;
        let face = self.faces.unit.clone();
        let font = self.faces.unit_font.clone();
        let line = self.marked_line(text, &face, &font, size, (0.0, 0.0));
        let (width, height, ascent) = match &line {
            Some(line) => (line.width, line.height, line.ascent),
            None => {
                let (width, height) = block_size(&face, text, size, 0.0, 0.0);
                let ascent = self
                    .line_boxes(text, &face, size)
                    .first()
                    .map_or(face.ascent(size), |line| line.ascent);
                (
                    width,
                    height.max(face.ascent(size) + face.descent(size)),
                    ascent,
                )
            }
        };
        // Compatibility: the run starts half its width before the centre
        // and half its height above it, along and across the turned text.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-25, SV-111.
        let along = -(width / 2.0).floor();
        let across = -(height / 2.0).floor() + ascent;
        let orientation = Orientation::from_degrees(degrees);
        let (cos, sin) = orientation.turn();
        let start = (
            x + along * cos + across * sin,
            y - along * sin + across * cos,
        );
        match &line {
            Some(line) => self.runs(line, start, orientation, self.palette.font),
            None => self.text(text, &face, size, start, orientation, self.palette.font),
        }
    }

    /// SV-25.
    fn title(&mut self, width: f64) {
        let Some(text) = self
            .options
            .title
            .as_ref()
            .map(|text| text.parse_str().to_owned())
            .filter(|text| !text.is_empty())
        else {
            // Compatibility: an empty title is laid out too, and shows
            // nothing.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-138.
            if self.options.pango_markup {
                self.held.set("");
            }
            return;
        };
        // Compatibility: `\n`, `<br>` and `<br/>` in a title are line
        // feeds, with or without markup.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
        let text = text
            .replace("\\n", "\n")
            .replace("<br/>", "\n")
            .replace("<br>", "\n");
        let size = self.sizes.title;
        let face = self.faces.title.clone();
        let font = self.faces.title_font.clone();
        let middle = (width / 2.0).floor();
        let top = 1.3 * size;
        if let Some(line) = self.marked_line(&text, &face, &font, size, (0.0, 0.0)) {
            // Compatibility: the line hangs from the title's top, which is
            // rounded like a path point before the runs are placed.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-136.
            let start = (0.0, snap(top, self.zoom) + line.ascent);
            self.centre = Some(middle);
            self.pitch = Some(1.6 * size);
            self.runs(&line, start, Orientation::Upright, self.palette.font);
            return;
        }
        let y = top + face.ascent(size);
        // Compatibility: the lines of a title are 1.6 times its size apart.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
        self.text_block(
            &text,
            &face,
            size,
            (0.0, y),
            Orientation::Upright,
            self.palette.font,
            (Some(1.6 * size), Some(middle)),
        );
    }

    /// SV-25: the tag down the right edge and the watermark at the bottom,
    /// both in the FONT colour at opacity 0.3.
    fn tag_and_watermark(&mut self, width: f64, height: f64) {
        let size = self.sizes.watermark;
        let face = self.faces.watermark.clone();
        let color = self.palette.font.with_alpha(0.3);
        if !self.options.no_rrdtool_tag {
            // Compatibility: with the legend east the tag is at the left.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-25.
            let x = if self.options.legend_placement == LegendPlacement::East {
                15.0 - face.ascent(size)
            } else {
                width - 4.0 - face.ascent(size)
            };
            self.text(
                "RRDTOOL / TOBI OETIKER",
                &face,
                size,
                (x, 5.0),
                Orientation::Down,
                color,
            );
        }
        if let Some(text) = self
            .options
            .watermark
            .as_ref()
            .map(|text| text.parse_str().to_owned())
            .filter(|text| !text.is_empty())
        {
            let font = self.faces.watermark_font.clone();
            let middle = (width / 2.0).floor();
            let bottom = height - 6.0;
            if let Some(line) = self.marked_line(&text, &face, &font, size, (0.0, 0.0)) {
                let start = (
                    middle - (line.width / 2.0).floor(),
                    bottom - line.height + line.ascent,
                );
                self.runs(&line, start, Orientation::Upright, color);
            } else {
                let x = middle - (block_size(&face, &text, size, 0.0, 0.0).0 / 2.0).floor();
                // The block ends at `bottom`, so its first line starts
                // above the lines under it.
                let lines = self.line_boxes(&text, &face, size);
                let below: f64 = lines
                    .iter()
                    .skip(1)
                    .map(|line| line.ascent + line.descent)
                    .sum();
                let descent = lines.first().map_or(0.0, |line| line.descent);
                let y = bottom - below - descent;
                self.text_block(
                    &text,
                    &face,
                    size,
                    (x, y),
                    Orientation::Upright,
                    color,
                    (None, None),
                );
            }
        }
    }

    /// An axis label laid out as markup when `--pango-markup` is given
    /// (SV-140).
    fn axis_line(&mut self, text: &str) -> Option<rondi::layout::markup::Line> {
        let face = self.faces.axis.clone();
        let font = self.faces.axis_font.clone();
        let size = self.axis_size();
        let stops = (self.tab, (2.0 * size).floor());
        self.marked_line(text, &face, &font, size, stops)
    }

    /// The text laid out as markup when `--pango-markup` is given (SV-136),
    /// or the text the layout shows when `text` does not parse (SV-138).
    /// `font` is what selected `face`.
    fn marked_line(
        &mut self,
        text: &str,
        face: &Face,
        font: &rondi::font::Description,
        size: f64,
        (tab, skip): (f64, f64),
    ) -> Option<rondi::layout::markup::Line> {
        self.options.pango_markup.then(|| {
            let base = rondi::layout::markup::Base {
                face,
                font,
                size,
                zoom: self.zoom,
            };
            rondi::layout::markup::line(self.held.set(text), &base, tab, skip)
        })
    }

    /// SV-136, SV-137: the runs of a marked-up line, each on its own
    /// baseline in its own face, size and colour, and the bars under and
    /// through them. `start` is where the line's baseline begins; a run's
    /// `foreground` replaces `color`.
    fn runs(
        &mut self,
        line: &rondi::layout::markup::Line,
        (x, y): (f64, f64),
        orientation: Orientation,
        color: Rgba,
    ) {
        // A centred text has an edge for each line; the others start every
        // line at `x`.
        let edges = self.centre.take().map(|middle| line.edges(middle));
        let edge = |index: usize| edges.as_ref().map_or(x, |edges| edges[index]);
        // Compatibility: the lines after the first hang one under the
        // other, each from the bottom of the one before it.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-141.
        let (cos, sin) = orientation.turn();
        let pitch = self.pitch.take();
        let mut across = line.own_height - line.ascent;
        let mut baselines: Vec<f64> = Vec::new();
        for next in &line.rest {
            across += next.ascent;
            // A line feed puts the next line `pitch` further when there
            // is one; any other break by the lines' own heights.
            let baseline = match (pitch, baselines.last()) {
                (Some(pitch), Some(&before)) if next.feed => before + pitch,
                (Some(pitch), None) if next.feed => pitch,
                _ => across,
            };
            across = baseline + next.height - next.ascent;
            baselines.push(baseline);
        }
        let bottom = baselines.last().copied().unwrap_or(0.0)
            + line
                .rest
                .last()
                .map_or(0.0, |next| next.height - next.ascent);
        self.later = (!line.rest.is_empty()).then_some(bottom);
        self.line_runs(line, (edge(0), y), orientation, color);
        for (index, next) in line.rest.iter().enumerate() {
            let baseline = baselines[index];
            self.later = (index + 1 < line.rest.len()).then_some(bottom - baseline);
            let start = (edge(index + 1) + baseline * sin, y + baseline * cos);
            self.line_runs(next, start, orientation, color);
        }
        self.later = None;
    }

    /// The runs of one line, from `(x, y)` on its baseline.
    fn line_runs(
        &mut self,
        line: &rondi::layout::markup::Line,
        (x, y): (f64, f64),
        orientation: Orientation,
        color: Rgba,
    ) {
        use rondi::layout::markup::Piece;
        let (cos, sin) = orientation.turn();
        // A point `along` the line and `across` it, below the baseline,
        // turned with the text.
        let turned = |along: f64, across: f64| {
            (
                x + along * cos + across * sin,
                y - along * sin + across * cos,
            )
        };
        // Compatibility: a colour from the markup is opaque unless the
        // markup gives an opacity, whatever the opacity of the text's own
        // colour.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-137.
        let paint = |named: Option<[u8; 3]>, alpha: Option<f64>| match named {
            Some([red, green, blue]) => Rgba::new(
                f64::from(red) / 255.0,
                f64::from(green) / 255.0,
                f64::from(blue) / 255.0,
                alpha.unwrap_or(1.0),
            ),
            None => Rgba::new(
                color.red,
                color.green,
                color.blue,
                alpha.unwrap_or(color.alpha),
            ),
        };
        self.line_start = Some(x);
        self.after_box = Some(false);
        self.line_alone = Some(!line.runs.is_empty() && line.runs.iter().all(|run| run.boxes_only));
        for piece in &line.order {
            match *piece {
                Piece::Run(index) => {
                    let Some(run) = line.runs.get(index) else {
                        continue;
                    };
                    let at = turned(run.left, -run.rise);
                    if !run.drawn_at(at.1 * self.zoom) {
                        continue;
                    }
                    let fill = paint(run.color, run.alpha);
                    self.lean = run.lean;
                    self.lead = run.lead;
                    self.preshaped = Some(run.shaped.clone());
                    self.glyphs(&run.text, &run.face, run.size, at, orientation, fill);
                    self.lean = Lean::None;
                    // Compatibility: a run's baseline is a whole number of
                    // markup units from the top of its line and is written
                    // as that.
                    // Provenance: black-box; docs/compatibility/graph-svg.md
                    // SV-136.
                    if let Some(Item::Text { exact, .. }) = self.items.last_mut() {
                        *exact = true;
                    }
                }
                Piece::Bar(bar) => {
                    let bottom = bar.top + bar.thickness;
                    let path = polygon(&[
                        turned(bar.left, bar.top),
                        turned(bar.right, bar.top),
                        turned(bar.right, bottom),
                        turned(bar.left, bottom),
                    ]);
                    self.fill(path, paint(bar.color, bar.alpha));
                }
            }
        }
        self.line_start = None;
        self.after_box = None;
        self.line_alone = None;
    }

    /// SV-26: each item's text, then its marker.
    fn legend(&mut self, placed: &[rondi::layout::Placed]) {
        let size = self.sizes.legend;
        let face = self.faces.legend.clone();
        // Compatibility: the marker's character width is the advance of
        // `o` in the legend face, whatever the legend text (the same as
        // every advance in the monospaced default face).
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-26
        // (33 macOS faces at 8 points).
        let advance = face
            .advances_text("o", size)
            .first()
            .copied()
            .unwrap_or(0.0);
        let font = self.faces.legend_font.clone();
        let stops = (self.tab, (2.0 * size).floor());
        for item in placed {
            let element = &self.im.elements[item.element];
            if let Some(line) = self.marked_line(&item.text, &face, &font, size, stops) {
                self.legend_boxes.push((line.width, line.height));
                let baseline = item.bottom - line.height + line.ascent;
                self.runs(
                    &line,
                    (item.left, baseline),
                    Orientation::Upright,
                    self.palette.font,
                );
            } else {
                self.legend_boxes.push((item.width, item.height));
                self.legend_text(item, &face, size);
            }
            if matches!(
                element.kind,
                Kind::Line | Kind::Area | Kind::Tick | Kind::Hrule | Kind::Vrule
            ) {
                self.marker(item, advance);
                // Compatibility: the marker is sized by laying out an `o`,
                // which the layout then shows.
                // Provenance: black-box; docs/compatibility/graph-svg.md
                // SV-138.
                if self.options.pango_markup {
                    self.held.set("o");
                }
            }
        }
    }

    /// The text of a legend item without markup, line by line from the
    /// item's bottom up (SV-141).
    fn legend_text(&mut self, item: &rondi::layout::Placed, face: &Face, size: f64) {
        let lines = self.line_boxes(&item.text, face, size);
        let total: f64 = lines.iter().map(|line| line.ascent + line.descent).sum();
        let mut top = item.bottom - total;
        for (number, line) in lines.into_iter().enumerate() {
            let baseline = top + line.ascent;
            top += line.ascent + line.descent;
            // A tab ends a run; the next starts at the tab stop the layout
            // measured (SV-40).
            let mut start = 0;
            for (index, part) in line.text.split('\t').enumerate() {
                let before = ArgText::drawn_pieces(&line.text[..start]);
                let skip = (2.0 * size).floor();
                let pen = item.left
                    + if number == 0 {
                        face.width_text(&before, size, self.tab, skip)
                    } else {
                        face.width_later_line(&before, size, self.tab, skip)
                    };
                if !part.is_empty() {
                    // Only the very start of the text can hold a lone mark
                    // with room (SV-141).
                    self.lead_allowed = number == 0 && index == 0;
                    self.text(
                        part,
                        face,
                        size,
                        (pen, baseline),
                        Orientation::Upright,
                        self.palette.font,
                    );
                }
                start += part.len() + 1;
            }
        }
        self.lead_allowed = true;
    }

    /// The lines of `text` with how far each reaches above and below its
    /// baseline: a line of the face, or more when it holds a box or a
    /// glyph of a taller face (SV-141).
    fn line_boxes(&self, text: &str, face: &Face, size: f64) -> Vec<LineBox> {
        split_lines(text)
            .into_iter()
            .enumerate()
            .map(|(index, range)| {
                let range_start = range.start;
                let line = &text[range];
                let drawn = ArgText::drawn_pieces(line);
                let shaped = if index == 0 {
                    face.shape_lead(&drawn, size)
                } else {
                    face.shape_text(&drawn, size)
                };
                let reach = face.line_reach(&shaped, size);
                LineBox {
                    text: line.to_owned(),
                    width: if index == 0 {
                        text_width(face, line, size, 0.0, 0.0)
                    } else {
                        face.width_later_line(&drawn, size, 0.0, 0.0)
                    },
                    feed: follows_feed(text, range_start),
                    ascent: reach.ascent,
                    descent: reach.descent,
                }
            })
            .collect()
    }

    fn marker(&mut self, item: &rondi::layout::Placed, advance: f64) {
        let element = &self.im.elements[item.element];
        // Compatibility: the box is 1.2 character widths, its bottom 0.4 of
        // that above the item's bottom.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-26.
        let side = 1.2 * advance;
        let (x0, x1) = (item.left, item.left + side);
        let y1 = item.bottom - 0.4 * side;
        let y0 = y1 - side;
        let color = element.color.map(Rgba::from_bytes);
        if self.options.dynamic_labels
            && let Some(color) = color
        {
            let path = match element.kind {
                Kind::Line => Some(segment((x0, y1), (x1, y0))),
                Kind::Hrule => Some(segment((x0, (y0 + y1) / 2.0), (x1, (y0 + y1) / 2.0))),
                Kind::Vrule => Some(segment(((x0 + x1) / 2.0, y1), ((x0 + x1) / 2.0, y0))),
                _ => None,
            };
            if let Some(path) = path {
                self.stroke(path, 1.0, color);
                return;
            }
        }
        self.fill(box_path(x0, y0, x1, y1), self.palette.back);
        if let Some(color) = color {
            self.fill(box_path(x0, y0, x1, y1), color);
        }
        let mut pen = Pen::thin(1.0, self.palette.frame);
        if !element.dashes.is_empty() {
            pen.dashes = vec![3.0];
        }
        self.items.push(Item::Stroke {
            path: polygon(&[(x0, y1), (x1, y1), (x1, y0), (x0, y0)]),
            pen,
            clip: false,
        });
    }

    /// SV-27.
    fn axis(&mut self) {
        let Plot {
            left,
            top,
            right,
            bottom,
            ..
        } = self.plot;
        self.stroke(
            segment((left - 4.0, bottom), (right + 4.0, bottom)),
            0.6,
            self.palette.axis,
        );
        self.stroke(
            segment((left, bottom + 4.0), (left, top - 4.0)),
            0.6,
            self.palette.axis,
        );
        let arrow = self.palette.arrow;
        self.fill(
            polygon(&[
                (right + 2.0, bottom - 3.0),
                (right + 2.0, bottom + 3.0),
                (right + 7.0, bottom),
            ]),
            arrow,
        );
        self.fill(
            polygon(&[
                (left - 3.0, top - 2.0),
                (left + 3.0, top - 2.0),
                (left, top - 7.0),
            ]),
            arrow,
        );
        if self.options.right_axis.is_some() {
            // Compatibility: the right axis line follows the others, and
            // its arrow is one pixel narrower on the left.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-27.
            self.stroke(
                segment((right, bottom + 4.0), (right, top - 4.0)),
                0.6,
                self.palette.axis,
            );
            self.fill(
                polygon(&[
                    (right - 2.0, top - 2.0),
                    (right + 3.0, top - 2.0),
                    (right, top - 7.0),
                ]),
                arrow,
            );
        }
    }

    /// SV-36.
    fn rules(&mut self) {
        let plot = self.plot;
        for element in &self.im.elements {
            let Some(color) = element.color else { continue };
            let path = match element.kind {
                Kind::Hrule => {
                    let y = plot.y(element.value);
                    if !(plot.top..=plot.bottom).contains(&y) {
                        continue;
                    }
                    segment((plot.left, y), (plot.right, y))
                }
                Kind::Vrule => {
                    if !(plot.start..=plot.end).contains(&element.time) {
                        continue;
                    }
                    let x = plot.x(element.time as f64);
                    segment((x, plot.bottom), (x, plot.top))
                }
                _ => continue,
            };
            let mut pen = Pen::thin(1.0, Rgba::from_bytes(color));
            // Compatibility: an invalid dash pattern on an in-range coloured
            // HRULE or VRULE stops drawing there and reports Cairo's dash
            // message once on standard error.
            // Provenance: black-box; docs/compatibility/graph.md GR-54.
            if is_invalid_dash(&element.dashes) {
                self.halt("invalid value for a dash setting");
                continue;
            }
            pen.dashes = element.dashes.clone();
            pen.dash_offset = element.dash_offset;
            self.items.push(Item::Stroke {
                path,
                pen,
                clip: false,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The closed outline of an AREA over a base at 75 (SV-33).
    fn outline(left: f64, first: usize, heights: &[f64], slope: bool) -> Vec<(f64, f64)> {
        area_outline(left, first, heights, &vec![75.0; heights.len()], slope)
    }

    fn corners(quad: &Quad) -> Vec<(f64, f64)> {
        quad.path
            .iter()
            .filter_map(|segment| match *segment {
                Segment::Move(x, y) | Segment::Line(x, y) => Some((x, y)),
                Segment::Close => None,
            })
            .collect()
    }

    fn plot(logarithmic: bool) -> Plot {
        Plot {
            left: 51.0,
            top: 15.0,
            right: 171.0,
            bottom: 75.0,
            width: 120,
            start: 0,
            end: 1200,
            min: 1.0,
            max: 1e6,
            extent: 1e6,
            logarithmic,
            log_scale: logarithmic
                .then(|| graph_grid::LogScale::new(1.0, 1e6, 60.0))
                .flatten(),
        }
    }

    #[test]
    fn a_box_is_an_outline_and_a_text_for_each_digit() {
        // SV-141: `日` at 8 points, the pen 37 along a line whose baseline
        // is at 93 and whose bottom is 5 below it: the outline from 39.5 to
        // 51.5 and 80.5 to 96.5, and the digits 65 over E5.
        let drawing = draw_box('\u{65e5}', 8.0, 0.0, false);
        let items = box_items(
            &drawing,
            (0.0, 93.0),
            (0.0, 37.0, drawing.line_bottom),
            Orientation::Upright,
            Rgba::new(0.0, 0.0, 0.0, 1.0),
        );
        assert_eq!(items.len(), 5);
        let Item::Boxed {
            origin,
            rect,
            width,
        } = &items[0]
        else {
            panic!("the outline comes first");
        };
        assert_eq!((*origin, *width), ((0.0, 98.0), 1.0));
        assert_eq!(*rect, (39.5, -12.5 - 5.0, 51.5, 3.5 - 5.0));
        let digits: Vec<(char, f64, f64)> = items[1..]
            .iter()
            .map(|item| match item {
                Item::Text { glyphs, .. } => (glyphs[0].ch, glyphs[0].x, glyphs[0].y),
                _ => panic!("a digit is a text"),
            })
            .collect();
        assert_eq!(
            digits,
            [
                ('6', 41.0, 88.0),
                ('5', 46.0, 88.0),
                ('E', 41.0, 95.0),
                ('5', 46.0, 95.0)
            ]
        );
    }

    #[test]
    fn data_below_a_logarithmic_range_lies_on_the_bottom_edge() {
        let log = plot(true);
        // SV-124: 10 decades per 60 px.
        assert_eq!(log.data_y(1000.0), 45.0);
        for value in [0.5, 0.0, -3.0, f64::NEG_INFINITY] {
            assert_eq!(log.data_y(value), 75.0, "{value}");
        }
        assert!(log.data_y(f64::NAN).is_nan());
        // Rules are not moved: 0 and below lie nowhere in the graph, 0.5
        // below it.
        for value in [0.0, -3.0, 0.5] {
            assert!(!(15.0..=75.0).contains(&log.y(value)), "{value}");
        }
        // A linear graph places values below the range below the graph.
        assert!(plot(false).data_y(0.0) > 75.0);
        // A range with no logarithmic scale places nothing in it.
        let flat = Plot {
            log_scale: None,
            ..log
        };
        assert!(flat.data_y(5.0).is_nan());
        assert_eq!(flat.data_y(0.5), 75.0);
    }

    #[test]
    fn infinite_data_values_lie_on_the_edges() {
        // SV-135: on a linear, a logarithmic, a flat and an inverted range.
        let linear = plot(false);
        let flat = Plot {
            log_scale: None,
            ..plot(true)
        };
        let inverted = Plot {
            min: -4.95,
            max: -5.0,
            ..plot(false)
        };
        for plot in [linear, plot(true), flat, inverted] {
            assert_eq!(plot.data_y(f64::INFINITY), 15.0);
            assert_eq!(plot.data_y(f64::NEG_INFINITY), 75.0);
        }
    }

    #[test]
    fn far_data_values_are_limited_to_nine_spans() {
        // SV-126: 0..1 over 100 px puts every value above 10 at T - 9h
        // and every value below -9 at B + 9h.
        let linear = Plot {
            top: 15.0,
            bottom: 115.0,
            min: 0.0,
            max: 1.0,
            ..plot(false)
        };
        assert_eq!(linear.data_y(1e300), -885.0);
        assert_eq!(linear.data_y(11.0), -885.0);
        assert_eq!(linear.data_y(-1e300), 1015.0);
        assert!(linear.data_y(f64::NAN).is_nan());
        // An inverted range (-l 1 -u -5 -r, settled to -4.95..-5): every
        // value ends at the lower limit, y B + 9h.
        let inverted = Plot {
            min: -4.95,
            max: -5.0,
            ..linear
        };
        for value in [-5.2, -4.97, -4.9, 10.0] {
            let y = inverted.data_y(value);
            assert!((y - 1015.0).abs() < 1e-9, "{value}: {y}");
        }
        // Logarithmic 0.8..1.6 over 200 px: the limit 8.8 = 0.8 + 10·0.8.
        let log = Plot {
            top: 15.0,
            bottom: 215.0,
            min: 0.8,
            max: 1.6,
            logarithmic: true,
            log_scale: graph_grid::LogScale::new(0.8, 1.6, 200.0),
            ..plot(true)
        };
        assert_eq!(log.data_y(1e300), log.data_y(8.8));
        assert!(log.data_y(7.0) > log.data_y(8.8));
        assert_eq!(log.data_y(0.5), 215.0);
    }

    #[test]
    fn gradient_quads_of_positive_steps_follow_sv_34() {
        // Two steps from column 52: right to left, the first one pixel
        // right of the run's start.
        let quads = gradient_quads(&outline(52.0, 0, &[71.8, 71.8, 60.0], false), 50.0, 1.0);
        assert_eq!(quads.len(), 2);
        assert_eq!(
            corners(&quads[0]),
            [(55.0, 75.0), (55.0, 60.0), (54.0, 60.0), (54.0, 75.0)]
        );
        assert_eq!(quads[0].from, (55.0, 110.0));
        assert_eq!(quads[0].to, (54.0, 60.0));
        assert_eq!(
            corners(&quads[1]),
            [(54.0, 75.0), (54.0, 71.8), (53.0, 71.8), (53.0, 75.0)]
        );
        // gradheight 0 and below anchor at the base.
        let flat = gradient_quads(&outline(52.0, 0, &[71.8, 71.8], false), 0.0, 1.0);
        assert_eq!((flat[0].from, flat[0].to), ((54.0, 75.0), (53.0, 71.8)));
        let below = gradient_quads(&outline(52.0, 0, &[71.8, 71.8], false), -20.0, 1.0);
        assert_eq!((below[0].from, below[0].to), ((54.0, 75.0), (53.0, 55.0)));
        // A run of one column has a step of no width, and no quad.
        assert!(gradient_quads(&outline(52.0, 0, &[71.8], false), 50.0, 1.0).is_empty());
    }

    #[test]
    fn written_points_leave_out_repeats_and_points_on_a_line() {
        // SV-32: slopes that follow each other share a point.
        let stepped = steps(50.0, 0, &[60.0, 50.0, 45.0], true);
        assert_eq!(
            written_points(&stepped, 1.0),
            [(51.0, 60.0), (52.0, 50.0), (53.0, 45.0)]
        );
        // Three columns rising by the same amount write only their ends.
        let even = steps(50.0, 0, &[60.0, 50.0, 40.0, 40.0], true);
        assert_eq!(
            written_points(&even, 1.0),
            [(51.0, 60.0), (53.0, 40.0), (54.0, 40.0)]
        );
        // Heights that are written alike count as one level.
        let close = steps(50.0, 0, &[60.0, 60.0 + 1.0 / 1024.0, 60.0], true);
        assert_eq!(written_points(&close, 1.0), [(51.0, 60.0), (53.0, 60.0)]);
        // A step back along the same line is kept.
        let back = [(51.0, 60.0), (53.0, 60.0), (52.0, 60.0)];
        assert_eq!(written_points(&back, 1.0), back);
    }

    #[test]
    fn an_outline_that_encloses_nothing_is_left_out() {
        let flat = outline(50.0, 0, &[75.0], true);
        assert_eq!(written_outline(&flat, 1.0), None);
        let area = outline(50.0, 0, &[60.0, 60.0], true);
        assert_eq!(
            written_outline(&area, 1.0),
            Some(vec![(51.0, 60.0), (51.0, 75.0), (52.0, 75.0), (52.0, 60.0)])
        );
        // A last point on the way back to the first is not written.
        let stepped = [
            (51.0, 60.0),
            (51.0, 75.0),
            (60.0, 75.0),
            (60.0, 60.0),
            (55.0, 60.0),
        ];
        assert_eq!(written_outline(&stepped, 1.0), Some(stepped[..4].to_vec()));
    }

    #[test]
    fn slopes_are_quads_anchored_at_their_middle() {
        // SV-125: the slope from (89, 58.199219) down to (88, 59.800781).
        let quads = gradient_quads(
            &[
                (80.0, 59.800781),
                (80.0, 75.0),
                (100.0, 75.0),
                (100.0, 58.199219),
                (89.0, 58.199219),
                (88.0, 59.800781),
            ],
            30.0,
            1.0,
        );
        let slope = &quads[1];
        assert_eq!(
            corners(slope),
            [
                (89.0, 75.0),
                (89.0, 59.800781),
                (88.0, 59.800781),
                (88.0, 75.0)
            ]
        );
        assert_eq!(slope.to, (88.0, 59.0));
        assert_eq!(slope.from, (89.0, 89.0));
        // The closing segment runs to one pixel right of the start.
        assert_eq!(corners(&quads[2])[2], (81.0, 59.800781));
    }

    #[test]
    fn gradient_ends_stay_finite() {
        let shape = outline(52.0, 0, &[-1e308, 1.0, -f64::MAX], true);
        for gradient in [
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
            f64::MAX,
            -f64::MAX,
        ] {
            let quads = gradient_quads(&shape, gradient, 1.0);
            assert!(!quads.is_empty());
            for quad in quads {
                let ends = [quad.from.0, quad.from.1, quad.to.0, quad.to.1];
                assert!(
                    ends.iter().all(|end| end.is_finite()),
                    "{gradient}: {quad:?}"
                );
            }
        }
        // Outlines too short to cut give nothing.
        assert!(gradient_quads(&[], 50.0, 1.0).is_empty());
        assert!(gradient_quads(&[(1.0, 2.0)], 50.0, 1.0).is_empty());
    }

    #[test]
    fn gradient_quads_leave_out_ends_written_on_the_reference() {
        // SV-125: a step 0.001 above the reference is written on it
        // (1/256 of a pixel), so it makes no quad; one a pixel above does.
        let level = outline(52.0, 0, &[74.999, 74.999, 60.0], false);
        let quads = gradient_quads(&level, 50.0, 1.0);
        assert_eq!(quads.len(), 1);
        assert_eq!(corners(&quads[0])[1], (55.0, 60.0));
    }

    #[test]
    fn gradient_quads_start_after_the_first_slope_of_a_slope_outline() {
        // SV-32, SV-125: below the base the first segment runs from the
        // column in front of the graph to the first column and makes no
        // quad; the slopes after it do, and so does the run back along the
        // base to one pixel right of the start.
        let heights = [65.0, 25.0, 65.0, 25.0, 65.0];
        let mut points = area_outline(50.0, 0, &[15.0; 5], &heights, true);
        leave_start(&mut points, 1.0);
        let quads = gradient_quads(&points, 50.0, 1.0);
        let spans: Vec<(f64, f64)> = quads.iter().map(|quad| (quad.from.0, quad.to.0)).collect();
        assert_eq!(spans, [(53.0, 54.0), (55.0, 52.0)]);
    }

    #[test]
    fn leave_start_drops_only_returns_to_the_first_point() {
        let mut points = vec![(51.0, 25.0), (51.0, 75.0), (52.0, 65.0), (51.0, 25.0)];
        leave_start(&mut points, 1.0);
        assert_eq!(points, [(51.0, 25.0), (51.0, 75.0), (52.0, 65.0)]);
        // A point on the line back to the start stays.
        let mut sloped = vec![(51.0, 25.0), (51.0, 75.0), (53.0, 35.0), (52.0, 30.0)];
        leave_start(&mut sloped, 1.0);
        assert_eq!(sloped.len(), 4);
        // Every return goes, also one that only reads as the start once
        // written.
        let start = (51.0, 25.0);
        let mut twice = vec![start, (51.0, 75.0), (52.0, 65.0), (51.0, 25.000_001), start];
        leave_start(&mut twice, 1.0);
        assert_eq!(twice, [start, (51.0, 75.0), (52.0, 65.0)]);
    }
}
