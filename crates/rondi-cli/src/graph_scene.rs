//! Builds the drawing of a graph for the SVG writer from the layout the
//! PNG renderer also uses: the frame, the value range and the placed
//! legend. Written from docs/compatibility/graph-svg.md (SV-13 to SV-36)
//! and black-box runs of RRDtool 1.11.0.

use super::graph_args::{ColorTag, GraphArgs, LegendPlacement, YGrid};
use super::graph_grid;
use super::graph_svg::{
    Cap, Font, Glyph, Item, Join, Orientation, Path, Pen, Rgba, Scene, Segment, box_path, segment,
};
use rondi::graph::{Graph, Kind};
use rondi::layout::{Frame, Sizes, ValueRange};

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
    /// `--logarithmic`: values are placed by their logarithm.
    logarithmic: bool,
}

impl Plot {
    /// The pixel row of a value; NaN for a value a logarithmic scale cannot
    /// place.
    fn y(&self, value: f64) -> f64 {
        let scale = |v: f64| {
            if !self.logarithmic {
                v
            } else if v > 0.0 {
                v.log10()
            } else {
                f64::NAN
            }
        };
        let (low, high) = (scale(self.min), scale(self.max));
        self.bottom - (scale(value) - low) * (self.bottom - self.top) / (high - low)
    }

    /// The pixel column of a time (SV-100).
    fn x(&self, time: f64) -> f64 {
        let span = (self.end - self.start) as f64;
        self.left + ((time - self.start as f64) * self.width as f64 / span).trunc()
    }
}

