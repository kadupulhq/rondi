# Graph SVG output (with PDF and EPS samples)

This specification describes the document RRDtool 1.11.0 writes for
`rrdtool graph` and `graphv` with `--imgformat SVG`, as seen from the
outside: the document structure, the order and form of every element, how
numbers, colors and text are written, which identifiers are generated,
what changes between hosts, and how the tests normalize the output. It
closes with a feasibility section for a pure Rust implementation, which
also covers `--imgformat PDF` and `EPS`.

It builds on [graph.md](graph.md), which specifies the options, the
elements, the value range and the layout (`graphv` keys, image size,
legend positions, GR-60 to GR-73, fonts GR-60 and GR-114). Positions in
this document are the ones graph.md defines; this document only says how
they are drawn. Rondi writes SVG from this specification and still
refuses PDF and EPS (GR-93, RD-006); see Known divergences for the cases
it does not match yet.

## Conventions

Each rule has an identifier `SV-n` (stable; new rules get new numbers).
Every rule here was settled by black-box runs (**bb**): no RRDtool, Cairo,
Pango or FreeType source was read. The runs used RRDtool 1.11.0 on three
hosts:

| Key | Host | Libraries seen in the output |
|---|---|---|
| `linux-aarch64` | the pinned oracle image (Debian 13, `docker/Dockerfile.test`), arm64 | Cairo 1.18.4, DejaVu fonts only |
| `linux-x86_64` | the same image built for amd64, run under emulation | Cairo 1.18.4, DejaVu fonts only |
| `macos` | `/opt/homebrew/bin/rrdtool` on macOS arm64 | Cairo 1.18.6, system fonts (Menlo for monospace) |

The `linux-aarch64` result is the reference; the other two are recorded
only where they differ. All runs use `TZ=UTC`, `LC_ALL=C` and no
`RRD_DEFAULT_FONT` unless a case sets it.

Class, as in graph.md: **compat** (reproduce exactly, after the
normalization of SV-60 to SV-64), **platform-specific** (the vectors carry
per-host expectations) and **unsettled** (the vectors pin the observed
values; no general rule was found).

In the rules, *W*×*H* is the image size (`image_width`×`image_height`,
times `--zoom`), *L*, *R*, *T* and *B* are the left, right, top and bottom
edges of the graph area (`graph_left`, `graph_left + graph_width`,
`graph_top`, `graph_top + graph_height`), and a *line* is one line of the
document, ending in a line feed.

## Compatibility tests

- `crates/rondi-cli/tests/data/graph_svg_vectors.json` holds 78 frozen
  cases. The fixture is `f.rrd` (step 60, sources `x` = 1..20 and
  `y` = (-1)^i·10·i, row 8 unknown, as in graph.md) and an empty `e.rrd`,
  restored from XML dumps by the program under test. Most cases render
  `graph -` at `-w 120 -h 60` over 1000000000 to 1000001200, with
  `-l 0 -u 25 -r` so that the grid does not depend on the host (SV-81).
- `scripts/graph-svg-vectors.py` captures the table (`write KEY`, run in
  the pinned container), records other hosts (`record-platform KEY OUT`,
  `merge-platform KEY FILE`) and writes raw outputs for analysis (`raw
  DIR`). Run it with `python3 -I`.
- `crates/rondi-cli/tests/graph_svg_vectors.rs` replays the table. Rondi
  must match every SVG vector of its platform except those its `PENDING`
  list names for that platform, each with its reason; a pending vector
  that starts to match fails the test until it is removed from the list.
  The live oracle (pinned RRDtool 1.11.0 on `PATH`) must reproduce the
  frozen expectations, which checks the normalization.
  `RONDI_SVG_DUMP=DIR` writes each vector's expectation and Rondi's result
  there for diffing.
- PDF and EPS vectors are samples for the feasibility section; Rondi must
  still refuse both formats with the RD-006 text.

## 1. Document

**SV-1** (bb; compat). The document is UTF-8 text with line feeds. Its
first two lines are

```
<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="W" height="H" viewBox="0 0 W H">
```

and its last line is `</svg>`, followed by a line feed. There is no
DOCTYPE, `version` attribute, `<title>`, `<desc>`, comment, `<style>` or
`<text>` element. *W* and *H* are written with the number format of SV-10
in user units (no `px` or other unit), so they are the zoomed size and
may be fractional: `--zoom 0.75` on a 201×101 image gives
`width="150.75" height="75.75" viewBox="0 0 150.75 75.75"` (SV-14). Every
element is on its own line; elements are never indented.

**SV-2** (bb; compat). Between the root element and the first drawing
comes a `<defs>` block when the document needs a definition:

1. `<defs>`
2. when any text is drawn: `<g>`, then one glyph definition per glyph used
   (SV-50), ordered by font number and then glyph number, then `</g>`;
3. the clip paths (SV-13) and gradients (SV-34) in the order the drawing
   first needs them, so `clip-0`, `linear-pattern-0`, `clip-1`, … interleave;
4. on hosts that write blank glyphs as masks (SV-61), the image and mask
   pairs those glyphs use;
5. `</defs>`.

A document with no text, clip or gradient has no `<defs>` block at all
(`--only-graph` with a plain `LINE`).

**SV-3** (bb; compat). The size line, the print lines and the `graphv`
keys are those of the same graph rendered as PNG (graph.md GR-61 to GR-82):
the default `LINE1:x#ff0000:x` graph is `481x155` in every format on both
Linux and macOS. GR-93's older remark that PNG gives `481x141` compared a
graph without a legend.

## 2. Writing numbers, paths and colors

**SV-10** (bb; compat). Number format. A number *v* is written as follows:

- if |*v*| ≥ 0.1: C's `%f` (six decimals, correctly rounded with ties to
  even on the exact binary value);
