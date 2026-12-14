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
Pango, fontconfig or FreeType source was read. Rules also marked **doc**
follow what `rrdgraph(1)` and `rrdgraph_graph(1)` state, as in graph.md.
The runs used RRDtool 1.11.0 on three hosts:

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

- `crates/rondi-cli/tests/data/graph_svg_vectors.json` holds 222 frozen
  cases. The fixture is `f.rrd` (step 60, sources `x` = 1..20 and
  `y` = (-1)^i·10·i, row 8 unknown, as in graph.md) and an empty `e.rrd`,
  restored from XML dumps by the program under test. Most cases render
  `graph -` at `-w 120 -h 60` over 1000000000 to 1000001200, with
  `-l 0 -u 25 -r` so that the grid does not depend on the host (SV-81;
  limits whose top line lies exactly on the top edge can still do so).
  The right-axis cases (`svg-raxis-*`) keep those limits unless they set
  others; the `--alt-y-grid` cases (`svg-alty-*`), the grid cases
  (`svg-grid-*`), the logarithmic cases (`svg-log-*`, `svg-logd-*`),
  the gradient cases (`svg-grad-*`) and the clip group cases
  (`svg-clip-*`) set their own range with `-l`, `-u` and `-r`, and the
  logarithmic grid cases their own height.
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
(`94.43359375` is `94.433594`), and a coordinate halfway between two
goes to the even one (180.5/256 is written `0.703125`, 305.5/256 is
`1.195312`). Text positions (SV-40) are rounded the
same way (a title baseline at 23.7 is written `23.699219`); gradient end
points (SV-34) are not rounded beyond SV-10.

**SV-13** (bb; compat). Clipping. The data elements `LINE`, `AREA` and
`TICK` are clipped to the rectangle from (*L*, *T* − 1) to (*R*, *B* + 1);
nothing else is clipped (grid, labels, legend, axis, `HRULE`, `VRULE`).
For a clipped element:

- its *ink box* is the bounding box of its path points as written, that
  is after the rounding of SV-12, widened by half the stroke width on
  every side for a stroke, then rounded outward to whole pixels (a
  `LINE1` at y 50.4999 is written at 50.5 and its box starts at 50, not
  49; `svg-clip-222`);
- when the ink box, limited to the image, lies inside the clip rectangle,
  the element is written as is;
- when the ink box and the clip rectangle do not overlap, nothing is
  written (`LINE3` of values all above `--upper-limit`);
- otherwise a definition
  `<clipPath id="clip-N">` / `<path clip-rule="nonzero" d="M x0 y0 L x1 y0 L x1 y1 L x0 y1 Z M x0 y0 "/>` / `</clipPath>`
  is added to `<defs>`, where (*x0*, *y0*)–(*x1*, *y1*) is the
  intersection of the ink box and the clip rectangle, and the element is
  written between `<g clip-path="url(#clip-N)">` and `</g>`.

Consecutive clipped elements that need the same rectangle share one
definition and one group: the group holds them all, in drawing order,
and a new definition and group start only when the rectangle differs
from that of the group just written or an element written as is comes
between. Only what is written counts: an element left out because it
lies wholly outside the clip rectangle, has a color of alpha 0 (SV-15),
has no color or has no data in the graph does not end the group, and
neither do `HRULE`, `VRULE`, `COMMENT` or `GPRINT` between the data
elements, which draw later or not at all (SV-20; `svg-clip-217` pins
the `HRULE`, the others were probed on macOS). A
rectangle equal to an earlier group's but not to the last one's gets a
new definition (`-221`). The group is closed with `</g>` before the next
element written as is, which after the data elements is whatever the
document draws next (SV-20); when SV-118 stops the drawing at a vertical
label, the group is already closed (`-220`). A new definition is added
to `<defs>` where the group starts, so it comes before the gradient of
the element that opens it and the gradients of the later elements in
the group follow it with no clip between (SV-2). Two `LINE1:y` over `-l 0 -u 40 -r` are both in
`clip-0` (`svg-clip-215`), a `LINE1:x` wholly inside between them gives
them `clip-0` and `clip-1` with the same rectangle (`-216`), and in
`-l 0 -u 40 -r AREA:y#00ff00 AREA:x#0000ff#ff0000::STACK` two
consecutive gradient quads over columns 88 to 94 share `clip-4`, while a
later quad over 76 to 82 gets a new `clip-5` with the rectangle of
`clip-3` (`-218`, and `-219` with lines and a `STACK` around gradient
areas). The eight vectors are the same on all three hosts. Strokes and
fills were seen in separate groups only because their rectangles
differed; no case was found where a stroke and a fill need the same
rectangle.
`N` counts from 0 in drawing order. A `LINE2.5` whose path runs from x 54
to 244 and from y 17.05 to 95 on an 80 px graph at *T* = 15 gets
`M 52 15 L 246 15 L 246 96 L 52 96 Z M 52 15`. A `TICK` line from (55, 96)
to (55, 71) gets `M 54 70 L 56 70 L 56 96 L 54 96 Z M 54 70`, one clip per
tick, since ticks in different columns did not share a rectangle in any probe. Whether the ink box of a stroke with miter joins is widened further
was not tested (every clipped stroke RRDtool draws uses round joins or a
single straight segment). With `--only-graph` the clip rectangle encloses
the image, so no clip is written, but an element that does not overlap
the image is not written (SV-142). Under zoom see SV-14.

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
   (SV-24), or just after it on a logarithmic grid (SV-121); under
   `--right-axis` the right-axis label of a major line comes before its
   left label;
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
not specified in graph.md beyond the value range: SV-101 to SV-103 give the
automatic grids, SV-139 the `--x-grid` specs, SV-112 to SV-114 the `--alt-y-grid` one, SV-116 the
lines just outside the graph area and SV-119 to SV-122 the logarithmic
one; the vectors pin it, and it can differ
between hosts (SV-81, SV-113). `--right-axis` adds no grid lines, only
labels (SV-105). `--x-grid none` and `--y-grid none`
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
| right-axis label | AXIS | *R* + 7 (SV-105) | as the y label of its line |
| title | TITLE | ⌊*W*/2⌋ − ⌊*w*/2⌋ | 1.3 × title size + *asc* |
| watermark | WATERMARK | ⌊*W*/2⌋ − ⌊*w*/2⌋ | *H* − 6 − *desc* |
| tag, reading down | WATERMARK | *W* − 4 − *asc*; 15 − *asc* with `--legend-position east` | 5, then + *adv* per glyph |
| left vertical label, reading up | UNIT | 10 − ⌊*h*/2⌋ + *asc* | ⌊(*T*+*B*)/2⌋ + ⌊*w*/2⌋, then − *adv* per glyph |
| right vertical label | UNIT | SV-111 | SV-111 |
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
`--font DEFAULT:10:`: 1.2 times the advance of `o` in the legend face,
rounded to whole pixels, whatever the legend text (7.2 px for Helvetica and
Times, 8.4 for Helvetica-Bold and Verdana, 6 for Arial Narrow at 8 points;
fitted on 33 macOS faces, `svg-font-228`). Why `o` is not known. The frame of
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
third stroke `M R B+4 L R T-4` and then a third arrow
`M R-2 T-2 L R+3 T-2 L R T-7 Z M R-2 T-2`, which is one pixel narrower on
its left than the others, after these four (`svg-raxis-079`). Both stay
with `--y-grid none` (`svg-raxis-105`); `--right-axis-label` alone adds
neither (`svg-raxis-104`).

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
L 65 90.175781 …` instead of `M 54 … L 64 … L 64 …`. `AREA` polygons
follow the same points.

The values have a column in front of the graph, whose time is the
graph's start (the column −1 of SV-100), with or without `--slope-mode`
(SV-35 draws its tick). Under `--slope-mode` a run that holds it starts on the left edge *L* with that column's value and
slopes to the first column's value at *L* + 1: `M 51 51.40625 L 52 47.875
L 53 47.875 L 54 44.21875 …` on a graph whose left edge is 51. When that
column's value is unknown, a run from the first column starts at *L* + 1
as any other run does. A wide line that starts on the edge is clipped as
SV-13 says.

The points of a line or polygon are not all written, with or without
`--slope-mode`. A point that
repeats the point before it is left out, and so is a point that lies on
the straight line from the point before it to the point after it, both
tested on the coordinates as written (SV-12). So where the value changes
in every column the slopes follow each other directly (`L 52 61.234375
L 53 59.132812 L 54 59.429688`), and three columns that rise by the same
amount write only their ends. A line that comes to one point is not
written, a polygon does not end on its first point or on the straight
line back to it, and a polygon of fewer than three points is not
written. Without `--slope-mode` this shows only where two heights that
differ are written alike (`svg-alty-137`, a line over a very large
range).

Gradient areas (SV-125) are cut from the same outline, the column in
front of the graph included, but from every point, not the written ones:
the slopes of a ramp stay quads of their own.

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
along it, then `Z` (`svg-area-040`). Columns where value and base
coincide are left out, so a run that starts with zeros starts at its
first non-zero column, and such a column inside a run splits it into two
paths (`svg-logd-192`; the gradient outline of `svg-grad-207` splits at
the value 50 over `-l 50 -u 300 -r`, and so does the same graph's plain
`AREA`, probe without a vector). A `STACK` column is unknown
when its own value is unknown; an unknown value below it counts as 0
(the same holds for stacked lines, `svg-line-034`). Values above the
graph make the path extend past the top; the clip of SV-13 applies.

**SV-34** (bb; compat). `AREA` with a second color (gradient). This rule
describes the common case of positive values over a base at the graph
bottom without `--slope-mode`; SV-125 gives the general rule, which
reduces to this one there. Each step of the area is its own
quadrilateral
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
value is unknown or 0 has none, and *f* = 0 draws no tick at all), each clipped by SV-13 (in every probe ticks in different columns had different clip rectangles, so each got its own group): for *f* > 0 from (x, *B*+1) up to (x, *B* − *f*·*h*),
for *f* < 0 from (x, *T*−1) down to (x, *T* + |*f*|·*h*), *h* being the
graph height (`TICK:x#0000ff80:0.3` on an 80 px graph: `M 55 96 L 55 71`). The
column in front of the graph (SV-32) has a tick too, at x = *L*, with or
without `--slope-mode`.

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

## 5a. Font selection

This section says which face RRDtool draws a text in, given the `--font`
options, `RRD_DEFAULT_FONT` and `--pango-markup` attributes. The face
decides the advances, line heights and outlines that SV-40, SV-43 and
graph.md GR-60 use. The rules come from probes on all three hosts with the
SV vector fixture, `-w 120 -h 60`, a legend `LINE1:x#f00:Hlxgo` and
`--font DEFAULT:0:SPEC` unless a rule says otherwise. Each probe was
rendered twice, as SVG and as `--imgformat EPS`: the EPS names the
embedded faces (`%%BeginResource: font Helvetica-Bold`), which identifies
the face whose outlines the SVG draws. On macOS, where outlines are not
hinted, the SVG bounds of `H` in Helvetica, Times and Menlo at 8 points
agree with the font files within 0.003 px. The EPS does not name the face
of the rotated tag and the watermark, so the `WATERMARK` results rest on
advances alone. Some faces appear without a name, as `f-N-0` (an
emboldened face, SV-131, and also the unmodified Hiragino Sans). The name,
style, list and markup probes gave the same faces and advances on
`linux-x86_64` as on `linux-aarch64`; the probes that change the font
configuration (SV-132) ran on `linux-aarch64` only. Results are written
`SPEC` → Linux face / macOS face.

**SV-127** (doc, bb; compat). Which texts a tag sets. Every text has a
font name and a size; SV-25 says which tag each text takes. `WATERMARK`
sets both the rotated tag and the `--watermark` text: `--font
WATERMARK:0:Serif` narrows the tag from 105 to 101 px on Linux (93 on
macOS) and changes the watermark, and `--font WATERMARK:14` makes both 14
points. `DEFAULT` sets all five names, `RRD_DEFAULT_FONT` replaces the
default name of all five, the options apply in order, an empty name or a
size of 0 or less keeps what the text had, and a name in `--font` wins
over the variable, as graph.md GR-23 (order) and GR-114 (precedence) say.
Examples: `--font LEGEND:0:Serif --font DEFAULT:0:Sans` draws everything
in the sans face; the reverse order keeps the legend serif; `--font
LEGEND:12:Serif --font LEGEND:0:` keeps Serif at 12 points; `--font
TITLE:0:Serif --font DEFAULT:12:` keeps the title serif at 12 points; with
`RRD_DEFAULT_FONT='Sans Bold'` and `--font LEGEND:0:` every text is DejaVu
Sans Bold / Helvetica-Bold.

**SV-128** (doc, bb; compat). Font specifications. The name of `--font`,
the value of `RRD_DEFAULT_FONT` and the `font` and `font_desc` markup
attributes (SV-133) have the form rrdgraph documents: a family list, style
words and a size, each optional. The details below were observed, not
documented; the ignored size differs from the documented form.

- Words are separated by white space, and each trailing word also ends
  at a comma (`Serif,Bold Italic` is bold italic serif). Style words and the size are taken
  from the end only: trailing words are removed while they are style words
  or a size, and what remains is the family list (`Sans,Bold` is bold
  sans; `Sans Bold,` is the family `Sans Bold`). `Bold Sans` is one
  family named `Bold Sans`, so it falls back (SV-130) to the regular sans
  face, and `Sans Bold-Italic` is the family `Sans Bold-Italic`. The size
  may stand between style words (`Sans 12px Bold` is bold).
- Style words are matched without regard to ASCII case, with or without
  their hyphens (`sans bold`, `Sans BOLD`, `Sans semibold`, `Ultrabold`
  work; `Ultr-abold`, `Bold-` and `-Bold` do not). The words are, for
  weight, `Thin` (100), `Ultra-Light` and `Extra-Light` (200), `Light`
  (300), `Semi-Light` and `Demi-Light` (350), `Book` (380), `Regular`
  (400), `Medium` (500), `Semi-Bold` and `Demi-Bold` (600), `Bold` (700),
  `Ultra-Bold` and `Extra-Bold` (800), `Heavy` and `Black` (900) and
  `Ultra-Black`, `Extra-Black`, `Ultra-Heavy` and `Extra-Heavy` (1000);
  for slant, `Italic`, `Oblique` and `Roman` (upright); for width,
  `Ultra-Condensed`, `Extra-Condensed`, `Condensed`, `Semi-Condensed`,
  `Semi-Expanded`, `Expanded`, `Extra-Expanded` and `Ultra-Expanded`;
  `Small-Caps`; the rotations `Not-Rotated`, `South`, `Upside-Down`,
  `North`, `Rotated-Left`, `East`, `Rotated-Right` and `West` (unsettled
  13); and `Normal`, which changes nothing (`Sans Normal Bold` and `Sans
  Bold Normal` are bold). `Semi-Heavy`, `Hairline`, `Natural`, `Strong`,
  `Weak`, `Line`, `All-Small-Caps`, `Petite-Caps`, `Unicase` and
  `Title-Caps` are not style words. Of several words of one kind the
  leftmost wins: `Sans Bold Light` is bold, `Sans Light Bold` light,
  `Sans Regular Bold` regular and `Sans Roman Bold Italic` upright bold.
  (EPS face names for `Helvetica Neue WORD` and `Sans WORD` on macOS.)
- A trailing word is taken as a style word even when it belongs to an
  installed family's name: `Arial Black` is Arial at black weight
  (DejaVu Sans Bold / Arial-BoldMT), `Helvetica Neue Thin` is Helvetica
  Neue at thin weight, `Menlo Regular` is Menlo, and `Times New Roman` is
  the unknown family `Times New` in upright style (DejaVu Sans /
  Helvetica). A family whose last word is not a style word is kept whole
  (`Arial Narrow`, `Courier New`), as is any family before a comma
  (SV-130).
- Commas separate families. White space around an entry is ignored
  (`NoSuchFont, Serif`, ` DejaVu Sans Mono`) and empty entries are skipped
  (`,Serif`, `Sans,`). Style words come after the last family and apply to
  the whole list: `Sans,Serif Bold` is the sans face in bold, while `Sans
  Bold,Serif` lists the unknown family `Sans Bold` and then `Serif`, so it
  draws the regular serif face.
- A colon is part of the family name: `Serif:Bold` is an unknown family
  (DejaVu Sans / Helvetica), not bold serif.
