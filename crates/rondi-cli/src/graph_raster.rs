//! An antialiased rasteriser for graph images.
//!
//! Written from the textbook technique of signed-area coverage
//! accumulation: every edge of a flattened path adds the signed area it
//! leaves to its right in each pixel it crosses to a row buffer, and the
//! running sum along the row is the winding coverage of each pixel
//! (docs/plans/graph-rendering.md, "Rasterizer"). Strokes are built as
//! polygons of one orientation (a quadrilateral for each segment, a wedge
//! for each join and cap) and filled with the same accumulation.
//!
//! The canvas holds 8-bit premultiplied RGBA, composited source-over, and
//! solid colours reach it the way 16-bit colour channels are cut to 8 bits,
//! so that a flat colour comes out as the byte RRDtool's PNG holds
//! (graph-png.md PN-3). Only the nonzero rule is implemented: it is the
//! only one a graph scene uses.

use super::graph_svg::{Cap, Join, Rgba};

pub(crate) type Point = (f64, f64);

/// One step of a path with curves, as glyph outlines have.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PathOp {
    Move(Point),
    Line(Point),
    Cubic(Point, Point, Point),
    Close,
}

/// A flattened subpath: straight pieces only.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Contour {
    pub(crate) points: Vec<Point>,
    pub(crate) closed: bool,
}

/// A rectangle in device pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rect {
    pub(crate) x0: f64,
    pub(crate) y0: f64,
    pub(crate) x1: f64,
    pub(crate) y1: f64,
}

/// How a path is stroked, in device pixels.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Stroke {
    pub(crate) width: f64,
    pub(crate) cap: Cap,
    pub(crate) join: Join,
    pub(crate) miter_limit: f64,
    pub(crate) dashes: Vec<f64>,
    pub(crate) dash_offset: f64,
}

/// What a fill is painted with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Source {
    Solid(Rgba),
    /// Colours from `start` at `from` to `end` at `to`, held beyond both.
    Linear {
        from: Point,
        to: Point,
        start: Rgba,
        end: Rgba,
    },
}

/// How far a flattened curve may stray from the curve, in pixels.
const FLATNESS: f64 = 0.05;
/// The same for arcs, which are polygons inside the circle and so lose
/// area where curves lose none on average.
const ARC_FLATNESS: f64 = 0.02;
/// A path is cut into at most this many dashes; a pen with more is drawn
/// solid, which is all a pixel-sized pattern can show anyway.
const MAX_DASHES: f64 = 1.0e5;

/// A premultiplied RGBA byte, `[r, g, b, a]`.
type Pixel = [u8; 4];

/// A channel in 16 bits as a colour double is cut to one, rounded.
fn short(value: f64) -> u32 {
    (value.clamp(0.0, 1.0) * 65535.0 + 0.5) as u32
}

/// The premultiplied byte pixel of a colour.
fn pixel_of(color: Rgba) -> Pixel {
    let channel = |value: f64| (short(value * color.alpha) >> 8) as u8;
    [
        channel(color.red),
        channel(color.green),
        channel(color.blue),
        (short(color.alpha) >> 8) as u8,
    ]
}

/// `a * b / 255`, rounded.
fn mul(a: u8, b: u8) -> u8 {
    let product = u32::from(a) * u32::from(b) + 128;
    ((product + (product >> 8)) >> 8) as u8
}

/// Composites `source` over `dest`, both premultiplied, through a coverage
/// of 0 to 255.
fn over(dest: &mut [u8], source: Pixel, coverage: u8) {
    let covered = source.map(|channel| mul(channel, coverage));
    let keep = 255 - covered[3];
    for (d, s) in dest.iter_mut().zip(covered) {
        *d = s.saturating_add(mul(*d, keep));
    }
}

/// The image being drawn: premultiplied RGBA, 4 bytes a pixel.
pub(crate) struct Canvas {
    width: usize,
    height: usize,
    data: Vec<u8>,
}