- if 0 < |*v*| < 0.1: with *z* + 6 decimals, where *z* is the number of
  zeros between the decimal point and the first non-zero digit, that is
  six significant digits (so `0.01171875` → `0.0117188`, `-0.06640625` →
  `-0.0664062`, 1/255 → `0.00392157`, `0.000001234567` →
  `0.00000123457`, `0.00000049` → `0.00000049`);
- then trailing zeros and a trailing decimal point are removed, so `1.0`
  is `1`, `-48.1` stays `-48.1` and `0` is `0`.

This rule, applied to the value rounded as SV-12 and SV-14 describe,
reproduces every number of the recorded documents (over 90,000 per host,
about 3,000 of them below 0.1).

**SV-11** (bb; compat). Colors. A color is written as
`rgb(R%, G%, B%)` with each channel *c* (0 to 255) written as
100·*c*/255 in the SV-10 format, and its alpha as a separate opacity
attribute holding *a*/255 in the SV-10 format: `#102030` is
`rgb(6.27451%, 12.54902%, 18.823529%)`, alpha `0x80` is `0.501961`, `ff`
is `1`. Short forms (`#123`, `#fed`) are expanded first (GR-22). The
default colors are exact decimal fractions, not 8-bit values:

| Tag | Written as | Opacity |
|---|---|---|
| BACK | `rgb(95%, 95%, 95%)` | `1` |
| CANVAS | `rgb(100%, 100%, 100%)` | `1` |
| SHADEA | `rgb(81%, 81%, 81%)` | `1` |
| SHADEB | `rgb(62%, 62%, 62%)` | `1` |
| GRID | `rgb(56%, 56%, 56%)` | `0.75` |
| MGRID | `rgb(87%, 31%, 31%)` | `0.6` |
| FONT | `rgb(0%, 0%, 0%)` | `1` |
| AXIS | `rgb(12%, 12%, 12%)` | `1` |
| FRAME | `rgb(0%, 0%, 0%)` | `1` |
| ARROW | `rgb(50%, 12%, 12%)` | `1` |

A `--color TAG#rrggbb` without alpha has opacity `1`, also for GRID and
MGRID.

**SV-12** (bb; compat). Path data is a sequence of `M x y`, `L x y`,
`C x1 y1 x2 y2 x y` (glyph outlines only) and `Z`, separated by single
spaces, with a trailing space before the closing quote. Every closed
subpath is written as its points, `Z`, and then `M` back to its first
point: the canvas of a 120×60 graph is
`d="M 51 75 L 171 75 L 171 15 L 51 15 Z M 51 75 "`. Path coordinates are
rounded to the nearest 1/256 of an output pixel before they are written
(`94.43359375` is `94.433594`). Text positions (SV-40) are rounded the
same way (a title baseline at 23.7 is written `23.699219`); gradient end
points (SV-34) are not rounded beyond SV-10.

**SV-13** (bb; compat). Clipping. The data elements `LINE`, `AREA` and
`TICK` are clipped to the rectangle from (*L*, *T* − 1) to (*R*, *B* + 1);
nothing else is clipped (grid, labels, legend, axis, `HRULE`, `VRULE`).
For a clipped element:

- its *ink box* is the bounding box of its path points, widened by half
  the stroke width on every side for a stroke, then rounded outward to
  whole pixels;
- when the ink box, limited to the image, lies inside the clip rectangle,
  the element is written as is;
- when the ink box and the clip rectangle do not overlap, nothing is
  written (`LINE3` of values all above `--upper-limit`);
- otherwise a definition
  `<clipPath id="clip-N">` / `<path clip-rule="nonzero" d="M x0 y0 L x1 y0 L x1 y1 L x0 y1 Z M x0 y0 "/>` / `</clipPath>`
  is added to `<defs>`, where (*x0*, *y0*)–(*x1*, *y1*) is the
  intersection of the ink box and the clip rectangle, and the element is
  written between `<g clip-path="url(#clip-N)">` and `</g>`.

`N` counts from 0 in drawing order. A `LINE2.5` whose path runs from x 54
to 244 and from y 17.05 to 95 on an 80 px graph at *T* = 15 gets
`M 52 15 L 246 15 L 246 96 L 52 96 Z M 52 15`. A `TICK` line from (55, 96)
to (55, 71) gets `M 54 70 L 56 70 L 56 96 L 54 96 Z M 54 70`, one clip per
tick. Whether the ink box of a stroke with miter joins is widened further
was not tested (every clipped stroke RRDtool draws uses round joins or a
single straight segment). With `--only-graph` the clip rectangle encloses
the image, so no clip is written. Under zoom see SV-14.

**SV-14** (bb; compat). `--zoom z`. The root size is *z* times the image
size, not truncated. Filled shapes and text are written in output
coordinates (multiplied by *z*), text at *z* times its size; so are the
clip rectangles of SV-13, whose ink box is rounded outward to whole
*output* pixels and limited to a clip rectangle with fractional edges
(`M 76.5 21 L 251 21 …` at `--zoom 1.5`). Every stroked
path is written in unzoomed coordinates with
`transform="matrix(z, 0, 0, z, 0, 0)"` as its last attribute; its points
are rounded to 1/256 of an *output* pixel, so at `--zoom 2` they fall on
1/512 steps (`90.177734`). The background (SV-21) uses the zoomed
size.

**SV-15** (bb; compat). A shape or text whose color has alpha 0 is not
written: `--color CANVAS#00000000` removes the canvas, `BACK#00000000`
the background, `FONT#00ff0000` the labels, title and legend text (the
tag and watermark stay at opacity 0.3, SV-25), `LINE1:x#ff000000` the
line and the color fill of its legend marker (the marker's background and
frame stay). An element without a color draws nothing; with legend text
(`LINE1:x:abc`) it keeps its legend entry, text and a marker of BACK fill
and frame without the color fill, and without legend text (`LINE1:x`) it
has none (graph.md GR-50).