- A size is a whole word that reads as a C floating-point number,
  decimal or hexadecimal, from 0 to 1000000, optionally followed by a
  lower-case `px`: `0`, `-0`, `+5`, `.5`, `5.`, `1e+2`, `1E3`, `0x10`,
  `0x1p3` and `1e-400` are sizes; `-3`, `inf`, `nan`, `1e`, `0x`,
  `1.5.`, `1e400`, `1000000.001`, `5pt` and `5PX` are family words, so
  `Sans Bold -3` is the unknown family `Sans Bold -3` and is not bold.
  A size is ignored in `--font` and
  `RRD_DEFAULT_FONT` (`Serif 30`, `Serif 30px` and `Sans 0` draw at the
  tag's size); in markup it applies (SV-133).
- A specification with no family, because it is white space only, only a
  size or only style words, selects the host's serif face: `'  '`, `10`
  and `12` in `--font DEFAULT:0:` give DejaVu Serif / Times-Roman, `Bold`
  gives DejaVu Serif Bold / Times-Bold and `Italic` gives slanted DejaVu
  Serif / Times-Italic. An empty `RRD_DEFAULT_FONT` does the same, while
  an empty name in `--font TAG:size:` keeps the name (SV-127). An empty
  markup `font` attribute was not probed.

**SV-129** (bb; platform-specific). Family names. On every host a name is
matched without regard to case and PostScript names are never matched
(`DejaVuSansMono-Bold`, `Menlo-Regular`, `Menlo-Bold`,
`HelveticaNeue-Bold` and `HiraginoSans-W3` are unknown). The hosts differ
in the rest:

- `linux-*`: spaces are ignored (`DejaVuSansMono`, `DejaVu  Sans  Mono`,
  `hiraginosans`), and every family name a face carries matches, in any
  language and in its legacy form: with Hiragino Sans W3 added through
  `FONTCONFIG_FILE` (SV-132), `Hiragino Sans`, `ヒラギノ角ゴシック` and
  `Hiragino Sans W3` all select it. The generic names are `monospace` and
  `mono` (DejaVu Sans Mono), `sans` and `sans-serif` (DejaVu Sans) and
  `serif` (DejaVu Serif). `cursive`, `fantasy` and `system-ui` are unknown
  names.
- `macos`: spaces count (`HelveticaNeue` is unknown, `helvetica neue` is
  Helvetica Neue), only a face's primary family name matches: the first
  of a Unicode-platform family record, a Macintosh English one and a
  Windows English one, the typographic family before the legacy one in
  each (`SFNS.ttf` is `.SF NS`, its Unicode record, not `System Font`, its
  Windows record, which is an unknown name; Hiragino Sans W3 is `Hiragino
  Sans`, its Macintosh record)
  (`ヒラギノ角ゴシック` and `Hiragino Sans W3` are unknown, `Hiragino
  Sans` is found), and the hidden system families are unknown (`.SF NS`,
  `SF Mono`, `SF Pro`). `Times` and `Courier` are unknown too, although
  `/System/Library/Fonts/Times.ttc` and `Courier.ttc` carry those family
  names (their name tables list `Times` and `Courier` as family); Times
  is reached only through `serif` (unsettled 18). The generic names are
  `monospace` (Menlo), `sans` and `sans-serif` (Helvetica), `serif`
  (Times), `fantasy` (Papyrus) and `system-ui` (`.SFNS-Regular`); `mono`
  and `cursive` are unknown names. Faces in `~/Library/Fonts` and in
  `/System/Library/Fonts/Supplemental` are found (`MesloLGS Nerd Font`,
  `Arial`, `Georgia`, `Courier New`), but not all of them: `Rockwell`,
  `Bodoni 72` and `Big Caslon` there are unknown names (Helvetica in the
  EPS); why is not known (unsettled 19).

**SV-130** (bb; platform-specific). Family lists and fallback. The first
entry that names an installed family or a generic name selects the face;
later entries are not consulted. When no entry does:

- `linux-*`: some names are aliases in the host's font configuration.
  `Bitstream Vera Sans Mono` and `mono` select DejaVu Sans Mono at their
  place in the list, as an installed family would (`Bitstream Vera Sans
  Mono,Serif` and `Mono,Serif` are monospace, `Serif,Mono` is serif). The
  weaker aliases are `Times` (serif), `Courier`, `Courier New` and
  `Liberation Mono` (monospace) and `Helvetica` and `Arial` (sans); they
  apply only when no entry is installed or generic (`Times,Monospace` and
  `Courier,Serif` follow the second entry), and among several of them
  serif wins over sans and sans over monospace, whatever their order
  (`Courier,Times`, `Times,Courier`, `Arial,Times` → DejaVu Serif;
  `Courier,Arial`, `Helvetica,Courier` → DejaVu Sans; `NoSuchFont,Courier`
  → DejaVu Sans Mono). A list of unknown names selects DejaVu Sans.
- `macos`: there are no aliases; a list of unknown names selects
  Helvetica.

The style words still apply to the fallback face: `DejaVu Sans Mono Bold`
is DejaVu Sans Mono Bold / Helvetica-Bold, and `--font LEGEND:0:NoSuchFont`
with `<b>` markup gives DejaVu Sans Bold / Helvetica-Bold. A path such as
`/usr/share/fonts/.../DejaVuSansMono.ttf` is an unknown family (graph.md
GR-114). More examples: `Monospace,Sans` → DejaVu Sans Mono / Menlo;
`Arial,Serif` → DejaVu Serif / Arial; `Times,DejaVu Sans` → DejaVu Sans /
Helvetica; `DejaVu Serif,Monospace` → DejaVu Serif / Menlo; `Times New
Roman,Monospace` → DejaVu Sans Mono / Times New Roman (the comma keeps
`Roman` inside the family name, SV-128).

**SV-131** (bb; platform-specific). Weight, slant and synthesis. Within the
selected family:

- Italic and oblique stand in for each other: `Sans Italic` is
  Helvetica-Oblique on macOS, `Monospace Oblique` is Menlo-Italic, and
  `Monospace Italic` is DejaVu Sans Mono Oblique.
- With neither, the upright face is slanted: every outline point moves
  right by *k* times its height above the baseline, *k* = 0.2 on Linux and
  0.25 on macOS (fitted on all points of `Hlxgo`: 0.199 to 0.200 for `H`
  in `Sans Italic` on Linux, 0.2495 to 0.2500 in `Monaco Italic` on
  macOS; 0.247 to 0.253 for the points of `xgo` in `Papyrus Italic` on
  macOS, and the bounds of DejaVu Serif and Monaco on Linux agree).
  Advances and vertical positions do not change, and the EPS names the
  upright face.
- The weight is the face of the family nearest the requested one. With
  DejaVu (regular and bold only), `Medium` and lighter select the regular
  face and `Semi-Bold` and heavier the bold one; `Light` does not thin a
  face. With Helvetica on macOS (light, regular, bold) `Thin` to `Light`
  select Helvetica-Light, `Semi-Light` to `Medium` Helvetica, and
  `Semi-Bold` and heavier Helvetica-Bold. In families with many weights
  the hosts disagree (unsettled 14):

  | Request | Helvetica Neue, `linux-*` | Helvetica Neue, `macos` | Avenir Next, `linux-*` | Avenir Next, `macos` |
  |---|---|---|---|---|
  | `Thin` | UltraLight | UltraLight | UltraLight | UltraLight |
  | `Ultra-Light` | Thin | Light | UltraLight | UltraLight |
  | `Light` | Light | Light | UltraLight | Regular |
  | `Semi-Light` | Light | Regular | UltraLight | Regular |
  | `Book` | Regular | Regular | Regular | Regular |
  | `Medium` | Medium | Medium | Medium | Medium |
  | `Semi-Bold` | Bold | Medium | DemiBold | DemiBold |
  | `Ultra-Bold` | Bold | Bold | Bold | Heavy |
  | `Heavy` | CondensedBlack | Bold | Heavy | Heavy |

  (Linux results with the macOS font files added through
  `FONTCONFIG_FILE`, SV-132.)
- A bold request in a family without a bold face is emboldened on Linux:
  the outlines are thickened, advances do not change, and the EPS embeds
  the result as an unnamed font `f-N-0`. In `Monaco Bold` the box of `H`
  grows up and to the right by about 1/25 of the pixel size (0.44, 0.91
  and 1.34 px at 8, 16 and 24 points); in `Chalkduster Bold` it also grows
  to the left and down (unsettled 17). The stock font configuration
  probably turns this on: with a `FONTCONFIG_FILE` that does not include
  `/etc/fonts/fonts.conf`, `Sans Bold` over a directory holding only
  `DejaVuSans.ttf` drew the regular outlines unchanged (one probe).
  macOS never emboldens (`Monaco Bold`, `Papyrus Bold` and `Chalkduster
  Bold` draw the regular outlines).
- Width words select a face only when the family has one of that width:
  `Helvetica Neue Condensed Bold` is HelveticaNeue-CondensedBold on both
  hosts, while `Helvetica Neue Condensed` (macOS) and `Sans Condensed`
  (both hosts) keep the normal width.

**SV-132** (bb; platform-specific). Default face and font configuration.

- With no name set, the default face is DejaVu Sans Mono on Linux and
  Menlo on macOS. On Linux it is chosen by name, not through `monospace`:
  with a `FONTCONFIG_FILE` whose `monospace` alias prefers DejaVu Sans,
  the default stays DejaVu Sans Mono while `--font DEFAULT:0:monospace`
  becomes DejaVu Sans. On the observed hosts the default gives the same
  face as `DejaVu Sans Mono,monospace` would; what Linux uses when DejaVu
  Sans Mono is missing was not probed.
- `linux-*`: the installed families and the aliases of SV-130 come from
  the host's font configuration, and RRDtool honours `FONTCONFIG_FILE` and
  `FONTCONFIG_PATH`: a `<dir>` element adds faces (`Monaco`, `MesloLGS
  Nerd Font`, collections such as `HelveticaNeue.ttc` with all their
  faces), and an `<alias>` element adds a name (`Foo` preferring DejaVu
  Serif makes `Foo` serif). With the stock configuration a face anywhere
  under `/usr/share/fonts` or `/usr/local/share/fonts` is found (tested
  one level down, `.../fonts/x/Monaco.ttf`) and one in `/opt/x` is not.
  Faces in `~/.fonts`, `~/.local/share/fonts` and `$XDG_DATA_HOME/fonts`
  were found in some runs and not in others (unsettled 15).
- `macos`: RRDtool uses the system's fonts and ignores `FONTCONFIG_FILE`
  (an empty configuration changes nothing). Setting `PANGOCAIRO_BACKEND=fc`
  switches it to the fontconfig font set (the default becomes Courier,
  `Sans` and unknown names Verdana, `serif` Times New Roman, and `Times`
  and `Courier` are found); with that and an empty configuration no text
  is drawn and the image widens from 201 to 225 px. Rondi need not model
  this variable.

**SV-133** (doc, bb; compat; faces platform-specific). Markup attributes
under `--pango-markup` (SV-42). A span starts from the font of its text
(SV-127) and changes only what it names; a span whose face or size
differs gets its own font number (SV-41).

| Markup | Effect |
|---|---|
| `<b>`, `weight` or `font_weight` = `bold`, `semibold`, `ultrabold`, `heavy`, `600`, `700`, `900` | bold face (DejaVu Sans Mono Bold / Menlo-Bold) |
| `weight="light"`, `weight="300"` | light weight as SV-131 (DejaVu Sans Mono / Menlo; with `--font LEGEND:0:Sans`, DejaVu Sans / Helvetica-Light) |
| `weight="normal"` | upright weight even under `--font LEGEND:0:Monospace Bold` |
| `<i>`, `style="italic"`, `style="oblique"` | italic as SV-131 (DejaVu Sans Mono Oblique / Menlo-Italic; slanted DejaVu Serif under `--font LEGEND:0:Serif`) |
| `style="normal"` | upright even under `Serif Italic` |
| `<b><i>`, `weight="bold" style="italic"` | bold italic |
| `<tt>` | the `monospace` family, also under `--font LEGEND:0:Serif` |
| `font_family` or `face` | the family list, with fallback as SV-130 (`Serif,Sans` → serif; `NoSuchFont` → DejaVu Sans / Helvetica) |
| `font` or `font_desc` | a whole SV-128 specification, size included: `Serif Bold 12` is serif bold at 12 points; `12` changes only the size; `Bold` only the weight (the family stays monospace, unlike `--font DEFAULT:0:Bold`) |
| `<big>`, `<small>` | size times or divided by 1.2 (8 → 9.6 and 6.67 points: 8 and 6 px advances) |
| `size="x-large"`, `size="small"`, `size="20000"` | 1.44 times, divided by 1.2, and 20000/1024 points (16 px advances) |
| `<sub>`, `<sup>` | smaller and on a lower or higher baseline, as SV-136 says |
| `rise` | the baseline that many 1/1024 px higher (SV-136) |
| `foreground`, `fgcolor`, `color` | the run's fill colour (`#0000ff` gives `rgb(0%, 0%, 100%)`), by number or by name as SV-137 says; same face and size |
| `alpha`, `fgalpha` | the run's opacity (SV-137) |
| `<u>`, `underline`, `underline_color`, `<s>`, `strikethrough`, `strikethrough_color` | same face and size; a filled path under or through the run, as SV-137 says |
| `stretch="condensed"` | same face and size |
| `variant="smallcaps"` | splits the run into fonts of two sizes (unsettled 13) |

Markup also applies to the title: `-t '<b>TTT</b>'` draws a bold title.
Markup that does not parse (an unclosed `<b>`, an unknown tag such as
`<foo>`, `weight="nonsense"`) prints a warning from the markup parser on
standard error, repeated several times (`Pango-WARNING **: ... Error on
line 1 ...`), the command
still exits 0, and the item draws and measures some earlier text instead of
its own: the tag text `RRDTOOL / TOBI OETIKER` for a first legend item,
and a single `o` for a `COMMENT` after the valid item `Abcdef`. SV-138
says which text.

**SV-134** (bb; platform-specific). Sizes and advances. Sizes are points at
100 pixels per inch (*px* = *pt*·100/72) for every face, as graph.md GR-60
finds for the default one. Each glyph advance is rounded to whole pixels
(Helvetica `H`: 8.024 → 8; Menlo: 6.689 → 7). Pair kerning is applied: in
`AVATo` with `--font LEGEND:0:Sans` the advances are 7, 7, 7, 5 on both
hosts, where an unkerned DejaVu Sans `A` advances 8. One face gave
fractional advances on Linux (Chalkduster `Hlxgo`: 7, 5, 6.964, 8.165),
while macOS drew the same text with 7, 5, 7, 8 (unsettled 17). Slanting
and emboldening (SV-131) do not change advances.

### Vectors

These commands pin these rules in
`crates/rondi-cli/tests/data/graph_svg_vectors.json` with per-host
expectations (SV-83), as `svg-font-223` to `-235` in this order;
`svg-font-236` to `-245` add case and space matching, option order and
precedence against `RRD_DEFAULT_FONT`, a colon in the name, a slanted
face, kerning, and every text of a graph in a proportional face. All use the defaults of the
existing `svg-text-*` cases (`-w 120 -h 60 -l 0 -u 25 -r` over 1000000000
to 1000001200) and `LINE1:x#ff0000:legend`. The outlines are masked
(SV-60), so each vector checks the face through its advances, its font
numbers and the layout.

| Command addition | Rules | Expected face (Linux / macOS) |
|---|---|---|
| `--font DEFAULT:0:Serif` | SV-127, SV-129 | DejaVu Serif / Times-Roman |
| `--font DEFAULT:0:NoSuchFont,Serif` | SV-130 | DejaVu Serif / Times-Roman |
| `--font DEFAULT:0:Times,Monospace` | SV-130 | DejaVu Sans Mono / Menlo |
| `--font DEFAULT:0:Courier,Times` | SV-130 | DejaVu Serif / Helvetica |
| `--font DEFAULT:0:Bold` | SV-128 | DejaVu Serif Bold / Times-Bold |
| `--font LEGEND:0:Sans Bold Italic` | SV-131 | DejaVu Sans Bold advances / Helvetica-BoldOblique (the slant itself is masked by SV-60) |
| `--font LEGEND:0:Serif 30` | SV-128 | DejaVu Serif / Times-Roman at 8 points |
| `--font WATERMARK:0:Serif --watermark wm` | SV-127 | serif tag and watermark |
| `--font DEFAULT:0:Arial Black` | SV-128 | DejaVu Sans Bold / Arial-BoldMT |
| `RRD_DEFAULT_FONT=` (empty) | SV-128 | DejaVu Serif / Times-Roman |
| `--pango-markup` with `<span font="Serif Bold 12">x</span>` | SV-133 | serif bold at 12 points |
| `--pango-markup` with `<tt>x</tt> --font LEGEND:0:Serif` | SV-133 | DejaVu Sans Mono / Menlo |
| `--pango-markup` with `<big>x</big>` and `<sub>x</sub>` | SV-133 | default face, 8 and 5 px advances |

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
`VRULE`) is at x = trunc(*L* + (*t* − start) × *p*), where *p* =
`graph_width` / (end − start) is rounded to a double first; the aarch64
references add and multiply in one fused step, without rounding the
product. So 140000 s into a graph of 2000000 s on 1200 pixels is in
column 83, not 84, because 1200 / 2000000 is a little below 0.0006 as a
double. A value is at y = *B* − (*v* − min) × `graph_height` / (max − min),
not rounded beyond SV-12. A `TICK` of column *k* is at x = *L* + *k* + 1.
The last column (*k* = `graph_width` − 1) draws nothing: a run of known
values that reaches it ends at x = *R* − 1 (SV-30, SV-33), so such a line
needs no clip, and a graph one column wide draws no data.

**SV-101** (bb; compat; partly platform-specific). Automatic x grid.
Without `--x-grid` the grid is a row of the table below, drawn as the
spec of SV-139 that its columns make. The row is the last one whose two
conditions hold: the seconds per pixel *s* = (end − start) /
`graph_width` are at least the row's *s*, and the graph spans at least
the row's span. Each row is the minor, major and label step, the label
precision and the `strftime` format:

| *s* from | Span from | Minor | Major | Labels | Precision | Format |
|---|---|---|---|---|---|---|
| 0 | | 1 s | 5 s | 1 s | 0 | `%H:%M:%S` |
| 0.015 | | 1 s | 5 s | 5 s | 0 | `%H:%M:%S` |
| 0.08 | | 1 s | 5 s | 10 s | 0 | `%H:%M:%S` |
| 0.15 | | 5 s | 15 s | 30 s | 0 | `%H:%M:%S` |
| 0.4 | | 10 s | 1 min | 1 min | 0 | `%H:%M` |
| 0.7 | | 20 s | 1 min | 1 min | 0 | `%H:%M` |
| 1 | | 30 s | 1 min | 2 min | 0 | `%H:%M` |
| 2 | | 1 min | 5 min | 5 min | 0 | `%H:%M` |
| 5 | | 2 min | 10 min | 10 min | 0 | `%H:%M` |
| 10 | | 5 min | 20 min | 20 min | 0 | `%H:%M` |
| 30 | | 10 min | 30 min | 1 h | 0 | `%H:%M` |
| 60 | | 30 min | 1 h | 2 h | 0 | `%H:%M` |
| 60 | 1 day | 30 min | 1 h | 3 h | 0 | `%a %H:%M` |
| 140 | | 1 h | 2 h | 4 h | 0 | `%a %H:%M` |
| 180 | | 1 h | 3 h | 6 h | 0 | `%a %H:%M` |
| 300 | | 2 h | 6 h | 12 h | 0 | `%a %H:%M` |
| 600 | | 6 h | 1 day | 1 day | 1 day | `%a %d %b` |
| 1200 | | 6 h | 1 day | 1 day | 1 day | `%d %b` |
| 1800 | | 12 h | 1 day | 2 days | 1 day | `%a %d %b` |
| 2400 | | 12 h | 1 day | 2 days | 1 day | `%d %b` |
| 3600 | | 1 day | 1 week | 1 week | 7 days | `Week %V` |
| 12000 | | 1 day | 1 month | 1 month | 30 days | `%B %Y` |
| 18000 | | 2 days | 1 month | 1 month | 30 days | `%B %Y` |
| 23000 | | 1 week | 1 month | 1 month | 30 days | `%b %Y` |
| 32000 | | 1 week | 1 month | 1 month | 30 days | `%b '%y` |
| 42000 | | 1 week | 1 month | 2 months | 30 days | `%B %Y` |
| 52000 | | 1 week | 1 month | 2 months | 30 days | `%b %Y` |
| 78000 | | 1 week | 1 month | 2 months | 30 days | `%b '%y` |
| 84000 | | 2 weeks | 1 month | 3 months | 30 days | `%B %Y` |
| 94000 | | 2 weeks | 1 month | 3 months | 30 days | `%b %Y` |
| 120000 | | 2 weeks | 1 month | 3 months | 30 days | `%b '%y` |
| 130000 | | 1 month | 2 months | 4 months | 0 | `%Y-%m-%d` |
| 142000 | | 1 month | 3 months | 6 months | 0 | `%Y-%m-%d` |
| 220000 | | 1 month | 6 months | 12 months | 0 | `%Y-%m-%d` |
| 400000 | | 2 months | 12 months | 12 months | 365 days | `%Y` |
| 800000 | | 4 months | 12 months | 24 months | 365 days | `%Y` |
| 2000000 | | 6 months | 12 months | 24 months | 365 days | `'%y` |

`--week-fmt` replaces the format of the week row and of no other row;
an empty one leaves the week row without labels, and the last one given
counts. An `--x-grid` spec keeps its own format. With `--utc` the grid is
counted in UTC, whatever the time zone.