impl Canvas {
    /// A transparent canvas; a size that cannot be allocated is an error,
    /// not an abort.
    pub(crate) fn new(width: u32, height: u32) -> Result<Self, &'static str> {
        let (width, height) = (width as usize, height as usize);
        let count = width
            .checked_mul(height)
            .and_then(|count| count.checked_mul(4))
            .ok_or("PNG size overflows")?;
        let mut data = Vec::new();
        data.try_reserve_exact(count)
            .map_err(|_| "not enough memory for the PNG canvas")?;
        data.resize(count, 0);
        Ok(Self {
            width,
            height,
            data,
        })
    }

    pub(crate) fn width(&self) -> usize {
        self.width
    }

    pub(crate) fn height(&self) -> usize {
        self.height
    }

    /// The premultiplied bytes of row `y`.
    pub(crate) fn row(&self, y: usize) -> &[u8] {
        &self.data[y * self.width * 4..(y + 1) * self.width * 4]
    }

    /// Paints the whole canvas with `color`.
    pub(crate) fn paint(&mut self, color: Rgba) {
        let source = pixel_of(color);
        if source[3] == 255 {
            fill_pixels(&mut self.data, source);
            return;
        }
        for dest in self.data.as_chunks_mut::<4>().0 {
            over(dest, source, 255);
        }
    }

    /// Fills the area `contours` enclose by the nonzero rule, inside
    /// `clip` when there is one.
    pub(crate) fn fill(&mut self, contours: &[Contour], source: Source, clip: Option<Rect>) {
        let source = match source {
            Source::Linear { from, to, end, .. } if from == to => Source::Solid(end),
            other => other,
        };
        let Some(area) = self.area(contours, clip) else {
            return;
        };
        let edges = edges(contours);
        let mut scan = Scan::new(area);
        let mut y = area.y0;
        while y < area.y1 {
            let rows = scan.rows.min(area.y1 - y);
            scan.accumulate(&edges, y, rows);
            for row in 0..rows {
                self.composite_row(&mut scan, row, y + row, source, clip);
            }
            y += rows;
        }
    }

    /// The pixels a fill can touch: the canvas, the clip and the shape's
    /// extent, rounded out.
    fn area(&self, contours: &[Contour], clip: Option<Rect>) -> Option<Area> {
        let mut bounds = Rect {
            x0: 0.0,
            y0: 0.0,
            x1: self.width as f64,
            y1: self.height as f64,
        };
        if let Some(clip) = clip {
            bounds = intersect(bounds, clip);
        }
        bounds = intersect(bounds, extent(contours)?);
        if !(bounds.x0 < bounds.x1 && bounds.y0 < bounds.y1) {
            return None;
        }
        Some(Area {
            x0: bounds.x0.floor() as usize,
            y0: bounds.y0.floor() as usize,
            x1: bounds.x1.ceil() as usize,
            y1: bounds.y1.ceil() as usize,
        })
    }

    /// Composites row `row` of the band, which is pixel row `y`. Between
    /// the columns an edge touched the coverage is constant, so those
    /// runs are written whole.
    fn composite_row(
        &mut self,
        scan: &mut Scan,
        row: usize,
        y: usize,
        source: Source,
        clip: Option<Rect>,
    ) {
        let vertical = clip.map_or(1.0, |clip| span(clip.y0, clip.y1, y));
        let width = scan.area.width();
        let origin = scan.area.x0;
        let mut sum = 0.0_f32;
        let mut next = 0;
        for column in scan.take_columns(row) {
            let delta = &mut scan.deltas[row * scan.stride + column];
            let step = std::mem::take(delta);
            if column >= width {
                continue;
            }
            self.run(
                origin + next..origin + column,
                (sum, vertical),
                source,
                clip,
                y,
            );
            sum += step;
            self.run(
                origin + column..origin + column + 1,
                (sum, vertical),
                source,
                clip,
                y,
            );
            next = column + 1;
        }
        self.run(
            origin + next..origin + width,
            (sum, vertical),
            source,
            clip,
            y,
        );
    }

    /// Composites the pixels `columns` of row `y`, which all lie at the
    /// winding `sum`, through the clip's vertical share `vertical`.
    fn run(
        &mut self,
        columns: std::ops::Range<usize>,
        (sum, vertical): (f32, f64),
        source: Source,
        clip: Option<Rect>,
        y: usize,
    ) {
        if columns.is_empty() || sum == 0.0 {
            return;
        }
        let coverage = f64::from(sum.abs().min(1.0)) * vertical;
        // The columns the clip cuts through keep their own share.
        let (whole, edges) = split_clip(&columns, clip);
        for x in edges {
            self.pixel(x, y, coverage, source, clip);
        }
        let byte = (coverage * 255.0 + 0.5) as u8;
        if byte == 0 || whole.is_empty() {
            return;
        }
        match source {
            Source::Solid(color) => self.solid_run(whole, y, pixel_of(color), byte),
            Source::Linear { .. } => {
                for x in whole {
                    self.pixel(x, y, coverage, source, clip);
                }
            }
        }
    }

    /// Composites `color` through `byte` over the pixels `columns` of row `y`.
    fn solid_run(&mut self, columns: std::ops::Range<usize>, y: usize, color: Pixel, byte: u8) {
        let at = (y * self.width + columns.start) * 4..(y * self.width + columns.end) * 4;
        if byte == 255 && color[3] == 255 {
            fill_pixels(&mut self.data[at], color);
        } else {
            for dest in self.data[at].as_chunks_mut::<4>().0 {
                over(dest, color, byte);
            }
        }
    }

    /// Composites one pixel through `coverage` and the clip's horizontal
    /// share.
    fn pixel(&mut self, x: usize, y: usize, coverage: f64, source: Source, clip: Option<Rect>) {
        let horizontal = clip.map_or(1.0, |clip| span(clip.x0, clip.x1, x));
        let byte = (coverage * horizontal * 255.0 + 0.5) as u8;
        if byte == 0 {
            return;
        }
        let color = match source {
            Source::Solid(color) => pixel_of(color),
            Source::Linear {
                from,
                to,
                start,
                end,
            } => {
                let Some(color) = gradient_at(from, to, start, end, (x, y)) else {
                    return;
                };
                pixel_of(color)
            }
        };
        let at = (y * self.width + x) * 4;
        over(&mut self.data[at..at + 4], color, byte);
    }

    /// Strokes `contours` with `style`.
    pub(crate) fn stroke(
        &mut self,
        contours: &[Contour],
        style: &Stroke,
        color: Rgba,
        clip: Option<Rect>,
    ) {
        let polygons = outline(contours, style);
        self.fill(&polygons, Source::Solid(color), clip);
    }
}

/// Splits `columns` into the run the clip leaves whole and the (at most
/// two) columns it cuts through. A column outside the clip is dropped.
fn split_clip(
    columns: &std::ops::Range<usize>,
    clip: Option<Rect>,
) -> (std::ops::Range<usize>, Vec<usize>) {
    let Some(clip) = clip else {
        return (columns.clone(), Vec::new());
    };
    let first = clip.x0.ceil().max(0.0) as usize;
    let last = clip.x1.floor().max(0.0) as usize;
    let whole = columns.start.max(first)..columns.end.min(last).max(columns.start.max(first));
    let mut edges = Vec::new();
    for x in [clip.x0.floor(), clip.x1.ceil() - 1.0] {
        if x >= columns.start as f64 && x < columns.end as f64 && !whole.contains(&(x as usize)) {
            edges.push(x as usize);
        }
    }
    edges.dedup();
    (whole, edges)
}

/// Writes `pixel` over every 4 bytes of `bytes`, copying ever larger
/// runs of what is already written.
fn fill_pixels(bytes: &mut [u8], pixel: Pixel) {
    if bytes.len() < 4 {
        return;
    }
    bytes[..4].copy_from_slice(&pixel);
    let mut done = 4;
    while done < bytes.len() {
        let count = done.min(bytes.len() - done);
        bytes.copy_within(..count, done);
        done += count;
    }
}

/// How much of the pixel starting at `at` the span `from..to` covers.
fn span(from: f64, to: f64, at: usize) -> f64 {
    let at = at as f64;
    (to.min(at + 1.0) - from.max(at)).clamp(0.0, 1.0)
}

fn intersect(a: Rect, b: Rect) -> Rect {
    Rect {
        x0: a.x0.max(b.x0),
        y0: a.y0.max(b.y0),
        x1: a.x1.min(b.x1),
        y1: a.y1.min(b.y1),
    }
}