## 3. Drawing order

**SV-20** (bb; compat). The document draws, in this order (each item only
when present):

1. the background (SV-21);
2. the canvas (SV-22);
3. the data elements `LINE`, `AREA` and `TICK`, in element order, each
   with its clip (SV-13);
4. the frame shading (SV-23);
5. the x grid: all minor lines, then all major lines, then the x labels
   (SV-24);
6. the y grid, with each label written just before its major line
   (SV-24); under `--right-axis` the right-axis label of a major line
   comes before its left label;
7. the left vertical label, then the right vertical label (SV-25);
8. the title;
9. the RRDtool tag (`RRDTOOL / TOBI OETIKER`, rotated, at the right
   edge) and the watermark;
10. the legend: for each item, its text and then its marker (SV-26);
11. the axis lines and their arrows (SV-27);
12. `HRULE` and `VRULE` lines, in element order (SV-36).

The vectors pin the exact sequence for each option combination; in
particular the rules come after the axis arrows.

**SV-21** (bb; compat). Background, in the BACK color. When the zoomed
width *W* and height *H* are both whole numbers it is `<rect x="X"
y="Y" width="WW" height="HH" fill="…" fill-opacity="…"/>` with
X = −0.1·*W*, Y = −0.1·*H*, WW = 1.2·*W*, HH = 1.2·*H* in the SV-10
format (`x="-20.1" y="-11.5" width="241.2" height="138"` for 201×115).
Otherwise it is the fill
`<path fill-rule="nonzero" fill="…" fill-opacity="…" d="M 0 0 L 0 H L W H L W 0 Z M 0 0 "/>`
(`-w 120 -h 60 --zoom 1.5` gives a 301.5×151.5 path; `-w 119 -h 59
--zoom 1.5` a 300×150 rectangle).

With `--only-graph` steps 2 and 4 to 11 are absent and the whole image is
painted again in the CANVAS color, in the same form (rectangle or path).
In the rectangle form an opaque CANVAS paint replaces the BACK paint, so
only the CANVAS one is written; in the path form (non-whole zoomed size)
the CANVAS path always follows the BACK path, whose start point differs
(`M 0 0 …` then `M 0 91.5 …` for `-w 121 -h 61 --zoom 1.5`). A
translucent CANVAS (`CANVAS#ffffff80`) is written after the BACK paint in
both forms, and a CANVAS with alpha 0 leaves only the BACK paint (SV-15).
The vectors pin the exact path points.

**SV-22** (bb; compat). Canvas. `<path fill-rule="nonzero" fill="…"
fill-opacity="…" d="M L B L R B L R T L L T Z M L B "/>` in the CANVAS
color.

**SV-23** (bb; compat). Frame shading for `--border` *b* (default 2):
two filled paths, SHADEA
`M 0 H L b H-b L b b L W-b b L W 0 L 0 0 Z M 0 H` and SHADEB
`M b H-b L W-b H-b L W-b b L W 0 L W H L 0 H Z M b H-b`. With
`--border 0` neither is written. A negative border (`--border -3`)
writes coordinates saturated at ±8388606 (unsettled 6).

**SV-24** (bb; compat). Grid lines are strokes with `butt` caps and
`miter` joins; minor lines are 0.4 wide in the GRID color, major lines
0.6 wide in MGRID. Each grid line is three strokes:

| Line | First tick | Second tick | Dashed line |
|---|---|---|---|
| x minor at *x* | (x, T−2)–(x, T) | (x, B)–(x, B+2) | (x, B+1)–(x, T−1) |
| x major at *x* | (x, T−2)–(x, T) | (x, B)–(x, B+3) | (x, B+3)–(x, T−2) |
| y minor at *y* | (L−2, y)–(L, y) | (R, y)–(R+2, y) | (L−1, y)–(R+1, y) |
| y major at *y* | (L−2, y)–(L, y) | (R, y)–(R+2, y) | (L−2, y)–(R+2, y) |

The dashed stroke has `stroke-dasharray="ON OFF"` from `--grid-dash`
(default `1 1`); a pattern whose ON value is 0 (`--grid-dash 0:1`) is
written, one whose OFF value is 0 (`1:0`, `0:0`) writes a solid line
without `stroke-dasharray`. Which values get grid lines and labels is graph layout,
not specified in graph.md beyond the value range; the vectors pin it, and
it can differ between hosts (SV-81). `--x-grid none` and `--y-grid none`
remove the respective lines and labels, `--no-minor` the minor lines.

**SV-25** (bb; compat). Labels, title, vertical labels, the tag and the
watermark are text runs (SV-40) in the FONT color, the tag and watermark
with opacity 0.3 whatever the FONT alpha. Rotated texts (vertical labels,
the tag) use their own font numbers (SV-41). Positions for the default
fonts, as baselines of the first glyph (*asc*, *desc* and *adv* are the
GR-60 ascent, descent and advance of the text's font, *h* = *asc* +
*desc*, *w* = characters × *adv*):

| Text | Font | x | y |
|---|---|---|---|
| x label | AXIS | grid x − ⌊*w*/2⌋ (SV-104) | *B* + 3 + *asc* |
| y label | AXIS | *L* − axis size in points − *w* | line *y* − ⌊*h*/2⌋ + *asc* |
| title | TITLE | ⌊*W*/2⌋ − ⌊*w*/2⌋ | 1.3 × title size + *asc* |
| watermark | WATERMARK | ⌊*W*/2⌋ − ⌊*w*/2⌋ | *H* − 6 − *desc* |
| tag, reading down | WATERMARK | *W* − 4 − *asc*; 15 − *asc* with `--legend-position east` | 5, then + *adv* per glyph |
| left vertical label, reading up | UNIT | 10 − ⌊*h*/2⌋ + *asc* | ⌊(*T*+*B*)/2⌋ + ⌊*w*/2⌋, then − *adv* per glyph |
| legend text | LEGEND | the entry's `coords` left | its bottom − *desc* |