Probes (RRDtool 1.11.0 on macOS): each boundary bisected to one second
of span at 200, 500, 1000 and 2500 pixels from 0.01 to 4000000 seconds
per pixel; the span condition looked for at 300 to 10000 pixels in every
row up to 20000 seconds per pixel and found in one; 700 graphs of random
start, span, width and zone (UTC, New York, Berlin, Lord Howe Island,
Kolkata, St. John's) from 0.006 to 4000000 seconds per pixel, half of
them with a random `--x-grid` spec, all drawn as these rules say, and
graphs of 10 and 20 pixels up to 200000000 seconds per pixel.

**SV-139** (bb; compat; partly platform-specific). `--x-grid` specs.
`GTM:GST:MTM:MST:LTM:LST:LPR:LFM` (graph.md GR-24) gives the minor
lines, the major lines and the labels a unit and a count each, the
labels a precision LPR in seconds and a `strftime` format LFM. The
counts are 32-bit numbers and LPR a 64-bit one.

*The times of a step.* The first time is the start time, in local
calendar fields, cut down by unit:

| Unit | The first time |
|---|---|
| `SECOND` | the second, less its remainder by the count |
| `MINUTE` | second 0 of the minute, less its remainder by the count |
| `HOUR` | 0:00 of the hour, less its remainder by the count |
| `DAY` | midnight of the day, whatever the count |
| `WEEK` | midnight of the first day of the week on or before the day |
| `MONTH` | midnight of day 1 of the month, less its remainder by the count, January being 0 |
| `YEAR` | midnight of 1 January of the year, less its remainder by the count |

The first day of the week is Sunday, except on Linux (glibc), where it is
the first weekday of the `LC_TIME` locale: Sunday in the C locale and
`en_US`, Monday in `de_DE`, `en_GB`, `fr_FR`, `ru_RU` and `sv_SE`,
Saturday in `fa_IR`. On macOS it is Sunday in every locale tried.
So `MINUTE:45` begins at minute 0 or 45 of each hour it starts in,
`MONTH:5` in January, June or November of the start year, and `DAY:3`
and `WEEK:2` on the start day and the first day of its week. Each further time adds the
count (seven times the count for weeks) to that one field of the time
before, and the C library brings the fields back into their ranges: a
step of 5 months from November runs April, September, February without
starting again in January, and steps of 13 or 25 months are taken as
they are. The fields carry the daylight saving flag of the time before.
Where the clock has changed since, the C library moves the time by the
change, and the fields continue from the moved time: in New York, months
counted from September fall on 23:00 of the last day of the month from
January on, and from July on at 0:00 of day 2. Hours, minutes and seconds
are an hour, a minute and a second apart throughout.

*What is drawn.* Lines are drawn for the times from the start time up
to but not including the end time. A minor line at the time of a major
line is left out, though not one that only shares its pixel column
(`SECOND:1` over a day strokes all 86400 times). The label steps are
counted from the start time less LPR / 2, cut towards zero, and each
label is centred on its time plus LPR / 2 and shows that moment. Labels
whose centre is from the start to the end time, both included, are
drawn. A negative LPR centres them before their time. The text has a
room of 99 bytes. Of a longer one RRDtool draws what the C library
happens to leave there: the first 99 bytes on macOS, and on Linux text
that differs between machines (the conversions that fit in 98 bytes on
one aarch64 host, other text on an x86_64 one). Rondi draws the first 99
bytes on macOS and the conversions that fit in 98 on Linux. An empty LFM
draws no labels. `--x-grid none` hides
lines and labels for good (GR-24), and of several specs the last counts.

A time the C library cannot make is left out and the step goes on: in
`Pacific/Apia`, which had no 30 December 2011, day lines counted from
the 29th miss only that day (macOS; glibc makes a time for every field
value). A run of such times ends an hour step at the fourth and a minute
step at the 122nd, and no later line or label of that step is drawn,
nor any minor line after the last time of a major step that ended so
(`MINUTE:30:HOUR:1` draws no minor line after 23:00 on the 29th, and
`MINUTE:1:YEAR:2147483647`, whose first major time is in a year that
cannot be made, none at all);
shorter runs are passed over (`HOUR:6` from 21:59:59 on the 29th draws
nothing after the gap, `HOUR:7` and `MINUTE:12` go on, `MINUTE:11`
ends; the same in `Pacific/Kiritimati`, which had no 31 December 1994).
Whether 121 minute times end a step is not known, and no run of other
units long enough to end a step was found; Rondi ends those after 366.
A label cut inside a character
of several bytes differs from RRDtool's.

*Counts that do not end.* A count of 0 or less, and an LPR of the
smallest 64-bit number, never finish in RRDtool with SVG output. Rondi
draws no lines or labels for such a step and finishes. A count so large
that the field leaves the range of the C library ends the step at once
on both (`YEAR:2147483647`, `MONTH:2147483647`), except that
`WEEK:2147483647` does not finish in RRDtool on Linux, nor
`DAY:2147483647` on macOS; Rondi ends those steps too.

*Platform.* The times are those of the host's C library (`mktime`,
`localtime`, `timegm`), so the zone rules and the treatment of a wall
clock time that a change skips or repeats are the host's, as is the
first day of the week.

Probes: as SV-101; 39 specs and option combinations for the units,
the precision, the counts, the label text and repeated options
(`graph_x_grid_differential.rs`); the week row in 12 locales on Linux
aarch64 and 4 on macOS.

**SV-102** (bb; compat). Automatic linear y grid. With *p* = pixels per
unit, the minor step is the smallest of 1, 2 and 5 times a power of ten
whose lines are at least 5 pixels apart. Labels go on multiples of the
minor step times a factor: for a step 1·10^n the first of 2 and 5, for
2·10^n always 5, for 5·10^n the first of 2 and 4, whose spacing in pixels
is at least twice the axis font size in points (probed for sizes 5 to 9;
sizes 10 to 12 give a slightly lower threshold, and at sizes 5 and 6 a
tenth of rigid ranges probed, 12 of 120, still differ). Lines are drawn from the
bottom up at every multiple of the minor step within the range or within
half a pixel of it (SV-116); a labelled line is major. Three further
rules apply, with *s* the SI magnitude of SV-103 taken from the extent of
SV-143 (`--units-exponent` does not change it):

- Only lines whose value divided by 1000^*s* is a whole number of tenths
  are drawn, labelled or not; the others are left out. 1.00..1.05 and
  1000..1050 at 60 px draw the single line 1.0 (or 1.0 k), also with
  `--units-exponent 0`; 2.43..2.56 draws only 2.5; 100..105 keeps all
  eleven lines 0.5 apart; 0.9999993..1.0000013 draws the single line
  1.0. Over a range much shorter than its magnitude this can leave one
  line or none. Below a span of about 1e-6 of the value the rule stops
  holding: RRDtool draws either every minor line (500..500.0001,
  0.5..0.5000001, 50..50.00001, 499.99999..500.00001) or a single line
  at the bottom edge whatever its value (1.00000003..1.00000013,
  0.99999995..1.00000005, −1.0000001..−1, 4.9999999..5.0000001), while
  500..500.001, 0.5..0.500001 and −1.000001..−1 still follow the rule.
  Which of the two happens is not known (unsettled question 3).
- When the rule leaves every second minor line of a 5·10^n step, the
  label factor follows a lower spacing than twice the font size: from
  about 13.0 px instead of 14 at the default size, so 0.683071..0.683439
  and 0.1..0.10037 at 50 px label every remaining line where this rule
  gives every second one. This happens at any span where the rule
  halves such a step (0.000684854..0.0012673 at 80 px spans 46 % of its
  larger end). The threshold is 2*z* − 1 pixels instead of 2*z* for axis
  font size *z*, found exactly at sizes 7 (13.0 against 14.0) and 8 (15
  against 16); 0..1.153e6 at 150 px labels every remaining line and
  0..1.154e6 every second one, with `--rigid` limits
  (`graph_y_axis_differential`). Sizes 10 to 12 have a still lower
  threshold, not modelled.
- When exactly one labelled line lies inside the graph, the highest
  drawn line inside it is labelled too (and so major). Inside means not
  above the top edge, decided from the line's pixel row as SV-81
  describes; a labelled line up to half a pixel below the bottom edge
  (SV-116) counts, so −999..−869 labels −1000 and −900 and nothing more.
  −70..61 labels 0 and 60; −70..60 labels 0 and 40 or 0 and 60 by host
  (SV-81).
- The minor step is the mantissa times 10 to the power that gives it in
  units of 1000^*s*, rounded, times 1000^*s*, rounded; this differs from
  a single power of ten only below 1 and only moves lines at an edge
  across it (SV-81). The 5 pixel test is made on that step in units:
  *graph_height* · step / ((*hi* − *lo*) / 1000^*s*) must be at least 5,
  as one division of the scaled step, not a step of 5 pixels worth of
  value. It decides ties: over 0..1000 · 1000^−3 (a range a rounding
  error above 1e-6, which a limit of 0.000001 does not give) at 100
  px the step 5e-8 is refused, and 0..0.000908 at 50 px refuses 1e-4
  where the limit 0..0.001 accepts it.

Differential runs of these rules against RRDtool 1.11.0 on macOS over
777 random and probed ranges of 50 px and more (magnitudes 10^−16
to 10^17, spans of at least about 1/1000 of the larger end, with and
without a title) found no difference in the lines drawn or labelled;
an independent rerun added 150 random `--alt-y-grid` ranges and 150
spans of 1e-4 to 2e-3 of their value without a difference, and found
the two exceptions above (the 13 px one, now partly modelled by the
`2*size - 1` rule, also at wide spans). Graphs lower than 50 px also follow them in 79 of 80
random ranges (`svg-doc-021`, 10 px, labels 0 and 20); in the other,
−89..−75.1 at 30 px, RRDtool labels the line −75 that lies 0.2 px above
the top as well, which is not specified.

**SV-103** (bb; compat). y labels. With *m* the SI magnitude
(⌊log10(*e*) / 3⌋, a power of 1000, *e* the extent of SV-143), labels
are the value divided by 1000^*m*, written `%4.0f`, or `%4.1f` under the
decimal condition of SV-144; for *m* ≠ 0 a space and the SI prefix follow
(`' 200 m'`), a space in place of the prefix for 0 (`'   0  '`). The
prefixes of the left axis, in this grid and in that of SV-114, cover the
powers −8 to 8 of 1000: `y`, `z`, `a`, `f`, `p`, `n`, `u`, `m`, a space,
`k`, `M`, `G`, `T`, `P`, `E`, `Z`, `Y`, and any other power writes `?`
(`' 1.0 Z'` for 0..3e21, `svg-grid-148`; `' 1 ?'` for 0..3e-27,
`svg-alty-135`). This is wider than the table of format-strings.md FS-18,
which the right axis uses (SV-107).

**SV-143** (bb; compat). The extent. The SI magnitude *m* of the labels,
and *s* of the tenths rule, the minor-step scaling and the decimal
condition (SV-102, SV-103), come from the extent *e*, the larger
magnitude of the two bounds of the value range before they are rounded to
sensible values (graph.md GR-70 step 2: the data and any `-l`/`-u` limit
or `--alt-autoscale` widening, not the rounded ends), not from the range
RRDtool then draws. `ValueRange::extent` carries it. With `--rigid` the
range is the limits and the two agree. Data 0..999 draw the range 0..1000
and label `1000`, `800`, ... (*e* = 999, *m* = 0), where data 0..1000 label
`1.0 k`, `0.8 k`; 0..999000 labels `1000 k`, not `1.0 M`; 0..0.999 labels
`1000 m`; −999..500 labels `-1000` and `500`. The grid density follows,
because the tenths rule counts tenths of the unit of *m*. Under
`--base 1024` the unit is 1024^*m* with *m* = ⌊ln *e* / ln 1024⌋ and the
minor steps are 1, 2 or 5 times a power of ten of that unit (0..3000 steps
512, 0..0.4 labels ` 500 m` for 0.5/1024 steps), labels are the value over
1024^*m* with the prefix of the power *m* of 1000 steps, and the tenths
rule uses a tenth of the unit. Probed over 2000 random ranges (SV-102
probes) and pinned by `graph_y_axis_differential`.

**SV-144** (bb; compat). Decimals and `--left-axis-format`. Left labels
are `%4.1f` when (⌊max/*step*⌋ · *step* + *step*) / unit is below 10, or
when the label step (value between consecutive labels) over the unit is
below 1; otherwise `%4.0f`. The two differ from the former
(max + step) / unit only for a negative max (−600..−0.001 writes
decimals, −600..0 does not) and for narrow spans: 100..105 at 400 px
writes `105.0`, `104.8`, and 60..61 writes `61.0`, `60.9`. The right axis
keeps only the first condition (SV-109). `--left-axis-format` applies to
the automatic grid as well as to SV-112: the value divided by the unit
base^*m* (*m* as SV-103, `--units-exponent` honoured), with no prefix, so
0..5000 writes `5.00`, `4.00`, 0..0.5 writes `500.00`, and with
`--units-exponent 0` 5000 writes `5000.00`. This replaces the earlier
statement that the format applies to the alternative grid only and to the
unscaled value (SV-115).

**SV-104** (bb; compat). x labels are centred on their time: they start
⌊*w*/2⌋ left of its pixel (*w* = characters × advance).

## 8b. Right axis

In this section *s* and *k* are the two numbers of `--right-axis s:k`
(scale and shift), *lo* and *hi* the value range (`value_min`,
`value_max`), and *base* is 1000, or 1024 with `--base 1024`. Rondi's
layout already reserves the room of graph.md GR-61 for the right axis and
its label; these rules say what is drawn in it.

**SV-105** (bb; compat). Right-axis labels. `--right-axis` adds no grid
lines and changes none of the strokes of SV-24. Every labelled (major) y
line of the left axis gets a right label: a text run in the AXIS font
whose first glyph starts at x = *R* + 7, whatever the axis font size or
`--units-length` (*R* + 7 = 190 with `--font AXIS:10:`, `svg-raxis-113`),
on the baseline of the left label of the same line. It is left-aligned:
its width does not move it. It is written just before the left label of
its line (SV-20). Under `--zoom` it is placed and sized like other text
(SV-14, `svg-raxis-114`). `--y-grid none` removes the right labels with
the left ones; the third axis line and its arrow (SV-27) stay
(`svg-raxis-105`). `--right-axis-label` without `--right-axis` draws the
right vertical label (SV-111) and nothing else of the right axis
(`svg-raxis-104`).

**SV-106** (bb; compat). Right values. The right value of a line at left
value *v* is *v*·*s* + *k* in double precision (`1:-12.5` labels 0, 10
and 20 as −12.5, −2.5 and 7.5; `-1:0` writes negative values;
`svg-raxis-085` to `-087`). `--right-axis-range min:max` keeps the right
label of a line only when its right value, before the division of
SV-107, lies between *min* and *max* inclusive; an empty or `nan` side is
unbounded. The line and its left label stay (`5:15` keeps only the label
at 10, `nan:15` those at 0 and 10; `svg-raxis-102`, `-103`).

**SV-107** (bb; compat). Right label text. With the default `numeric`
formatter and no `--right-axis-format`, the text is the right value
divided by *base*^*m* (*m* from SV-108), written with C `%5.Df` (*D* from
SV-109, 0 or 1; rounding is that of C `printf` on the binary value, so
−12.5 is `-12` and 7.5 is `8`), then a space, then the prefix of *m* from
the table of format-strings.md FS-18 (`a` to `E` for the powers −6 to 6,
a space for 0, `?` for any other power, the value still divided). Unlike
the left labels (SV-103), a value of 0 keeps the prefix (`    0 k`), and
*m* = 0 ends the text with two spaces (`   10  `, seven glyphs). Longer
numbers are not cut (`1000.0  `, `-20000  `). Examples: scale 2 over
0..25 gives `    0  `, `   20  `, `   40  ` (`svg-raxis-080`); `1e-21:0`
gives `   10 ?` (`svg-raxis-088`); `1e-308:0` gives `  100 ?`, the
division by *base*^*m* not underflowing although 1/1000^103 does (probe,
no vector); `1e18:0` gives `   10 E`
(`svg-raxis-089`).

**SV-108** (bb; compat). Right magnitude. *m* is not taken from the
labels or from the ends of the range. Let *g* be the spacing of the y
grid lines of the left axis (the minor step of SV-102, or of SV-112 under
`--alt-y-grid`). Let *A* be *lo* and *B* be *hi*, each rounded toward
zero to a multiple of *g*, with the result of floating-point division
(see the 0.6..3 example), except that *A* is
*g* when 0 < *lo* < *g* and *B* is −*g* when −*g* < *hi* < 0. With
*X* = *s*·(*A* + *B*)/2 + *k*, *m* is 0 when *X* is 0 and otherwise
⌊log(|*X*|)/log(*base*)⌋. `--units-exponent` does not change it.
Examples: over 0..25 (*g* = 5) *X* is 12.5·*s*, so the prefix `k` starts
at scale 80 (`  0.8 k`, `svg-raxis-083`) and scale 0.05 gives `m`
(`  500 m`, `svg-raxis-082`); over 3..23 (*g* = 2, *A* = 2, *B* = 22)
scale 83 gives `  830  ` and over 4..23 (*A* = 4) scale 80 gives
`  0.8 k` (`svg-raxis-093`, `-094`); over 0.3..3 (*g* = 0.5, *A* = 0.5)
scale 580 gives `  0.6 k` (`svg-raxis-095`); over 0.6..3 (*g* = 0.2)
0.6/0.2 is just below 3 in floating point, so *A* is 0.4; over −25..25
*X* is 0 and scale 1000 gives `-20000  ` (`svg-raxis-096`); a shift
counts (`1:1000` writes `  1.0 k` on every line, `svg-raxis-085`); with
`--base 1024` scale 100 writes `  1.0 k` for 1000 (`svg-raxis-097`).
When *X* overflows to infinity (`1e308:1e308`) the power is converted to
an `int` as the host's C cast does (compatibility.md, double-to-integer
casts): on aarch64 and macOS it is the largest `int`, finite values
divide to `    0 ?` and an infinite one gives `  nan ?`; on x86_64 it is
the smallest, and the labels read `  inf ?` (probes on all three hosts,
no vector). This rule was fitted to bisected thresholds over about forty ranges; see
Unsettled questions.

**SV-109** (bb; compat). Right decimals. *D* is 1 when either

- the left axis meets the one-decimal condition of SV-103 for the same
  range, magnitude and `--units-exponent`, even when `--alt-y-grid`
  writes its own labels without a decimal (0..2.5 with `--alt-y-grid`
  gives `  1.0  ` beside `1`, `svg-alty-145`), or
- |label step × *s*| / *base*^*m* is below 1, where the label step is the
  value distance between consecutive labelled lines (0..25 with scale
  0.0999 gives `  1.0  `, `svg-raxis-081`; scale 0.1 gives `    1  `,
  probe without a vector),

and 0 otherwise; it is never more than 1 (`1:1000` writes `  1.0 k` for
1000, 1010 and 1020). Over 0..1000 the left axis writes `0.5 k` and the
right `500.0  ` (`svg-raxis-090`); with `-X 0` the left writes ` 500` and
the right `  500  ` (`svg-raxis-091`); over 0..5 with scale 1000 the right
writes `  2.0 k` (`svg-raxis-092`).

**SV-110** (bb; compat). Other right formats.

- `--right-axis-format f` with the `numeric` formatter writes the right
  value with *f* as is, without division or prefix (`%.1le` gives
  `1.0e+04`, `%5.2lf %%` gives `10.00 %`; `svg-raxis-100`, `-101`).
- `--right-axis-formatter timestamp` writes the right value as seconds
  since the epoch with `strftime` in the zone of `TZ`, by default with
  `%Y-%m-%d %H:%M:%S` (scale 1e8 over 0..25 gives `2001-09-09 01:46:40`
  for 10, `svg-raxis-098`), or with `--right-axis-format`.
- `--right-axis-formatter duration` writes the right value as
  milliseconds by format-strings.md FS-40 to FS-44, by default
  `%H:%02m:%02s` (`0:00:10` for 10000, `svg-raxis-099`).
- Under `--logarithmic` the right labels follow SV-123 instead (`2e+01`
  beside `1e+01` for scale 2, `svg-raxis-116`).

**SV-111** (bb; compat). Right vertical label. `--right-axis-label`
writes its text as one run in the UNIT font, rotated by
`--right-axis-label-angle`, which defaults to 90 (reading up) whatever
`--vertical-label-angle` is: with `-v left --vertical-label-angle 270`
the left label reads down and the right one still reads up
(`svg-raxis-107`), although the manual says the default follows
`--vertical-label-angle`. Its anchor is (*cx*, *cy*) with *cx* = *R* +
*r* + 10, *r* being the right-axis room of graph.md GR-61 (15 + L·*c*
with `--right-axis`, 0 without), and *cy* the centre the left vertical
label uses, ⌊(*T*+*B*)/2⌋ for the south, east and west legends. With
`--legend-position north` both vertical labels sit 17 px lower than
that (observed at graph heights 60 and 100 with one to three legend
lines; not explained; `svg-raxis-111`). With *w* = characters × *adv* and
*h* = *asc* + *desc* of the UNIT font (GR-60), the first glyph's origin
is at (−⌊*w*/2⌋, −⌊*h*/2⌋ + *asc*) in text coordinates (*u* along the
text, *v* downward across it) relative to the anchor, each further glyph
*adv* further along *u*, and a text point (*u*, *v*) is drawn at
(*cx* + *u*·cos θ + *v*·sin θ, *cy* − *u*·sin θ + *v*·cos θ) for the
angle θ. At the default sizes `right` over a 120×60 graph is drawn at
x 236 from y 62 up to 34 (90°), at x 228 from y 28 down to 56 (270°),
from x 215 to 243 at y 49 (0°) and from (222.809425, 59.848487) at 45°;
positions at angles other than multiples of 90° are written with six
decimals, not rounded to 1/256 (`svg-raxis-080`, `-106` to `-112`). The
run uses the font number of the UNIT font at its orientation (SV-41): a
left label at 90° and a right one at 270° use two fonts
(`svg-raxis-106`).