/// The bounding box of all points, `None` when there are none or one is
/// not finite.
fn extent(contours: &[Contour]) -> Option<Rect> {
    let mut points = contours.iter().flat_map(|contour| contour.points.iter());
    let &(x, y) = points.next()?;
    let mut bounds = Rect {
        x0: x,
        y0: y,
        x1: x,
        y1: y,
    };
    for &(x, y) in points {
        bounds.x0 = bounds.x0.min(x);
        bounds.y0 = bounds.y0.min(y);
        bounds.x1 = bounds.x1.max(x);
        bounds.y1 = bounds.y1.max(y);
    }
    [bounds.x0, bounds.y0, bounds.x1, bounds.y1]
        .iter()
        .all(|value| value.is_finite())
        .then_some(bounds)
}

/// The colour a gradient gives the pixel `at`, sampled at its centre;
/// `None` for a gradient with no length. Colour and alpha are each
/// interpolated straight, not premultiplied.
// Compatibility: a gradient between stops of different colour and alpha
// blends the straight colours.
// Provenance: black-box; docs/compatibility/graph-png.md PN-10.
fn gradient_at(from: Point, to: Point, start: Rgba, end: Rgba, at: (usize, usize)) -> Option<Rgba> {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    if dx == 0.0 && dy == 0.0 {
        return Some(end);
    }
    let length = dx * dx + dy * dy;
    if length == 0.0 || !length.is_finite() {
        return None;
    }
    let (px, py) = (at.0 as f64 + 0.5 - from.0, at.1 as f64 + 0.5 - from.1);
    let t = ((px * dx + py * dy) / length).clamp(0.0, 1.0);
    let alpha = start.alpha + (end.alpha - start.alpha) * t;
    if alpha <= 0.0 {
        return Some(Rgba::new(0.0, 0.0, 0.0, 0.0));
    }
    let blend = |a: f64, b: f64| a + (b - a) * t;
    Some(Rgba::new(
        blend(start.red, end.red),
        blend(start.green, end.green),
        blend(start.blue, end.blue),
        alpha,
    ))
}

/// The whole pixels a fill works on.
#[derive(Clone, Copy)]
struct Area {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

impl Area {
    fn width(self) -> usize {
        self.x1 - self.x0
    }
}

/// A non-horizontal edge, running down the page from `(x0, y0)` to
/// `(x1, y1)`; `winding` is 1 if the path ran that way and -1 if up.
#[derive(Clone, Copy)]
struct Edge {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    winding: f32,
}

fn edges(contours: &[Contour]) -> Vec<Edge> {
    let mut edges = Vec::new();
    for contour in contours {
        let points = &contour.points;
        let Some(&first) = points.first() else {
            continue;
        };
        // A fill closes every subpath.
        let closing = std::iter::once((points[points.len() - 1], first));
        for (from, to) in points
            .windows(2)
            .map(|pair| (pair[0], pair[1]))
            .chain(closing)
        {
            if from.1 == to.1 {
                continue;
            }
            let (top, bottom, winding) = if from.1 < to.1 {
                (from, to, 1.0)
            } else {
                (to, from, -1.0)
            };
            edges.push(Edge {
                x0: top.0,
                y0: top.1,
                x1: bottom.0,
                y1: bottom.1,
                winding,
            });
        }
    }
    edges
}

/// The row buffers of a band of rows: for each, one signed area per pixel
/// column, so that their running sum is the winding coverage.
struct Scan {
    area: Area,
    /// How many rows a band holds.
    rows: usize,
    /// `rows` buffers of `stride` areas, all zero between bands.
    deltas: Vec<f32>,
    stride: usize,
    /// For each row, the columns an edge added to.
    touched: Vec<Vec<usize>>,
}

/// The most areas a band holds.
const BAND_AREAS: usize = 1 << 16;

impl Scan {
    fn new(area: Area) -> Self {
        let stride = area.width() + 2;
        let rows = (BAND_AREAS / stride).clamp(1, 256);
        Self {
            area,
            rows,
            deltas: vec![0.0; rows * stride],
            stride,
            touched: vec![Vec::new(); rows],
        }
    }

    /// The columns of `row` edges added to, ascending and once each.
    fn take_columns(&mut self, row: usize) -> Vec<usize> {
        let mut columns = std::mem::take(&mut self.touched[row]);
        columns.sort_unstable();
        columns.dedup();
        columns
    }

    /// Adds every edge to the `rows` rows from `first`.
    fn accumulate(&mut self, edges: &[Edge], first: usize, rows: usize) {
        let (top, bottom) = (first as f64, (first + rows) as f64);
        for edge in edges {
            if edge.y1 <= top || edge.y0 >= bottom {
                continue;
            }
            let from = edge.y0.max(top).floor() as usize;
            let to = (edge.y1.min(bottom).ceil() as usize).min(first + rows);
            for y in from..to {
                self.add_row(edge, y, y - first);
            }
        }
    }

    /// The part of `edge` in pixel row `y`, kept in buffer `row`.
    fn add_row(&mut self, edge: &Edge, y: usize, row: usize) {
        let (ya, yb) = (edge.y0.max(y as f64), edge.y1.min(y as f64 + 1.0));
        let slope = (edge.x1 - edge.x0) / (edge.y1 - edge.y0);
        let origin = self.area.x0 as f64;
        let at = |y: f64| edge.x0 + (y - edge.y0) * slope - origin;
        let height = (yb - ya) as f32 * edge.winding;
        let width = self.area.width();
        let stride = self.stride;
        let mut target = Row {
            deltas: &mut self.deltas[row * stride..(row + 1) * stride],
            touched: &mut self.touched[row],
        };
        add_span(&mut target, width, (at(ya), at(yb)), height);
    }
}

/// Adds `height` of an edge that runs between columns `xs` within one
/// row, `width` pixels wide, to the row's areas.
fn add_span(row: &mut Row, width: usize, xs: (f64, f64), height: f32) {
    let (low, high) = if xs.0 <= xs.1 { xs } else { (xs.1, xs.0) };
    if high <= 0.0 {
        row.add(0, height);
        return;
    }
    if low >= width as f64 {
        return;
    }
    let length = high - low;
    if length < 1e-9 {
        add_column(row, low.floor() as usize, low.fract(), height);
        return;
    }
    // The part left of the area acts as if the edge ran along its side.
    if low < 0.0 {
        row.add(0, height * ((-low).min(length) / length) as f32);
    }
    let first = low.max(0.0).floor() as usize;
    let last = (high.ceil() as usize).min(width);
    for column in first..last {
        let (from, to) = (low.max(column as f64), high.min(column as f64 + 1.0));
        let share = height * ((to - from) / length) as f32;
        add_column(row, column, (from + to) / 2.0 - column as f64, share);
    }
}

/// Adds `height` of an edge at `fraction` across a pixel: the pixel gets
/// the area right of it, every pixel after the pixel the whole height.
fn add_column(row: &mut Row, column: usize, fraction: f64, height: f32) {
    let fraction = fraction as f32;
    row.add(column, height * (1.0 - fraction));
    row.add(column + 1, height * fraction);
}

/// One row buffer of a band and the columns added to.
struct Row<'a> {
    deltas: &'a mut [f32],
    touched: &'a mut Vec<usize>,
}