**SV-26** (bb; compat). Legend markers, each right after the text of its
legend item. For a `LINE`, `AREA`, `TICK`, `HRULE` or `VRULE` with a
legend, a box: a fill in the BACK color, a fill in the element's color,
and a 1-wide `butt`/`miter` stroke in the FRAME color around it, all three
on the same square; a part whose color has alpha 0 is left out (SV-15). The fills are written
`M x0 y0 L x0 y1 L x1 y1 L x1 y0 Z M x0 y0`, the frame
`M x0 y1 L x1 y1 L x1 y0 L x0 y0 Z M x0 y1`; *x0* is the legend entry's
`coords` left edge, and the square is 8.4 px at the default legend size
(`M 16 96.238281 L 16 104.640625 L 24.398438 104.640625 …`) and 9.6 px at
`--font DEFAULT:10:` (unsettled: the vectors pin the sizes). The frame of
an element with `dashes` has `stroke-dasharray="3"`. Under
`--dynamic-labels` the markers of lines are single 1-wide `butt`/`miter`
strokes in the element's color across the same square instead of the box:
a `LINE` from the bottom-left to the top-right corner
(`M 16 104.640625 L 24.398438 96.238281`), an `HRULE` horizontally through
the middle, a `VRULE` vertically through the middle; `AREA` and `TICK`
keep the box (vector `svg-doc-017`).

**SV-27** (bb; compat). Axis. Two 0.6-wide `butt`/`miter` strokes in the
AXIS color, `M L-4 B L R+4 B` and `M L B+4 L L T-4`, then two filled
triangles in the ARROW color, `M R+2 B-3 L R+2 B+3 L R+7 B Z M R+2 B-3`
and `M L-3 T-2 L L+3 T-2 L L T-7 Z M L-3 T-2`. `--right-axis` adds a
third stroke `M R B+4 L R T-4` and a third arrow after these four.

## 4. Data elements

**SV-30** (bb; compat). `LINE`. A stroke with `stroke-linecap="round"`
and `stroke-linejoin="round"`, `stroke-width` the line width in the SV-10
format (`LINE2.5` → `2.5`), the element's color and opacity. Each run of
known values is one subpath drawn as steps: `M x0 y0 L x1 y0 L x1 y1 L x2
y1 …`, where *x_i* are the pixel columns where the value changes and *y*
the value's position; an unknown value ends the subpath and the next
known value starts a new `M` in the same path. A `LINE0` or a line of
only unknown values writes no path (its legend stays). `STACK` lines are
drawn at the stacked values.

Stroke attributes are always written in this order: `fill="none"`,
`stroke-width`, `stroke-linecap`, `stroke-linejoin`, `stroke`,
`stroke-opacity`, then `stroke-dasharray` and `stroke-dashoffset` when
dashed, then `stroke-miterlimit="10"`, `d` and, under zoom, `transform`.
Fills are `fill-rule="nonzero"`, `fill`, `fill-opacity`, `d`.

**SV-31** (bb; compat). Dashes. `dashes` alone is `stroke-dasharray="5
5"`; `dashes=5,3,1` is `"5 3 1"`; `dash-offset=2` adds
`stroke-dashoffset="2"`. `dash-offset=0`, and `dash-offset` without
`dashes`, write no offset. The same applies to `HRULE` and `VRULE`. Grid
dashes come from `--grid-dash` (SV-24). `dashes=0` makes RRDtool print a
Cairo `OOPS` error (unsettled 6).

**SV-32** (bb; compat). `--slope-mode` moves the start of every step one
pixel right, so the riser becomes a slope: `M 55 94.433594 L 64 94.433594
L 65 90.175781 …` instead of `M 54 … L 64 … L 64 …`. `AREA` and gradient
polygons follow the same points.

**SV-33** (bb; compat). `AREA`. One filled path per run of known values,
enclosing the steps of SV-30 and the base line. For positive values over
a base at the graph bottom the path is the first value point, down to the
base, along the base to the last column, then back along the values in
reverse order, `Z`: `M 54 94.433594 L 54 95 L 124 95 L 124 70.320312
L 114 70.320312 … L 64 94.433594 Z M 54 94.433594`. The base is the
position of the value 0 kept within the graph (the bottom when 0 lies
below it), or the previous element's values for `STACK`. In general the
path follows two step outlines over the run: the *upper* edge (per column
the higher of value and base) and the *lower* edge (the lower of the two).
It starts at the upper edge's first point, goes down to the lower edge,
along the lower edge to the end of the run, up to the upper edge and back
along it, then `Z` (`svg-area-040`). Columns at either end of a run
where value and base coincide are left out, so a run that starts with
zeros starts at its first non-zero column. A `STACK` column is unknown
when its own value is unknown; an unknown value below it counts as 0
(the same holds for stacked lines, `svg-line-034`). Values above the
graph make the path extend past the top; the clip of SV-13 applies.

**SV-34** (bb; compat). `AREA` with a second color (gradient). Each step
of the area is its own quadrilateral
`M xr B L xr yt L xl yt L xl B Z M xr B`, written from the right-most step
to the left-most within each run of known values (runs are written left
to right), each filled with its own gradient
`fill="url(#linear-pattern-N)"` (no `fill-opacity` attribute). The
definition is

```
<linearGradient id="linear-pattern-N" gradientUnits="userSpaceOnUse" x1="xr" y1="Y1" x2="xl" y2="Y2">
<stop offset="0" stop-color="SECOND" stop-opacity="…"/>
<stop offset="1" stop-color="FIRST" stop-opacity="…"/>
</linearGradient>
```