## 8c. Alternative y grid

`--alt-y-grid` (`-Y`) replaces the automatic linear grid of SV-102 and
the labels of SV-103; it changes neither the value range (graph.md GR-73)
nor the layout. *lo*, *hi* and *base* are as in section 8b.

**SV-112** (bb; compat). Steps. Let *m* be the label magnitude of SV-114
and *u* = *base*^*m*. Let *Rs* = (*hi* − *lo*)/*u*, *e* = ⌊log10 *Rs*⌋,
*d* = 10^*e* and *q* = *Rs*/*d* (1 ≤ *q* < 10). The minor step (every
line) and the major step (every labelled line) are, in units of *d*·*u*:

| *q* | range *hi* − *lo* below 100 | range 100 or more |
|---|---|---|
| up to 1.5 | 0.2 and 1 | 0.1 and 0.2 |
| above 1.5, up to 5 | 0.2 and 1 | 0.2 and 1 |
| above 5, up to 8 | 1 and 2 | 1 and 1 |
| above 8 | 1 and 2 | 1 and 2 |

The column depends on the unscaled range, not on *Rs*, so neither
`--units-exponent` nor the SI magnitude changes it; where between 80 and
100 it switches could not be found, since both columns agree for *q*
above 8. The boundaries 1.5, 5 and 8 are inclusive as probed (150 and
150.1, 5 and 5.001, 500 and 500.1, 800 and 800.1). The steps depend
neither on the graph height nor on the fonts (`svg-alty-118` and `-119`
draw 0..7 at 60 and 200 px alike). Examples: 0..1 has lines every 0.2 and
labels at 0 and 1; 0..7 lines every 1 and labels every 2; 0..13 lines
every 2 and labels every 10; 0..60 lines every 10 and labels every 20;
0..150 lines every 10 and labels every 20; 0..600 a labelled line every
100; 0..1000 lines every 100 and labels every 200; 0.5..0.6, whose range
is just below 0.1 in floating point, lines every 0.01 and labels every
0.02 (`svg-alty-117` to `-125`, `-129`).

**SV-113** (bb; platform-specific). Lines. Lines are at the multiples of
the minor step and labelled (major) lines at the multiples of the major
step, drawn from the bottom up as SV-24 says, each label just before its
line; a line is drawn when it lies in the range or within half a pixel of
it (SV-116). When only one major line lies inside the graph, the highest
line inside it is drawn and labelled as a major line too. Inside means
not above the top edge *T* by the pixel row of SV-81, so a line up to
half a pixel below the bottom edge counts: under `-Y` 0.01..1.61 at
60 px, 0 lies 0.375 px below the bottom and the labels are 0 and 1, not
also 1.6. −5..5
labels 0 and 4, 3..13 labels 10 and 12 (`svg-alty-130`, `-131`). Whether
a line counts as within the range differs by host, as if decided by
floating-point rounding: on `linux-aarch64` and `macos` the top line of
0..0.001 counts as outside, so 0.0008 becomes a labelled line (` 1 m`)
besides 0 and 0.001, while `linux-x86_64` labels only 0 and 0.001
(`svg-alty-144`), as the pixel row of SV-81 gives, the same test as the
automatic grid's (SV-102).

**SV-114** (bb; compat). Labels. *m* is the SI magnitude of SV-103,
⌊log(max(|*lo*|, |*hi*|))/log(*base*)⌋, or `--units-exponent`/3 when
given. The text is the line's value divided by *u* = *base*^*m*, written
`%W.Df` with