impl Row<'_> {
    fn add(&mut self, column: usize, area: f32) {
        self.deltas[column] += area;
        self.touched.push(column);
    }
}

/// Flattens a path with curves into contours.
pub(crate) fn flatten(ops: impl IntoIterator<Item = PathOp>) -> Vec<Contour> {
    let mut done = Vec::new();
    let mut current: Option<Contour> = None;
    let mut start = (0.0, 0.0);
    for op in ops {
        match op {
            PathOp::Move(at) => {
                done.extend(current.take());
                start = at;
                current = Some(Contour {
                    points: vec![at],
                    closed: false,
                });
            }
            PathOp::Line(at) => current_contour(&mut current, start).points.push(at),
            PathOp::Cubic(first, second, at) => {
                let contour = current_contour(&mut current, start);
                let from = contour.points.last().copied().unwrap_or(start);
                cubic_points(&mut contour.points, from, first, second, at);
            }
            PathOp::Close => {
                if let Some(mut contour) = current.take() {
                    contour.closed = true;
                    done.push(contour);
                }
            }
        }
    }
    done.extend(current);
    done
}

/// The open contour a drawing step continues; after a close or at the
/// start, a new one from the last start point.
fn current_contour(current: &mut Option<Contour>, start: Point) -> &mut Contour {
    current.get_or_insert_with(|| Contour {
        points: vec![start],
        closed: false,
    })
}

/// Appends the points of a cubic Bezier curve, not its start.
fn cubic_points(points: &mut Vec<Point>, p0: Point, p1: Point, p2: Point, p3: Point) {
    let bend =
        |a: Point, b: Point, c: Point| ((a.0 - 2.0 * b.0 + c.0).hypot(a.1 - 2.0 * b.1 + c.1)).abs();
    let deviation = bend(p0, p1, p2).max(bend(p1, p2, p3));
    let steps = ((0.75 * deviation / FLATNESS).sqrt().ceil() as usize).clamp(1, 64);
    for step in 1..=steps {
        let t = step as f64 / steps as f64;
        let u = 1.0 - t;
        let weights = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        let at = |pick: fn(Point) -> f64| {
            weights[0] * pick(p0)
                + weights[1] * pick(p1)
                + weights[2] * pick(p2)
                + weights[3] * pick(p3)
        };
        points.push((at(|p| p.0), at(|p| p.1)));
    }
}

/// The polygons, all of one orientation, whose union is the stroke of
/// `contours`.
fn outline(contours: &[Contour], style: &Stroke) -> Vec<Contour> {
    if !(style.width > 0.0 && style.width.is_finite()) {
        return Vec::new();
    }
    let mut polygons: Vec<Vec<Point>> = Vec::new();
    let half = style.width / 2.0;
    for contour in contours {
        let mut points = distinct(&contour.points);
        // A closed contour that repeats its start has no closing segment.
        if contour.closed && points.len() > 1 && points.first() == points.last() {
            points.pop();
        }
        for mut piece in dashed(&points, contour.closed, style) {
            // A dash that ends on a vertex repeats it.
            piece.points = distinct(&piece.points);
            stroke_piece(&mut polygons, &piece, half, style);
        }
    }
    polygons
        .into_iter()
        .filter_map(|points| {
            oriented(points).map(|points| Contour {
                points,
                closed: true,
            })
        })
        .collect()
}

/// The points without a point equal to the one before it.
fn distinct(points: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for &point in points {
        if out.last() != Some(&point) {
            out.push(point);
        }
    }
    out
}

/// A run of points to stroke, with whether it comes back to its start.
struct Piece {
    points: Vec<Point>,
    closed: bool,
}

/// The pieces a pen draws of one contour: the contour itself, or its
/// dashes.
fn dashed(points: &[Point], closed: bool, style: &Stroke) -> Vec<Piece> {
    // Two points that "close" are a line drawn there and back.
    let closed = closed && points.len() > 2;
    let pattern = dash_pattern(&style.dashes);
    let period: f64 = pattern.iter().sum();
    let mut path = points.to_vec();
    let mut length: f64 = path.windows(2).map(|pair| distance(pair[0], pair[1])).sum();
    if closed {
        length += distance(path[path.len() - 1], path[0]);
    }
    let dashes = length / period * pattern.len() as f64;
    if pattern.is_empty()
        || !period.is_finite()
        || period <= 0.0
        || !length.is_finite()
        || !style.dash_offset.is_finite()
        || !dashes.is_finite()
        || dashes > MAX_DASHES
    {
        return vec![Piece {
            points: path,
            closed,
        }];
    }
    if closed {
        path.push(path[0]);
    }
    cut_dashes(&path, &pattern, style.dash_offset)
}

/// The dash lengths as the pen cycles through them: an odd count is
/// repeated, and a negative length ends the pattern as no dashing.
fn dash_pattern(dashes: &[f64]) -> Vec<f64> {
    if dashes
        .iter()
        .any(|&length| length.is_nan() || length < 0.0 || !length.is_finite())
    {
        return Vec::new();
    }
    let mut pattern = dashes.to_vec();
    if pattern.len() % 2 == 1 {
        pattern.extend_from_slice(dashes);
    }
    pattern
}

fn distance(a: Point, b: Point) -> f64 {
    (b.0 - a.0).hypot(b.1 - a.1)
}

