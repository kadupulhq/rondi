# Graph PNG output

This specification describes the PNG RRDtool 1.11.0 writes for `rrdtool graph`
and `graphv` (the default `--imgformat PNG`), as seen from the outside: what
the file holds, how Rondi draws the same picture, and how close the two are.
It builds on [graph.md](graph.md) (options, layout, image size, GR-80 to
GR-91) and on [graph-svg.md](graph-svg.md), whose scene Rondi draws.

Every rule here was settled by black-box runs (**bb**): no RRDtool, Cairo,
Pango, FreeType, fontconfig or libpng source was read. The runs used the three
hosts of graph-svg.md (`linux-aarch64`, `linux-x86_64`, `macos`), with
`TZ=UTC` and `LC_ALL=C`.

Class, as in graph.md: **compat** (reproduce), **tolerance** (reproduce to
within a measured tolerance) and **open** (known difference).

## How Rondi draws it

The PNG is drawn from the same `Scene` that the SVG writer serialises
(`graph_scene.rs`), in the scene's order, by a pure Rust antialiasing
rasteriser (`graph_raster.rs`) and encoded with the `png` crate
(`graph_png.rs`). The rasteriser accumulates signed areas per pixel and band
of rows (nonzero fill), strokes by the union of one quad per segment with
miter and round joins (a miter beyond RRDtool's miter limit falls back to a
bevel), butt and round caps, and dashes cut along the path; clips to a
rectangle, fills linear gradients, and composites premultiplied 8-bit RGBA
source-over. The scene uses no square caps and no other joins, so there are
none. Glyphs are filled outlines (the same
outlines the SVG holds) or, without a font, the built-in bitmap face drawn as
rectangles. The file is written with the fixed PNG filter Up. Measured on macOS for a
graph with a title, an area and a line: 400x100, RRDtool's file is 11667
bytes and Rondi's 11222; 800x300, 25946 and 26759; `--zoom 8` of 400x100,
111128 and 108436 (within 4%); over five other graphs a second measurement
found Rondi's file from 26% smaller to 20% larger than RRDtool's (the largest
excess on a transparent RGBA graph, 9636 against 8018 bytes). The adaptive filter, which tries several
filters per row, gave files up to 12% smaller than Up's in an earlier trial but
cost most of the time on a large image, so it was not kept. `--zoom` scales the scene as the SVG does: path points are in
unzoomed coordinates and scaled by the zoom, glyph positions and sizes are
already zoomed. Nothing is memory-mapped and no `unsafe` is used.

## Rules

**PN-1** (bb; compat). Colour type and depth. The file is 8-bit truecolour
(colour type 2) when every pixel is opaque and 8-bit truecolour with alpha
(colour type 6) when any pixel is not, for instance under `--color
BACK#ff000080` or `--color BACK#00000000`. Samples are straight (not
premultiplied) colour: a background `BACK#ff000080` is the pixel
`ff 00 00 80`. The earlier Rondi writer flattened every image onto white and
wrote colour type 2 only.

**PN-2** (bb; compat). Chunks. In order: IHDR, bKGD, IDAT (one or more), IEND,
and no others (no gAMA, sRGB, pHYs or tEXt). The bKGD chunk of a colour type 2
or 6 image holds the 6 bytes `00 ff 00 ff 00 ff`, whatever the background
colour. The number and sizes of the IDAT chunks and the compressed bytes are
not compared (graph.md GR-90).

**PN-3** (bb; compat). Colour values. A colour with components `d` in 0 to 1
becomes the 8-bit value `short >> 8` where `short` is `d * 65535` rounded to
the nearest integer; the canvas holds premultiplied 8-bit channels, a
coverage of 0 to 255 scales the source through a rounded `a * b / 255`, and
the PNG gets the straight colour `(c * 255 + a / 2) / a`. This is what
makes flat colours, such as `#12ab34` and the 50% greens of an `AREA`, equal
to RRDtool's pixels exactly.