- *D* = max(0, −⌊log10(major step/*u*)⌋), the decimals of the major
  step;
- *W* = *I* + *D* + 1, with *I* = max(1, ⌈log10(max(|*lo*|, |*hi*|)/*u*)⌉),

followed, when *m* ≠ 0, by a space and the prefix of *m* (the table of
SV-103, `y` to `Y`, `?` beyond), with a space instead of the prefix for a
value of exactly 0; when *m* = 0 nothing follows. Labels are placed as the
y labels of SV-25. Examples: 0..1 gives ` 0`, ` 1`; 0..13 gives `  0`,
` 10`; 0..150 gives `   0` to ` 140`; 0..1000 gives `0.0  ` and `0.2 k`;
0..6000 gives ` 0  ` and ` 1 k`; 69.998..70.001 gives `69.998` to
`70.001`; 1000..1001.2 gives `1.000 k`; 1e9..1.1e9 gives `1.00 G`;
−150..0 gives `-140` and ` -80`; −0.5..0.25 gives `-400 m`, `   0  ` and
` 200 m`; 0..3e21 gives ` 1 Z` (`svg-alty-117` to `-128`, `-132` to
`-135`).

**SV-115** (bb; compat). Interactions.

- `--units-exponent` sets *m*: 0..60 with `-X 3` gives `0.00  ` and
  `0.02 k`, 0..6 with `-X -3` gives ` 2000 m` (`svg-alty-138`, `-139`).
- With `--base 1024` the steps are in units of 1024^*m*: 0..1024 has lines
  every 102.4 and labels `0.2 k` every 204.8, 0..1e6 lines every 102400
  and labels ` 200 k` every 204800 (`svg-alty-136`, `-137`).
- `--left-axis-format` writes the value divided by the unit of *m* with
  the given format on the same lines (`10.00`, `svg-alty-141`), as it does
  on the automatic grid (SV-144).
- With `--y-grid step:factor` the lines follow `--y-grid` (every *step*,
  major every *step*·*factor*) and no left y label is drawn at all; the
  label room stays (`svg-alty-140`). `--right-axis` still labels the major
  lines (`-l 0 -u 25 -r -Y --y-grid 5:2 --right-axis 2:0` writes
  `    0  `, `   20  `, `   40  `; probe, no vector).
- `--logarithmic` ignores `--alt-y-grid` (SV-122).
- `--right-axis` labels the same major lines (SV-105), with the minor step
  of SV-112 in SV-108 (`svg-raxis-115`).

**SV-116** (bb; compat). Lines just outside the graph. In both the
automatic grid (SV-102) and that of SV-112, a y line whose unrounded
position *B* − (*v* − *lo*)·`graph_height`/(*hi* − *lo*) lies at most half a
pixel outside the graph area, between *T* − 0.5 and *B* + 0.5, is drawn,
and labelled when it is major. Over 0..9.92 at 60 px the line 10 lies
0.484 px above *T*; it is drawn at y 14.515625 and labelled `  10`
(`svg-grid-146`), while over 0..9.91 (0.545 px) it is not
(`svg-grid-147`); bisection put the limit at 0.5 px within 0.0006 px, so
which side exactly 0.5 falls on is not known. Under `--alt-y-grid` 0..9.95
labels `10` at the top and 1.03..7 draws the line 1 just below *B*
(`svg-alty-142`, `-143`). The host-dependent extra labels of SV-81 come
from a line at the top edge itself, not from this half-pixel limit.

**SV-117** (bb; compat). Label length. Every y label, left or right, with
any formatter, is cut to its first 29 characters, whatever width or
precision `--left-axis-format` or `--right-axis-format` asks for; a
multibyte UTF-8 character counts once and is kept whole. `%28.1lf` draws
28 glyphs; `%30.1lf`, `%-999999999.1lf` and `ab%.40lf` draw 29. Thirteen
`é` before `%.1lf` (16 or 17 characters, 29 or 30 bytes) are drawn in
full, while 27 `é` or 40 `€` before it draw 29 glyphs; the same holds for
`-Y --left-axis-format`, for the `timestamp` formatter
(`aééééééééééééééé%Y` draws its 20 characters, a two-copy
`%Y-%m-%d %H:%M:%S` 29) and for `duration` (27 `é` before `%H` draw 28).
These were probed on linux-aarch64, linux-x86_64 and macOS, in `LC_ALL=C`
and a UTF-8 locale alike; no vector. The run is then placed as SV-25 and
SV-105 say. A label that the cut leaves blank, such as the first 29
characters of `%999999999.1lf`, draws no glyph in RRDtool, and left
glyphs that start left of the image are not drawn either; Rondi still
writes those glyphs (not specified further).

**SV-118** (bb; compat). A vertical label turned by an angle that is NaN
or infinite (`--vertical-label-angle nan`, `--right-axis-label-angle
inf`) stops the drawing at that label: the document holds what was drawn
before it (the y grid, and the left vertical label when only the right
angle is bad) and ends with `</svg>` as usual, and nothing after it is
drawn (the right vertical label, title, tag, watermark, legend, axis and
rules). Standard error has
`OOPS: Cairo has issues it can't even die: invalid matrix (not invertible)`,
standard output and `graphv` keys are as usual, a named file holds the
cut document, and the exit status is 0. A non-finite angle with no label
or an empty one changes nothing. The cut documents are the same on
linux-aarch64, linux-x86_64 and macOS apart from glyph outlines (probes,
no vector).
RRDtool also stops this way for some huge finite angles (2e307, 5e307
and 1e308, either sign, on macOS; not 1e307); where the limit lies and
why was not settled, and Rondi draws those labels.

## 8d. Logarithmic y grid

`--logarithmic` (`-o`) replaces the automatic linear grid of SV-102 and
the labels of SV-103. In this section *lo* and *hi* are the value range
(`value_min`, `value_max`, graph.md GR-72), *h* is `graph_height` and
*p* = *h* / (log10 *hi* − log10 *lo*) is the number of pixels per
decade. A *decade line* is a value 10^*e* for an integer *e*; a
*mantissa line* is *m*·10^*e* for a digit *m* from 1 to 9. All the
`svg-log-*` vectors are identical on the three hosts.

**SV-119** (bb; compat). Rows. The grid is the first row of this table
whose condition holds:

| Row | Condition | Major (labelled) lines | Minor lines |
|---|---|---|---|
| A | *p*·log10(10/9) ≥ 16, so *p* ≥ 349.67 | *m* = 1 to 9 | none |
| B | *p*·log10(10/8) ≥ 16, so *p* ≥ 165.10 | *m* = 1, 2, 4, 6, 8 | *m* = 3, 5, 7, 9 |
| C | *p*·log10(10/7) ≥ 16, so *p* ≥ 103.29 | *m* = 1, 2, 5, 7 | *m* = 3, 4, 6, 8, 9 |
| D | *p*·log10 2 ≥ 16, so *p* ≥ 53.1508 | *m* = 1, 5 | *m* = 2, 3, 4, 6, 7, 8, 9 |
| E | *p* ≥ 24 | *m* = 1 (every decade) | *m* = 2 to 9 |
| F | otherwise | every *S*-th decade line (SV-120) | every (*S*/3)-th decade line between them |

In rows A to E the lines are the mantissa lines of every decade with the
listed digits. Each of rows A to D thus needs 16 pixels between its largest
major digit and the next power of ten. In row F, *S* is the smallest
multiple of 3 with *S*·*p* ≥ 24: 3 for 8 ≤ *p* < 24, 6 for 4 ≤ *p* < 8,
9 from 24/9, 12 from 2, 15 from 1.6, 18 from 24/18, and so on. The
boundaries were bisected over the pixels per decade: D at 53.1509 and E
at 53.1507, C at 103.3 and D at 103.28, B at 165.11 and C at 165.09, A
at 349.67 and B at 348, E at 24 and *S* = 3 at 23.99, and *S* = 3 at 8
and 6 at 7.99; the other probes (*p* = 4 and 3.99, 2.67 and 2.66, 2 and
1.99, 1.34 and 1.33, 1 and 0.99, 0.5 and 0.49) agree with the rule for
*S*. Which side an exact boundary falls on is not known. The row depends on nothing but
*p*: neither the axis font (`--font AXIS:12:` draws the same lines,
probe) nor `--base` changes it. Examples at 60 px unless given: 1..10^6
is row F with *S* = 3 (*p* = 10, `svg-log-149`), 1..10^12 *S* = 6
(`-150`), 1..10^30 *S* = 12 (`-151`); 1..10^6 is F at 143 px
(*p* = 23.83, `-153`), E at 150 px (`-152`) and D at 400 px (`-154`);
1..316 at 300 px is C (`-155`), 1..10 at 200 px B (`-156`) and 0.8..1.6
at 200 px A (majors 0.8, 0.9 and 1, `-157`).

**SV-120** (bb; compat). Which lines. In row F let *c* = ⌈log10 *lo*⌉
and *r* the remainder of *c* divided by *S* with the sign of *c* (so −8
leaves −2 for *S* = 3). The major lines are the decade lines 10^(*M* +
*kS*) for every integer *k*, with *M* = *c* + |*r*|, and the minor lines
the decade lines *S*/3 and 2*S*/3 decades above each major line. Above 1
the majors therefore depend on *lo* and are not multiples of *S*:
100..10^8 has majors 10^4 and 10^7 (`svg-log-163`), 3..3·10^6 has 10^2
and 10^5 (`-164`), 1e-8..1e-2 has 1e-6 and 1e-3 (`-165`) and 10..10^13
(*S* = 6) has 10^2 and 10^8 (`-166`).

A line of value *v* is drawn when *v* ≥ *lo* and its position
*y* = *B* − (log10 *v* − log10 *lo*)·*p* lies at least half a pixel
below the top, *y* ≥ *T* + 0.5 (bisected to 0.01 px); *y* is rounded as
SV-12 says. Unlike the linear grids (SV-116), no line outside the graph
area is drawn, a line exactly at *lo* is, and a line less than half a
pixel below *T* is not: over 1..10^6 at 60 px the line 10^6 on *T* is not
drawn (`svg-log-149`), over 1..1.1·10^6 it is not (0.41 px below *T*,
`-167`) and over 1..1.2·10^6 it is (0.78 px, `-168`); 2.0001..1000 does
not draw the minor line 2, just below *lo* (`-169`),
and 1..2070 at 120 px draws the minor line 2000, 0.54 px below *T*
(`-170`). Sub-decade ranges draw the lines of their row that fall
inside, and a range that holds none draws no y line or label at all:
2..9 (row D) the
major 5 and the minors 2, 3, 4, 6, 7 and 8, 3..7 the major 5 and the
minors 3, 4 and 6, 1.1..1.9 (row B) nothing, 7..13 (row B) the majors 8 and 10
and the minors 7 and 9, 0.03..0.07 the major 0.05 and the minors 0.03, 0.04 and 0.06
(`svg-log-158` to `-162`). An autoscaled range (graph.md GR-72) follows the same rules
(`-190`).

Extreme ranges follow from two comparisons made in single precision.
First, the range itself: a lower and upper end that lie within four
single-precision steps of each other count as equal (graph.md GR-70
step 2, also under `--logarithmic`, GR-72), so the upper end grows by
1 %, or becomes 1 when it lies within four steps of zero. Two ends
beyond about 3.4·10^38 are the same single infinity: 1e100..1e106 is
drawn as 1e100..1.01e106, so every line and data value lies a little
lower than the requested range puts it: at 600 px the value 1e103 is at
y 315.214844, not 315, and the lines of `svg-log-175` are 2/256 to
9/256 px lower (probes). Two ends below about 7·10^−46
are both 0: 1e-60..1e-50 becomes 1e-60..1, which explains the
"unrelated positions" of ranges near 10^−300 (probes). Second, the
walk: it ends at a major line that lies within four single-precision
steps of the last major line drawn, as at the first major line above
the range, so the minor lines below that major line are drawn and
nothing after it. Every power of ten from about 3.4·10^38 is the same
single, so at most one major line follows the first one drawn there:
1..10^60 at 600 px (*S* = 3) draws the majors up to 10^39 and the
minors 10^40 and 10^41 (`svg-log-191`); 10^40..10^46 at 600 px (row D)
draws 10^40 and the minors 2, 3 and 4·10^40; 2e-45..2e-39 at 600 px
draws the major 5e-45 (four steps) and every minor up to 9e-45, because
1e-44 (seven steps) repeats it; 1e-45..1e-39 stops at 5e-45, three
steps from 1e-45 (probes). A major line below *lo*, which is not drawn,
does not count as drawn. The data placement of SV-124 uses the same
range, and the far-value limit of SV-126 applies.

One part stays open: for lower ends from about 10^33 the decades that
carry the major lines of row F do not follow *M* above. Over
10^*k*..10^(*k*+6) at 60 px, *M* is what the rule gives for *c* = *k* + 1
instead of *k* for *k* = 33, 34, 37, 39, 45, 49, 57, 58, 59, 64 to 68, 70
to 92 and 94 to 129 (probes up to 129), and for *c* = *k* otherwise,
including *k* = 69 and 93; the line 10^*k* itself is not drawn in the
first group. No expression of 10^*k* (pow, repeated products, exp,
single rounding) or of log10 *lo* separates the two groups, and the upper
end does not change them (10^20..10^44 keeps *M* = 22). `svg-log-175`
(*k* = 100, major 10^103) pins one case and stays pending.

**SV-121** (bb; compat). Order and labels. The lines are written in
increasing value, major by major: for each major line in turn, the
major line when it is drawn, then its labels, then the drawn minor lines
between the previous major line and this one, in increasing value. The
walk goes on to the first major line above the range, which is not
drawn, so that the minor lines below it are. Over 1..10^6 at 60 px the
order is the major 1 and its label, the major 1000 and its label, then
the minors 10, 100, 10^4 and 10^5 (`svg-log-149`); in row D it is 1, 5,
2, 3, 4, 10, 6, 7, 8, 9, 50, … (`-154`). Each label is written just
after its line, not before it as on the linear grids (SV-20); the right
label comes before the left one (SV-123). Every drawn major line is
labelled and no minor line is. The strokes are those of SV-24.

The left label is the line's value written with C's `%.0e` (`1e+00`,
`5e-02`, `1e+103`). With `--units=si` it is instead the value divided by
1000^*n*, *n* = ⌊log10(*v*)/3⌋, written `%3.0f`, then a space and the
prefix of *n* from the table of SV-103, a space for *n* = 0 and `?`
beyond `y` and `Y`, the value still divided: `  1  `, `  5  `, ` 10  `,
`  1 k`, `100 k`, `  1 Y` for 10^24, `  1 ?` for 10^27 and 10^−30
(`svg-log-171` to `-174`), and `500 m` for 0.5 (probe, no vector). Labels are placed as the y labels of
SV-25, so `1e+103` starts 6 px left of `1e+00`.

**SV-122** (bb; compat). Options. Under `--logarithmic`,
`--alt-y-grid` (SV-115), `--units-exponent`, `--no-minor`, `--y-grid
step:factor`, `--base 1024` and `--left-axis-format` change neither the
lines nor the labels (`svg-log-176` to `-179`; with `--base 1024
--units=si` 1000 is still `  1 k`). `--y-grid none` removes every line
and label, and the label room with them (`-180`).

**SV-123** (bb; compat). Right axis. Under `--logarithmic` every drawn
major line gets a right label at *R* + 7 on the baseline of its left
label (SV-105), written just before the left label. Its value is *r* =
*v*·*s* + *k* (SV-106) and its text, each label taking its own
magnitude (SV-108 does not apply):

- with `--right-axis-format f`: *r* written with *f* as SV-110 says,
  also with `--units=si` (`%.2lf` gives `1.00` and `1000.00`,
  `svg-log-188`);
- otherwise without `--units=si`: *r* written `%.0e` (`2e+00` and
  `2e+03` for scale 2, `4e+00` and `-1e+03` for `-1:5`; `-181`, `-182`);
- otherwise: *r* divided by 1000^*n*, *n* = ⌊log10 |*r*| / 3⌋ (0 when
  *r* is 0), written `%4.0f`, then a space and the prefix of *n* from the
  table of SV-107 (`a` to `E` for −6 to 6, a space for 0, `?` for any
  other power), not the longer table of the left labels (`   1 k` and
  `   1 M` for scale 1000, `   0  ` and ` 999  ` for
  `1:-1`, `1000 m` and `1000  ` for scale 0.9999, `  -2  ` and `  -2 k`
  for scale −2.5, `   1 ?` for scale 10^30; `-183` to `-187`). Over
  1e-24..1e-15 the right labels of 1e-22 and 1e-21 are ` 100 ?` and
  `   1 ?` beside the left `100 y` and `  1 z`, over 1e18..1e26 that of
  1e21 is `   1 ?` beside `  1 Z`, and with scale −1 over 1e-20..1e-3
  that of 1e-19 is `-100 ?` (`svg-log-212` to `-214`).

`--right-axis-formatter timestamp` and `duration` and
`--right-axis-range` are ignored: the labels are written as above
(`svg-log-189`).

SV-119 to SV-121 reproduce the lines, their positions, their order and
the left labels of 139 of 140 random ranges between 10^−30 and 10^49 at
30 to 400 px, with and without `--units=si` (probes on macOS); the
exception reaches past 10^41 (SV-120).

## 8e. Logarithmic data and gradient outlines

**SV-124** (bb; compat). Data under `--logarithmic`. A value *v* is
placed at *B* − (log10 *v* − log10 *lo*)·*p* (SV-119), and every value
below *lo*, whether positive, zero or negative, at *B* itself, not below
it as on a linear scale. A `LINE` therefore runs along *B* through such
values without a break (only unknown values break it), and the base of
an `AREA`, the value 0, is *B*; columns whose value and base both lie on
*B* are left out as SV-33 says (`svg-logd-192` to `-194`: `y` over
1..250, `x` over 3..25, and a `CDEF` of zeros). Stacked elements add the
values first and place the sum the same way (`-195`). Values above *hi*
lie above *T* and are clipped (SV-13, `-196`), and values beyond
*lo* + 10·(*hi* − *lo*) lie at the position of that value (SV-126). An `HRULE` at 0 or below
*lo* draws no stroke, one inside the range is at its logarithmic
position (`-195`). Gradient areas are cut from the resulting outline
(SV-125, `-197`).

**SV-125** (bb; compat). Gradient quads. An `AREA` with a second color
whose first color is fully transparent (`AREA:v#00ff0000#ff0000ff`) is not
drawn: no quad and no gradient is written, where an alpha of 1 writes them
all. Otherwise it is drawn from the outline that the same `AREA` without the second color
would have (SV-33, with the column in front of the graph and the slopes of
SV-32 under `--slope-mode` and the placement of SV-124 under
`--logarithmic`), taken before the points are left out (SV-32). Let one
closed subpath of that outline be the points *P*0, *P*1, …, *P*n−1, where
a point that is exactly the point before it counts once and trailing
points that return to *P*0 as written (SV-12) are not counted (points on
the straight line back to *P*0 stay), and let *ref* be the y of *P*1, the
first point after the start. The segments (*P*2, *P*3), …, (*P*n−2,
*P*n−1) and then (*P*n−1, *P*0′), where *P*0′ is *P*0 moved one pixel
right, are taken in this order. Each segment from (*xa*, *ya*) to (*xb*,
*yb*) with *xa* ≠ *xb* and *yb* not written (SV-12) as *ref* is written
as the fill

```
M xa ref L xa yb L xb yb L xb ref Z M xa ref
```

with its own gradient (SV-34) from x1 = *xa* to x2 = *xb*. With *c* =
(*ya* + *yb*)/2 computed from the value positions before the rounding of
SV-12, the gradient's y1 and y2 are *c* + *g* and *c* for *g* > 0, *ref*
and *c* for *g* = 0, and *ref* and *ref* + *g* for *g* < 0. The ends are
written as computed, without the zoom, and under `--zoom` *z* every
gradient carries `gradientTransform="matrix(z, 0, 0, z, 0, 0)"` (with *z*
as SV-10 writes numbers); without `--zoom` it carries none. Each quad is
an element of its own for the clip rule of SV-13: its own ink box decides
whether it is written as is, not written (a quad wholly outside the clip
rectangle, `svg-grad-207`, `-208`) or clipped, and consecutive quads that
need the same clip rectangle share one clip group as SV-13 says.

The segment (*P*1, *P*2) makes no quad. It runs along *ref* for values
over a base at the bottom and for every run without a column in front of
the graph, so only a run that starts with a slope from that column is
affected: below the base, under `--slope-mode`, the slope from the
column in front of the graph to the first column is not a quad (`AREA` of
negated values, `--slope-mode`, 10 columns of values alternating between
two heights: the first quad lies at x = 53 to 54, where the slope from 51
to 52 would have made one at 51 to 52; the test
`graph_gradient_area_differential` covers such areas over its own
fixture).

Consequences:

- For positive values over a base at the graph bottom, *ref* is *B* and
  the quads are the steps from right to left of SV-34.
- Under `--slope-mode` each step and each one-pixel slope between two
  steps is a quad; a slope's quad is as high as the slope's second point
  in outline order and its gradient is anchored at the mean of both
  ends: the slope from (89, 58.199219) to (88, 59.800781) is
  `M 89 75 L 89 59.800781 L 88 59.800781 L 88 75` with y2 = 59
  (`svg-area-046`, `svg-grad-203`; more slopes in `svg-grad-199`, `-202`
  and `-211`).
- With values below the base the outline runs along the lower edge
  first (SV-33), so those quads come first, from left to right and
  hanging down from *ref*, then the quads of the upper edge from right to
  left (`svg-grad-198`).
- *ref* is the lower point of the run's first column, not the base: a
  run that starts with a value below the base hangs all its quads from
  that value (y 49 for a base at 45 in the second run of `svg-grad-198`),
  including quads for the base line itself.
- For `STACK` the lower edge is the previous element's values, so its
  steps get quads too, all hanging from the stack's lower point in the
  first column (`svg-grad-204` to `-206`).
- A range whose base lies above the graph (−300..−50) or below it
  (50..300) cuts the same way; in the second case only the quads that
  reach into the clip rectangle are written (`svg-grad-207` to `-209`).
- Equal neighbouring values make one segment, as in the plain outline
  (`svg-grad-210`).

This model reproduces every gradient quad and gradient vector of 45
probe graphs (all values, negative values, `STACK` of areas and lines,
`--logarithmic`, ranges above and below the base, *g* of 50, 30, 0, −10
and −20, with and without `--slope-mode`), compared against the plain
`AREA` of the same graph.

**SV-126** (bb; compat). Far data values. Before a `LINE` or `AREA`
value (a `STACK` sum, and the base an `AREA` stands on) is placed, it is
limited to *lo* − 9·(*hi* − *lo*) .. *hi* + 9·(*hi* − *lo*), with *lo*
and *hi* the ends of the drawn range. On a linear scale a far value
therefore lies nine graph heights above *T* or below *B*: over 0..1 at
100 px, 11 and 1e300 are at y −885 and −1e300 at 1015. Under
`--logarithmic` the upper limit *lo* + 10·(*hi* − *lo*) is placed by
SV-124, so every larger value shares one height: over 0.8..1.6 at 200 px
the values 9.33 to 19.33 lie at −476.886719, the position of 8.8
(`svg-log-157`), and over 1.1..1.9 at 60 px at −156.960938, that of 9.1
(`-160`); the height scales with the graph height and depends only on
*hi*/*lo*, and the lower limit is hidden by the bottom edge of SV-124.
The gradient ends of SV-125 use the limited positions before rounding
(y1 −180.943162 over 0.5..1 at 100 px under `--logarithmic`, y1 −835 and
y2 −885 over 0..1). The upper limit is applied first and the lower one
after it, so on a range that stays inverted (GR-70 step 2: `-l 1 -u -5
-r` gives −4.95..−5, whose lower limit lies above its upper one) every
value, −5.2, −4.97, −4.9 or 10, is at y 1015 at 100 px (probes). Unknown
values are not limited; `HRULE` and `TICK` are not data values here.
Probes: `LINE`, `AREA`, `STACK`, gradients, `--slope-mode` and
`--logarithmic` with values of ±1e300 over 0..1, −1..1, −3..2 (also
autoscaled), 1..3, 0.001..0.002 and 1e-10..1e-9. Infinite values are a
separate case (SV-135).

**SV-135** (bb; compat). Infinite data values. A `LINE`, `AREA` or `STACK`
value of positive infinity (`INF`) is placed on the top edge *T* and one
of negative infinity (`NEGINF`) on the bottom edge *B*, on a linear and
on a logarithmic scale, whatever the range, also one that stays inverted
(SV-126), and without changing the automatic range (GR-70). Such a
value is known: a line runs through it (over 0..25 at 60 px,
`CDEF:i=x,10,GT,INF,x,IF LINE1:i` ends `L 106 52.601562 L 106 15 L 166
15`), an area fills to it, and a `TICK` is drawn for it. A `STACK` sum
follows the arithmetic of infinities: a finite value on an infinite one,
or an infinite one on a finite one, is that infinity, and `INF` on
`NEGINF` (or the reverse) is unknown. An area whose value lies on its
base is left out as in SV-33, so a plain `AREA` of `NEGINF` over a range
from 0 draws nothing, an `AREA` standing on `INF` draws nothing, and an
`AREA` of `NEGINF` stacked on a finite area fills from that area's edge
down to *B*. Probes: 34 graphs of `INF` and `NEGINF`, constant and in
part of the columns, as `LINE`, `AREA`, `TICK` and `STACK` in both
orders, with `--slope-mode`, gradients, `--logarithmic`, an automatic
range and `-l 5 -u 1 -r`.

**SV-136** (bb; compat; script sizes platform-specific). Layout of
marked-up text. Under `--pango-markup` every tag, opening or closing,
ends a run, and each run is its own text group (SV-40) even when its
font and colour are those of its neighbours: the legend `a<u>b</u>c`
draws `  a`, `b` and `c` as three groups. A run is as wide as its
advances in its own face and size, and the runs follow each other
without gaps; a tab ends a run and moves to the next tab stop
(GR-64).

A run has a size and a rise, the distance of its baseline above the
line's. `<big>`, `<small>`, `size` and `font` set the size as SV-133
says; `rise="N"` sets the rise to N/1024 px, replacing the rise of an
enclosing span. `<sub>` and `<sup>` change both, by figures taken once
per tag, for the first text inside it:

- With a run before that text on the line, the figures are those of
  that run's face (the `OS/2` subscript and superscript sizes and
  offsets): the size is multiplied by the script's em height over the
  face's em (1433/2048 in DejaVu Sans Mono and Menlo) and cut to a whole
  number of 1/1024 points, and the baseline moves down (`<sub>`) or up
  (`<sup>`) by the script's offset over the em (286/2048 and 983/2048)
  times the em of that run in pixels, itself rounded to 1/1024 px, the
  product rounded to 1/1024 px. A legend item always starts with a run,
  its two leading spaces.
- With no run before it, the size is divided by 1.2 and the baseline
  moves by 5000/1024 px.
- On macOS the outermost script tag of a run multiplies the size by a
  further 100/96; tags inside it do not, and on Linux none does.
- Offsets add up with those of enclosing script tags and with the rise.
- Every size a tag computes (`<big>`, `<small>`, the size names and the
  scripts) is cut to a whole number of 1/1024 points, so `<small>` and
  a script with no run before it share a font on Linux.

At 8 points `x<sub>x</sub>` therefore draws the subscript 1589/1024 px
below the baseline and `x<sup>x</sup>` the superscript 5461/1024 px
above it.

A text's line reaches from *A* above its baseline to *D* below it:
with *a* and *d* a run's ascent and descent, each rounded up (GR-60),
and *r* its rise, *A* is the largest *a* + *r* and *D* the largest
*d* − *r* over all runs, drawn or not, and not less than 0. The line is
⌈*A* + *D*⌉ px tall. Its bottom is where the item's bottom would be
without markup, so the baseline is at bottom − ⌈*A* + *D*⌉ + *A* and a
run is drawn at that less its rise; `graphv` reports the item's box with
the top at bottom − ⌈*A* + *D*⌉ and the width of all runs. The image
size and the positions of the other items do not change. These
positions are written as computed, not rounded to 1/256 px (SV-12):
`  x<sup>x</sup>` over a bottom of 108 draws `x` at 104.333008 and the
superscript at 99.

A run of nothing but spaces is not drawn, except one of two or more
spaces whose *y* in the image is not a whole pixel: the two leading
spaces of `<sup>x</sup>` are drawn (at 104.333008) and those of
`<b>x</b>` are not. In a title, whose baseline is fractional (SV-25),
such a run is drawn; in a label turned by 90 or 270 degrees, whose
glyphs have whole *y*, it is not.

The title, the watermark and the two vertical labels are marked up the
same way, each from its own font (TITLE, WATERMARK, UNIT). The title's
line hangs from its top, 1.3 times the title size below the image's top
and rounded to 1/256 px, so its baseline is at that top plus *A*, and it
is centred by the width of its runs: over a 201 px image
`-t 'x<sup>y</sup>'` draws `x` at (94, 26.699219) and the superscript at
(102, 20.699219). The watermark's line stands on the watermark's
bottom, 6 px above the image's, like a legend item. A vertical label
is centred along its direction by the width of its runs: the line
starts half that width, rounded down, before the centre. Across its
direction the line's top is half of ⌈*A* + *D*⌉, rounded down, from the
centre and the baseline *A* below that top; rises point across the
turned text.

Probes (RRDtool 1.11.0; Pango 1.59.0 on macOS, 1.56.3 on Linux): 94
legends and comments on macOS, 26 on Linux aarch64, legend widths at
19 sizes from 5 to 20 points for nine nestings on both, and 150 titles,
watermarks and vertical labels on macOS (15 markups in ten settings,
with other fonts, angles of 90, 180, 270 and 45 degrees and `--zoom 2`). The cause of
the rule for runs of spaces is not known.

**SV-137** (bb; compat; line placement platform-specific). Colours,
opacity and lines in markup (`--pango-markup`).

*Colours.* `foreground`, `fgcolor`, `color`, `underline_color` and
`strikethrough_color` take `#` followed by three or four channels of
one, two or four hexadecimal digits each (`#f00`, `#ff0000`,
`#ffff00000000`; the fourth channel is the opacity), or a colour name.
Names are matched without regard to letter case or spaces (`Light Blue`,
`lightblue`, `R E D`); no other character is skipped. The names are the
X11 names, with the CSS values where the two lists disagree (`green` is
0, 128, 0; `gray` and `grey` 128, 128, 128; `maroon` 128, 0, 0;
`purple` 128, 0, 128), the CSS names X11 lacks (`aqua`, `crimson`,
`fuchsia`, `indigo`, `lime`, `olive`, `rebeccapurple`, `silver`, `teal`)
and `gray`*N* or `grey`*N* for *N* from 0 to 100, each channel
⌊2.55 *N* + 0.5⌋ (`grey50` is 127). `transparent`, `web green`,
`x11 gray`, `gray101` and `none` are not names. A value that is neither
form makes the markup one that does not parse (SV-133).

*Opacity.* A run without a markup colour or opacity has the colour and
opacity of its text (`--color FONT`, the watermark's). A markup colour is
opaque, whatever the text's opacity, unless it has a fourth channel:
under `--color FONT#00000080`, `foreground="red"` is written with
`fill-opacity="1"` and `foreground="#0f08"` with `0.533333`.
`alpha` or `fgalpha` sets the opacity alone: a whole number from 1 to
65535 of that many 65535ths, or a percentage, cut to whole 65535ths
(`50%` is 32767/65535, written `0.499992`; `32768` is `0.500008`).
Not probed: an opacity set outside a tag that names a colour without one
(Rondi keeps the outer opacity), an opacity channel in `underline_color`
or `strikethrough_color` (Rondi ignores it), a signed number (Rondi
takes none) and leading zeros in a gray's number (Rondi accepts them).

*Lines.* `<u>` and `underline="single"` put a line under a run,
`underline="double"` two, and `<s>` and `strikethrough="true"` one
through it; `underline="none"` and `strikethrough="false"` take them
away, the innermost tag deciding. Each line is a filled rectangle
(`<path fill-rule="nonzero" fill=... d="M x0 y0 L x1 y0 L x1 y1 L x0 y1 Z
M x0 y0 "/>`) in the run's colour and opacity, or in `underline_color` or
`strikethrough_color`. It reaches from the start of the run to its end,
over spaces and over tabs inside the same tag, also under a run of
spaces that is itself not drawn (SV-136). It moves with the run's
baseline (`rise`, `<sub>`, `<sup>`) and is turned with the text.

A line is held back while the next runs carry the same line at the same
height, thickness and colour, and grows over them: `<u>a<i>b</i></u>`
draws one rectangle. It is written

- after the glyphs of the first run that does not continue it
  (`a<u>b</u>c<u>d</u>e` writes `a`, `b`, `c`, the line under `b`, `d`,
  `e`, the line under `d`);
- before the glyphs of a run whose colour, opacity, underline colour or
  strike-through colour differs from the run before it
  (`<span foreground="#f00"><u>ab</u></span>cd` writes the red line
  before `cd`);
- at the end of the text.

An underline that is held back is written before a strike-through line,
and the lower rectangle of a double underline before the upper; the
lower one is two thicknesses below the upper.

On macOS (Pango 1.59.0), with *e* the face's em at the run's size in the
output (`--zoom` included) rounded to a whole 1/1024 px: the underline's
top is ⌊*p*·*e*⌋ below the baseline and its thickness ⌊*t*·*e*⌋, *p* and
*t* being the `post` table's underline position and thickness in ems
(130/2048 and 90/2048 in Menlo: 722 and 500 units, `0.703125` to
`1.195312` below the baseline, at 8 points; the thickness is 874 units
at 14 points, where *t*·*e* is 874.99). The strike-through line has the
same thickness, and its top is a third of the face's ascent above the
baseline, ⌊⌊*a*·*e*⌋/3⌋ (3520 units at 8 points). Under `--zoom` each
figure is divided by the zoom and cut to whole units again before it is
scaled (thickness 499 units at 8 points and `--zoom 4`).

On Linux (Pango 1.56.3) both lines lie on whole pixels of the unzoomed
image and are scaled by `--zoom`: a thickness is the face's figure
rounded up (1 px up to 16 points for the underline of DejaVu Sans Mono,
2 px at 20), the underline's top is the face's underline position
rounded down (the baseline itself up to 36 points: 40/2048 em), and the
strike-through's top is the `OS/2` strike-out position rounded up (3 px
above the baseline at 8 points, 4 px at 10). The strike-through line
there is only as wide as the ink of its run's glyphs
(`a<s>b</s>` at 8 points: 24 to 29 where the run reaches from 23 to 30),
unless `strikethrough_color` is given.

Probes (RRDtool 1.11.0): 99 legends, titles, labels and watermarks on
macOS and on Linux aarch64 (underline and strike-through at 14 sizes from
6 to 64 points, 28 nestings and attributes at 8 and 10 points, `--zoom 2`
and `--zoom 4`), and 792 colour names, each beside a marker.

**SV-138** (bb; compat; partly platform-specific). Markup that does not
parse (`--pango-markup`).

*What parses.* A text parses when all of these hold:

- Every `&` starts `&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;` or a
  character reference (`&#65;`, `&#x41;` with a lower-case `x`) to a
  character other than 0, U+FFFE, U+FFFF and the surrogates.
- Every `<` starts a tag, a comment (`<!-- -->`), a processing
  instruction (`<? ?>`), a `<![CDATA[ ]]>` section or a `<!DOCTYPE >`
  that ends. None of the four draws anything, the content of a `CDATA`
  section included, and an end may share characters with the start
  (`<!-->`, `<?>`). Any other `<!` does not parse.
- The tags are `b`, `big`, `i`, `markup`, `s`, `small`, `span`, `sub`,
  `sup`, `tt` and `u`, in lower case. They nest, and each is closed.
- Only `span` takes attributes. Each has a known name (`_` may be
  written `-`), is given once, is quoted, and holds a value of its
  kind, read after its entities (`foreground="&#35;f00"` is red):
  for example a weight name or a whole number from 0 up, a size name, a
  whole number above 0 or a number of points or percent above 0, a
  colour (a known name, or `#` and three channels of one to four
  hexadecimal digits each), `true`, `false`, `yes`, `no`, `t`, `f`, `y`
  or `n` for a flag.

A value that selects no font or a size too large to draw still parses
(`variant="unicase"`, `size="2147483647"`): RRDtool then prints a
warning of another kind and lays the text out. The two hosts differ in
one point: the Linux reference (Pango 1.56.3) takes the words of
`underline`, `overline`, `font_scale`, `gravity`, `gravity_hint`,
`text_transform`, `segment` and `baseline_shift` only in lower case,
where the macOS reference (Pango 1.59.0) takes any case
(`underline="SINGLE"`).

*What is shown instead.* All texts of a graph go through one layout. A
text that does not parse leaves the layout as it was, so the text laid
out before it is measured and drawn again in its place, with that
text's own markup (`<b>Bold</b>` stays bold) and in the font of the
item that failed (`<big>` enlarges from the failed item's size). RRDtool
prints a warning for each attempt on standard error (`Pango-WARNING **:
... pango_layout_set_markup_with_accel: Error on line 1 ...`) and still
exits 0. The texts are laid out in this order:

1. A `0`, to size the room of the y-axis labels. It is not laid out
   with `--y-grid none` unless `--units-length` is given.
2. The legend texts, to place them: each text when it joins its line,
   and each text of a line once more when the line is complete. So an
   item that does not parse fills the line as the text laid out before
   it, and takes the room of the text laid out before it in the second
   pass: for the first item of a line, the last text of that line that
   parses (`Abc<>` before `Defg\l` is 28 px wide in an 8 point legend of
   7 px characters; before `Def<>\l`, with no text that parses, both are
   the 7 px of the `0`). `graphv` reports positions from this placement.
3. The drawn texts, in drawing order (SV-20 to SV-27): the x-axis
   labels, the y-axis labels of both axes, the vertical label if it is
   not empty, the right-axis label, the title (laid out even when it is
   empty, and then shows nothing), the tag unless
   `--disable-rrdtool-tag` is given, the watermark if there is one, and
   then each legend text, followed by an `o` for an item with a colour
   box, which sizes the box. An item with an empty legend text lays out
   nothing.

So a first legend item that does not parse is drawn as the tag text
`RRDTOOL / TOBI OETIKER` in the legend font, as the watermark when
there is one, or as nothing with `--disable-rrdtool-tag` and no
watermark; one after an item with a colour box is drawn as `o`, and one
after a `COMMENT` as the comment's text. A title, vertical label,
right-axis label or watermark that does not parse is drawn as the text
before it in the same order.
`graphv` reports each legend item's width and height as drawn in step
3, at the position of step 2, and `legend[n]` holds the text as given.

*An empty layout.* A text without any character (the empty title, or
`<b></b>`) is as high as a line of text on Linux. On macOS its height
is the face's ascent and descent added and then rounded up, where a
line of text rounds each up first, so it can be 1 px lower (13 px
against 14 px at 8 points in the default face, 12 against 13 at 7).

Probes (RRDtool 1.11.0 on macOS and on Linux aarch64): 589 texts for
what parses, each classed by the kind of warning printed; 86 graphs
with texts that do not parse in the legend, title, labels and
watermark, for `graphv` sizes, legend boxes and glyph positions; the
height of an empty legend text at 20 sizes from 6 to 24 points in three
faces on macOS. Not reproduced: the warnings on standard error. Axis
labels are markup too (SV-140).

**SV-140** (bb; compat; partly platform-specific). Axis labels under
`--pango-markup`. The texts are *x labels* (the format of an `--x-grid`
spec and `--week-fmt`), *left labels* written with `--left-axis-format`
and *right labels* written with `--right-axis-format`. Each is first
written in full, with `strftime` or `printf`, and the result is then read
as markup, so `%%` gives a `%` before reading, `&amp;` gives `&`, and a
comment draws nothing: `--x-grid` format `%%M<i>%S</i>` draws `%M`
regular and `00` italic, `&lt;%M&gt;` draws `<47>`, `<!-- c -->%M` draws
`47`. A `<` or `&` left after writing makes the text unreadable (SV-138).
A label with no format, a logarithmic label (a format is ignored there,
SV-122), an automatic x label, a label from a formatter and the
vertical labels (SV-136) are as they were: nothing in them is markup, or
they are laid out already. Left labels take the format where Rondi
applies one, with `--alt-y-grid` (the ordinary grid is a known
divergence).

*Layout.* A label is one line laid out as SV-136 lays out a legend: runs
split at each tag, a run's own size, face and rise, a tab to the stops
of SV-40, a run of spaces not drawn, and *W* the width of all runs, *A*
the greatest ascent of a run plus its rise, and *H* the line's height, a
whole number, as there. *A* and *H* of the plain label are those of the
axis font (10 and 13 px at the default 7 points). Positions are not
rounded beyond what is said here.

- An x label is centred on its tick and hangs from the top a plain label
  has, 3 px below the graph: its start is the tick less ⌊*W*/2⌋ (an odd
  *W* of 21 is centred like 20: `<big>%M:</big>` on the tick at 84 starts
  at 74), and its baseline is that top plus *A*. This differs from
  a legend, which is placed by its bottom. With a top of 78, `x-large`
  text (*A* 13) has its baseline at 91, `<big>` at 89, `<small>` at 86;
  `%M<sub>%S</sub>` at 88 with the subscript run at 89.357422 (the
  macOS axis em of 9.7222 px, the 286/2048 of SV-136), and `%M<sup>%S</sup>`
  at 89.667 with the run at 85. A `rise` moves the baseline down by the
  rise and the run up by it, so the run is drawn where it was.
- A left label ends 7 px before the graph (the axis size, as a plain label
  does) and starts *W* before that. A right label starts 7 px after the
  graph. Both have the baseline *y* − ⌊*H*/2⌋ + *A* from the grid line's
  row *y*, as a vertical label has from its middle, where *y* − ⌊*H*/2⌋
  is first rounded to 1/256 px like a path point (SV-12; a line on
  row 72.333 gives 72.332031 for a plain label's top): 59 for a plain
  label on a line at 55, 60 for `x-large` (*A* 13, *H* 17), 58 for
  `%.1lf<sub>u</sub>`, 59.667 for `%.1lf<sup>u</sup>`, 62.859 for `rise="6000"` and
  53.141 for `rise="-6000"` (the run itself at 57 and 59).
- The labels are drawn in the order of SV-20 and SV-105: the x labels,
  then for each grid line the right label and the left one. A run's
  colour is its own `foreground`; the rest is the FONT colour.
- The margins and the size of the image do not change (`graphv`
  reports the same `graph_left` and `image_width` with or without
  markup and whatever it holds): room is made for the `0`, or for
  `--units-length` of them, as before, and a wide label runs past it.

*A label that is cut.* Under markup a left or right label is cut to its
first 99 characters before it is read, not to the 29 of SV-117, so
`<span size="x-large">%.1lf</span>` (34 characters) is read and the tag
a cut splits makes the text unreadable: `<b>`, 89 `a`, `%.1lf` and
`</b>` is read, with one more `a` it is not. RRDtool leaves out text
that lies outside the image: a run that starts beyond the right edge or
ends before the left one (the `0` after `<b>aaaaaaaaaaaaaa</b>` on the
right of a 200 px graph, a one-glyph bold run at -10 to -4 on the left),
and glyphs of a longer run far beyond an edge (a label of 29 `a` on the
right of a 432 px image draws 29 glyphs, one that ends at 38 on the left
only its last 23); Rondi writes them, as it does for SV-117. This is
not specified further, and no case here relies on it.

*A label that does not read.* The layout keeps the last text that read
(SV-138), so a failing label is drawn as the text laid out before it,
with that text's markup and in the failing label's font, at the place the
failing label has, once for each failing label:

| Failing label | The text drawn |
|---|---|
| an x label | the `0` of the room (SV-138 step 1), or nothing without it: with `--y-grid none` and no `--units-length` |
| a `--week-fmt` label | the same |
| a left label | the last x label, or with `--x-grid none` the `0`; empty after an x label that read as empty (`<b></b>`), which draws nothing |
| a right label | the text laid out just before it: for the first line the last x label, afterwards the left label of the line before |
| the vertical label, the right-axis label | the last label drawn before them (the last y label, else the last x label), in the label's own font and alignment |
| the title | the last text before it, in the title font |
| a legend or the watermark | as in SV-138: the title, laid out empty, comes first |

A label that reads as nothing draws nothing, and it becomes the text the
layout shows.

*Platform.* Subscripts and superscripts are larger on macOS than on Linux
(SV-136), so a label with one differs by host; the differential test
compares each of its cases on macOS and on Linux aarch64. Tab stops are those
of the legend only where the y labels have room (SV-138 step 1): with
`--y-grid none` and no `--units-length`, RRDtool's first stop after
`%M\t%S` lies 8 px beyond the legend's (`-T 40`: 48 px from the start
against 40), and stops move by 32 px in a way that was not settled; Rondi
does not reproduce it.

Probes (RRDtool 1.11.0 on macOS, with Pango 1.59; the test's cases also
on Linux aarch64 and x86_64, Pango 1.56.3): 43 graphs of three minutes
on 300 by 60 px, for the x
formats `%H<b>%M</b>`, `<b>%H:%M</b>`, `<span size="x-large">%M</span>`,
`<big>`, `<small>`, `<sub>`, `<sup>`, `rise`, `foreground`, `<tt>`, a tab,
`&amp;`, `&lt;%M&gt;`, `&#65;%M`, `%%M<i>%S</i>`, a comment, `%M<foo>`,
`%M&` and `<b></b>`, with and without `--y-grid none` and
`--units-length 3`; `--week-fmt` `W<b>%V</b>`, `<big>W%V</big>` and
`W<foo>%V`; the left and right formats `<b>%.1lf</b>`, `<big>`,
`<span size="x-large">`, `<sup>`, `<sub>`, both `rise` values,
`<span foreground="red">`, `%%`, `&amp;` and `%.1lf<foo>`; a title,
vertical label and right-axis label that do not read after labels; and
`--zoom`, `--font AXIS:12` and `-T` with a tab.
`graph_axis_markup_differential` compares the glyphs, their fills and
positions and the bars of a part of these. Not reproduced: the warnings
on standard error, the baseline of a `<sup>` run in an x label under
`--zoom` 1.5 or 2, which lies about 0.0015 px from RRDtool's, and the
unsettled points below (unsettled 20 to 22).

**SV-141** (bb; compat; platform-specific). Text in characters the
selected font lacks, on Linux with the image's DejaVu fonts only. The
rule and its numbers are the ones measured on the `rondi-oracle-arm64`
image; with other fonts installed the same rules give other results. Only
legend items are measured from their text: `LINE`, `AREA`, `COMMENT`,
`GPRINT`, `HRULE` and `VRULE` legends. The characters of a title,
vertical label, watermark or axis format do not change the size of the
image, `graph_left` or `graph_top`; the line breaks of a title do (see
*Lines*). Those texts are drawn by the same rules, but where they hold a
box the placement was not reproduced (unsettled 28).

- *Faces.* A character is taken from the text's face when it has it, and
  otherwise from the first other installed face that has it, at the same
  size and with that face's advance, which the layout rounds as it does
  any advance. Rondi orders the faces by (slanted, distance of the weight
  from 400, file, index within the file) and reads at most 16 of them. A
  character no face has is a hex box, except the zero-width set and the
  spaces below. Hebrew, Braille, mathematical letters and emoji come from
  DejaVu Sans or Serif; Greek, Cyrillic, Armenian, arrows and box drawing
  are in the default face; Han, Hangul, Thai, Devanagari, private use,
  unassigned code points, non-characters, U+10000 and above except the
  emoji DejaVu has, and every control character (C0, DEL, C1) are boxes.
- *Zero width.* These have no advance and no box, and do not change the
  line's height, whether or not a face has them: U+00AD, U+061C, U+17B4,
  U+180B to U+180F, U+200B to U+200F, U+2028 to U+202E (the line
  and paragraph separators only where they do not break a line), U+2060
  to U+206F, the variation selectors U+FE00 to U+FE0F, U+FEFF, U+FFF0 to
  U+FFF8, U+1D173 to U+1D17A, and the tag block U+E0000 to U+E0FFF; a
  combining mark the face has joins the cell before it. A mark that
  starts the whole text has no cell to join and takes the room of a
  dotted circle of its face: 10 px for U+0301 at 12 points, 7 at 8, and
  15 and 10 for U+034F, U+FE20 and U+05B0, which come from DejaVu Sans
  (`--font LEGEND:12 COMMENT:U+0301`: 24,86,34,106 in RRDtool). The same
  mark gets no room at the start of a markup run after other text
  (`x<b>U+0301</b>` is 16,84,37,98, as `xU+0301` is), at the start of a
  line after LF, CR, CR LF, U+2028 or U+2029 (`COMMENT:x LF U+0301`
  is as wide as `COMMENT:x`), after a tab, after a space, a letter, a
  zero-width character or the box of a Han character; a markup run that
  starts the whole text has the room (`<b>U+0301</b>` is 16,84,30,98).
  After Hangul, or after a control character's box, RRDtool gives the
  mark room that Rondi does not (`LINE1:a#f00:한U+0301` is 16,79,52,98
  in RRDtool and 45 in Rondi), and a mark at the start of a run in
  another face is placed as the run's face does (unsettled 30).
  Not zero
  width: U+00A0, U+2000 to U+200A, U+202F, U+205F, U+FFF9 to U+FFFB (all
  7 px at 8 points) and U+3000, which is as wide as a space of the face
  although no face has it. U+1680 has the same width in Rondi, 7 px at 8
  points, and 5 in RRDtool (unsettled 27).
- *Emoji.* U+FE0F after a digit, a heart or another symbol that has an
  emoji form takes that character from another face: a heart is 9 px at 8
  points, and 7 in the default face; the digit of a keycap is the other
  face's, and the combining keycap U+20E3 is a box. U+FE0E asks for
  nothing. A flag, a family and a skin-toned hand are one box or glyph per
  code point.
- *Spaces.* A space takes the face of the characters beside it in its
  run, not the text's. A *run* is the characters with one script and one
  embedding level (the Unicode bidirectional algorithm, text-wide base
  direction from the first strong character); a character with no script
  of its own (digit, punctuation, space, symbol, most marks) takes the
  script of the nearest one before it, or after it at the start. A
  *stretch* is a maximal group of spaces and tabs of one run. Its spaces
  are in the face of the neighbour of the run that another face has (4 px,
  not 7, at 8 points for DejaVu Sans) unless a neighbour before or after
  the stretch, in the same run, is in the text's own face: then they are
  the text's. A neighbour in another run, an emoji of another face (a
  character that is drawn as one, or is followed by U+FE0F), and a box count
  for nothing, and
  a stretch with no neighbour in its run is in the text's face. After a tab
  only the character before the stretch counts, and the tab is at the level
  of the text (the other characters of a stretch keep their own: a space before a
  tab is not reset, as the algorithm's last rule would). The
  consequences, at 8 points in DejaVu Sans Mono, where Hebrew, Tifinagh,
  Braille and emoji come from DejaVu Sans and Arabic, Greek, digits and
  punctuation from the text's face:

  | text | narrow spaces | why |
  |---|---|---|
  | `א א א`, `אב  גד`, `אב ` | all | right-to-left text, Hebrew on both sides or the end |
  | `אב 12`, `אב ab`, `אב 日` | the one | the digit and the letter are a level up |
  | `אב  .`, `אב . גד`, `אב. ` | none | a full stop of the text's face is in the run |
  | `ab אב 12` (the Kadupul legend) | the one after Hebrew | the digit is a level up |
  | `ab אב ab`, `ab אב  .`, `ab אב ` | none | the spaces are level 0, the word level 1 |
  | `ab אב  גד` | the two after Hebrew | Hebrew follows, same level |
  | `ab אב اب`, `אב اب גד` | the one after Hebrew only | Arabic is a script of its own, so the one after it is Arabic's, in the text's face (found by hand; a text with an Arabic letter keeps the earlier rule below) |
  | `ⴰ  `, `ⴰ ⴰ ⴰ`, `a ⴰ ` | those after Tifinagh | a left-to-right letter of another face behaves the same |
  | `ⴰ  12`, `ⴰ  .` | none | a digit and a full stop of the text's face are in the run |
  | `ⴰ  a` | the two | a Latin letter is a script of its own |
  | `ⴰ  😀` and `😀  ` | the two, none | an emoji is a run of its own |
  | `א\t  12`, `ⴰ\t  12` | the two after the tab | only the character before the tab |
  | `U+034F  A` | none | at the start a mark takes the script of the letter after it |
| `a U+034F  ` | the two | a mark is a neighbour in the run of its base, and Sans' |
| `a U+034F  b` | none | the letter after the spaces is the text's face |

  The rule is applied to text of one piece: plain text, and markup that is
  a single span, with or without attributes (the Kadupul legends have
  entities but no tag). Text
  that markup splits into several spans keeps the earlier rule in every
  span (the spaces that start the text, and those after its first run of
  another face, are that face's; a text that starts with the text's own
  face has none), because RRDtool itemizes the whole paragraph and a span
  is planned without its neighbours; it is not matched by the new rule
  (`ab <span>שלום</span>  12` in DejaVu Sans Mono 8: RRDtool's legend is 67
  px wide, Rondi's 73). Four more kinds of text keep the earlier rule
  because the new one was wrong for some of them: a bold face (weight 550
  or more), a text with an Arabic letter, a text with an emoji modifier
  (U+1F3FB to U+1F3FF), and a text with a tab after right-to-left text and
  a space before the tab. Markup lays a span out one part between tabs at
  a time, so there the earlier rule restarts at each part. The renderer
  draws each run with the shaping its layout measured.

  A stretch of spaces counts as one: `ab אב` + 6 spaces + `52` (the
  `GPRINT` of `%8.0lf`) is 297 px with the six in DejaVu Sans, 4 px each.
  The glyphs of right-to-left text are placed in visual order by RRDtool
  (unsettled 27); the spaces' advances are as above.
- *Box.* A box is drawn for one code point: four hexadecimal digits in
  upper case up to U+FFFF in two columns of two, six above in two rows of
  three. The advance is the outline's width plus the room at its sides.
  The box is not scaled by `--zoom` and does not depend on the text's
  face. The measured sizes follow; a size between them takes the nearest
  row, the larger when two are equally near.

| pt | 4-digit net | 6-digit net | line above baseline | line below | digit step d | row step r | box height | box bottom above line bottom |
|---|---|---|---|---|---|---|---|---|
| 4 | 11 | 14 | 10 | 5 | 3 | 5 | 12 | 1.5 |
| 5 | 13 | 17 | 11 | 4 | 4 | 5 | 12 | 1.5 |
| 6 | 13 | 17 | 11 | 4 | 4 | 5 | 12 | 1.5 |
| 7 | 13 | 17 | 12 | 5 | 4 | 6 | 14 | 1.5 |
| 8 | 15 | 20 | 14 | 5 | 5 | 7 | 16 | 1.5 |
| 9 | 15 | 20 | 14 | 5 | 5 | 7 | 16 | 1.5 |
| 10 | 17 | 23 | 15 | 6 | 6 | 8 | 18 | 1.5 |
| 11 | 17 | 23 | 16 | 5 | 6 | 8 | 18 | 1.5 |
| 12 | 17 | 23 | 16 | 4 | 6 | 7 | 16 | 1.5 |
| 13 | 19 | 26 | 17 | 5 | 7 | 8 | 18 | 1.5 |
| 14 | 19 | 26 | 19 | 5 | 7 | 8 | 18 | 3.5 |
| 16 | 21 | 29 | 21 | 6 | 8 | 9 | 20 | 4.5 |
| 18 | 23 | 32 | 24 | 6 | 9 | 10 | 22 | 4.5 |
| 20 | 23 | 32 | 26 | 7 | 9 | 10 | 22 | 5.5 |
| 24 | 27 | 38 | 31 | 8 | 11 | 13 | 28 | 6.5 |
| 28 | 36 | 49 | 37 | 10 | 13 | 15 | 34 | 7 |
| 32 | 40 | 55 | 42 | 11 | 15 | 17 | 38 | 8 |
| 40 | 46 | 64 | 52 | 14 | 18 | 21 | 46 | 11 |

  A line with a box reaches as far above and below its baseline as the
  table says, or as far as the face when that is more, so a box makes the
  line taller only at 4 to 11 points, by up to 7 px (a 15 px line at 4 to
  6 points where the face's is 8 to 10, 19 against 14 at 8, 21 against 17
  at 10), and the line's top, not its bottom, moves: the baseline rises by the
  difference of the descents. A line that holds nothing but boxes is as
  tall as the box's reach plus 3 px (6 at 28 points and above), and its
  outline stands 1.5 px (3) above the line's bottom; any other character
  in the line, a letter or a space, gives the ordinary rule (`--font
  LEGEND:16 'COMMENT:日'` is 32,91,53,114 in RRDtool). A mark after a box
  counts as another character. The outline is a
  rectangle of width `cols * d + 2` (`+ 4` at 28 points and above) and the
  height in the table, its left edge 2.5 px (5 at 28 and above) right of
  the pen, drawn as a black stroke from the line's start with
  `stroke-miterlimit` 2, one pixel thick and two at 28 points and above. The digits start 1.5 px inside its left edge (4
  at 28 and above), are `d` px apart, and the second row's baseline is
  1.5 px (3) above the outline's bottom and the first row `r` px above
  that.
- *Lines.* A line ends at CR, LF, CR LF or U+2029. U+2028 ends one too,
  except before the end of the text and before another break. A break at
  the end, a line feed included, makes an empty last line. The text is as
  wide as its widest line and as tall as all its lines, each measured on
  its own. A two-character `\n` is not a break in a legend. A centred
  text (a title) centres each paragraph, a line feed starting one, on its
  own widest line; lines after CR, U+2028 or U+2029 share the left edge
  of their paragraph. In a title `\n` (two characters), `<br>`, `<br/>`
  and a line feed are breaks, each after some text adds a line (at most
  three count), and `graph_top` grows by 1.6 times the title's size per
  line (`--title $'A\nB'`: 481,119 against 481,104 for `A`; `A\n` and
  `A\r\n` count as two lines, a CR, U+2028 and U+2029 do not). The lines
  of a title are 1.6 times its size apart after a line feed and by their
  own heights after the other breaks. Markup does not change the rules
  for the characters: the box follows the run's size (`<big>`, `<small>`,
  `size`), `<b>` and `<tt>` do not change it, and in `<i>`, `<span
  style="italic">` and `oblique` it is wider: 2 px for four digits and 3
  for six, in the whole-point sizes 3 to 9, 12, 15 to 17, 20, 23, 26 to
  28, 31, 34, 42, 45 and 50 (measured one size at a time; no rule was
  found) and, at a weight of 550 or more, in every size but 18, 19, 30
  and 53 and above; the digits spread over the extra
  (`--pango-markup 'LINE1:a#f00:x <i>日</i>'`: 16,79,61,98 against
  16,79,59,98 without). A face that is italic by itself does not widen
  it.
- *Drawing.* In SVG a character from another face is a glyph of that
  face (its own font number), and a box is its outline and then each
  digit as a glyph of the default face, a `<g fill>` of its own. The box of a
  control, private-use or noncharacter code point (including U+10FF80 to
  U+10FFFF, which an argument carries as a genuine character, GR-129) is
  written, with its digits, before the text of the same run, and a box of
  another kind after the text before it; unassigned code points other than
  noncharacters (U+0378) also draw early in RRDtool and Rondi does not
  tell them apart (unsettled 30). An invalid byte of an argument is one
  U+FFFD, measured and drawn as any U+FFFD, and matches RRDtool on Linux. The spaces right after a box, in the same run or the
  next ones, and those that start a text whose first other character is a
  box, take room and are not drawn. Every line of a text is drawn: the
  later lines hang from the bottom of the one before (legend items,
  comments, watermarks and titles; `COMMENT:A\nB` draws `B` at y 95 under
  `A` at 81), the outline of a box in an earlier line is written from the
  bottom of the text's last line, and in a legend each line is placed in
  the legend as the first is. Font numbers follow the first use in the
  document.
- *macOS.* The system's fonts supply the characters; the advances depend
  on the installed fonts and the OS version, and Rondi models none of it.
  Characters a face lacks are measured as before there. This is an open,
  host-dependent difference under RD-029. What does not depend on a font
  is done on every host: LF, CR, CR LF and U+2029 break a line, and U+2028
  does before more text. Against Homebrew's `rrdtool` 1.11.0 on macOS the
  glyph positions and `graphv` of plain and marked-up `COMMENT` and
  `LINE` legends with LF, CR, CR LF, U+2028 and U+2029, three lines, a tab,
  a watermark, a title, a vertical label and an x label were the same in
  15 of 20 cases; the five that differ are a blank line between two
  breaks and a trailing LF (RRDtool puts the line 1 px lower there), a
  marked-up title's second line (38.101562 against 38.099219) and two
  legends with a Han character and a break, whose fallback is the host's.

Probes: `graph_missing_glyph_differential` compares `graphv` coordinates
and image sizes of 52 single legends, of other legend items, of eight
wrapped legends in six scripts, of a long legend of boxes, of texts with
line breaks, of `<i>` boxes, of titles with line feeds and of lines of
boxes and lone marks in seven sizes, and the glyphs and outlines drawn
for 11 texts, for texts with line breaks and for `<i>` boxes;
`graph_multiline_text` checks the multi-line drawing, the title lines and
the centred title on every host without RRDtool. Of the specification, 47
of the 48 cases, 667 of 765 leading characters and 540 of 540 embedded
characters agree with RRDtool, the others being the points below.

Not reproduced, each in the unsettled items below: the glyph shapes of
the digits (Rondi draws the monospaced face's), right-to-left text,
boxes under `--zoom` and in turned labels (26), the placement of boxes in
titles, watermarks and axis labels (28), sub, sup and size on a box
(29), the sizes the table does not list (30), and `--zoom` 2 on ASCII
(the text's advances are 6.5 px at 8 points in RRDtool and 7 in Rondi,
which is unreproduced on purpose: FB-11).

**SV-142** (bb; compat). Elements outside the image. A stroke, a fill
or a gradient fill (also one that SV-13 does not clip: grid and axis) whose ink box does not overlap the image is not
written. The ink box is that of SV-13, the box of the path points as
written, widened by half the stroke width and rounded outward to whole
pixels, taken at the output scale (`--zoom` included); the image is the
rectangle from (0, 0) to the image size. "Does not overlap" means the
intersection has no area, so a box that only touches the image along an
edge is not written either: a `LINE1` at y 60.5 on a 60 px image has the
box 60 to 61 and is not written, at y 60.25 it has 59 to 61 and is, as a
line at y -0.5 is not and one at y -0.25 is. The rule is per element: a
`LINE` or `AREA` path, a `TICK`, one gradient quad, one grid line, each
decided by its own box; one that reaches into the image is written whole
or clipped as SV-13 says. It applies to every data element (`LINE` of any
width, with and without `dashes`, `AREA`, plain and gradient, `STACK`,
`TICK` with a positive and a negative fraction), with and without
`--slope-mode` and `--zoom`. It shows where the clip rectangle reaches
past the image, which is `--only-graph` (the graph fills the image and
the rectangle is one pixel taller above and below): data wholly above or
below `--rigid` limits, and the gradient quads of such an area, are not
written, where a clip rectangle that lies inside the image (every graph
without `--only-graph`) already left them out. A gradient fill left out
leaves out its `<linearGradient>` definition too, so the numbers of the
later gradients and clip groups are those of what is written.

Text is not part of this rule and is written as before. RRDtool leaves
out some text outside the image, but not by the box of a run: on macOS a
`COMMENT` wider than a 120 px `--full-size-mode` image is cut glyph by
glyph (glyphs up to x 226 written, from x 233 not), and a 37-glyph title
that lies wholly below a 13 px high `--full-size-mode` image (`-w 52 -h
13`, at y 23.7 from x -118) is written on Linux arm64 and not on macOS.
A rule that dropped whole runs outside the image was tried and left out
for that reason (unsettled 25).

The case that shows it most is `--full-size-mode` with a small `--width`.
The graph is one pixel wide (`graphv` `graph_width` 1, as for any width
that leaves no room) at `graph_left` 51, and RRDtool's drawing does not
move it: at `-w 50` the image has x 0 to 50, so the graph's canvas, its
data, the right half of the grid lines, the vertical axis (a 0.6 stroke
at x 51, box 50 to 52, touching only) and the axis arrow lie past the
right edge and are not written, while the left half of the grid lines
(x 49 to 51) and the horizontal axis (x 47 to 56) are. A legend east or
west of the graph, the right axis and a title behave the same: what
reaches the image is written, the rest is not. With `--only-graph` the
graph fills the image at any width and nothing is left out.

Probes (a generator of this change; counts are of its own commands and
depend on it). Values and limits (`--rigid`, `-l`/`-u` above, below and
through ramps, alternating, negative, sine and gapped rows, 60 s step,
widths 40 and 100, height 60, `--only-graph`, `--zoom`, `--slope-mode`,
`--logarithmic`; `LINE` 1, 2, 3, 5 with dashes, `AREA`, gradient `AREA`
with `gradheight` 50, 0 and -10, `STACK`, `TICK`), then values from 7
pixels below to 7 above a 60 px graph in quarter pixels, then 10 to 200
px wide full-size images 10 to 100 px high with and without `--only-graph`,
`-t`, a legend east and west, `--right-axis`, `--zoom 2`, `--slope-mode`,
`--logarithmic` and `--rigid` limits, `GPRINT` and `COMMENT` legends,
`HRULE`, `VRULE`, `TICK`. Against RRDtool on macOS arm64 (6684 commands
that RRDtool draws, of 6810; 126 of the rest are `--logarithmic` with
negative limits, which it refuses): 1772 commands were wrong before and
are right now, 4802 were right before and are right now, 0 were right
before and are wrong now, 110 differ in both builds (the points listed
under unsettled item 25). Linux arm64, every second command (3351 that
RRDtool draws, of 3405): 832 fixed, 2341 equal, 0 regressed, 178 differ
in both; Linux x86-64, every fourth (1676 of 1703): 412 fixed, 1179
equal, 0 regressed, 85 differ in both. PNG output and `graphv` are
unchanged from before, because the rule is in the SVG writer only (the
md5 of both was equal on three commands, one a narrow full-size image).

## 9. Platform variation

**SV-80** (bb; platform-specific). After normalization the documents of
`linux-aarch64` and `macos` are identical for the default font, except:
text in other fonts (SV-83), zoomed text, whose glyph advances differ
(the rotated tag steps 9 px on Linux and 10 px on macOS at `--zoom 2`),
and characters the font lacks: Linux draws a box of four hex digits
(`日` is four one-glyph runs in a 2×2 layout) where macOS draws a
fallback face's glyph. The vectors record the first two per host; the
third has no vector.

**SV-81** (bb; platform-specific). Whether a y grid line counts as inside
the graph for the single-label rule of SV-102 and SV-113 is decided from
its pixel row *r* = *B* − (*v* − *lo*)·(*H*/(*hi* − *lo*)), *B* = *T* + *H*
being the bottom edge, *T* the top edge and *H* the graph height; the
line is above the graph when *r* < *T*. `linux-aarch64` and `macos`
round the product and the subtraction once (a fused multiply-add, as
graph.md GR-100 finds for VDEF), `linux-x86_64` rounds each. For a line
whose value equals *hi* the two differ by a rounding error: −70..60 at
60 px gives *r* = 15 on x86_64 and 4·10^−15 less on the others, so
x86_64 labels 0 and 60 and the others 0 and 40 (`svg-doc-014`, with
`--right-axis`); `x` autoscaled to 1.2..20 labels 10, 18 and 20 on the
others and 10 and 20 on x86_64 (`svg-doc-001`, `-003`); the autoscaled
`y` and stacked graphs `svg-line-027`, `-034` and `svg-area-040` follow
the same rules. The edge *B* is that of the
graph as laid out: under a title (*T* = 28) 354e6..370e6 labels 360 M
and 370 M on macOS, and with *T* = 15 also 368 M; a form measured from
0 or from *T* = 15 fits fewer of the 13 titled probes that tell them
apart. The fused form was fitted on macOS, where it predicts every one
of the probes of SV-102; for the Linux hosts it is checked only against
the recorded vectors, since the oracle images were not reachable when
the rule was written. The x86_64 results come from the amd64 image
under emulation; whether native x86_64 agrees was not checked, and CI,
which runs it natively, is authoritative for that host. The same holds
for PNG, which Rondi does not draw with this grid.

**SV-82** (bb; platform-specific). `--graph-render-mode mono` does not
change the SVG at all. `--font-render-mode light` and `mono` change only
glyph outlines, on Linux only; on macOS the document is unchanged.

**SV-83** (bb; platform-specific). A font name in `--font` or
`RRD_DEFAULT_FONT` changes which face draws the text and so the advances,
the outlines and, through the measured width, the layout (graph.md GR-60,
GR-114). Section 5a (SV-127 to SV-134) says which face each name selects
on each host. The vectors record these per host.

## 10. PDF and EPS samples

Superseded: [graph-pdf.md](graph-pdf.md) specifies PDF and EPS output. The
four rules below are the earlier samples and stay for their identifiers
only. Where they differ from graph-pdf.md, that document is right; in
particular SV-92's "PostScript Level 3" holds only for a drawing with
images or gradients (graph-pdf.md PD-52), and SV-64's summaries of PDF and
EPS files are replaced by the facts of
`crates/rondi-cli/tests/data/graph_pdf_vectors.json`.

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
the shared layout and matches 273 of the 275 SVG vectors on macOS and
266 on Linux x86_64 and on Linux aarch64. Glyph outlines come from the
face each text's font selects (SV-127 to SV-132): the host's default face
(DejaVu Sans Mono under `/usr/share/fonts`
or `/usr/local/share/fonts` on Linux, Menlo under `/System/Library/Fonts`
on macOS) or a named face found by one walk of those directories (and of
`/Library/Fonts` and `~/Library/Fonts` on macOS), drawn unhinted, or from the built-in 8×8 bitmap face where
that face is missing or lacks the character; Linux RRDtool hints them
(SV-43), which SV-60 masks. Text is shaped with that face, so a combining
sequence the face composes is one glyph, marks it cannot compose are
glyphs of their own at the shaper's offsets, a mark at the start of a run
gets a dotted circle, and default-ignorable characters such as U+200B
get none, as in RRDtool. One case differs on Linux: a mark after a space
(`COMMENT:z ffi \u0301w`) is drawn with its dotted circle at a whole
pixel, where RRDtool on both Linux hosts places both 0.31 px further right
at 8 points; macOS agrees with Rondi. The right axis (SV-27, SV-105 to SV-111),
`--alt-y-grid` (SV-112 to SV-115), the lines within half a pixel
outside the graph (SV-116), the logarithmic grid and its right labels
(SV-119 to SV-123), data under `--logarithmic` (SV-124), gradient
areas (SV-125) and the limit of far data values (SV-126) are drawn; the left vertical label is turned
by `--vertical-label-angle` with the rotation of SV-111 about its SV-25
anchor (`svg-raxis-107`). The single-label rule of SV-102 and SV-113 and
its per-host top edge (SV-81) follow the host Rondi is built for:
aarch64 builds round as `linux-aarch64` and `macos` do, other targets
as `linux-x86_64`. The tenths rule of SV-102 divides by 1000^*s* also
under `--base 1024`, inside that divergence below; Rondi applies it to
spans of any length and keeps the label spacing of twice the font size,
so the very short spans of SV-102 differ. Of
these rules Rondi does not reproduce the offset of about 0.002 px of
glyph origins at angles other than multiples of 90° (SV-111,
`svg-raxis-109`), or the decades that carry the major lines of row F
for lower ends from about 10^33, where it applies the rule of SV-120
(`svg-log-175`). On a range that stays inverted (`-l 1 -u -5 -r`)
RRDtool stands an `AREA` on the top edge and Rondi on the bottom edge
(probes, no vector). A
linear range of very different magnitudes such as `-l 1e-310 -u 1e308`,
or one reaching near the largest double (`-l 0 -u 1.79e308 -r`,
`-l -1.79e308 -r`), makes Rondi write infinite coordinates (`y="-inf"`)
and miss grid lines, where RRDtool writes finite ones (probes, no
vector). A
`gradheight` of NaN is taken as 0 and an infinite one as the largest
double, so that no gradient end is infinite; RRDtool was not probed there.
Rondi writes the blank and off-image label glyphs that RRDtool leaves out
(SV-117), and draws no y grid where an extreme `--units-exponent` or a
range near the smallest double makes the steps of SV-112 not finite.
A timestamp right label of a time the C library cannot convert (1e18 s)
has another date than RRDtool's. The `timestamp` and `duration` left
formatters are not implemented. Large labels under an explicit
`--units-exponent` (8e12 written `7999999967232`, 0.999999 with
`--units-exponent -3` written `999999995904 m`) differ from RRDtool's by
what look like single-precision effects, not modelled (SV-143 unsettled),
and the label threshold of axis font sizes 10 to 12 is lower than the
twice-the-size rule (SV-102): 8 of 43 `-n AXIS:12` cases differ. Not
implemented yet (those the vectors exercise are pending in the replay test
with their reason): the
per-host metrics of zoomed text (SV-80). An `--x-grid` step with a count of 0 or
less draws nothing, where RRDtool does not finish (SV-139). A `--y-grid` of more than 65535 lines is not drawn.

Markup (SV-133, SV-136) is drawn in legend text, titles, vertical
labels and the watermark. On Linux a strike-through line is as wide as
its run, where RRDtool's is as wide as the ink of the run's glyphs
(SV-137; `svg-markup-273`): the ink of hinted glyphs is not known to
Rondi. `underline="low"` is drawn as a single underline,
`underline="error"` draws nothing where RRDtool draws a zigzag, a tag that holds
nothing but tabs draws no line (not probed), and `variant`, `letter_spacing` and the
background attributes change nothing. A face without usable underline or
strike-out figures gets the default face's. A script that follows another script can get a font number of
its own in RRDtool where Rondi reuses one (`svg-markup-257` on Linux;
Helvetica at 11 points on macOS), its offset can differ by 1/1024 px,
and a script inside a script in macOS's Times is placed differently.

Font selection follows SV-128 to SV-132 with these differences. In
families with many weights (Helvetica Neue, Avenir Next, Hiragino Sans,
Apple SD Gothic Neo)
Rondi takes the face of nearest weight, a tie going to the heavier one,
which differs from both hosts in some rows of the SV-131 table
(unsettled 14; `Helvetica Neue Ultra-Light`, `Semi-Bold` and `Heavy`,
`Avenir Next Light` and `Hiragino Sans` on macOS). Variable fonts are
drawn at their default instance, so `system-ui` (`.SF NS`) on macOS is
narrower than RRDtool's. A character the selected face lacks is measured
and drawn with that face's missing glyph, where macOS draws a fallback
face's glyph (SV-80); this shows with a family whose first face is a
symbol face (`Hoefler Text` selects `Hoefler Text Ornaments` on both).
Emboldening (SV-131, Linux only) adds a copy of the outline moved up and
right by 1/25 of the pixel size, an approximation (unsettled 17) that
SV-60 masks. Rondi does not read `fonts.conf`, `FONTCONFIG_FILE` or the
Linux home font directories (unsettled 15), and on Linux hosts without
DejaVu it tries Liberation and Noto families for the generic names, which
was not probed. A specification of commas alone differs: RRDtool draws `,` in the
default face and `,,` in the unknown-family fallback, while Rondi takes
both as having no family (serif); with white space or style words
(`, `, `,Bold`) the two agree. For bounded memory Rondi reads at most
1024 families of a list, keeps at most 32 family names per face, 20000
faces and 4 MiB of names in its index, and keeps at most 256 MiB of
font files (and 8 entries) for faces no text uses any more, such as
those of earlier graphs in pipe mode; faces the current graph uses are
kept too, within a hard limit of 1 GiB of font files and 32 entries in
all, beyond which a text is drawn in the default face. The byte limits
count file bytes only; what a face derives from its file (the shaper's
tables) is bounded by the entry limits. On macOS some installed
families are unknown names to RRDtool although their files are in
`/System/Library/Fonts/Supplemental` (`Rockwell`, `Bodoni 72`, `Big
Caslon` draw Helvetica) while Rondi finds them; the rule that tells them
from the found ones (`Arial`, `Georgia`, `Courier New`) is not known. Font directories and files another account can write are
not read at all (the trust rule of graph-rendering.md), so such a host
draws every text in the built-in face.

## Unsettled questions

1. **Ink box of mitered strokes** (SV-13): only round-joined and
   single-segment strokes are clipped in the corpus.
2. **Legend marker size** (SV-26): 8.4 px at size 8 and 9.6 px at size 10;
   no formula from the font metrics was found.
3. **Grid placement** (SV-24, SV-101 to SV-103): the rules found
   cover the automatic linear y grid and the x grid (SV-101, SV-139);
   for the automatic y grid the spans below about 1e-6 of
   their value where RRDtool draws every minor line or a single line at
   the bottom edge instead of following the tenths rule, and
   the label of a line just above the top of some graphs lower than
   50 px (all SV-102) are open, as is the y threshold at larger axis
   fonts, a few `--y-grid step:factor` ranges with extra edge labels,
   `--alt-autoscale` on spans of 1e-5 of the value, and the large labels
   under `--units-exponent` of SV-143.
4. **Native x86_64** (SV-81): recorded under emulation only, and the
   fused rounding of SV-81 was fitted on macOS and checked on Linux only
   against the recorded vectors.
5. **AREA vertex order** (SV-33) for values on both sides of the base and
   for stacks.
6. **Degenerate options**: `dashes=0` (SV-31) and a negative `--border`
   (SV-23) give a Cairo error or saturated coordinates; whether Rondi
   should reproduce them is not decided. Huge finite label angles
   (SV-118) are another.
7. **Right-axis magnitude** (SV-108): the rule is a fit to bisected
   thresholds, not a documented formula. A shift that cancels the scaled
   middle (`0.001:-0.0125` over 0..25) leaves a tiny floating-point *X*
   and huge labels with `?`; such ranges were not pinned.
8. **Alternative grid** (SV-112): where between 80 and 100 the column
   of SV-112 switches.
9. **Vertical labels under a north legend** (SV-111): the 17 px offset
   is observed, not explained, and was not probed with a title.
10. **Logarithmic grids of extreme ranges** (SV-120): the range and
    walk effects are specified; which decades carry the major lines of
    row F for lower ends from about 10^33 is not (`svg-log-175`). Which
    side of the row boundaries of SV-119 an exact value falls on is not
    known.
11. **Exactly half a pixel** (SV-116): which side the limit falls on.
12. **A logarithmic line at the lower limit** (SV-120): with an inexact
    limit the line *m*·10^*e* = *lo* follows no rule found. At 400 px over
    *lo*..100·*lo* RRDtool draws no bottom line for `-l 5e-6` and
    `-l 7e-6` and draws it for `-l 3e23` (probes on linux-aarch64, no
    vector); Rondi compares *m*·10^*e*, computed with `pow`, with *lo*,
    which agrees for the first two and not for `3e23`.
13. **Small capitals and rotation words** (SV-128, SV-133): `Small-Caps`
    and `variant="smallcaps"` split a run into fonts of two sizes, and
    `Rotated-Left` and `Upside-Down` change the advances and the image
    width; on Linux they also turn the glyph outlines, on macOS
    `Rotated-Left` left them upright. Neither is specified.
14. **Weights in families with many weights** (SV-131): only the observed
    table is known, the two hosts disagree, and no general rule was found
    (Avenir Next `Light` selects UltraLight on Linux and Regular on
    macOS).
15. **Home font directories on Linux** (SV-132): a face mounted in
    `~/.fonts`, `~/.local/share/fonts` or `$XDG_DATA_HOME/fonts` of the
    oracle container was found in some runs and not in others, with the
    same command; the cause was not found.
16. **Markup that does not parse** (SV-133): settled by SV-138 and, for
    axis labels, SV-140. Rondi draws and measures the earlier text as
    RRDtool does.
17. **Kerning and emboldening details** (SV-131, SV-134): the exact
    growth of emboldened outlines, and why Chalkduster's advances are
    fractional on Linux and whole on macOS.
18. **`Times` and `Courier` on macOS** (SV-129): both are unknown names on
    the probed macOS although `Times.ttc` and `Courier.ttc` are installed
    with those family names; the cause, and whether other macOS versions
    agree, were not checked.
19. **Some Supplemental families on macOS** (SV-129): `Rockwell`,
    `Bodoni 72` and `Big Caslon` are installed with ordinary Latin glyphs
    and still unknown names; the whole folder was not probed.
20. **Glyphs far outside the image** (SV-117, SV-140): RRDtool does not
    draw a run that starts beyond the image's right edge or ends before
    its left one, nor glyphs of a longer run far beyond an edge (about
    94 px in one probe); the rule was not settled. Rondi writes them.
21. **Tab stops in an axis label without room for y labels** (SV-140):
    the stops of `--y-grid none` without `--units-length` lie 8 px
    beyond the legend's at `-T 40` and move by 32 px at other values.
22. **Axis texts that are not printf** (SV-140): the `<` or `&` of a
    `strftime` result such as `%Z` of an unusual zone, and
    `--left-axis-formatter timestamp|duration` (Rondi ignores it on the
    left axis) with a format used as a `strftime` pattern, were not
    settled; the format `'<b>%.1lf</b>'` with `timestamp` draws bold
    `.1lf`.
23. **Gradient areas** (SV-32, SV-125). Settled: under `--slope-mode`
    the quads are cut from the outline that starts on the column in
    front of the graph, without the points that return to its start and
    without the first slope after that column (SV-125); a quad whose
    height is written on the reference height is left out although the
    heights differ before writing; under `--zoom` the gradient ends are
    unscaled and the gradient has a `gradientTransform` (SV-125).
    Measured with a generator of random `AREA:v#f00#00f` graphs (eleven
    60 s fixtures: ramps, alternating, nearly flat, gaps, negative,
    random; windows that start on and inside a row; widths 1 to 400;
    `gradheight` 20, -10, 0 and default; `--slope-mode`, `--zoom`,
    `--logarithmic`, `--rigid`, `-A`, `STACK` and a `LINE`), the number of
    commands whose SVG paths, gradients and clip groups equal RRDtool's
    before and after, 0 commands that were right before and are wrong
    now: macOS arm64, 1499 commands, 1023 before, 1474 after; Linux
    arm64 (image), 1000 commands, 672 before, 985 after; Linux x86-64
    (image), the same 1000 commands, 672 before, 985 after. A second,
    independent generator (1381 commands that RRDtool draws, zoom from
    0.5 to 4, `--only-graph`, `--full-size-mode`) gave, for the gradient
    definitions and gradient paths alone, 716 fixed, 651 unchanged and
    equal, 14 still different and 0 regressed on macOS arm64 and on
    Linux arm64, and 720, 653, 8 and 0 on Linux x86-64; the counts depend
    on the generator.
    **Open**, 15 of the 1000 Linux commands (25 of the 1499 on macOS), 13
    of the 15 over the nearly flat fixture; the others are below:
    - Neighbouring quads whose heights lie within a few float32 steps of
      each other are joined into one quad by RRDtool, with *c* taken
      from the ends of the joined stretch and, between stretches that
      are not joined, from a slope between the neighbouring ends
      instead of an upright step. What was probed: two columns beside
      columns on the base, at heights over 5 to 200 pixels (690 pairs, y
      from 71 to 270.5 at 256 px graph height): they join when the two
      y values, taken as float32, differ by at most four float32 steps
      of their size (about 1.2e-4 px near y 266, 6e-5 near 171 and 3e-5
      near 71), which matches all 690. Longer stretches do not follow a
      simple rule that was found: three columns that step by 0.74 of
      that limit give one joined quad and one single, four give one
      joined quad and two singles drawn between the neighbouring
      points, and a stretch whose columns lie within about 1.4 limits of
      each other joined seven columns. Rondi writes one quad per pixel
      there (recorded before this change, not repeated: 4 gradients in RRDtool
      against 97 in Rondi on
      `rrdtool graph - --imgformat SVG --start 1000003300 --end 1000009300
      -w 100 -h 200 DEF:x=flat2.rrd:v:AVERAGE AREA:x#f00#00f` over a file
      of 60 s rows near 100.0002; the file is not in the repository).
    - On aarch64 (macOS and Linux, not x86-64) RRDtool writes a gradient
      end that is a tiny residue where Rondi writes 0, mostly at the top
      of an autoscaled range (`y2="0.000000000000008882"`), with and
      without `--slope-mode`; about half of the 14 above.
    - (Settled by SV-142: quads that lie wholly outside the image are
      left out, with `--only-graph` and with `--rigid` limits away from
      the data; 19 gradients against 40 in the probe that showed it.
      What differs there now is the aarch64 gradient end above.)
    - `AREA:z#f00#00f --slope-mode` over a file whose first rows are 0
      and whose graph starts in them differs in the plain area already
      (the plain outline starts on the left edge where RRDtool's starts
      at the first non-zero column), so it is not a gradient matter.
    - `-A` with `--slope-mode` over `step.rrd` (a probe file): the grid
      lines differ for the plain area too, so it is not a gradient
      matter.
24. (Settled: the value range at the graph's end follows GR-74 in
    `graph.md`; the last pixel column reads the row it starts in, so a
    graph whose end lies within a row takes in that row too. The exact
    `--logarithmic` figures first seen (`value_min` 5.786 against Rondi's
    8.772) were not reproduced, but the same cause was seen under
    `--logarithmic`: a separate measurement found `value_min` wrong in 12 of
    270 logarithmic commands, for example 4.5 against 1.0, all right with
    the rule.)
25. **Drawing outside the image** (SV-142). Settled: an element whose
    ink box (SV-13) does not overlap the image is not written, per
    element, with or without a clip, so `--rigid` or `-l`/`-u` limits
    away from the data with `--only-graph` write no line, area, tick or
    gradient quad (Rondi wrote them outside the graph), and a narrow
    `--full-size-mode` image, whose one-pixel graph lies past its right
    edge, has the graph, its data, the right half of its grid lines, its
    vertical axis and arrow left out; text is written as before. The first report of this item, that RRDtool puts the graph
    at x = 0 at `-w 50`, was not reproduced: with and without
    `--only-graph`, a title, legends east and west, `--right-axis`,
    `--zoom` and widths 10 to 200 the graph is where `graphv` says
    (`graph_left` 51 without `--only-graph`) and what lies beyond the
    image is not drawn. Measured with a generator of this change (macOS
    arm64 6684 commands: 1772 fixed, 0 regressed, 110 differ in both;
    Linux arm64, half of them: 832, 0, 178; Linux x86-64, a quarter:
    412, 0, 85; measured with a text rule that was then removed, and a
    second generator, comparing strokes and fills only, gave 1430 fixed
    and 0 regressed of 4147 on macOS arm64 and 1771 and 0 of 5203 on
    Linux arm64; the counts depend on the generator). **Open**, found beside it, not part of the rule:
    - The vertical watermark of an image shorter than about 34 px
      (`--full-size-mode -h 10`, any width) has fewer glyphs in RRDtool:
      17 of 22 at `-h 10` and `-h 13`, 18 at 16, 19 at 19 and 22, 20 at 25
      and 28, 21 at 31, all 22 from 34. The last glyph written fits
      "baseline y at most image height + 76" at the default size 8 with
      and without `--zoom`, but not at `-n WATERMARK:5`, 6, 10 or 14
      (`-n WATERMARK:14` at `-h 50` writes 20, the last at y 233), and
      the same counts hold for a 54 character `--watermark`; the rule
      was not found. Rondi writes all 22.
    - `--full-size-mode -w 12` (and no other of the widths tried: 10 to
      15, 44 to 70 in twos, 90 and 200): the glyphs of the vertical
      watermark are at x `0.000000000000000888` and up in steps of that
      size in RRDtool, Rondi writes 0 (seen on macOS arm64).
    - `-l -300 -u -200` (data outside the limits, not rigid, so the axis
      labels widen) over `neg.rrd` or `ramp.rrd` writes y axis labels of
      5 glyphs in RRDtool and 3 in Rondi
      (`rrdtool graph - --imgformat SVG --start 1000000020 --end
      1000003600 -w 100 -h 60 -l -300 -u -200 DEF:x=neg.rrd:v:AVERAGE
      LINE1:x#f00` over 60 s rows of -10 down to -69); it is a label
      matter, not drawing, and not examined.
    - On Linux, `--zoom` with a watermark differs in the watermark's
      glyphs (`-w 100 -h 60 -l 200 -u 300 --rigid --zoom 1.5
      --slope-mode` on the arm64 image); not examined further.
    - The two empty `<image width="0">` elements with `<mask>` partners
      that macOS RRDtool writes, seen again in every probe on macOS
      (Linux does not write them), are not drawn by Rondi and stay open;
      the probes above left them out of both sides.
    - Text outside the image: RRDtool leaves some of it out, glyph by
      glyph in one probe and differently on macOS and Linux in another
      (SV-142); Rondi writes all of it.
26. **Boxes under `--zoom` and in turned labels** (SV-141): RRDtool's
    box keeps its unzoomed size while the text around it is zoomed (`--zoom
    2`, `COMMENT:日`: 16,84,50,98), and Rondi's layout is measured
    unzoomed and scaled afterwards. With boxes modelled, 8 of 153
    zoomed leading-character probes agreed with RRDtool and 49 with the
    build before this change, which measures such characters as the
    face's missing glyph. Rondi keeps that measurement and drawing under
    `--zoom` (55 of 153 agree) and in turned labels, so no text drawn
    before disappears; it is not RRDtool's, whose box is not scaled,
    and was not modelled. The 48-case runner's `hex-box-zoom-2` still
    differs by 1 px (16,84,51,98).
27. **Right-to-left placement, spaces in some texts, U+1680, the family
    emoji** (SV-141): U+1680 is 5 px at 8 points and 13 at 20 in RRDtool
    and Rondi gives the width of the first face that has it. The width of
    the family sequence (man, joiner, woman, joiner, girl) was not matched.
    Right-to-left text is placed by RRDtool in visual order and by Rondi
    in logical order, so a text with Hebrew has the same size and a
    different SVG, and a legend that starts with right-to-left text and
    holds digits or Arabic can differ by a pixel in its left edge.
    The spaces rule (*Spaces*) uses runs found for one paragraph at a
    time, without paired brackets, embeddings and isolates, and with the
    bidirectional classes and scripts of the blocks the probes covered.
    It is not applied to text that markup splits into several spans, a
    bold face, text with an Arabic letter or an emoji modifier, or a tab
    after right-to-left text with a space before it; those keep the
    earlier rule and are not matched by the new one. Example, DejaVu Sans
    Mono 8, `--pango-markup`: `ab <span>שלום</span>  12` is 67 px wide in
    RRDtool and 73 in Rondi, while the same text without the tag matches.

    One-off measurement on 2026-12-10 against RRDtool 1.11.0 in the oracle
    image (DejaVu fonts, Linux aarch64); the generators were scripts that
    are not in the repository, so these are not reproducible counts. Of
    9230 random `COMMENT`, `LINE` and `GPRINT` legends, 7915 agreed
    before the rule and 8889 after. Of 6000 from a second generator, 4157
    agreed before and 4254 after, and 2 that agreed before differed by 2
    and 3 px. An independent review's eight sets (29,172 legends)
    found the rule fixing 87, 126, 114, 526, 90, 96, 41 and 38 legends
    and regressing none, once multi-span markup kept the earlier rule
    (its 44 reduced cases all match RRDtool again). About a quarter of the second
    generator's legends differ from RRDtool with and without the rule
    (right-to-left placement, joined Arabic, marks).
28. **Boxes in titles, watermarks and axis labels** (SV-141): the SVG
    placement differs from RRDtool's by a few pixels or more: `-t 'A日A'`
    puts the outline's origin at (140, 11.7) in RRDtool and
    at (125, 30.7) here, `-W 'A日A'` at x 140 and 129, and a box in the
    format of the y axis labels or of the x axis labels is placed
    differently (`--font AXIS:8` with `✅%H` draws the box 3 px lower in
    RRDtool: y 77 against 74 here). Only a vertical label draws no box
    in Rondi (unsettled 26). The size of the graph agrees, as it does
    not depend on the characters.
29. **Boxes under markup** (SV-141): `<sub>` and `<sup>` put the
    box's outline 0.45 and 5 px from where RRDtool does (`A<sup>日</sup>`:
    -18.5 against -13.5), `<span size="20pt">` boxes and `<big>` at
    24 points (36 high in RRDtool, between two rows) are not matched,
    and a tag spanning a line feed in a title (`<b>A\nB</b>C`) is
    parsed by RRDtool one paragraph at a time, drawing the raw `<b>A`.
    A marked-up title's second line is 0.0023 px off (`-t $'A\nBBB'`:
    38.101562 against 38.099219).