/// Walks `path` through the dash `pattern` from `offset` and returns the
/// stretches the pen is down.
fn cut_dashes(path: &[Point], pattern: &[f64], offset: f64) -> Vec<Piece> {
    let mut dasher = Dasher::new(path[0], pattern, offset);
    for pair in path.windows(2) {
        dasher.segment(pair[0], pair[1]);
    }
    dasher.finish()
}

/// The state of a pen walking a path through a dash pattern.
struct Dasher<'a> {
    pattern: &'a [f64],
    /// The dash or gap the pen is in; even indices are dashes.
    index: usize,
    /// How much of it is left.
    left: f64,
    /// The points of the dash being drawn, if the pen is down.
    current: Option<Vec<Point>>,
    pieces: Vec<Piece>,
    steps: usize,
}

impl<'a> Dasher<'a> {
    fn new(start: Point, pattern: &'a [f64], offset: f64) -> Self {
        let period: f64 = pattern.iter().sum();
        let mut phase = offset.rem_euclid(period);
        if !phase.is_finite() || phase < 0.0 {
            phase = 0.0;
        }
        let mut index = 0;
        // The phase is less than the period, so some dash holds it; a
        // zero-length dash at phase 0 starts in place rather than being
        // skipped over.
        for _ in 0..=2 * pattern.len() {
            if phase < pattern[index] || (phase == 0.0 && pattern[index] == 0.0) {
                break;
            }
            phase = (phase - pattern[index]).max(0.0);
            index = (index + 1) % pattern.len();
        }
        Self {
            pattern,
            index,
            left: (pattern[index] - phase).max(0.0),
            current: (index % 2 == 0).then(|| vec![start]),
            pieces: Vec::new(),
            steps: 0,
        }
    }

    /// Ends the dash or gap the pen is in, at `at`, and starts the next.
    fn switch(&mut self, at: Point) {
        match self.current.take() {
            Some(mut points) => {
                points.push(at);
                self.pieces.push(Piece {
                    points,
                    closed: false,
                });
            }
            None => self.current = Some(vec![at]),
        }
        self.index = (self.index + 1) % self.pattern.len();
        self.left = self.pattern[self.index];
    }

    fn segment(&mut self, from: Point, to: Point) {
        let total = distance(from, to);
        if !total.is_finite() || total <= 0.0 {
            return;
        }
        let mut done = 0.0;
        while self.steps < MAX_DASHES as usize
            && (total - done > self.left
                || (total - done == self.left
                    && (self.current.is_some()
                        || self.pattern[(self.index + 1) % self.pattern.len()] == 0.0)))
        {
            self.steps += 1;
            done += self.left;
            self.switch(lerp(from, to, done / total));
        }
        self.left = (self.left - (total - done)).max(0.0);
        if let Some(points) = self.current.as_mut() {
            points.push(to);
        }
    }

    fn finish(mut self) -> Vec<Piece> {
        let last = self.current.take().map(|points| Piece {
            points,
            closed: false,
        });
        self.pieces.extend(last);
        self.pieces
    }
}