**PN-4** (bb; compat). The picture. Every element of the scene is drawn, in
the order of the SVG document (graph-svg.md SV-1 to SV-14), with the pen's
width, cap, join and dashes, data clipped to the graph area (SV-13) and path
points on the 1/256 pixel grid (SV-12). A non-finite label angle stops the
drawing there and prints `OOPS: Cairo has issues it can't even die: invalid
matrix (not invertible)` with exit 0, as for SVG (SV-118).

**PN-5** (bb; compat). Grid fitting. In PNG, and not in SVG, RRDtool moves
the vertices of paths to the pixel grid unless `--no-gridfit` is given. The
rules below hold in device space (after `--zoom`), for a stroke of device pen
width `w`, with `eff` the fractional part of `w / 2`, or 1 when that is 0:

- a stroke's vertex `(x, y)` is drawn at `(floor(x + 0.5) - eff, ceil(y - 0.5)
  + eff)`;
- a fill's vertex `(x, y)` is drawn at `(floor(x), ceil(y))`;
- a stroke whose pen is thinner than 1 before the zoom, that is dashed and
  that is horizontal or vertical (the dashed grid lines) is fitted across its
  length as above and along it to `floor(x + 0.5)` or `ceil(y - 0.5)` without
  `eff`, so its dashes begin on a pixel edge and the pattern phase matches
  RRDtool's at every zoom.

Compatibility: PNG vertices are fitted to the pixel grid.
Provenance: black-box; docs/compatibility/graph-png.md PN-5.

Without these rules a 1-pixel line falls across two pixel rows at half
intensity where RRDtool's is one crisp row. With them the frame and the grid
of the measured corpus are identical, and the data matches only within the
threshold of PN-8: the reviewer's 108 `--only-graph` commands had 18 strictly
identical and 77 with no pixel differing by more than 16 (PN-7).

**PN-6** (bb; compat). Limits. The canvas is `int(width * zoom)` by
`int(height * zoom)`; a side outside 0 to 32767 is refused before anything is
drawn, with the error of graph.md GR-91 and `graphv` still printing its keys;
a zero side writes an empty file and fails the save (GR-91). Rondi allocates
the canvas with a fallible reservation, so an image that cannot be allocated
is an error, not an abort.

**PN-7** (bb; tolerance). Coverage. RRDtool's antialiasing coverage is
quantised, to what looks like 15 levels vertically per pixel; Rondi computes
exact area. The two agree on every edge that falls on a pixel boundary and
differ by up to about 1/15 of full intensity (a difference of 16 levels or
more in a channel for dark lines) on a sloped edge. Rondi does not reproduce
the quantisation. The threshold of 16 in PN-8 was chosen with this in mind:
with a threshold of 8, 44 of 60 graphs without text stay within 1% of pixels
differing, against 57 of 60 with 16 (a review's measurement over its own
corpus).

## Tolerance

**PN-8** (tolerance). The PNG is compared with RRDtool's by:

1. size (IHDR width and height) equal;
2. the share of pixels that differ by more than 16 in any channel;
3. the mean structural similarity (SSIM) of the luma over white, with uniform
   7 by 7 windows.

`crates/rondi-cli/tests/graph_png_differential.rs` asserts, for graphs without
text (`--only-graph`, or the axis labels switched off): at most 1% of pixels
differing and SSIM at least 0.995, and for a black dashed grid at `--zoom 1.5`,
which has more edges per pixel, 1% and 0.99; for whole graphs with text,
where the two text renderers differ: at most 2.5% and SSIM at least 0.97. The
cases cover lines, areas, stacks, gradients (PN-10), slope mode, ticks and
rules, `--no-gridfit`, fractional zoom, clipping of data, and backgrounds with
alpha (RGBA, PN-1). The whole-graph cases run only where the fonts are known
(macOS, or the pinned image that sets `RONDI_REQUIRE_ORACLE`), as
graph_axis_markup_differential does, and the test skips when `rrdtool` is not
installed. Measured in those cases on macOS: at most 0.43% and SSIM 0.9945
without text, and 0.46% and 0.9958 with text; on Linux, with text, at most
1.21% and SSIM 0.9797. These figures belong to the test's own cases; other
graphs differ more (Open, below).

On a host that is neither macOS nor the pinned image, RRDtool is built
against that host's Cairo and its own drawing of some shapes differs (seen on
a GitHub hosted runner: a 5 px line over a translucent area differs from
Rondi's in 1.0% of pixels at SSIM 0.983, where the pinned image gives 0.37%
and 0.9993), so the test applies the whole-graph limits to every case there.

**PN-9** (tolerance). The plan's bar (docs/plans/graph-rendering.md) is SSIM
0.98 against RRDtool for every image of a corpus. It is not met: 50 of the 53
graphs below reach it on macOS and 48 on Linux, and the median is 0.99. The
others are listed under Open.

**PN-10** (bb; compat). Gradients. A gradient (`AREA:v#color1#color2`) between
two stops interpolates the straight (not premultiplied) colour and the alpha
separately, so the middle of opaque red to transparent blue is purple at half
alpha, not red at half alpha; the interpolated colour is then composited over
what is below. An area whose first colour is fully transparent
(`AREA:v#00ff0000#ff0000ff`) is not drawn at all, in PNG as in SVG
(graph-svg.md SV-125); with an alpha of 1 it is drawn as any other. Probed by
the implementation with five stop pairs, `gradheight` of 100, -100, 0, 40
and none, over an opaque, a transparent and a semi-transparent canvas, and by
a second, independent set of 80 renderings (five pairs, `gradheight` 60, -20,
0 and none, zoom 1 and 2): pairs that differ in hue, in alpha or in both, and
a second colour that is fully transparent, differ from RRDtool in at most
about 1.9% of pixels (most over a transparent canvas, by rounding of the
colour at very low alpha). `AREA:a#ff000080#0000ff10:gradheight=100`
had 34% of its pixels differing before.