where *xl* of the first step of each run is one pixel right of the run's
first column (`M 58 75 L 58 71.800781 L 53 71.800781 L 53 75` for a run
starting at column 52), *yt* is the step's value position (unrounded,
`70.319149`, while the path has `70.320312`) and *gradheight* *g* (default 50) decides the
vector: for *g* > 0, Y1 = *yt* + *g* and Y2 = *yt*; for *g* = 0, Y1 = *B*
and Y2 = *yt*; for *g* < 0, Y1 = *B* and Y2 = *B* + *g*. The first color
is at offset 1, the second at offset 0, each with its own alpha.

**SV-35** (bb; compat). `TICK:v#color:f`. One 1-wide vertical stroke with
`butt` caps per pixel column with a known non-zero value (a column whose
value is unknown or 0 has none, and *f* = 0 draws no tick at all), each with its own clip (SV-13): for *f* > 0 from (x, *B*+1) up to (x, *B* − *f*·*h*),
for *f* < 0 from (x, *T*−1) down to (x, *T* + |*f*|·*h*), *h* being the
graph height (`TICK:x#0000ff80:0.3` on an 80 px graph: `M 55 96 L 55 71`).

**SV-36** (bb; compat). `HRULE` is a 1-wide `butt`/`miter` stroke
`M L y L R y`, `VRULE` a stroke `M x B L x T`, in the element's color and
dashes, after the axis (SV-20) and without a clip. A rule whose value or
time lies outside the graph writes no stroke; its legend stays.

## 5. Text

**SV-40** (bb; compat). Text is never written as characters. Each text
run (a label, a title, a legend item, the part of a legend item between
tabs) is

```
<g fill="COLOR" fill-opacity="ALPHA">
<use xlink:href="#glyph-F-G" x="X" y="Y"/>
…
</g>
```

with one `<use>` per character, spaces included, at its origin on the
baseline. The text of a legend item with a marker starts with two space
glyphs, which the marker covers; a `COMMENT` has none. Combining
sequences are composed first (`e` with U+0301 is one glyph, as `é`). Characters such as `<`, `&`, `"` and `'` therefore need no
escaping: they are glyphs. A tab ends the run; the text after it is a new
`<g>` at the tab stop. Characters are counted after UTF-8 decoding, so
`café` is four uses. The run after a tab starts at the item's left edge
plus the width the legend layout gives the text up to and including the
tab (graph.md GR-64: 112 px for `spaces  and` + tab at the default
sizes, `svg-text-055`). For the default font the x positions advance by the
GR-60 character width (6 px for axis labels, 7 for the legend, 5 for the
rotated tag at the default sizes); centered text can start at a half
pixel (`x="112.5"`).

**SV-41** (bb; compat). Glyph identifiers. `glyph-F-G`: *F* numbers the
distinct fonts in order of first use in the drawing, where a font is a
face at a size and orientation (the 7-point axis font, the 8-point legend
font and the rotated 5.5-point tag font are three fonts; `--font
DEFAULT:10:` makes the axis and legend one font). *G* numbers the
distinct glyphs of font *F* in order of first use. The glyph definitions
are written in `<defs>` sorted by *F* and then *G*, even when a later
font was used first (`--font DEFAULT:10:` defines `glyph-0-7` to
`glyph-0-11`, used by the legend, before `glyph-1-0`, used earlier by the
tag).

**SV-42** (bb; compat). `--pango-markup` interprets the markup before
drawing (graph.md GR-64): `<b>bold</b> &amp; x` draws `bold & x`; each
span is its own text run, and the bold span uses its own font number.

**SV-43** (bb; platform-specific). A glyph definition is

```
<g id="glyph-F-G">
<path d="OUTLINE"/>
</g>
```

where the outline is the glyph at its drawn size and orientation in
pixels, relative to its origin (y grows downward, so the baseline is 0 and
ascenders are negative). The outline comes from the host's font file and
font rasterizer settings: hinted (`M 1.3125 -1 L 2.859375 -1 …` for `1`
on Linux with DejaVu Sans Mono) or not (`M 1.28125 -0.800781 …` with
Menlo on macOS), and on Linux `--font-render-mode light` or `mono`
changes it (on macOS it does not). A blank glyph has an
empty definition (`<g id="glyph-1-5">` and `</g>` on consecutive lines)
on Linux; macOS writes it as SV-61 describes.

## 6. Generated identifiers

**SV-50** (bb; compat). The document contains these identifiers and no
others:

| Identifier | Numbered |
|---|---|
| `glyph-F-G` | SV-41 |
| `clip-N` | from 0, in drawing order (SV-13) |
| `linear-pattern-N` | from 0, in drawing order (SV-34) |
| `mask-N`, `source-N` | macOS blank glyphs only (SV-61) |

`glyph`, `clip` and `linear-pattern` numbers depend only on the drawing,
so they are compared exactly. `source-N` comes from a counter of the
reference process and is normalized (SV-62).

## 7. Normalization

The vectors and the Rust harness compare SVG text after these steps, in
order. Nothing else is masked.

**SV-60**. The body of every glyph definition, from the line after
`<g id="glyph-F-G">` up to its `</g>`, becomes `{outline}` on the same
line: `<g id="glyph-0-1">{outline}</g>`. Outlines depend on font files and
hinting (SV-43); their identifiers, count, order and uses are still
compared.

**SV-61**. On macOS a blank glyph (a space) is written with the body
`<rect x="0" y="0" width="0" height="0" mask="url(#mask-N)"/>` and, at the
end of `<defs>`, `<image id="source-K" x="0" y="0" width="0" height="0"/>`,
`<mask id="mask-N">`, `<use xlink:href="#source-K"/>`, `</mask>`. The
rectangle is the glyph body, so SV-60 removes it; an image and mask block
that no remaining element refers to is then removed. In every recorded
document this removes all of them.