/// What builds the scene, kept together to pass around.
struct Builder<'a> {
    im: &'a Graph,
    options: &'a GraphArgs,
    sizes: Sizes,
    /// The legend tab stop distance, as the layout measures it.
    tab: f64,
    palette: Palette,
    plot: Plot,
    zoom: f64,
    /// The room of the right axis (graph.md GR-61), 0 without one.
    right_axis_width: f64,
    items: Vec<Item>,
    /// How many items were drawn when drawing stopped (SV-118).
    halted_at: Option<usize>,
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
        logarithmic: options.logarithmic,
    };
    let mut builder = Builder {
        im,
        options,
        sizes: layout.sizes,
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
    if let Some(drawn) = builder.halted_at {
        items.truncate(drawn);
    }
    Scene {
        width,
        height,
        zoom: options.zoom,
        clip: (plot.left, plot.top - 1.0, plot.right, plot.bottom + 1.0),
        items,
        invalid_matrix: builder.halted_at.is_some(),
    }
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

impl Builder<'_> {
    fn text_font(&self, size: f64, orientation: Orientation) -> Font {
        Font {
            size: size * self.zoom,
            orientation,
        }
    }

    /// A run of text from `(x, y)` on the baseline, in image pixels.
    fn text(
        &mut self,
        text: &str,
        size: f64,
        (x, y): (f64, f64),
        orientation: Orientation,
        color: Rgba,
    ) {
        let advance = rondi::layout::advance(size);
        let zoom = self.zoom;
        let (cos, sin) = orientation.turn();
        let glyphs = text
            .chars()
            .enumerate()
            .map(|(index, ch)| {
                let step = index as f64 * advance;
                let (gx, gy) = (x + step * cos, y - step * sin);
                Glyph {
                    ch,
                    x: gx * zoom,
                    y: gy * zoom,
                }
            })
            .collect();
        let font = self.text_font(size, orientation);
        self.items.push(Item::Text {
            font,
            color,
            glyphs,
        });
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
    fn column_values(&self, index: usize) -> Vec<f64> {
        let element = &self.im.elements[index];
        let plot = self.plot;
        let span = (plot.end - plot.start) as f64;
        // Compatibility: the last column draws nothing, so a run that
        // reaches it ends at R - 1.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-100.
        (0..plot.width - 1)
            .map(|column| {
                // Compatibility: column k shows the row whose interval,
                // closed at its start, holds start + (k + 1) seconds per
                // pixel.
                // Provenance: black-box; docs/compatibility/graph-svg.md SV-100.
                let sampled = plot.start as f64 + (column + 1) as f64 * span / plot.width as f64;
                let time = sampled.floor() as i64 + 1;
                match element
                    .source
                    .map(|source| (source, &self.im.elements[source]))
                {
                    Some((_, source)) if source.kind == Kind::Vdef => source.vdef.value,
                    Some((source, _)) => self.im.value_at(source, time),
                    None => element.value,
                }
            })
            .collect()
    }

    /// LINE, AREA and TICK elements in order (SV-30 to SV-35).
    fn data(&mut self) {
        let mut below: Option<Vec<f64>> = None;
        for index in 0..self.im.elements.len() {
            let element = &self.im.elements[index];
            if !matches!(element.kind, Kind::Line | Kind::Area | Kind::Tick) {
                continue;
            }
            let raw = self.column_values(index);
            let known = |value: f64| value.is_finite().then_some(value);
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
            .map(|value| value.map(|v| self.plot.y(v)).filter(|y| y.is_finite()))
            .collect()
    }

    fn line(&mut self, index: usize, values: &[Option<f64>]) {
        let element = &self.im.elements[index];
        let Some(color) = element.color else { return };
        if element.line_width <= 0.0 {
            return;
        }
        let mut path = Path::new();
        for (first, heights) in runs(&self.heights(values)) {
            path.extend(open_path(&steps(
                self.plot.left,
                first,
                &heights,
                self.options.slope_mode,
            )));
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
        let plot = self.plot;
        // The base is 0 kept within the graph; a scale that cannot place a
        // value (0 on a logarithmic one) puts it at the bottom.
        let at = |value: f64| {
            let y = plot.y(value);
            if y.is_nan() {
                plot.bottom
            } else {
                y.clamp(plot.top, plot.bottom)
            }
        };
        let zero = at(0.0);
        let heights = self.heights(values);
        let base_heights: Vec<f64> = bases
            .iter()
            .map(|base| {
                base.map_or(zero, |value| {
                    if plot.y(value).is_nan() {
                        plot.bottom
                    } else {
                        plot.y(value)
                    }
                })
            })
            .collect();
        if let Some(second) = element.color2 {
            // SV-34: the quadrilaterals stand on the graph bottom.
            self.gradient_area(
                &heights,
                plot.bottom,
                Rgba::from_bytes(color),
                Rgba::from_bytes(second),
                element.gradient_height,
            );
            return;
        }
        let slope = self.options.slope_mode;
        for (first, run) in runs(&heights) {
            let base = &base_heights[first..first + run.len()];
            let upper: Vec<f64> = run.iter().zip(base).map(|(v, b)| v.min(*b)).collect();
            let lower: Vec<f64> = run.iter().zip(base).map(|(v, b)| v.max(*b)).collect();
            // Compatibility: columns of no height at either end of a run
            // are left out.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-33.
            let flat = |column: &usize| upper[*column] == lower[*column];
            let Some(from) = (0..run.len()).find(|column| !flat(column)) else {
                continue;
            };
            let to = (0..run.len())
                .rfind(|column| !flat(column))
                .map_or(from, |last| last + 1);
            let (upper, lower) = (&upper[from..to], &lower[from..to]);
            // SV-33: down the first column, along the lower edge, then back
            // along the upper edge.
            let forward = steps(plot.left, first + from, lower, slope);
            let backward = steps(plot.left, first + from, upper, slope);
            let mut points = vec![backward[0]];
            points.extend(forward);
            points.extend(backward.iter().skip(1).rev());
            self.items.push(Item::Fill {
                path: polygon(&points),
                color: Rgba::from_bytes(color),
                clip: true,
            });
        }
    }

    /// SV-34: one quadrilateral per step, right to left within each run.
    fn gradient_area(
        &mut self,
        heights: &[Option<f64>],
        base: f64,
        first_color: Rgba,
        second: Rgba,
        gradient: f64,
    ) {
        let plot = self.plot;
        for (first, run) in runs(heights) {
            let mut steps_of_run = Vec::new();
            let mut start = 0;
            for column in 1..=run.len() {
                if column == run.len() || run[column] != run[start] {
                    steps_of_run.push((start, column, run[start]));
                    start = column;
                }
            }
            for &(from, to, height) in steps_of_run.iter().rev() {
                // Compatibility: a run's first step starts one pixel right
                // of its first column.
                // Provenance: black-box; docs/compatibility/graph-svg.md SV-34.
                let shift = if from == 0 { 1.0 } else { 0.0 };
                let left = plot.left + (first + from) as f64 + shift;
                let right = plot.left + (first + to) as f64;
                let (y1, y2) = if gradient > 0.0 {
                    (height + gradient, height)
                } else if gradient == 0.0 {
                    (plot.bottom, height)
                } else {
                    (plot.bottom, plot.bottom + gradient)
                };
                self.items.push(Item::Gradient {
                    path: polygon(&[(right, base), (right, height), (left, height), (left, base)]),
                    from: (right, y1),
                    to: (left, y2),
                    start: second,
                    end: first_color,
                    clip: true,
                });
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
            let x = plot.left + column as f64 + 1.0;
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
        let mut pen = Pen::thin(width, color);
        pen.dashes = self.grid_dash();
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
        let Some(grid) = graph_grid::x_grid(plot.start, plot.end, plot.width) else {
            return;
        };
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
        let size = self.axis_size();
        let baseline = bottom + 3.0 + rondi::layout::ascent(size);
        for (time, text) in grid.labels {
            let width = text.chars().count() as f64 * rondi::layout::advance(size);
            // Compatibility: labels are centred on their time, starting at
            // a whole pixel.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-104.
            let x = plot.x(time) - (width / 2.0).floor();
            self.text(
                &text,
                size,
                (x, baseline),
                Orientation::Upright,
                self.palette.font,
            );
        }
    }

    /// SV-24, SV-102, SV-103, SV-105 to SV-110, SV-112 to SV-116.
    fn y_grid(&mut self) {
        if self.options.y_grid == Some(YGrid::Hidden) {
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
            height: plot.bottom - plot.top,
            axis_size: size,
            explicit,
            // Compatibility: a logarithmic graph ignores `--alt-y-grid`.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-115.
            alternative: options.alt_y_grid && !options.logarithmic,
            base,
            units_exponent: options.units_exponent,
            left_format: options.left_labels.format.as_deref(),
            logarithmic: options.logarithmic,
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
            }
            .labels(&grid, plot.min, plot.max),
            None => vec![None; grid.lines.len()],
        };
        let (left, right) = (plot.left, plot.right);
        let ascent = rondi::layout::ascent(size);
        let half_line = (rondi::layout::line_height(size) / 2.0).floor();
        let font = self.palette.font;
        for (line, right_label) in grid.lines.iter().zip(right_labels) {
            let y = plot.y(line.at);
            let baseline = y - half_line + ascent;
            // Compatibility: right labels start 7 pixels right of the
            // graph, whatever their width, and come before the left label.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-20, SV-105.
            if let Some(label) = right_label {
                self.text(
                    &label,
                    size,
                    (right + 7.0, baseline),
                    Orientation::Upright,
                    font,
                );
            }
            if let Some(label) = &line.label {
                let width = label.chars().count() as f64 * rondi::layout::advance(size);
                let x = left - size - width;
                self.text(label, size, (x, baseline), Orientation::Upright, font);
            }
            let ticks = [
                segment((left - 2.0, y), (left, y)),
                segment((right, y), (right + 2.0, y)),
            ];
            if line.major {
                self.grid_line(ticks, segment((left - 2.0, y), (right + 2.0, y)), true);
            } else if !options.no_minor {
                self.grid_line(ticks, segment((left - 1.0, y), (right + 1.0, y)), false);
            }
        }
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
        if let Some(text) = options.vertical_label.as_deref() {
            self.turned_label(text, (10.0, middle), options.vertical_label_angle);
        }
        if let Some(text) = options.right_axis_label.as_deref() {
            // Compatibility: the right label is centred 10 pixels right of
            // the right axis room, and turned by its own angle.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-111.
            let x = self.plot.right + self.right_axis_width + 10.0;
            self.turned_label(text, (x, middle), options.right_axis_label_angle);
        }
    }

    /// A vertical label in the UNIT font, turned `degrees` about `(x, y)`.
    fn turned_label(&mut self, text: &str, (x, y): (f64, f64), degrees: f64) {
        if text.is_empty() {
            return;
        }
        // Compatibility: a label turned by a NaN or infinite angle stops
        // the drawing there; what was drawn before is written and the
        // command reports an invalid matrix and succeeds.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-118.
        if !degrees.is_finite() {
            self.halted_at.get_or_insert(self.items.len());
            return;
        }
        let size = self.sizes.unit;
        let width = text.chars().count() as f64 * rondi::layout::advance(size);
        let height = rondi::layout::ascent(size) + rondi::layout::descent(size);
        // Compatibility: the run starts half its width before the centre
        // and half its height above it, along and across the turned text.
        // Provenance: black-box; docs/compatibility/graph-svg.md SV-25, SV-111.
        let along = -(width / 2.0).floor();
        let across = -(height / 2.0).floor() + rondi::layout::ascent(size);
        let orientation = Orientation::from_degrees(degrees);
        let (cos, sin) = orientation.turn();
        let start = (
            x + along * cos + across * sin,
            y - along * sin + across * cos,
        );
        self.text(text, size, start, orientation, self.palette.font);
    }

    /// SV-25.
    fn title(&mut self, width: f64) {
        let Some(text) = self.options.title.clone().filter(|text| !text.is_empty()) else {
            return;
        };
        let size = self.sizes.title;
        let text_width = text.chars().count() as f64 * rondi::layout::advance(size);
        let x = (width / 2.0).floor() - (text_width / 2.0).floor();
        let y = 1.3 * size + rondi::layout::ascent(size);
        self.text(&text, size, (x, y), Orientation::Upright, self.palette.font);
    }

    /// SV-25: the tag down the right edge and the watermark at the bottom,
    /// both in the FONT colour at opacity 0.3.
    fn tag_and_watermark(&mut self, width: f64, height: f64) {
        let size = self.sizes.watermark;
        let color = self.palette.font.with_alpha(0.3);
        if !self.options.no_rrdtool_tag {
            // Compatibility: with the legend east the tag is at the left.
            // Provenance: black-box; docs/compatibility/graph-svg.md SV-25.
            let x = if self.options.legend_placement == LegendPlacement::East {
                15.0 - rondi::layout::ascent(size)
            } else {
                width - 4.0 - rondi::layout::ascent(size)
            };
            self.text(
                "RRDTOOL / TOBI OETIKER",
                size,
                (x, 5.0),
                Orientation::Down,
                color,
            );
        }
        if let Some(text) = self
            .options
            .watermark
            .clone()
            .filter(|text| !text.is_empty())
        {
            let text_width = text.chars().count() as f64 * rondi::layout::advance(size);
            let x = (width / 2.0).floor() - (text_width / 2.0).floor();
            let y = height - 6.0 - rondi::layout::descent(size);
            self.text(&text, size, (x, y), Orientation::Upright, color);
        }
    }

    /// SV-26: each item's text, then its marker.
    fn legend(&mut self, placed: &[rondi::layout::Placed]) {
        let size = self.sizes.legend;
        let advance = rondi::layout::advance(size);
        for item in placed {
            let element = &self.im.elements[item.element];
            let shown = if self.options.pango_markup {
                rondi::layout::markup_text(&item.text)
            } else {
                item.text.clone()
            };
            let baseline = item.bottom - rondi::layout::descent(size);
            // A tab ends a run; the next starts at the tab stop the layout
            // measured (SV-40).
            let mut start = 0;
            for part in shown.split('\t') {
                let pen = item.left
                    + rondi::layout::text_width(
                        &shown[..start],
                        size,
                        self.tab,
                        (2.0 * size).floor(),
                    );
                if !part.is_empty() {
                    self.text(
                        part,
                        size,
                        (pen, baseline),
                        Orientation::Upright,
                        self.palette.font,
                    );
                }
                start += part.len() + 1;
            }
            if matches!(
                element.kind,
                Kind::Line | Kind::Area | Kind::Tick | Kind::Hrule | Kind::Vrule
            ) {
                self.marker(item, advance);
            }
        }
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