## Measurements

All counts below depend on the corpus they were taken over. The corpus and the
harness that produced them (a script that renders each command with RRDtool
and Rondi in a scratch directory and compares the files) are not in the
repository; the differential test holds a small set of cases of its own.

The 53-graph corpus of the implementation (one, two and three series, area,
stack, gradient, tick, rules, dashes, log, right axis, units, fonts, sizes
200x50 to 800x300, borders, transparent background, watermark, `--zoom` 1.5 and
2, `--no-gridfit`, x ranges from 2 hours to 30 days) was drawn by RRDtool and by
Rondi before this change (origin/main f3b9f09, the earlier writer) and after.
Sizes were equal for 53 of 53 on every host, before and after.

| Host | | median share differing | median SSIM | min SSIM | SSIM at least 0.98 |
|---|---|---|---|---|---|
| macOS | before | 16.56% | 0.472 | 0.352 | 0 of 53 |
| macOS | after | 1.21% | 0.988 | 0.896 | 50 of 53 |
| linux-aarch64 | before | 16.37% | 0.470 | 0.351 | 0 of 53 |
| linux-aarch64 | after | 2.13% | 0.990 | 0.896 | 48 of 53 |
| linux-x86_64 | before | 16.37% | 0.470 | 0.351 | 0 of 53 |
| linux-x86_64 | after | 2.13% | 0.990 | 0.896 | 48 of 53 |

By region (median over the graphs that have it; the share of pixels differing
by more than 16, and the median regional SSIM), after:

| Region | macOS | linux (both) |
|---|---|---|
| frame (border, shade) | 0.0%, 1.000 | 0.0%, 0.995 |
| grid | 0.0%, 1.000 | 0.0%, 1.000 |
| data | 0.0%, 1.000 | 0.0%, 1.000 |
| text | 2.5%, 0.975 | 4.5%, 0.979 |