**SV-62**. Any `source-K` that survives SV-61 is renumbered from 0 in
order of first appearance. No recorded document has one; the step guards
against masks used outside glyphs. Two runs on the same host give
byte-identical raw documents.

**SV-63**. In `graphv` output the size after `image = BLOB_SIZE:` must
equal the byte length of the document that follows, up to and including
its closing `</svg>` line; the harnesses check this and then replace the
size with `*` (it counts outline bytes).

**SV-64**. The work directory in messages becomes `{CWD}`. A PDF is
summarized by its header, page count, media box, font names (subset
prefix masked), the `/Subtype` values of all objects, the font
file kinds, and the number of text objects,
transparency groups and shadings; an EPS by its DSC comments without
`%%CreationDate` and with the Cairo version masked, its `/FontType` lines
and its count of `shfill`. The Rust harness compares only the first line
of these summaries (SV-90 to SV-93).

## 8. Command behavior

**SV-70** (bb; compat). `graphv` with `--imgformat SVG` prints the same
keys as for PNG (graph.md GR-82), with `image_info` when `--imginfo` is
given; under `--zoom` the keys stay unzoomed while the document is zoomed
(SV-14), and the legend `coords` differ by host as for PNG (graph.md
GR-81: `16,94,36,108` on Linux and `16,94,37,108` on macOS at zoom 1.5).
`graphv -` prints the keys, `image = BLOB_SIZE:<n>`, a line feed and the
*n* bytes of the document, which end with `</svg>` and a line feed.

**SV-71** (bb; compat). `graph -` writes only the document on standard
output (graph.md GR-80). With a file name the file holds the document,
and standard output has the size line, or the `--imginfo` line in its
place (graph.md GR-83), then the print lines. A graph whose only items
are `COMMENT`s prints nothing, writes no file and exits 0; with a `PRINT`
added it prints `0x0` and the print lines and still writes no file. Both
follow graph.md GR-3 and GR-4 and are the same for SVG and PNG
(`svg-out-077`, `-078`). `--imgformat`
is case-sensitive: `-a svg` fails with
`ERROR: unsupported graphics format 'svg'`.

**SV-72** (bb; compat). A file that cannot be written (a directory, a
missing parent) prints the size line and
`OOPS: Cairo has issues it can't even die: error while writing to output stream`
on standard error, writes nothing, and exits 0. (PNG fails with
`Could not save png` and exit 1, graph.md GR-80.)