30. **Sizes outside the table, other fonts** (SV-141): the table is
    measured at its 18 sizes and a whole-point size between them (3,
    15, 17, 19, 21 to 23, 25 to 27, 29 to 31, 34 to 39, 42 to 52) takes
    the nearest row, which RRDtool does not (for example `--font
    LEGEND:15`); the digit geometry above 24 points and at fractional
    sizes, the width of a box with U+1AB0 or U+20DD (RRDtool adds a
    dotted circle's room: 38 against 31 at 8 points) and the rule behind
    the `<i>` sizes were not found. The fallback faces, the narrow
    spaces and the box table were measured with DejaVu Sans, Sans Mono
    and Serif only: a host with other fonts installed picks other
    faces and its results differ. A combining mark after Hangul or after a
    control character's box, a mark that starts a run in another face (a
    Hebrew letter after it), and a mark at the start of a `<span size>`
    run are not matched.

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

### Should Rondi read fonts.conf?

Not in phase 4. On Linux, RRDtool's choice of face depends on the whole
font configuration: its directories, its aliases (SV-130) and its
synthesis settings (SV-131). Reproducing that from `fonts.conf` would mean
implementing the configuration's rule language, and on another
distribution the same file tree gives other answers anyway. The reference
is the Debian oracle, so Rondi should:

- walk `/usr/share/fonts` and `/usr/local/share/fonts` recursively; the
  stock configuration names them, and the probes confirm faces one
  directory level down. Whether to add `~/.fonts` and
  `~/.local/share/fonts`, which the stock configuration also names, waits
  on unsettled 15 (found in 3 of about 12 runs);
- match family names as SV-129 says for Linux, and hard-code the generic
  names, the aliases and their order from SV-129 and SV-130, the default
  of SV-132 and the slant and emboldening of SV-131;
- not read `<alias>`, `<match>` or other rules.

Reading only the `<dir>` elements of the file named by `FONTCONFIG_FILE`
is a cheap later addition (Rondi already depends on `roxmltree`) for
deployments that add font directories that way, which RRDtool honours
(SV-132); it should wait for a user who needs it. On macOS RRDtool ignores
fontconfig entirely, so Rondi should walk `/System/Library/Fonts`
recursively (Supplemental included, probed), `/Library/Fonts` (not
probed) and `~/Library/Fonts` (probed), skip the hidden families whose
names start with a dot, treat `Times` and `Courier` as unknown names
although the walk finds their files (SV-129), and use the macOS rows of
SV-129 and SV-130.

### Which comparison tier is realistic?

Exact text after normalization (SV-60 to SV-64) for the default font on
`linux-aarch64` and `macos`, which is the roadmap's "SVG after stripping
generated IDs" made precise. Everything outside the outlines is
deterministic arithmetic: the SV-10 number format, 1/256 rounding, the
SV-11 color percentages, the SV-13 clip rule and the element geometry of
sections 3 and 4. The risks are the grid placement (unsettled 3), the
legend marker size (unsettled 2) and the arm64/x86_64 grid difference
(SV-81), which Rondi follows by rounding as the host it is built for
does. Non-default fonts can reach the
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