"0.0%" is not "identical": it counts pixels that differ by more than 16, so
the sloped edges of data differ by less than that (PN-7). Before, the medians
were 50.1% (frame), 91.9% (grid), 6.8% (data) and 12.9% (text; 12.5% on Linux) differing.

An independent review over its own corpus (309 commands, 108 of them
`--only-graph`, also not in the repository) found: of the 108 plot-only
graphs, 18 pixel-identical, 78 with no pixel differing by more than 16 and
102 inside the PN-8 tolerance on every host; of 201 graphs with text, 114
inside it on macOS, 104 on Linux arm64 and 107 on Linux amd64 (median SSIM
with text 0.994, 0.986 and 0.986).

Timing, median of 15 runs of the whole command on macOS arm64, a graph with a
title, an area and a line: 400x100 takes 12.2 ms with the earlier writer, 14.7
ms now and 67.2 ms with RRDtool; 800x300, 13.5, 20.0 and 70.9 ms; `--zoom 8`
of 400x100, 33.2, 54.7 and 162.7 ms.

Memory: the canvas holds 4 bytes a pixel, where the earlier writer held 3.
Peak memory measured by the review was 4.31 GB at the size limit (32767 by
32767) against 3.24 GB before, and 1087 MB against 815 MB at 28860 by 9300
(RRDtool about 1.1 GB there).

## Open

- **Layout of text graphs (y axis settled).** Text graphs with default autoscale
  sat at SSIM 0.80 to 0.87 in the review's corpus because of a y axis layout
  difference that showed in the SVG too: labels `1.0 k`, `0.9 k` where RRDtool
  writes `1000`, `900`, and a different density of the minor grid (the corpus
  graphs `stack3-300` and `stack-line-300` drew 34 of RRDtool's 44 dashed grid
  lines). The automatic y grid now takes the SI magnitude of its labels from the
  data's extent before rounding, and the other rules of
  `graph-svg.md` SV-102, SV-103, SV-143 and SV-144, so the labels, their rows
  and the grid lines of default-autoscale graphs equal RRDtool's in the
  differential corpora. The SSIM of that corpus was not re-measured with this
  change. What still differs on the y axis is listed in `graph-svg.md` Known
  divergences (large labels under `--units-exponent`, axis font sizes 10 to 12,
  a few `--y-grid` ranges).
- **Text.** Glyph outlines are filled without hinting, RRDtool's are hinted
  and, on Linux, positioned on whole pixels; the text region differs in 2.5%
  (macOS) to 4.5% (Linux) of its pixels and, at `--zoom 2` on Linux, 0.84 of
  its SSIM. Text rows are one pixel off in one `--full-size-mode` case of the
  review.
- **Sloped edges.** PN-7. Where the quads and join wedges of one stroke
  overlap on a partly covered pixel their coverages add, so the inner side of
  a sharp join can be slightly darker than a true union. Semi-transparent wide
  lines differ in up to 1.5% of pixels.
- **Thin strokes and fractional zoom.** PN-5 was probed with widths 0.4 to 5 on
  horizontal lines and on the dashed grid. Pens thinner than 1 px at `--zoom
  0.5` differ in 2.4% to 3.0% of pixels, and data stroke vertices at fractional
  zoom (`--zoom 1.5` and 0.5 with text) reach SSIM 0.95 and 0.93. Diagonal thin
  lines and round caps may place their vertices a fraction of a pixel away.
- **Dash count.** A stroke whose pattern would cut more than 100000 dashes in
  one contour is drawn solid; RRDtool draws them all.
- **Memory.** An image of the largest accepted size needs about 4.3 GB at
  peak (see Measurements); if the canvas cannot be reserved the command fails
  with an error, but an operating system that overcommits memory may end the
  process instead.
- **Axis colour.** The axis arrow tip differs by one grey level (`727272`
  against `737373`), under the threshold of PN-8.