**SV-73** (bb; compat). `--lazy` with SVG keeps an existing output file
whose modification time is fresh by the rule of graph.md GR-84, whatever
it contains: a fresh SVG and a fresh PNG are kept (vectors
`svg-out-070`, `-071`), and so is a fresh file of other bytes (probe, no
vector: the fixture's files are never fresh), all without a
`libpng error`. The size and print lines are printed as usual.

**SV-74** (bb; compat). SVG has no image size limit: `-w 40000 -h 10`
writes a document of the full image size (`width="40081"`, the height
depending on the legend) and exits 0 (PNG fails above 32767 pixels,
graph.md GR-91).

## 8a. Grid placement and pixel sampling

**SV-100** (bb; compat). Pixel columns. Data column *k* (0 to
`graph_width` − 1, at x = *L* + *k*) draws the value of the row whose
interval, closed at its start and open at its end, holds the time
start + (*k* + 1) × (end − start) / `graph_width`. A time (a grid line, a
`VRULE`) is at x = *L* + trunc((*t* − start) × `graph_width` / (end −
start)); a value at y = *B* − (*v* − min) × `graph_height` / (max − min),
not rounded beyond SV-12. A `TICK` of column *k* is at x = *L* + *k* + 1.
The last column (*k* = `graph_width` − 1) draws nothing: a run of known
values that reaches it ends at x = *R* − 1 (SV-30, SV-33), so such a line
needs no clip, and a graph one column wide draws no data.

**SV-101** (bb; compat). Automatic x grid. Lines fall on multiples of
their unit counted in local time (weeks and steps of several days from a
Sunday 00:00, probed in the C locale), from the start time up to but not
including the end time; a label may also sit at the end time, and its
text is the time it is centred on (`Week 37` for the week from Sunday
9 September 2001); a minor line where a
major line falls is not drawn. The row is chosen by seconds per pixel
*s* = (end − start) / `graph_width`; each row is minor, major and label
spacing, the label offset (the label is centred that far after its line
time, halved; graph.md `--x-grid`) and the `strftime` format:

| *s* from | Minor | Major | Labels | Offset | Format |
|---|---|---|---|---|---|
| 0 | 1 s | 5 s | 5 s | 0 | `%H:%M:%S` |
| 0.08 | 1 s | 5 s | 10 s | 0 | `%H:%M:%S` |
| 0.15 | 5 s | 15 s | 30 s | 0 | `%H:%M:%S` |
| 0.4 | 10 s | 1 min | 1 min | 0 | `%H:%M` |
| 0.7 | 20 s | 1 min | 1 min | 0 | `%H:%M` |
| 1 | 30 s | 1 min | 2 min | 0 | `%H:%M` |
| 2 | 1 min | 5 min | 5 min | 0 | `%H:%M` |
| 5 | 2 min | 10 min | 10 min | 0 | `%H:%M` |
| 10 | 5 min | 20 min | 20 min | 0 | `%H:%M` |
| 30 | 10 min | 30 min | 1 h | 0 | `%H:%M` |
| 60 | 30 min | 1 h | 2 h | 0 | `%H:%M` |
| 140 | 1 h | 2 h | 4 h | 0 | `%a %H:%M` |
| 180 | 1 h | 3 h | 6 h | 0 | `%a %H:%M` |
| about 301.5 | 2 h | 6 h | 12 h | 0 | `%a %H:%M` |
| about 666 | 6 h | 1 day | 1 day | 1 day | `%a %d %b` |
| 1200 | 6 h | 1 day | 1 day | 1 day | `%d %b` |
| 1800 | 12 h | 1 day | 2 days | 1 day | `%a %d %b` |
| 2400 | 12 h | 1 day | 2 days | 1 day | `%d %b` |
| 3600 | 1 day | 7 days | 1 week | 1 week | `Week %V` |

The boundaries were bisected at `-w 400` over spans from 4 s to 4·10^9 s,
and the vectors confirm the rows at 10, 20, 120 and 400 pixels for a
1200 s span. The row also depends on the width: at `-w 1000` and 100 s
per pixel RRDtool labels every 3 hours with `%a %H:%M`, a row the
400-pixel scan never chose, so the table is only known to hold at 400
pixels and for short spans.
Below 0.015 s per pixel, between 285 and 302 and between 594 and 666 the
probe could not match a row exactly, so those boundaries are approximate;
from 12000 s per pixel on (month and year rows) the rows were not
settled, and Rondi draws no automatic x grid there.

**SV-102** (bb; compat). Automatic linear y grid. With *p* = pixels per
unit, the minor step is the smallest of 1, 2 and 5 times a power of ten
whose lines are at least 5 pixels apart. Labels go on multiples of the
minor step times a factor: for a step 1·10^n the first of 2 and 5, for
2·10^n always 5, for 5·10^n the first of 2 and 4, whose spacing in pixels
is at least twice the axis font size in points (probed for sizes 5 to 9;
sizes 10 to 12 give a slightly lower threshold). Lines are drawn from the
bottom up at every multiple of the minor step within the range; a
labelled line is major. On graphs lower than about 50 px RRDtool can
label every line, and on autoscaled ranges it can label one more line
near the top on some hosts (SV-81); neither is modelled.

**SV-103** (bb; compat). y labels. With *m* the SI magnitude
(⌊log10(max(|min|, |max|)) / 3⌋, a power of 1000), labels are the value
divided by 1000^*m*, written `%4.0f`, or `%4.1f` when (max + minor step)
/ 1000^*m* is below 10; for *m* ≠ 0 a space and the SI prefix follow
(`' 200 m'`), a space in place of the prefix for 0 (`'   0  '`).

**SV-104** (bb; compat). x labels are centred on their time: they start
⌊*w*/2⌋ left of its pixel (*w* = characters × advance).

## 9. Platform variation

**SV-80** (bb; platform-specific). After normalization the documents of
`linux-aarch64` and `macos` are identical for the default font, except:
text in other fonts (SV-83), zoomed text, whose glyph advances differ
(the rotated tag steps 9 px on Linux and 10 px on macOS at `--zoom 2`),
and characters the font lacks: Linux draws a box of four hex digits
(`日` is four one-glyph runs in a 2×2 layout) where macOS draws a
fallback face's glyph. The vectors record the first two per host; the
third has no vector.

**SV-81** (bb; platform-specific). The grid of an autoscaled range can
differ between `linux-aarch64` and `linux-x86_64`: for `x` = 1..20 on a
60 px or 80 px graph, a y grid line near the top is major and labelled on
arm64 and minor and unlabelled on x86_64 (vectors `svg-doc-001`,
`svg-doc-003`, `svg-doc-014`, `svg-line-027`). The same holds for PNG,
where it is invisible to the existing vectors. The x86_64 results come
from the amd64 image under emulation; whether native x86_64 agrees, and
whether the cause is multiply-add contraction as in graph.md GR-100, was
not settled. The other cases use fixed limits to avoid it.

**SV-82** (bb; platform-specific). `--graph-render-mode mono` does not
change the SVG at all. `--font-render-mode light` and `mono` change only
glyph outlines, on Linux only; on macOS the document is unchanged.

**SV-83** (bb; platform-specific). A font name in `--font` or
`RRD_DEFAULT_FONT` changes which face draws the text and so the advances,
the outlines and, through the measured width, the layout (graph.md GR-60,
GR-114). The vectors record these per host.

## 10. PDF and EPS samples

**SV-90** (bb; platform-specific). `--imgformat PDF` writes a PDF 1.7
file: one page with a `/MediaBox [ 0 0 W H ]`, content and object streams
compressed with Flate and a cross-reference stream, a `/Producer` naming
Cairo and a `/CreationDate` with the current time. The page content flips
the y axis (`1 0 0 -1 0 H cm`) and writes path numbers with up to three
decimals and text matrices (`Tm`, `Td`) with up to six; alpha is set through `/ExtGState` entries.

**SV-91** (bb; platform-specific). PDF text is real text: `BT`/`ET`
objects with a `Tm` matrix per run and `TJ` strings, in an embedded
TrueType subset (`/FontFile2`, `/BaseFont /XXXXXX+DejaVuSansMono` on
Linux, `Menlo-Regular` plus a Type 3 font for blank glyphs on macOS) with
a `/ToUnicode` map, so text can be selected and searched. Gradient areas
use axial shadings (`/ShadingType 2`; 18 in the 120-pixel sample).

**SV-92** (bb; platform-specific). `--imgformat EPS` writes PostScript
Level 3 with the header `%!PS-Adobe-3.0` (no `EPSF` version),
`%%BoundingBox: 0 0 W H`, `%%DocumentMedia` in millimetres, a
`%%CreationDate` and one page. It embeds the fonts as Type 42
(`/FontType 42`, `%%BeginResource: font DejaVuSansMono` on Linux; macOS
adds Type 3 fonts) and draws text with `show`.

**SV-93** (bb; compat). For PDF and EPS the size line, print lines and
`graphv` keys are those of PNG and SVG (SV-3), and the exit status that
of SVG: an unwritable file prints the SV-72 message and exits 0.

## Known divergences

Rondi refuses PDF and EPS (graph.md GR-93, RD-006). It writes SVG from
the shared layout and matches 59 of the 74 SVG vectors on macOS and on
Linux x86_64. Glyph outlines come from the built-in 8×8 bitmap face. Not
implemented yet (those the vectors exercise are pending in the replay test
with their reason): the
right axis (`--right-axis` grid, labels, axis line), `--alt-y-grid`, the
logarithmic grid, explicit `--x-grid` specs and the month and year rows of
the automatic x grid, gradient areas under `--slope-mode`, Pango markup
weights, fonts named by `--font` or `RRD_DEFAULT_FONT` (SV-83), the
per-host metrics of zoomed text (SV-80) and the extra y labels of SV-81
and SV-102. Data under `--logarithmic` are placed on the logarithmic
scale but the grid stays linear; values of 0 or below leave a gap and an
AREA stands on the graph bottom (neither probed against RRDtool). The grid follows the local time offset
at the start of the graph through the whole range, so lines after a
daylight saving change move by the change. The gradient areas of SV-34
stand on the graph bottom also for `STACK`, which no vector covers. A `--y-grid` of more than 65535 lines is not drawn.

## Unsettled questions

1. **Ink box of mitered strokes** (SV-13): only round-joined and
   single-segment strokes are clipped in the corpus.
2. **Legend marker size** (SV-26): 8.4 px at size 8 and 9.6 px at size 10;
   no formula from the font metrics was found.
3. **Grid placement** (SV-24, SV-81, SV-101 to SV-103): the rules found
   cover the automatic linear y grid and the x grid up to 12000 seconds
   per pixel; the extra labels near the top of autoscaled ranges and on
   low graphs, the month and year rows and the y threshold at larger axis
   fonts are open.
4. **Native x86_64** (SV-81): recorded under emulation only.
5. **AREA vertex order** (SV-33) for values on both sides of the base and
   for stacks.
6. **Degenerate options**: `dashes=0` (SV-31) and a negative `--border`
   (SV-23) give a Cairo error or saturated coordinates; whether Rondi
   should reproduce them is not decided.

## Feasibility of a pure Rust implementation

### Can text be produced without font discovery?

Yes, for everything the comparison checks. With SV-60 the outlines are
masked, and what remains depends only on the glyph identities (which
character, which font number) and the positions. For the default font the
positions follow from the GR-60 metrics, which Rondi's layout already
uses: the advance per size and the line height. So a writer can produce
the compared text with no font file at all.

The document must still contain *some* outline for each glyph to be a
usable image. Without font discovery there are two choices:

- draw the glyphs from the built-in 8×8 bitmap face Rondi already has
  (each set pixel a square in the path). No new dependency, valid SVG,
  crude but legible text;
- embed outlines of one fixed face (for example DejaVu Sans Mono, whose
  licence permits redistribution) and read them with `skrifa`. That needs
  the `skrifa` review that graph-rendering.md phase 4 calls for, but not
  discovery, fallback or shaping, since the default font is monospace and
  needs no shaping for Latin text.

Font discovery stays necessary for `--font` names, `RRD_DEFAULT_FONT`,
non-Latin text and fallback (SV-83, GR-114), as it is for PNG. Matching
RRDtool's outlines exactly would need FreeType's hinting on Linux and is
not a goal.

### Which comparison tier is realistic?

Exact text after normalization (SV-60 to SV-64) for the default font on
`linux-aarch64` and `macos`, which is the roadmap's "SVG after stripping
generated IDs" made precise. Everything outside the outlines is
deterministic arithmetic: the SV-10 number format, 1/256 rounding, the
SV-11 color percentages, the SV-13 clip rule and the element geometry of
sections 3 and 4. The risks are the grid placement (unsettled 3), the
legend marker size (unsettled 2) and the arm64/x86_64 grid difference
(SV-81), which Rondi will match on at most one architecture unless its
arithmetic follows the same contraction. Non-default fonts can reach the
perceptual tier only, after phase 4.

### Work estimate

About 4 to 6 engineer-weeks for SVG, on top of the scene of
graph-rendering.md phase 2:

- SVG writer (number format, colors, paths, defs, clip rule, gradients,
  zoom transform, alpha-0 omission): 1 week;
- element geometry to match the vectors (grid strokes, legend markers,
  ticks, gradients, slope, stack, rules, order): 1.5 to 2 weeks, mostly
  shared with the raster renderer;
- glyph identities and positions from the existing layout, with bitmap or
  embedded outlines: 1 week;
- grid placement specification and the remaining unsettled points: 1 to
  2 weeks, which also benefits PNG.

### PDF and EPS

Both embed fonts in the reference (SV-91, SV-92): TrueType subsets with a
ToUnicode map in PDF and Type 42 fonts in EPS, so text is selectable in
PDF. Reproducing that needs a font file (discovery or a bundled face) and
either a TrueType subsetter or embedding the whole face; drawing text as
outlines avoids both at the cost of selectable text. The files carry
dates and compressed streams, so only a structural comparison (SV-64) or
a perceptual one after rasterizing both is possible; the realistic tier
is the same size line, keys and exit status (SV-93) plus a structural
summary. Estimate: PDF 2 to 3 weeks with text as outlines, 2 more for
embedded subset fonts and ToUnicode; EPS 1 to 2 weeks reusing the PDF
path and text code. Flate compression can use the `png` crate's existing
dependency only after the review DEPENDENCIES.md requires, or write
uncompressed streams, which readers accept.