fn lerp(a: Point, b: Point, t: f64) -> Point {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

/// A unit direction from `a` to `b`.
fn direction(a: Point, b: Point) -> Point {
    let length = distance(a, b);
    ((b.0 - a.0) / length, (b.1 - a.1) / length)
}

/// The direction turned a quarter turn, scaled to `length`.
fn side((x, y): Point, length: f64) -> Point {
    (-y * length, x * length)
}

fn offset(at: Point, by: Point, sign: f64) -> Point {
    (at.0 + by.0 * sign, at.1 + by.1 * sign)
}

/// Adds the polygons of one run of points, which holds no repeated point.
fn stroke_piece(polygons: &mut Vec<Vec<Point>>, piece: &Piece, half: f64, style: &Stroke) {
    let points = &piece.points;
    if points.len() < 2 {
        // A dot: round caps give it a disc, others draw nothing.
        if let (Some(&at), Cap::Round) = (points.first(), style.cap) {
            polygons.push(arc(at, half, 0.0, std::f64::consts::TAU));
        }
        return;
    }
    let count = points.len();
    let segments = count - 1 + usize::from(piece.closed);
    let at = |index: usize| points[index % count];
    for index in 0..segments {
        polygons.push(segment_quad(at(index), at(index + 1), half));
    }
    let joined = if piece.closed {
        0..segments
    } else {
        1..segments
    };
    for index in joined {
        let before = at(index + count - 1);
        join(polygons, (before, at(index), at(index + 1)), half, style);
    }
    if !piece.closed && style.cap == Cap::Round {
        let (first, last) = (
            direction(points[1], points[0]),
            direction(points[count - 2], points[count - 1]),
        );
        polygons.push(half_disc(points[0], first, half));
        polygons.push(half_disc(points[count - 1], last, half));
    }
}

/// The rectangle a pen of half width `half` sweeps from `from` to `to`.
fn segment_quad(from: Point, to: Point, half: f64) -> Vec<Point> {
    let normal = side(direction(from, to), half);
    vec![
        offset(from, normal, 1.0),
        offset(to, normal, 1.0),
        offset(to, normal, -1.0),
        offset(from, normal, -1.0),
    ]
}

/// The half disc beyond an end at `at`, which the pen leaves along `out`.
fn half_disc(at: Point, out: Point, half: f64) -> Vec<Point> {
    let angle = out.1.atan2(out.0);
    arc(
        at,
        half,
        angle - std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
    )
}

/// A fan from `centre` over the arc of `sweep` radians from `angle`.
fn arc(centre: Point, radius: f64, angle: f64, sweep: f64) -> Vec<Point> {
    let step = 2.0 * (1.0 - (ARC_FLATNESS / radius).min(1.0)).acos();
    let count = ((sweep.abs() / step).ceil() as usize).clamp(1, 128);
    let mut points = Vec::with_capacity(count + 2);
    if sweep.abs() < std::f64::consts::TAU {
        points.push(centre);
    }
    for index in 0..=count {
        let at = angle + sweep * index as f64 / count as f64;
        points.push((centre.0 + radius * at.cos(), centre.1 + radius * at.sin()));
    }
    points
}

/// The join of two segments meeting at `corner`: the wedge outside the
/// turn that the two rectangles leave open.
fn join(polygons: &mut Vec<Vec<Point>>, corners: (Point, Point, Point), half: f64, style: &Stroke) {
    let (before, corner, after) = corners;
    let (d1, d2) = (direction(before, corner), direction(corner, after));
    let cross = d1.0 * d2.1 - d1.1 * d2.0;
    let dot = d1.0 * d2.0 + d1.1 * d2.1;
    if cross.abs() < 1e-12 && dot > 0.0 {
        return;
    }
    // The outside of the turn lies away from the side the path turns to.
    let sign = if cross > 0.0 { -1.0 } else { 1.0 };
    let (n1, n2) = (side(d1, half), side(d2, half));
    let (a, b) = (offset(corner, n1, sign), offset(corner, n2, sign));
    if style.join == Join::Round {
        let from = (a.1 - corner.1).atan2(a.0 - corner.0);
        polygons.push(arc(corner, half, from, cross.atan2(dot)));
        return;
    }
    // The miter reaches 1 / cos(turn / 2) half widths from the corner.
    let reach = (2.0 / (1.0 + dot)).sqrt();
    if 1.0 + dot > 1e-9 && reach <= style.miter_limit {
        let tip = offset(corner, (n1.0 + n2.0, n1.1 + n2.1), sign / (1.0 + dot));
        polygons.push(vec![corner, a, tip, b]);
    } else {
        polygons.push(vec![corner, a, b]);
    }
}

/// The points in the orientation fills of strokes add up in, `None` for a
/// polygon with no area.
fn oriented(mut points: Vec<Point>) -> Option<Vec<Point>> {
    let mut twice_area = 0.0;
    for (index, &(x0, y0)) in points.iter().enumerate() {
        let (x1, y1) = points[(index + 1) % points.len()];
        twice_area += x0 * y1 - x1 * y0;
    }
    if twice_area.is_nan() || twice_area.abs() <= 1e-12 {
        return None;
    }
    if twice_area < 0.0 {
        points.reverse();
    }
    Some(points)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLACK: Rgba = Rgba::new(0.0, 0.0, 0.0, 1.0);

    fn blank(width: u32, height: u32) -> Canvas {
        Canvas::new(width, height).unwrap()
    }

    fn rectangle(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Contour> {
        flatten([
            PathOp::Move((x0, y0)),
            PathOp::Line((x1, y0)),
            PathOp::Line((x1, y1)),
            PathOp::Line((x0, y1)),
            PathOp::Close,
        ])
    }

    /// The alpha of pixel `(x, y)`.
    fn alpha(canvas: &Canvas, x: usize, y: usize) -> u8 {
        canvas.row(y)[x * 4 + 3]
    }

    /// The sum of all alpha, in pixels.
    fn ink(canvas: &Canvas) -> f64 {
        (0..canvas.height)
            .flat_map(|y| (0..canvas.width).map(move |x| (x, y)))
            .map(|(x, y)| f64::from(alpha(canvas, x, y)) / 255.0)
            .sum()
    }

    fn solid(canvas: &mut Canvas, shape: &[Contour]) {
        canvas.fill(shape, Source::Solid(BLACK), None);
    }

    fn pen(width: f64) -> Stroke {
        Stroke {
            width,
            cap: Cap::Butt,
            join: Join::Miter,
            miter_limit: 10.0,
            dashes: Vec::new(),
            dash_offset: 0.0,
        }
    }

    #[test]
    fn an_axis_aligned_rectangle_covers_whole_pixels_fully() {
        let mut canvas = blank(8, 8);
        solid(&mut canvas, &rectangle(2.0, 3.0, 6.0, 5.0));
        assert_eq!(alpha(&canvas, 2, 3), 255);
        assert_eq!(alpha(&canvas, 5, 4), 255);
        assert_eq!(alpha(&canvas, 1, 3), 0);
        assert_eq!(alpha(&canvas, 6, 3), 0);
        assert_eq!(alpha(&canvas, 2, 2), 0);
        assert_eq!(alpha(&canvas, 2, 5), 0);
        assert_eq!(ink(&canvas), 8.0);
    }

    #[test]
    fn half_pixel_edges_cover_half() {
        let mut canvas = blank(6, 6);
        solid(&mut canvas, &rectangle(1.5, 1.25, 4.5, 3.0));
        assert_eq!(alpha(&canvas, 1, 2), 128);
        assert_eq!(alpha(&canvas, 4, 2), 128);
        assert_eq!(alpha(&canvas, 2, 1), 191);
        assert_eq!(alpha(&canvas, 2, 2), 255);
        assert_eq!(alpha(&canvas, 1, 1), 96);
        assert_eq!(alpha(&canvas, 2, 3), 0);
    }

    #[test]
    fn a_triangle_covers_its_area() {
        let mut canvas = blank(16, 16);
        let triangle = flatten([
            PathOp::Move((1.3, 1.7)),
            PathOp::Line((13.9, 4.1)),
            PathOp::Line((5.2, 12.6)),
            PathOp::Close,
        ]);
        solid(&mut canvas, &triangle);
        let area = 0.5 * ((13.9 - 1.3) * (12.6 - 1.7) - (5.2 - 1.3) * (4.1 - 1.7));
        assert!(
            (ink(&canvas) - area).abs() < 0.5,
            "{} vs {area}",
            ink(&canvas)
        );
    }

    #[test]
    fn opposite_windings_cancel_and_holes_stay_open() {
        let mut canvas = blank(10, 10);
        let mut shape = rectangle(1.0, 1.0, 9.0, 9.0);
        let mut hole = rectangle(3.0, 3.0, 7.0, 7.0);
        hole[0].points.reverse();
        shape.extend(hole);
        solid(&mut canvas, &shape);
        assert_eq!(alpha(&canvas, 2, 2), 255);
        assert_eq!(alpha(&canvas, 5, 5), 0);
        assert_eq!(ink(&canvas), 64.0 - 16.0);
    }

    #[test]
    fn an_edge_left_of_the_canvas_still_fills() {
        let mut canvas = blank(4, 2);
        solid(&mut canvas, &rectangle(-50.0, 0.0, 2.5, 2.0));
        assert_eq!(alpha(&canvas, 0, 0), 255);
        assert_eq!(alpha(&canvas, 2, 1), 128);
        assert_eq!(alpha(&canvas, 3, 1), 0);
    }

    #[test]
    fn a_stroke_has_the_width_of_the_pen() {
        let mut canvas = blank(12, 8);
        let line = flatten([PathOp::Move((2.0, 4.0)), PathOp::Line((10.0, 4.0))]);
        canvas.stroke(&line, &pen(3.0), BLACK, None);
        // 3 wide from y 2.5 to 5.5, 8 long.
        assert_eq!(alpha(&canvas, 5, 3), 255);
        assert_eq!(alpha(&canvas, 5, 2), 128);
        assert_eq!(alpha(&canvas, 5, 5), 128);
        assert_eq!(alpha(&canvas, 5, 1), 0);
        assert_eq!(alpha(&canvas, 1, 4), 0);
        assert_eq!(alpha(&canvas, 10, 4), 0);
        assert!((ink(&canvas) - 24.0).abs() < 0.1);
    }

    #[test]
    fn repeated_points_do_not_lose_joins_or_caps() {
        let square = |repeat: bool| {
            let mut ops = vec![
                PathOp::Move((3.0, 3.0)),
                PathOp::Line((12.0, 3.0)),
                PathOp::Line((12.0, 12.0)),
                PathOp::Line((3.0, 12.0)),
            ];
            if repeat {
                ops.push(PathOp::Line((3.0, 3.0)));
            }
            ops.push(PathOp::Close);
            let mut canvas = blank(16, 16);
            canvas.stroke(&flatten(ops), &pen(2.0), BLACK, None);
            canvas
        };
        // The outer corner at the start is mitred either way.
        assert_eq!(alpha(&square(true), 2, 2), alpha(&square(false), 2, 2));
        assert_eq!(alpha(&square(true), 2, 2), 255);
        // A dash that ends on a vertex still has its round end.
        let bend = flatten([
            PathOp::Move((2.0, 8.0)),
            PathOp::Line((6.0, 8.0)),
            PathOp::Line((10.0, 8.0)),
        ]);
        let mut canvas = blank(16, 16);
        let style = Stroke {
            cap: Cap::Round,
            dashes: vec![4.0, 2.0],
            ..pen(4.0)
        };
        canvas.stroke(&bend, &style, BLACK, None);
        assert_eq!(alpha(&canvas, 7, 8), 255, "the end cap of the first dash");
    }

    #[test]
    fn caps_and_joins_follow_the_pen() {
        let line = flatten([PathOp::Move((4.0, 6.0)), PathOp::Line((12.0, 6.0))]);
        let mut butt = blank(16, 12);
        butt.stroke(&line, &pen(4.0), BLACK, None);
        let mut round = blank(16, 12);
        let capped = Stroke {
            cap: Cap::Round,
            ..pen(4.0)
        };
        round.stroke(&line, &capped, BLACK, None);
        assert_eq!(alpha(&butt, 3, 6), 0);
        assert_eq!(alpha(&round, 3, 6), 255);
        let extra = ink(&round) - ink(&butt);
        assert!((extra - std::f64::consts::PI * 4.0).abs() < 0.3, "{extra}");
        // A right angle: the miter fills the outer corner, the bevel and
        // the round join leave part of it open.
        let corner = flatten([
            PathOp::Move((3.0, 3.0)),
            PathOp::Line((10.0, 3.0)),
            PathOp::Line((10.0, 10.0)),
        ]);
        let ink_of = |join, limit| {
            let mut canvas = blank(16, 16);
            let style = Stroke {
                join,
                miter_limit: limit,
                ..pen(4.0)
            };
            canvas.stroke(&corner, &style, BLACK, None);
            ink(&canvas)
        };
        let miter = ink_of(Join::Miter, 10.0);
        let bevel = ink_of(Join::Miter, 1.0);
        let round = ink_of(Join::Round, 10.0);
        // Two 7 by 4 strokes overlapping in 2 by 2, and the outer corner.
        assert!((miter - 56.0).abs() < 0.3, "{miter}");
        assert!((miter - bevel - 2.0).abs() < 0.3, "{miter} {bevel}");
        assert!(bevel < round && round < miter, "{bevel} {round} {miter}");
    }

    #[test]
    fn dashes_alternate_and_start_at_the_offset() {
        let line = flatten([PathOp::Move((0.0, 1.0)), PathOp::Line((12.0, 1.0))]);
        let dashed = |offset: f64, pattern: &[f64]| {
            let mut canvas = blank(12, 2);
            let style = Stroke {
                dashes: pattern.to_vec(),
                dash_offset: offset,
                ..pen(2.0)
            };
            canvas.stroke(&line, &style, BLACK, None);
            (0..12)
                .map(|x| alpha(&canvas, x, 0) == 255)
                .collect::<Vec<_>>()
        };
        let pattern = [3.0, 1.0];
        let on = |text: &str| text.chars().map(|c| c == '#').collect::<Vec<_>>();
        assert_eq!(dashed(0.0, &pattern), on("###.###.###."));
        assert_eq!(dashed(1.0, &pattern), on("##.###.###.#"));
        assert_eq!(dashed(0.0, &[2.0]), on("##..##..##.."));
        assert_eq!(dashed(0.0, &[]), on("############"));
    }

    #[test]
    fn linear_gradients_hold_their_end_colours() {
        let mut canvas = blank(10, 2);
        let source = Source::Linear {
            from: (2.0, 0.0),
            to: (8.0, 0.0),
            start: Rgba::new(1.0, 0.0, 0.0, 1.0),
            end: Rgba::new(0.0, 0.0, 1.0, 1.0),
        };
        canvas.fill(&rectangle(0.0, 0.0, 10.0, 2.0), source, None);
        let at = |x: usize| {
            let row = canvas.row(0);
            [row[x * 4], row[x * 4 + 2]]
        };
        assert_eq!(at(0), [255, 0]);
        assert_eq!(at(1), [255, 0]);
        assert_eq!(at(9), [0, 255]);
        let middle = at(5);
        assert!((i32::from(middle[0]) - i32::from(middle[1])).abs() <= 128);
        assert!(middle[0] > 0 && middle[1] > 0);
    }

    #[test]
    fn gradients_blend_straight_colour_between_stops_of_different_alpha() {
        // Half way from opaque red to a transparent blue, the straight
        // colour is purple at 50% alpha; premultiplied blending would give
        // red at 50% alpha.
        let mut canvas = blank(11, 1);
        let source = Source::Linear {
            from: (0.0, 0.0),
            to: (11.0, 0.0),
            start: Rgba::new(1.0, 0.0, 0.0, 1.0),
            end: Rgba::new(0.0, 0.0, 1.0, 0.0),
        };
        canvas.fill(&rectangle(0.0, 0.0, 11.0, 1.0), source, None);
        let middle = &canvas.row(0)[5 * 4..6 * 4];
        let alpha = f64::from(middle[3]);
        assert!((alpha - 127.5).abs() <= 8.0, "{middle:?}");
        // Premultiplied channels: the straight colour times the alpha.
        let (red, blue) = (f64::from(middle[0]), f64::from(middle[2]));
        assert!(blue > 0.35 * alpha && blue < 0.65 * alpha, "{middle:?}");
        assert!(red > 0.35 * alpha && red < 0.65 * alpha, "{middle:?}");
    }

    #[test]
    fn a_clip_cuts_the_fill_and_its_edges_are_antialiased() {
        let mut canvas = blank(8, 4);
        let clip = Rect {
            x0: 2.5,
            y0: 1.0,
            x1: 6.0,
            y1: 3.0,
        };
        canvas.fill(
            &rectangle(0.0, 0.0, 8.0, 4.0),
            Source::Solid(BLACK),
            Some(clip),
        );
        assert_eq!(alpha(&canvas, 1, 1), 0);
        assert_eq!(alpha(&canvas, 2, 1), 128);
        assert_eq!(alpha(&canvas, 3, 1), 255);
        assert_eq!(alpha(&canvas, 5, 2), 255);
        assert_eq!(alpha(&canvas, 6, 2), 0);
        assert_eq!(alpha(&canvas, 3, 0), 0);
        assert_eq!(alpha(&canvas, 3, 3), 0);
    }

    #[test]
    fn colours_composite_source_over_in_premultiplied_form() {
        let mut canvas = blank(1, 1);
        canvas.paint(Rgba::new(1.0, 1.0, 1.0, 1.0));
        canvas.fill(
            &rectangle(0.0, 0.0, 1.0, 1.0),
            Source::Solid(Rgba::new(0.0, 0.0, 0.0, 0.5)),
            None,
        );
        let pixel = canvas.row(0);
        assert_eq!(pixel, [127, 127, 127, 255]);
        let mut clear = blank(1, 1);
        clear.fill(
            &rectangle(0.0, 0.0, 1.0, 1.0),
            Source::Solid(Rgba::new(1.0, 0.0, 0.0, 0.5)),
            None,
        );
        assert_eq!(clear.row(0), [128, 0, 0, 128]);
        // Colour doubles reach bytes as 16-bit channels cut to 8 bits.
        assert_eq!(
            pixel_of(Rgba::new(0.95, 0.81, 0.62, 1.0)),
            [243, 207, 158, 255]
        );
    }

    #[test]
    fn curves_are_flattened_within_the_tolerance() {
        let contours = flatten([
            PathOp::Move((0.0, 0.0)),
            PathOp::Cubic((0.0, 10.0), (10.0, 10.0), (10.0, 0.0)),
        ]);
        let points = &contours[0].points;
        assert!(points.len() > 4);
        assert_eq!(points.last(), Some(&(10.0, 0.0)));
        // The curve peaks at y 7.5 in the middle.
        let top = points.iter().map(|point| point.1).fold(0.0, f64::max);
        assert!((top - 7.5).abs() < 0.1, "{top}");
    }

    #[test]
    fn huge_or_odd_input_is_harmless() {
        let mut canvas = blank(4, 4);
        let wild = flatten([
            PathOp::Move((f64::NAN, 0.0)),
            PathOp::Line((1e300, -1e300)),
            PathOp::Line((0.0, 1e300)),
        ]);
        let huge = flatten([
            PathOp::Move((-1e300, 0.0)),
            PathOp::Line((1e300, -1e300)),
            PathOp::Line((0.0, 1e300)),
        ]);
        for shape in [&wild, &huge] {
            solid(&mut canvas, shape);
            canvas.stroke(shape, &pen(1.0), BLACK, None);
        }
        let line = flatten([PathOp::Move((0.0, 1.0)), PathOp::Line((4.0, 1.0))]);
        let tiny = Stroke {
            dashes: vec![1e-9, 1e-9],
            ..pen(1.0)
        };
        canvas.stroke(&line, &tiny, BLACK, None);
        assert!(ink(&canvas) <= 16.0);

        // Overflowing dash period with negative or non-finite dash_offset falls back cleanly.
        let overflow_dash = Stroke {
            dashes: vec![1e308, 1e308],
            dash_offset: -1.0,
            ..pen(1.0)
        };
        canvas.stroke(&line, &overflow_dash, BLACK, None);
    }

    #[test]
    fn zero_length_round_cap_dashes_paint_start_middle_and_end_dots_and_zero_gradients_paint_end() {
        let mut canvas = blank(90, 20);
        let seg = flatten([PathOp::Move((5.0, 10.0)), PathOp::Line((85.0, 10.0))]);
        let dotted = Stroke {
            width: 6.0,
            cap: Cap::Round,
            dashes: vec![0.0, 20.0],
            ..pen(6.0)
        };
        canvas.stroke(&seg, &dotted, BLACK, None);
        for x in [5, 25, 45, 65, 85] {
            assert!(
                alpha(&canvas, x, 10) > 200,
                "missing round-cap dot at x={x}"
            );
        }
        for gap_x in [15, 35, 55, 75] {
            assert_eq!(alpha(&canvas, gap_x, 10), 0, "unexpected ink at x={gap_x}");
        }

        let mut grad = blank(4, 4);
        grad.fill(
            &rectangle(0.0, 0.0, 4.0, 4.0),
            Source::Linear {
                from: (2.0, 2.0),
                to: (2.0, 2.0),
                start: Rgba::new(1.0, 0.0, 0.0, 1.0),
                end: Rgba::new(0.0, 0.0, 1.0, 1.0),
            },
            None,
        );
        assert_eq!(&grad.row(0)[..4], &[0, 0, 255, 255]);
    }
}
