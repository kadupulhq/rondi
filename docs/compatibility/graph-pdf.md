# Graph PDF and EPS output

This specification describes what RRDtool 1.11.0 writes for `rrdtool graph`
and `graphv` with `--imgformat PDF` and `--imgformat EPS`, as seen from the
outside: the command's output and exit status, the structure of the file, the
drawing it holds, how text is represented, and what changes between hosts. It
then states the compatibility bar for Rondi, the decisions the maintainer
took, and what is not settled.

It builds on [graph.md](graph.md) (options, layout, image size, `graphv`
keys) and on [graph-svg.md](graph-svg.md), whose scene the PDF and EPS draw
(PD-20). It replaces the PDF and EPS samples of graph-svg.md (SV-90 to
SV-93). Rondi refuses both formats today (graph.md GR-93, RD-006). No
renderer code was written with this document: an implementation works from
it and from the vectors, in a separate context
([`../PROVENANCE.md`](../PROVENANCE.md)).

## Conventions

Each rule has an identifier `PD-n` (stable; new rules get new numbers). Each
is tagged with how it was established:

- **doc**: stated by `rrdgraph(1)`;
- **spec**: follows from a published specification: the PDF 1.7 reference
  (ISO 32000-1), or Adobe's *PostScript Language Reference*, *PostScript
  Language Document Structuring Conventions Specification* and
  *Encapsulated PostScript File Format Specification* (cited by title; the
  ISO section numbers were checked, the Adobe texts were not re-read);
- **bb**: settled by black-box runs of RRDtool 1.11.0 and inspection of the
  files it wrote;

No RRDtool C source and no Cairo, Pango, fontconfig or FreeType source was
read. The files were read with a PDF and PostScript reader written for this
purpose (`scripts/graph-pdf-vectors.py`) and, on macOS, with `pdfinfo`,
`pdffonts`, `pdftotext`, `pdftoppm` (poppler) and Ghostscript.

The runs used the three hosts of graph-svg.md, with `TZ=UTC` and `LC_ALL=C`
unless a case sets otherwise:

| Key | Host | Libraries seen in the output | Font files |
|---|---|---|---|
| `linux-aarch64` | the pinned oracle image (Debian 13, `docker/Dockerfile.test`), arm64 | Cairo 1.18.4 | 8 (DejaVu only) |
| `linux-x86_64` | the same image built for amd64, run under emulation | Cairo 1.18.4 | 8 (DejaVu only) |
| `macos` | `/opt/homebrew/bin/rrdtool` on macOS arm64 | Cairo 1.18.6 | 2748 (system fonts; Menlo for monospace) |

`linux-aarch64` is the reference; the others are recorded where they differ.

**The reference must run with the pinned fonts and nothing else.** It picks
faces from whatever fontconfig lists. Installing Ghostscript in the Linux
image raises the font files from 8 to 117, and the title `üñ 日 €` then
draws in other faces (one run `üñ 日 €` instead of `üñ `, a hex box and
` €`; found by the validation of this document). So the reference is run
only in the unmodified image; poppler, Ghostscript and qpdf run in another
container or on the host, on files written to a mounted directory
(`graph-pdf-vectors.py raw DIR`, `graph-pdf-pixels.py render DIR`). The
vector table records the number of font files of each capture host, and
`check` warns when the number it finds differs.

Class: **compat** (reproduce, within the tolerance the bar states),
**reference-only** (a property of the library that wrote the file; recorded,
not required of Rondi), **platform-specific** (recorded per host),
**rondi-policy** (decided for Rondi) and **unsettled**.

*W*×*H* is the image size (`image_width`×`image_height`) times `--zoom`, not
rounded. *Image coordinates* have their origin at the top left corner, x to
the right and y down, in the same units as the SVG document: one unit is one
output pixel, which in PDF and EPS is one point (1/72 inch).

## Compatibility tests

- `crates/rondi-cli/tests/data/graph_pdf_vectors.json` holds 158 frozen
  cases (103 PDF, 55 EPS) on the fixture of the SVG vectors (`f.rrd`,
  `e.rrd`, a `sub` directory). It holds no file the reference wrote. Each
  PDF or EPS is reduced to *facts*: the header, the page box, the form of
  the metadata, and the *scene*, the list of shapes, text runs and images
  the file paints, in image coordinates (PD-62). The fonts each host
  embedded are kept apart, in the table's `fonts` member: they differ on
  every host and are not compared.
- `scripts/graph-pdf-vectors.py` captures the table (`write KEY`, in the
  pinned container), records other hosts (`record-platform`,
  `merge-platform`), and replays the table with any executable under the bar
  of this document (`check KEY --rrdtool PATH`). It needs only Python. Run
  it with `python3 -I`. The reference passes `check` for all 158 cases on
  the three hosts.
- The same script has three checks of this document itself. `compare-svg`
  draws each PDF vector's command as SVG too and compares the scenes
  (PD-20). `eps-regions KEY` draws each EPS vector's command as PDF too and
  compares the EPS images with the rule of PD-54 and PD-56. `selftest`
  runs 99 checks of the reader and the bar on small files built in the
  script, with a Type 3 font of the kind decision D1 asks for: faults the
  bar has to see (a glyph moved inside an array, a color in another color
  space, text as outlines, a pen width set through a graphics state
  dictionary, an open action, a `%PDF-1.4` header, a wrong `startxref`, an
  object number defined twice, an object hidden in another's stream, a
  reference that does not resolve, Type 3 glyphs made taller, upside down,
  mirrored, sheared or moved by the font matrix, a Type 3 font without
  glyph procedures or with one that draws nothing for a letter, a clip that
  cuts a dash's ink, a blank EPS page, an EPS image moved, flipped or
  sheared by its `/ImageMatrix`, each kind of EPS definition and painting outside the
  page that PD-64 refuses, a PDF operator on an EPS page, text images
  missing, moved, shrunk to a dot, of another color or over the whole
  page, a date with a closing apostrophe or a wrong
  weekday) and files it has to accept (a harmless clip, a clip in a dash's
  gap, adjustments that add up to the same, a Type 3 font matrix that the
  text matrix undoes, a blank Type 3 glyph for a space, an EPS in plain
  PostScript with its own names, a language level test, text images cut
  into other rectangles, the present moment in two time zones of which
  one keeps daylight saving time on any date, read through the host's
  clock).
- `scripts/graph-pdf-pixels.py` rasterizes files and computes the figures of
  PD-65. It needs poppler and Ghostscript, so it does not run in the pinned
  image.
- 36 cases have a macOS expectation of their own (zoomed text, fonts other
  than the default, a character the font lacks, and the mean color of EPS
  images that hold text); 2 have one for `linux-x86_64` (`pdf-more-007` and
  `-014`, which leave the y range to the autoscaler; graph-svg.md SV-81).
- The capture (`write`, on `linux-aarch64`) runs each case twice. No
  case's facts differed between the two runs, and none wrote different
  bytes apart from the creation date (the tags `unstable` and
  `bytes-differ` are unused).

How this gates CI is in section 8.

## 1. Command behavior

**PD-1** (bb; compat). Everything the command prints is what it prints for
PNG and SVG: the size line, the print lines, the `--imginfo` line, the
`graphv` keys and the exit status (graph.md GR-61 to GR-83, graph-svg.md
SV-3, SV-70). The size line and the keys describe the unzoomed image,
except that under `--zoom` the legend `coords` are measured through the
zoomed renderer and on Linux differ from the unzoomed values, as for PNG
and SVG (graph.md GR-81). Rondi's PNG and SVG do not reproduce that Linux
difference yet (RD-006 in `docs/COMPATIBILITY_DEFECTS.md`); PDF and EPS
inherit the same gap until it is fixed for all formats. A graph whose only
items are `COMMENT`s prints nothing, writes no file and exits 0; with a `PRINT` it prints `0x0` and the print
lines and writes no file (`pdf-out-009` to `-012`, `eps-out-009` to `-012`).

**PD-2** (bb; compat). `graph -` writes the document, and nothing else, on
standard output. With a file name the file holds the document and standard
output has the size line (`pdf-out-001`, `-004`).

**PD-3** (bb; compat). `graphv -` prints the keys, `image = BLOB_SIZE:<n>`,
a line feed and the *n* bytes of the document; nothing follows the document.
`graphv FILE` prints the keys without an `image` line and writes the file
(`pdf-out-002`, `-003`).

**PD-4** (bb; compat). A target that cannot be written (an existing
directory, a missing parent directory) prints the size line or the `graphv`
keys, then on standard error

```
OOPS: Cairo has issues it can't even die: error while writing to output stream
```

writes nothing and exits 0, as for SVG (graph-svg.md SV-72; `pdf-out-005`,
`-006`).

**PD-5** (bb; compat). `--lazy` keeps an existing output file that is fresh
by the rule of graph.md GR-84, whatever it holds, and still prints the size
line of the command given (`pdf-out-007`: the second step asks for a title,
prints `201x128`, and the file stays the 201×115 one). A file that is not
fresh is replaced, whatever it holds (`pdf-out-008` overwrites an XML file).

**PD-6** (doc, bb; compat). `--imgformat` accepts exactly `PNG`, `SVG`,
`EPS`, `PDF`, `XML`, `XMLENUM`, `JSON`, `JSONTIME`, `CSV`, `TSV` and `SSV`
(`rrdgraph(1)`). `pdf`, `eps`, `PS` and `EPSF` fail with
`ERROR: unsupported graphics format '<value>'`, exit 1 and nothing on
standard output. The last `--imgformat` wins. The file name does not choose
the format: `graph o.pdf` without the option writes a PNG (`pdf-out-013` to
`-017`).

## 2. PDF document

**PD-10** (bb; reference-only, except where PD-61 says otherwise). The file
starts with `%PDF-1.7` and a comment line of four bytes above 127, and ends
with `%%EOF` and a line feed. It has one page. Its streams are compressed
with Flate, its objects are in object streams and its cross-reference is a
stream. The catalog holds only `/Type` and `/Pages`; the trailer has
`/Root`, `/Info` and `/Size`. The page has `/MediaBox`, `/Contents`,
`/Resources`, `/Parent`, `/StructParents` and a page group
`/Group << /Type /Group /S /Transparency /I true /CS /DeviceRGB >>`. There is
no outline, metadata stream, structure tree, encryption or image.

**PD-11** (bb; compat). The page box. `/MediaBox [ 0 0 W H ]` in points: one
image pixel is one point, and `--zoom` multiplies the box, without rounding
(`--zoom 0.75` of a 201×115 image gives `0 0 150.75 86.25`, `--zoom 2` gives
`0 0 402 230`). There is no `/CropBox`, `/Rotate` or `/UserUnit`.
`--full-size-mode`, `--only-graph`, `--no-legend` and the other layout
options change the box only through the image size (`pdf-doc-001` to `-005`,
`pdf-zoom-001` to `-003`).

**PD-12** (bb; compat for the keys, reference-only for the producer). The
information dictionary has two entries: `/Producer`, which is
`cairo 1.18.4 (https://cairographics.org)` (1.18.6 on macOS), and
`/CreationDate`. There is no `/Creator`, `/Title`, `/Author` or `/ModDate`.

**PD-13** (bb; compat). `/CreationDate` is the time of the run in the local
time zone, in the form of ISO 32000-1 7.9.4: `D:YYYYMMDDHHMMSSZ` when the
offset from UTC is zero and `D:YYYYMMDDHHMMSS-05'00` otherwise, without a
closing apostrophe. `SOURCE_DATE_EPOCH` does not change it (`pdf-doc-011`,
`-012`). Apart from this date, and for EPS the `%%CreationDate` line, two
runs of one command on one host write the same bytes: the capture on
`linux-aarch64` runs every case twice and compares the two files with the
date masked, and no case differed. (The other hosts are replayed once.)

**PD-14** (bb; compat). There is no size limit. `-w 40000 -h 10` writes a
40081×65 point page, `-w 1000000 --only-graph` a 1000000×10 one and
`--zoom 100` a 20100×11500 one, all with exit 0 and nothing on standard
error (`pdf-size-001` to `-003`). ISO 32000-1 Annex C gives 14400 units as
the largest page side Acrobat accepts; the reference does not limit the page
to it.

## 3. PDF drawing

**PD-20** (bb; compat). The page content is the scene of graph-svg.md,
serialized. It paints the same shapes and text as the SVG document of the
same command, in the same order (SV-20), with the same colors, opacities,
pens and geometry. The content stream starts with `1 0 0 -1 0 H cm`, which
turns the default PDF space (origin bottom left, y up) into image
coordinates, so every number after it is the SVG number. A filled shape is a
path and a nonzero fill (`f`), a stroked one a path and `S`; a closed
subpath that is an axis-aligned rectangle may be written with `re`, in
either direction.

`graph-pdf-vectors.py compare-svg` checks this for the 83 PDF vectors that
draw a graph to a file (all groups but `pdf-out` and `pdf-size`), by drawing
each command as SVG too:

| | linux-aarch64 | macos |
|---|---|---|
| shapes equal (path, color, opacity, pen, dashes, gradient) | 83 of 83 | 83 of 83 |
| clips of equal effect (PD-22) | 83 of 83 | 83 of 83 |
| glyph origins equal within 0.02 (PD-30) | 79 | 80 |
| glyph origins up to 0.04 or 0.19 away | 3 (`pdf-zoom-002`, `-003`, `-005`, fractional zoom) | 1 (`pdf-text-008`, a face that is not installed) |
| glyph origins not read (a composite font) | 1 | 2 |

**PD-21** (bb; compat). Numbers. Path coordinates are the SVG coordinates
(on the 1/256 pixel grid, SV-12) written with at most three decimals:
`71.800781` is `71.801`. Text matrices have up to six decimals. Under
`--zoom z` everything is in output units: shapes and text as in SVG (SV-14),
and strokes, which the SVG writes unzoomed under a transform, with
coordinates, pen width and dash lengths multiplied by *z* (`LINE1` at
`--zoom 2` is a 2-wide pen; `dashes=5,3:dash-offset=2` becomes `[10 6] 4`;
`pdf-zoom-001`, `-006`).

**PD-22** (bb; compat, by effect). Clipping. The reference clips some data
elements to a rectangle (`q`, rectangle, `W n`, the element, `Q`), but not
with the rectangles of the SVG (graph-svg.md SV-13), and not always where
the SVG has one. Seen by the validation of this document and by
`compare-svg`: 108 `TICK` strokes that the SVG clips to rectangles such as
(52, 56)–(54, 76) have no clip in the PDF, because the rectangle does not
cut them; a fill that the SVG does not clip has the clip (51, 14)–(167, 76)
in the PDF, which does not cut it either (`pdf-draw-023`); a dashed `LINE1`
is clipped to a right edge of 166 where the SVG's rectangle ends at 167,
and its last dash ends before 166 (`pdf-more-001`). In every one of the 83
commands of PD-20 the two clips leave the same part of the element.

No simple rule for where the reference's PDF puts a clip, and how tight,
was found, and reproducing a library's simplification of clips is not a
goal. So the rule is about the effect: *an element is painted as if clipped
by the rectangle of SV-13*. A writer may emit that rectangle, a tighter one
that does not cut the element's ink, or none where the rectangle does not
cut the ink. The bar compares, for each fill and stroke, the *visible box*:
the bounding box of the element's ink cut by its clip (PD-62). Ink is the
path's bounding box, for a stroke widened by half the pen width (not along a
single butt-capped horizontal or vertical segment). For a dashed stroke of
straight segments the ink is what its dashes paint, and the visible box is
the box of the dashes' parts inside the clip, so a clip in a gap cuts
nothing and a clip into a dash fails at the bar's 0.002, at any pen width
and zoom. The dashes are laid out as poppler and Ghostscript draw them
(checked on small files): each subpath starts the pattern afresh at the
phase; each dash has the stroke's caps at its ends
and a round join where it turns a corner; and where a subpath ends just
as a gap ends, the next dash has no length and its caps still paint (a
dot, for round caps). Miter joins inside a dash are not modelled (no
dashed stroke in the vectors has one). Rendered alone by poppler, and 149
of them by Ghostscript, each of the 1481 distinct dashed strokes of the
reference's PDF vectors has its ink within 1.5 pixels of this box (pixels
of 0.1 point, larger for the strokes of `pdf-size-002`). A dashed curve or
rectangle is taken as solid, which can only fail a clip in one of its
gaps; there is none in the vectors. A clip has to be a rectangle. The
reference does not clip text; a clip around text passes only when it lies
far from the run (PD-63).

**PD-23** (bb; compat). Colors and opacity. Colors are DeviceRGB (`rg` for
fills and text, `RG` for strokes) with each channel the SVG percentage
divided by 100: the defaults are the exact fractions of SV-11 (`0.95`,
`0.56`, `0.87 0.31 0.31`) and a `#rrggbb` channel is *c*/255 with up to six
decimals. Opacity is set through graphics state parameter dictionaries with
`/CA` and `/ca` both equal to the alpha (*a*/255, `0.501961` for `80`; the
default grid is `0.75` and `0.6`, the tag and the watermark `0.3`). A shape
or text whose color has alpha 0 is not painted (SV-15; `pdf-draw-006` to
`-010`).

**PD-24** (bb; compat). Pens. A stroke has the SVG's width, cap, join and
miter limit 10, and its dash array and phase as given: `dashes=7,2,1` is
`[7 2 1] 0 d`, `dashes=4,1,2,1,3` is `[4 1 2 1 3] 0 d`, `dashes=9` is
`[9] 0 d`, `dashes` alone `[5 5] 0 d`, the grid `[1 1] 0 d` (`pdf-more-001`,
`pdf-draw-012`). One array differs in spelling from the SVG: the frame of a
dashed element's legend box is `stroke-dasharray="3"` in SVG and `[3 3] 0 d`
in PDF. An array with an odd number of entries draws the same as the array
written twice (ISO 32000-1 8.4.3.6), so the bar compares dash arrays after
doubling odd ones and either spelling passes.

**PD-25** (bb; compat). Gradients. Each gradient shape (SV-34) is painted as
a clip to its outline and an axial shading (`/ShadingType 2`, DeviceRGB,
`/Extend [ true true ]`) whose `/Coords` are the SVG gradient's
`x1 y1 x2 y2` and whose function is linear (an exponential interpolation
function with exponent 1) from the color of the stop at offset 0 to that of
the stop at offset 1. Under `--zoom` the axis is zoomed with the shape
(`pdf-draw-001`, `-002`, `-005`, `pdf-zoom-004`).

**PD-26** (bb; compat). Gradients with alpha. When a stop has an alpha below
1, the shading is painted through a soft mask (`/SMask` with
`/S /Luminosity`) that holds a gray axial shading along the same axis, from
the first stop's alpha to the second's (`AREA:x#ff000080#0000ff10` gives
0.0627451 to 0.501961, the SVG's stop opacities; `pdf-draw-003`, `-004`).
An area whose first color is fully transparent is not drawn, as in SVG
(SV-125): `AREA:x#00ff0000#ff0000ff:g` has its legend and no shape
(`pdf-more-025`).

## 4. PDF text

**PD-30** (bb; compat). Text is text. Each text run of the SVG (SV-40) is
shown with text operators at the run's origin, on its baseline:

- the origin (the first glyph's position) is the SVG run's first `x`, `y`;
- every glyph starts at the SVG's `<use>` position: the string carries an
  adjustment after each glyph that moves the next one onto the layout's
  position (for the 7 point axis font, 6 points a glyph: `[(0)-15(2)-15…]`).
  The reference writes each adjustment as a whole number (thousandths of
  the text size), so its glyphs land up to half a thousandth of the size
  from where they belong, and that error adds up along a run. On Linux
  `compare-svg` finds the PDF glyph origins within 0.02 of the SVG's at
  zoom 1 and 2, and up to 0.020, 0.039 and 0.035 away in `pdf-zoom-002`
  (`--zoom 0.75`), `-003` and `-005` (`--zoom 1.5`); on macOS within 0.011
  in all zoomed vectors (PD-20). The drift grows with the text size and the
  run's length: a probe with a title, a vertical label and a watermark found
  0.061 at `--zoom 2`, 0.077 at `3` and 0.123 at `4` on Linux (0.023 at `4`
  on macOS). A writer may place each glyph exactly or round as the
  reference does; PD-63 sets the tolerance;
- the text matrix scales by the font size in points (graph.md GR-60) times
  100/72, on a grid of 1/1024, times `--zoom`: 9.722656 for the 7 point axis
  labels, 11.111328 for the legend and the vertical labels, 12.5 for the
  title, 7.638672 for the tag and the watermark;
- horizontal text has angle 0; the vertical label is turned 90 degrees
  counter-clockwise (it reads upward) and the tag 90 degrees clockwise;
  `--vertical-label-angle 270` turns the left label to read downward and
  `--right-axis-label-angle 90` the right label to read upward
  (`pdf-draw-019`, which sets both against their defaults);
- the run has the SVG run's color and opacity;
- blanks are characters of the run: an axis label is `   0`, a legend entry
  with a marker starts with two blanks (not when the entry starts with a
  markup span: `<b>bold</b> &amp; x` is the run `bold & x`, 14 points to
  the right, `pdf-text-004`);
- every character code maps to Unicode through the font's `/ToUnicode` map,
  so `pdftotext` returns the strings: `café (a) \\ b`, `100% (x)`,
  `bold & x`, `(a) \\ [b] <c> %d`.

Runs that follow each other on a line may share one text object, and a run
is split where its font changes (a bold span, a blank drawn in another
font); neither is part of the contract. The vectors therefore define a run
as a maximal sequence of glyphs in which each starts where the one before
ended (PD-63).

**PD-31** (bb; platform-specific, reference-only). Fonts. The reference
embeds a subset of each face it draws with: a simple TrueType font
(`/Subtype /TrueType`, `/FontFile2`, `/WinAnsiEncoding`, a `/BaseFont` with a
six-letter subset tag, a `/ToUnicode` map), and for characters outside that
encoding a composite font (`/Type0`, `/Identity-H`) of the same face
(`αβγ Жд`, `pdf-text-010`). The faces are those of graph-svg.md section 5a:
`DejaVuSansMono` on Linux and `Menlo-Regular` on macOS by default,
`DejaVuSerif` and `Times-Roman` for `Serif`, `DejaVuSansMono-Bold` and
`Menlo-Bold` for a bold span. macOS adds a Type 3 font for blank glyphs, and
embeds the fallback face that draws `日` as a composite font with a CFF
program (`/CIDFontType0`, `/FontFile3`, named `CairoFont-4-1`).
`rrdgraph(1)` says the vector formats offer the fourteen standard PostScript
fonts. No file refers to a standard font without embedding it: a name such
as `Helvetica` selects a host face like any other.

**PD-32** (bb; platform-specific). A character no face has. Linux draws the
box of graph-svg.md SV-80, and in PDF its four hexadecimal digits are text:
`日` (U+65E5) is two runs `65` and `E5` at size 6, one above the other, and
`pdftotext` returns those. macOS draws the glyph of a fallback face and
`pdftotext` returns `日` (`pdf-text-001`).

## 5. Options

**PD-40** (bb; compat). `--interlaced`, `--graph-render-mode mono`,
`--font-render-mode mono` and `light`, `--no-gridfit` and `--add-jsontime`
change nothing: the page box and the scene equal those of the command
without the option (`pdf-opt-001` to `-006`). In particular the grid fitting
of PNG (graph-png.md PN-5) does not apply, with or without `--no-gridfit`.
Every other option acts as in SVG, through the scene. The group `pdf-more`
has one vector for each of `--grid-dash`, `--dynamic-labels`,
`--force-rules-legend`, `--legend-direction`, `--no-minor`, `--alt-y-grid`,
`--alt-autoscale`, `--alt-autoscale-min`, `--alt-autoscale-max`,
`--units-exponent`, `--units-length`, `--units=si`, `--base`,
`--left-axis-format`, `--right-axis-format`, `--right-axis-range`,
`--tabwidth`, `--week-fmt`, `--utc`, `--step`, the `--font` tags `AXIS`,
`LEGEND`, `UNIT` and `WATERMARK`, `SHIFT` and `TEXTALIGN`; `compare-svg`
finds each equal to its SVG (PD-20).

## 6. EPS

**PD-50** (bb, spec; compat). The header. The file is 7-bit text with line
feeds. Its DSC header is, in this order:

```
%!PS-Adobe-3.0
%%Creator: cairo 1.18.4 (https://cairographics.org)
%%CreationDate: Mon Dec 14 02:33:16 2026
%%Pages: 1
%%DocumentData: Clean7Bit
%%LanguageLevel: 3
%%DocumentMedia: 71x41mm 201 115 0 () ()
%%BoundingBox: 0 0 201 115
%%EndComments
```

The first line has no `EPSF-3.0`, which the EPS file format asks for, and
there is no `%%HiResBoundingBox`, `%%Title` or `%%DocumentFonts`.
`%%CreationDate` is the time of the run in the local zone, without a zone.
After the header come `%%BeginProlog` to `%%EndProlog`, `%%BeginSetup` to
`%%EndSetup` (with one `%%BeginResource: font NAME` block per embedded
font), `%%Page: 1 1`, `%%BeginPageSetup`, `%%PageMedia: 71x41mm`,
`%%PageBoundingBox: 0 0 201 115`, `%%EndPageSetup`, the page, `showpage`,
`%%Trailer` and `%%EOF`.

**PD-51** (bb; compat). Sizes. `%%BoundingBox` and `%%PageBoundingBox` are
`0 0` and *W* and *H* rounded up to whole points (150.75×86.25 gives
`151 87`, 301.5×172.5 gives `302 173`). `%%DocumentMedia` has *W* and *H*
rounded to the nearest point, halves up (`151 86`, `302 173`), and before
them, as does `%%PageMedia`, the size in millimetres rounded to the nearest
(`53x30mm`, `106x61mm`). The drawing is flipped about the rounded-up height:
image y 0 is the top of the bounding box, so a fractional height leaves the
unused part at the bottom (`eps-zoom-001` to `-003`).

**PD-52** (bb; compat). `%%LanguageLevel` is `3` for a drawing with images
(PD-54) or gradients, and `2` otherwise: of the EPS files in the vectors,
those with neither have 2, those with images have 3, and the two with a
gradient and no image have 3 (`eps-draw-001`, `-002`).

**PD-53** (bb; compat). An opaque drawing. When nothing in the graph is
translucent, the page paints the scene of the PDF, entry for entry: the same
paths, pens, dashes, clips, gradients (as axial `shfill` shadings) and text
runs (`eps-doc-004` equals `pdf-doc-010`; rasterized by one program the two
are identical, PD-65). PostScript has one current color, written as a gray
when the three channels are equal. The default graph is not opaque: its grid
lines have alpha 0.75 and 0.6 and its tag 0.3. `--color GRID#8f8f8f --color
MGRID#de4f4f --disable-rrdtool-tag` makes it so.

**PD-54** (bb; compat). Translucency. PostScript has no opacity. The
reference draws the opaque elements as vectors, leaves the translucent ones
out, and then paints images of the finished picture over the places the
translucent elements touch. Where the images go follows a rule that
`graph-pdf-vectors.py eps-regions` checks against every EPS vector:

1. Every translucent element (a fill, stroke or text run with alpha below
   1, a gradient with a stop below 1) contributes its ink box (PD-22, with
   a dashed stroke taken as solid; for text, the bounding box of the
   glyphs' ink), grown outward to whole points. For text that box follows
   from the glyphs' hinted outlines in the reference's face, which this
   specification does not fix (`wm` at size 7.64 gives (88, 114)–(98, 118)
   on Linux and (88, 113)–(98, 118) on macOS), so the images it moves are
   compared as a group (PD-64).
2. The union of these rectangles is cut into horizontal bands. A band is a
   maximal range of y over which the covered x intervals stay the same;
   each interval of a band is one rectangle. (Two rectangles that touch
   side by side in a band are one interval.)
3. Each rectangle becomes one image, placed at the rectangle's top left
   corner, sampled at 300 per inch, with as many samples as cover the
   rectangle (the width and height in points times 300/72, rounded up, so
   the image may reach up to 0.24 points past the rectangle). The file even
   says so in a comment before each image, of the form
   `% Fallback Image: x=88 y=114 w=10 h=4 res=300ppi`.
4. The image holds the finished picture inside the rectangle: everything
   drawn there, opaque or not. (Seen in the rasterized files and in the
   images' mean colors; the samples were not compared one by one, and what
   lies under a picture with a transparent background was not examined.)
   Some images are gray and some RGB; which, and why, is reference-only.
5. The images are painted after all the vector content, each under a clip
   to its rectangle, in the order of the bands (top to bottom, left to
   right).

One exception: a translucent background that covers the page and is drawn
first (`--color BACK#ff000080`) is not an image. It is an opaque fill of its
color blended over white (`1 0.498039 0.498039` for that red), and the other
elements follow as usual (`eps-draw-007`).

In the 17 EPS vectors with translucent content that `eps-regions` reads
(the single-step `graph FILE` cases) the rule predicts 8333 rectangles and
the files hold 8333 images, each at its predicted place, on Linux and on
macOS. For the 11 files that have translucent text the check takes the
text's ink box from the images, because the reader has no glyph shapes;
for the others it uses nothing from the EPS. The 201×115 base graph has 51
images, the default 481×155 graph 483. Opaque text stays text; the tag and
the watermark are part of images and are not text.

The capture marks, in each EPS vector, the images that depend on
translucent text: those that are not where the rule puts an image when
only the translucent fills and strokes count (the shapes come from the PDF
of the same command). 19 documents in 18 vectors have such images, from 1
of 1 (`eps-doc-006`, the watermark) to 270 of 483 (`eps-doc-001`, where the
tag's box changes the bands of the grid lines beside it).

**PD-55** (bb; platform-specific, reference-only). Fonts. Text is shown in
embedded Type 42 fonts (the TrueType faces of PD-31, named `DejaVuSansMono`,
`Menlo-Regular`); macOS adds Type 3 fonts for blanks. The page shows text
through procedures of the file's own prolog that are named after the PDF
text operators (`BT`, `Tf`, `Tm`, `Td`, `TJ`) and end in the PostScript
`show`. How the reader of the bar reads text in an EPS is in PD-64.

**PD-56** (bb; compat). The size failure. An image cannot have more than
32767 samples on a side. When a rectangle of PD-54 step 2 (the ink boxes of
step 1, grown outward to whole points, cut into bands) is wider or higher
than 7864 points (7864 × 300/72 is 32766.7 samples, 7865 is more than
32767), the reference prints the size line and

```
OOPS: Cairo has issues it can't even die: invalid value (typically too big) for the size of the input (surface, pattern, etc.)
```

on standard error, leaves a file of zero bytes and exits 0. `graphv FILE`
prints its keys, the same message and leaves the empty file; `graphv -`
prints its keys, no `image` line and no message (`eps-size-015`, `-016`).

The rule is the rectangles, not the page. Neither the image width nor the
graph height decides: a vertical label, which widens the image, and a 9000
point high graph change nothing. For the default graph the widest
rectangle is the band of a translucent horizontal grid line, whose ink
reaches from 2 × `--zoom` points left of the graph area to as far right of
it, so its width is (`-w` + 4) × `--zoom` before it is grown outward. Where
both ends fall on whole points, which they do in the vectors at `--zoom` 1
and 2, the graph fails exactly when (`-w` + 4) × `--zoom` is more than 7864;
elsewhere growing can add a point:

- The default graph fails from `-w 7861`: the band of a grid line is
  *width* + 4 points wide (7864 at `-w 7860`, written; 7865 at `-w 7861`,
  empty; `eps-size-001`, `-002`).
- A vertical label makes the image wider and changes nothing (`-v v`: the
  7957 wide image is written, the 7958 wide one is empty; `-004`, `-005`).
- Without the translucent horizontal grid there is no failure
  (`--y-grid none` at `-w 7861`, `-006`; opaque colors at `-w 20000`,
  `-003`).
- One translucent `HRULE`, which spans the graph width, is written at
  `-w 7864` and fails at `-w 7865`; one translucent `VRULE` likewise at
  `-h 7864` and `-h 7865` (`-007` to `-010`).
- A 9000 point high default graph is written: the vertical grid lines are
  cut into short rectangles by the bands of the horizontal ones
  (`-011`).
- `--zoom` multiplies everything first: `-w 3928 --zoom 2` is written
  ((3928 + 4) × 2 = 7864) and `-w 3929 --zoom 2` fails; the default 400
  wide graph fails at `--zoom 20` (`-012` to `-014`).
- At `--zoom 0.5` a grid line's ink ends on half points: at `-w 15724` it
  reaches from 24.5 to 7888.5, 7864 points, and grown outward it is 24 to
  7889, 7865 points, so the file is empty although (`-w` + 4) × `--zoom`
  is 7864; `-w 15723` is written (`-018`, `-017`).

`eps-regions` predicts the seven empty files among its cases from the PDF
of the same command, and predicts no failure for the files that were
written.

## 7. Compatibility bar

Bytes are not compared: they depend on the Cairo version, the fonts and the
clock. `scripts/graph-pdf-vectors.py check` applies PD-60 to PD-64. PD-65 is
not a gate yet.

**PD-60** (compat). Command output. Standard output, standard error and the
exit status equal the vector's, and so does whether each named file exists,
is empty, or is a PNG. After `image = BLOB_SIZE:<n>` exactly *n* bytes
follow.

**PD-61** (compat). PDF file.

- The first line is `%PDF-1.7` (D7), followed by a comment line with at
  least four bytes above 127 (ISO 32000-1 7.5.2); the file ends with
  `%%EOF`.
- The cross-reference is valid (ISO 32000-1 7.5.4, 7.5.8): `startxref`
  points at a cross-reference table or stream, every entry in use points at
  the object it names, as an object of the file's own and not at bytes
  inside another object's stream, every object in the file is listed, no
  object number is defined twice, in the file or in object streams, and
  every reference the reader follows resolves. The reader
  takes each object from where its cross-reference entry points, as a
  viewer does, so a second definition elsewhere in the file can neither
  replace what a viewer shows nor go unnoticed. The script checks this
  itself, because readers such as poppler repair a broken cross-reference
  without failing. When `pdfinfo` is installed, `check` also
  runs it on every PDF written to a named file (not on standard output) and
  fails the case if it prints a warning or exits with an error. The pinned
  image has no `pdfinfo`, so this extra reading is not part of the CI gate
  (section 8); the script's own cross-reference check is.
- One page; `/MediaBox` equal to the vector's within 0.001; no `/Rotate`
  other than 0.
- The catalog has only `/Type` and `/Pages`, the page only `/Type`,
  `/Parent`, `/MediaBox`, `/Contents`, `/Resources`, and optionally the
  `/Group` and `/StructParents` of PD-10. Any other key (an open action, a
  crop box, a user unit, annotations, a knockout group) fails.
- The information dictionary has exactly `/CreationDate` and `/Producer`;
  the date has the vector's form (`Z`, or an offset without a closing
  apostrophe) and lies within 10 minutes of the run.
- The page holds no image.

**PD-62** (compat). Scene. The page is read into a list with one entry per
painted shape, text run or image, in painting order, in image coordinates:

- a fill: its color and alpha, or its gradient (axis, the two colors, the
  two alphas, that it is linear, that it extends at both ends), its fill
  rule and path;
- a stroke: color, alpha, pen width, cap, join, miter limit (compared only
  for miter joins), dash array and phase (odd arrays doubled, PD-24), and
  path. Pen parameters set through a graphics state parameter dictionary
  (`/LW`, `/LC`, `/LJ`, `/ML`, `/D`) count like the operators;
- for each fill and stroke the visible box of PD-22 in place of the clip:
  a clip passes when it leaves the same box as the reference's, so a clip
  that does not cut the element may be present or absent. A clip that is
  not a rectangle fails, except the outline of a gradient;
- whether a soft mask is in force (only gradients have one, PD-26);
- a text run (PD-63);
- an EPS image (PD-64).

A path is its segments; a closed axis-aligned rectangle is the same
whichever corner and direction it starts from, and a move after the last
segment is ignored. Rondi's list must have the vector's entries in the
vector's order, with every coordinate, width and dash length within 0.002
and every color channel and alpha within 0.002. The tolerance covers the
three-decimal rounding of PD-21; a writer may keep more decimals.

The reader knows the operators and color spaces the reference uses:
DeviceRGB and DeviceGray colors, the path, painting, clip, graphics state,
shading and text-showing operators, and form XObjects. Anything else fails
the case, so that nothing can be painted outside the list: another color
space, a blend mode other than Normal, any other graphics state parameter,
optional content, an inline image, an annotation, a second page, or an
operator such as `Tc`, `Tr`, `T*`, `v`, `y`, `k`. A form XObject is read
but adds entries of its own, so a page that draws through one does not
match either. The reader takes the glyph programs of embedded TrueType,
CFF and composite fonts on trust: it decodes character codes through the
font's Unicode map and does not look at the outlines. A Type 3 font, whose
glyphs are content streams in the file, is read further (PD-63): for each
code shown its /Encoding must name a glyph that /CharProcs has a procedure
for, and a procedure that paints nothing (no fill, stroke, shading, image
or text operator) is accepted only for a character that is a blank; any
other case fails.

**PD-63** (compat). Text. A text run is what one text-showing operation
draws (a string, or an array of strings and adjustments; numbers next to
each other in an array count as their sum), cut where an adjustment moves
the next glyph by more than half an em (a writer may join two runs in one
array that way), and joined to the run before it when it has the same
size, width, angle, shear, mirroring, color and alpha and starts within
0.02 of where that run ended. Inside a run the adjustments are free: they
are what put each glyph at its layout position, and the positions are
compared below. A run's geometry is that of its glyphs' em: the font
matrix (for a Type 3 font, 1000 × its `/FontMatrix`, with its translation,
so that its glyph space is read as 1000 units to the em like every other
font's), the font size, the text matrix and the CTM. A blank Type 3 glyph
(PD-62) paints nothing, so it adds only its advance and does not set the
geometry. Compared with the vector's run:

- its string, decoded through the font's Unicode map, blanks included, is
  equal;
- its origin is within 0.02, the em's height (the size) and width within
  0.002, its angle and its shear within 0.1 degree, and it is not
  mirrored. A Type 3 font whose glyphs are drawn taller, upside down,
  mirrored, sheared or moved by its font matrix fails here; one whose font
  matrix the text matrix undoes passes;
- every glyph's distance from the origin along the baseline is within 0.02
  of the vector's. This is checked inside a string's adjustments too, so a
  glyph moved within a `TJ` array fails. It needs the font's `/Widths`; a
  PDF font without widths the reader can use fails where the vector has
  positions. The vectors have positions for every PDF run except those the
  reference drew in a composite font;
- in a case run with a `--zoom` other than 1 the origin and the glyph
  positions are compared within 0.05 instead: the reference's whole-number
  adjustments put its glyphs up to 0.039 from the layout positions in the
  zoomed vectors (PD-30), so a writer that places them exactly would fail
  0.02. The 0.05 covers the vectors; longer or larger text at a higher
  zoom drifts further (Unsettled);
- it is not clipped: a clip around it passes only when it is a rectangle
  that reaches, on every side of the origin, at least the font size times
  the number of characters plus two, because the reader does not know the
  glyph shapes.

The fonts, their kind and their names are not compared. `pdftotext` is not
part of the gate: the strings and positions above are what it reads, and the
lines of section 9 show what it gives for the reference.

**PD-64** (compat). EPS file.

- The first line and the DSC header comments equal the vector's, in order,
  `%%LanguageLevel` and the sizes included, except the value of `%%Creator`
  and the time in `%%CreationDate`, which must have the reference's form
  and lie within 10 minutes of the run. The page comments (`%%Page`,
  `%%PageMedia`, `%%PageBoundingBox`) are equal, the file is 7-bit, has
  `showpage` and ends with `%%EOF`.
- The scene meets PD-62 and PD-63, for every EPS: the vector content, the
  text and the images, in one order. The reader cannot get glyph widths
  from a PostScript font, so it cannot tell where an EPS run ends: an EPS
  run is cut at each text positioning (`Tm`, `Td`, or a `moveto` before
  `show`) and at an adjustment of more than half an em, and runs are not
  joined. That makes the cutting of EPS text part of the bar, unlike in
  PDF (PD-30): a writer cuts where the vector does (the macOS vectors have
  more cuts than the Linux ones, where blanks are drawn in a Type 3 font,
  PD-55). Glyph positions are not compared. The origin
  is compared where the vector has one; a run that follows a gap of more
  than half an em in one array has no origin the reader can compute, and
  any origin passes there.
- The number of images equals the vector's. Each image's place is where
  its samples land: the box the CTM and the image's `/ImageMatrix` (or the
  matrix operand of the image operator) give the rectangle of its width
  and height in samples, which must be an upright rectangle (an image
  sheared, or turned other than by quarter turns, fails). Its top left
  corner is within 0.002 of the
  vector's and its bottom right corner within 0.25 (one sample at 300 per
  inch is 0.24 points, and the count of samples is rounded up from a
  product that floating point may round either way). Its orientation is
  equal: the corner where the first sample of the first row lands, and
  whether rows run across or down (the reference's are top left, across).
- Each image's mean color is within 0.03 per channel (of 0 to 1) of the
  vector's. This is the picture check that gates: it sees a blank, a
  missing or a misplaced image, and an image that leaves out what lies in
  its rectangle. It does not see detail: the image of the tag has a mean of
  0.839 in DejaVu Sans Mono and 0.849 in Menlo, and an image turned half
  a turn in its samples keeps its mean. The samples must be
  readable for it: hexadecimal or ASCII85 text after the image operator,
  optionally Flate-compressed, 1, 2, 4 or 8 bits per component with rows
  padded to a byte, exactly as many as the image's width and height ask
  for; `/Decode` is applied. (An image's clip to its rectangle, PD-54 step
  5, is not compared. At 32767 samples on a side (`eps-size-001`, `-004`,
  `-007`, `-009`, `-012`, `-017`) the reference writes a one-bit plain
  white image even over translucent lines; there the bar asks only for
  readable samples, so a writer that paints the translucent lines passes
  too. Past 1500 points (`eps-size-001`, `-004`, `-006`, `-011`, `-012`,
  `-017`) the reference scales fallback image coordinates by 1067/256
  samples per point (300.09375 per inch) rather than 300/72, shifting
  narrow grid strokes across 5-to-9-sample boxes and changing their mean
  color by up to 0.292; there the per-channel mean tolerance is 0.30.)
- Images that depend on translucent text are compared as a group. Their
  rectangles follow from the hinted ink of the reference's glyphs (PD-54
  step 1), which this specification does not fix, so a writer whose text
  boxes differ by a point cuts the bands otherwise and writes other
  rectangles, in another number. The vector marks such images (PD-54); in
  a document with marked images, the bar compares the vector content in
  order, finds each unmarked image in order with its place, orientation
  and mean color, and takes the remaining images as the text group. The
  group must exist, have the orientation of the marked images, and have
  their mean color weighted by area within 0.03; its places, number and
  order are not compared, and the document's image count is not either;
  but every image of the group lies inside some marked image grown by 2
  points, and the group covers each marked image shrunk by 2 points (by
  less for an image under 5 points across, so that at least a point
  across of it remains to cover).
  The images still have to follow the vector content. Between Linux and
  macOS, whose faces and some text boxes differ by a point, the group
  means differ by at most 0.019 in the 19 documents concerned, and the
  macOS images meet all these group rules against the Linux vectors.
- Nothing runs outside the page that could paint or change what the page
  means; the rules are below.

What an EPS has to look like for the reader. It does not run the prolog
(between `%%BeginProlog` and `%%EndProlog`); it reads its definitions and
checks what each procedure could do when called. It reads the page between
`%%EndPageSetup` and the last `showpage` as a sequence of operators. The
script names the operator sets below (`POSTSCRIPT_OPERATORS`,
`NEUTRAL_OPERATORS`, `ISO_PROCEDURES` and the procedure tables after
them).

- Outside the prolog, the setup and page setup sections and the page there
  are only comments: nothing before `%%BeginProlog` and nothing after the
  last `showpage`.
- The prolog holds procedure definitions, `/name { … } def` or
  `/name { … } bind def`, and nothing else, except the usual language
  level test `/languagelevel where { pop languagelevel } { 1 } ifelse N lt
  { … quit } if` with N at most the file's `%%LanguageLevel`, which never
  runs where the file's level is supported. No name is defined twice, and
  no PostScript operator name is defined (`fill`, `show`, `setrgbcolor`,
  `dup` and every other operator the script lists).
- A procedure of exactly one PostScript operator (`/m { moveto } bind
  def`) is an alias: the page may call it, and it means that operator. A
  name ISO 32000-1 gives one PostScript operator (`q` for `gsave`, `f` for
  `fill`, and so on: `q Q w J j M d m l c h S f f* n W W* g rg`) may only be
  defined as that alias.
- A name whose ISO meaning takes several operators (`cm re BT ET Tf Tm Td
  Tj TJ`) may be defined as a procedure; the reader then takes it with its
  ISO meaning, after checking what it can do. Every operator the procedure
  reaches, directly, in nested procedures and through the prolog's other
  procedures, must be neutral (operand stack, arithmetic, comparison and
  control, dictionaries, arrays and strings, `currentpoint`, and matrix
  computations: `translate`, `scale` and `rotate` only in their form after
  `matrix`, which changes no state) or one of the operators of its
  meaning: `concat` for `cm`; `moveto`, `lineto`, `rlineto` and
  `closepath` for `re`; none for `BT` and `ET`; the font operators and
  `moveto` for `Tf`, `Tm` and `Td`; `show` for `Tj`; `show` and `rmoveto`
  for `TJ`. It must reach `concat` (`cm`), `moveto` and `closepath`
  (`re`), `setfont` or `selectfont` (`Tf`), `moveto` (`Tm`, `Td`) and
  `show` (`Tj`, `TJ`). It may not define, store or put any protected name
  (an operator, an ISO name, a prolog procedure, or one of the system
  dictionaries such as `userdict`), nor fetch one with `get` or `load`,
  and it may hold no string, array or dictionary constant. Making code or
  names at run time (`cvx`, `cvn`, `load`, `exec`) is not neutral, so it
  fails, and the control operators `if`, `ifelse`, `for`, `repeat`,
  `loop` and `forall` may only run procedure bodies written just before
  them. Names it uses that are none
  of these are taken for data. These checks see which operators a
  procedure can use, not what it computes: a `Tj` or `TJ` procedure that
  rearranges its operand with neutral operators before showing it is not
  seen (Unsettled). Within them the reader trusts the ISO meaning.
- A procedure that calls `image`, `imagemask` or `colorimage` is an image
  procedure: the page may call it as that operator. What it reaches is
  checked the same way, with the image operators, `status` and `flushfile`
  allowed and `put`, `def`, `astore` and `putinterval` refused, no
  constants, and the image operator first in its body, so that it paints
  the image the page describes before it does anything else.
- The setup and page setup sections hold font resources and, outside
  them, only numbers and calls of prolog procedures that reach nothing
  but neutral operators and `setpagedevice` and `currentpagedevice`; no
  definition, no other operand (a dictionary could carry a page device
  hook such as `/EndPage` that paints over the page) and no other
  operator.
- A font resource (`%%BeginResource: font` to `%%EndResource`) builds a
  font: it runs only neutral operators other than `where`, `definefont`
  and `findfont`; it begins only a dictionary it has just made (`N dict begin`, `N dict dup
  begin`) and defines, puts or uses `currentdict` only inside one, so it
  cannot change a dictionary the page reads. Procedures it hands to a
  control operator (`if`, `for` and the like) run there and are checked
  the same way. Its other procedures (a Type 3 font's glyphs and its
  BuildChar) are glyph programs, taken on trust as in PDF.
- On the page the reader accepts: the PostScript operators `gsave`,
  `grestore`, `concat`, `translate`, `scale`, `rotate`, `moveto`, `lineto`,
  `curveto`, `rmoveto`, `rlineto`, `closepath`, `newpath`, `fill`,
  `eofill`, `stroke`, `clip`, `eoclip`, `rectfill`, `rectstroke`,
  `rectclip`, `setlinewidth`, `setlinecap`, `setlinejoin`,
  `setmiterlimit`, `setdash`, `setgray`, `setrgbcolor`, `setcolorspace`,
  `shfill`, `findfont`, `scalefont`, `makefont`, `setfont`, `selectfont`,
  `show`, `image`, `imagemask`, `colorimage`, `def`, `currentfile` and
  `filter`; the aliases, ISO names and image procedures of the prolog,
  with the meanings above (an ISO name the prolog does not define fails);
  and `def` only to name a dictionary (a shading's function) or a data
  source read from `currentfile`, under a name that is not protected.
  PostScript runs what an array or a dictionary holds while building it,
  so only names the page defined (and `currentfile` and `filter`) may
  appear in one; a procedure body has no place on the page. Other PDF
  operators (`gs`, `RG`, `cs`, `sh`, `Do` and the like) fail on an EPS
  page, as does any other operator.
- Fonts are those declared in `%%BeginResource: font` blocks, under the
  key given to `definefont` or their `/FontName`, whatever the names, with
  an encoding that names each glyph by `uniXXXX`, `uXXXX` to `uXXXXXX`, a
  single letter, or one of the glyph names of printable ASCII and a few
  Latin-1 characters the reader lists (`GLYPH_NAMES` in the script). Any
  other name reads as U+FFFD and fails the string comparison, so
  `uniXXXX` is the safe choice.

Image samples are found where the image operator reads them from
`currentfile` through `ASCII85Decode` or `ASCIIHexDecode`, optionally
followed by `FlateDecode`. So a writer can use plain PostScript and names
of its own (`selftest` has such a file, and the reference's own files read
the same with their fonts renamed and plain `image` in place of the
prolog's image procedure). Anything else fails the case.

**PD-65** (not a bar yet; no threshold is set). Pixels.
`scripts/graph-pdf-pixels.py` rasterizes two files with one program at 144 per inch (PDF with `pdftoppm`; EPS, and a
PDF compared with an EPS, with Ghostscript) and computes the figures of
graph-png.md PN-8: the mean SSIM of the luma with 7 by 7 windows, and the
share of pixels differing by more than 16. No rasterizer is in the pinned
image, no Rondi file exists to measure, and the figures below show that a
threshold in the range considered cannot tell a wrong font from a right
one. So no threshold is set. No PDF case has a picture check (the scene of
PD-62 is what gates), and EPS images have only the mean color of PD-64. What the script measured for the
reference itself, over its 18 cases (`render` in the pinned arm64 image and
on macOS, then `measure linux mac` on the host; a rerun gave the same
figures to four decimals):

| Case | EPS against PDF, Linux | PDF, Linux against macOS | EPS, Linux against macOS |
|---|---|---|---|
| opaque | 1.0000, 0.00% | 0.9962, 0.35% | 0.9939, 0.45% |
| opaque-gradient | 1.0000, 0.00% | 0.9982, 0.18% | 0.9965, 0.35% |
| only-graph (no text) | 1.0000, 0.00% | 1.0000, 0.00% | 1.0000, 0.00% |
| base | 0.9714, 2.19% | 0.9964, 0.35% | 0.9916, 0.72% |
| default-size | 0.9492, 3.92% | 0.9983, 0.17% | 0.9963, 0.30% |
| titles | 0.9776, 1.84% | 0.9935, 0.57% | 0.9875, 0.82% |
| dashes | 0.9717, 2.18% | 0.9981, 0.23% | 0.9933, 0.67% |
| stack | 0.9800, 1.78% | 0.9982, 0.20% | 0.9939, 0.63% |
| ticks | 0.9716, 1.74% | 0.9982, 0.20% | 0.9939, 0.63% |
| clip | 0.9813, 2.23% | 0.9982, 0.20% | 0.9939, 0.63% |
| gradient | 0.9728, 1.77% | 0.9982, 0.20% | 0.9939, 0.63% |
| area-alpha | 0.9730, 2.18% | 0.9982, 0.20% | 0.9939, 0.62% |
| gradient-alpha | 0.9734, 1.98% | 0.9982, 0.20% | 0.9937, 0.61% |
| watermark | 0.9687, 2.25% | 0.9967, 0.33% | 0.9902, 0.86% |
| area-gradient-watermark | 0.9765, 1.88% | 0.9984, 0.18% | 0.9923, 0.77% |
| back-alpha | 0.9758, 2.04% | 0.9965, 0.28% | 0.9920, 0.56% |
| zoom-2 | 0.9886, 1.09% | 0.9601, 1.87% | 0.9590, 1.80% |
| zoom-1.5-alpha | sizes differ (PD-51) | 0.9715, 1.39% | 0.9674, 1.47% |

Read as: an opaque EPS is its PDF, pixel for pixel. A translucent EPS
differs from its PDF by 0.949 to 0.989, because its translucent parts are
300 per inch images. Between hosts the only difference is the font, and it
costs 0.002 to 0.013 at zoom 1 (0.04 at zoom 2), so a bar of 0.98 at
zoom 1 passes a wrong face. When Rondi
writes these formats, the same script gives its figures against the
reference, and a bar can be set from them.

**PD-66** (not compared). The bytes, object numbers and order, the
compression and cross-reference form, `/Producer` and `%%Creator`, the font
programs, names and subset tags, how text is cut into text objects, the
PostScript prolog and the names it defines, the number of samples of an EPS
image and their color space, and the detail of what an image shows.

## 8. How the check gates CI

The gate is `python3 -I scripts/graph-pdf-vectors.py check KEY --pending
--rrdtool PATH`, with Rondi's `rrdtool` compatibility link as PATH and the
KEY of the host (`D8`). It runs in `docker/Dockerfile.test`, which has the
pinned RRDtool, Python, `poppler-utils` (`pdfinfo` and `pdftotext`) and
only the pinned fonts: the `ci` job of `.github/workflows/rust.yml` builds
it on x86_64 (KEY `linux-x86_64`) and `ci-arm64` on aarch64 (KEY
`linux-aarch64`). After the workspace tests and release build, the image
runs `selftest`, `check KEY` against the pinned RRDtool (all 158 cases
must pass), `check KEY --pending` against Rondi, `compare-svg` and
`eps-regions KEY`. No CI job runs on macOS; `check macos --pending` is run
by hand, like the macOS SVG figures (156 of 158 match; the 2 listed in
`PENDING` are macOS fallback-font cases).

The Python check is the gate because it is independent of the writer: a
Rust test that reads Rondi's own PDF with Rondi's own reader would confirm
itself. Unit tests in `crates/rondi-cli/src/graph_pdf.rs` and
`graph_eps.rs` cover cross-reference offsets, UTF-16BE `/ToUnicode`
surrogates, soft masks, band decomposition and the 32767-sample refusal.
`PENDING` in `scripts/graph-pdf-vectors.py` lists the host-font and
zoomed-text cases Rondi does not match yet (`SV-80` and `GR-81` on Linux,
`SV-141` on Linux and macOS, `SV-134` on macOS): each pending case is still
run, structural faults (`xref_problems`, unknown operators, `pdfinfo`
errors) still fail it, and a pending case that starts to match fails until
it is removed from `PENDING`.

`check KEY` compares with the expectations of the host named. For the cases
that depend on a non-default face, Rondi's face selection decides which
hosts it can match, as for the SVG vectors.

## 9. Extracted text

RRDtool's own tests `graph4` and `graph5` read a PDF's axis labels back
with `pdftotext`. The rules below state, as black-box facts, what that
extraction gives for the reference's PDFs, so that Rondi's PDFs can be read
the same way. They were derived by writing the vectors' files with
`graph-pdf-vectors.py raw DIR` (in the pinned arm64 image and on macOS)
and running `pdftotext FILE -` (poppler 26.12.0) on them, ignoring empty
lines; both hosts give the same lines.

**PD-70** (bb; compat). Each axis label is a line of its own. The text of a
label is its SVG run without leading blanks (`   0` comes out as `0`), and
a blank between a number and its unit stays: `--base 1024` over values up
to 20000 (`pdf-more-014`) gives the y axis lines `10 k`, `18 k` and
`20 k` (runs `  10 k` and so on), and the same values with the default
base (`pdf-more-011`) give `10000` and `20000`. The base graph
(`pdf-doc-002`) gives `0`, `10`, `20`, the x axis label `02:00`, the legend
`xline` and the tag `RRDTOOL / TOBI OETIKER`, each on its own line.

**PD-71** (bb; compat). Right axis labels are lines of their own too.
`--right-axis 1:0 --right-axis-format "%.0lf u"` (`pdf-more-016`) gives
`0 u`, `10 u` and `20 u` beside the left axis lines `0`, `10`, `20`;
`--right-axis-range 4: --right-axis-format %.1lf --right-axis 0.5:2`
(`pdf-more-017`), which maps the left axis's 0, 10 and 20 to 2.0, 7.0 and
12.0, gives `7.0` and `12.0` and no `2.0`, which lies below the range,
with the same three left axis lines.

Both follow from PD-30 and PD-63 once the labels match the reference's:
real text at the SVG positions, each label a run of its own.

## 10. Platform variation

**PD-80** (bb; platform-specific). What differs between the three hosts:

- The Cairo version in `/Producer` and `%%Creator` (1.18.4 in the Linux
  images, 1.18.6 on macOS).
- The fonts (PD-31, PD-55), and with a non-default face the layout and the
  image size, as in SVG (SV-83): `--font DEFAULT:0:Serif` is 201×115 on
  Linux and 195×115 on macOS.
- Zoomed text (SV-80): at `--zoom 0.75` the y axis labels start at x 16.5 on
  Linux and 15 on macOS; at `--zoom 2` the tag's glyphs are 9 points apart
  on Linux and 10 on macOS, and a vertical label starts 8 points lower on
  macOS (`pdf-zoom-001`, `-002`, `-007`).
- A missing glyph (PD-32).
- The mean color of an EPS image that holds text (PD-64).
- The file size (section 11).
- `linux-x86_64` equals `linux-aarch64` in 156 of the 158 vectors. The two
  others leave the y range to the autoscaler, where the grid differs as in
  graph-svg.md SV-81.

## 11. Measurements

File sizes of the reference's output, from `graph-pdf-vectors.py raw DIR`
in the pinned arm64 image and on macOS (they vary by a byte or two with
the date):

| File | Linux | macOS |
|---|---|---|
| PDF, 201×115 base graph (`pdf-doc-002`) | 7611 bytes | 17187 |
| PDF, 481×155 default graph (`pdf-doc-001`) | 8359 | 17963 |
| EPS, 201×115 base graph, 51 images (`eps-doc-002`) | 46617 | 55054 |
| EPS, opaque graph of PD-53 (`eps-doc-004`) | 15392 | 23982 |

Most of a small PDF is the embedded font; macOS embeds more fonts (PD-31).

## Decisions

The maintainer decided D1 to D7 on 2026-12-13. They are **rondi-policy**:
what Rondi writes where the reference's choice is a property of its
library. D8 is this specification's proposal and awaits the maintainer.

**D1. Text.** Rondi embeds fonts it builds from the scene's glyph outlines,
with a map from character codes to Unicode, so that text is real and
extractable (PD-63). Drawing text only as outlines, and invisible text over
outlines, are out. In PDF that is a font whose glyph procedures are the
outlines (a Type 3 font), with `/Widths` and `/ToUnicode`. In EPS it is a
font resource with an encoding that names each glyph (PD-64). The built-in
bitmap face is embedded the same way.

**D2. Compression.** Streams are written uncompressed first, with no new
crate. EPS image samples are hexadecimal or ASCII85 text without Flate.
Compression can follow through the review `docs/DEPENDENCIES.md` requires;
the bar does not depend on it.

**D3. Producer.** `/Producer` and `%%Creator` name Rondi and its version.

**D4. Dates.** Rondi follows the reference: the current local time, in the
forms of PD-13 and PD-50, with `SOURCE_DATE_EPOCH` ignored.

**D5. Translucency in EPS.** Rondi matches the reference: the rectangles of
PD-54 are rasterized by Rondi's own rasterizer into images at 300 per inch,
painted after the vector content, with the translucent elements left out of
the vectors and the exception for a translucent page background.

**D6. The EPS size failure.** Rondi reproduces PD-56: the message, the
empty file, exit 0, and the `graphv` behavior, by the rule of the
rectangles.

**D7. PDF version.** The header is `%PDF-1.7`; PD-61 requires it.

**D8. The replay.** Section 8: `docker/Dockerfile.test` runs `selftest`,
`check` against the pinned RRDtool, and `check --pending`, `compare-svg`
and `eps-regions` against Rondi on x86_64 and aarch64.

## Intentional non-goals

- Byte identity with the reference, or with another Cairo version.
- The reference's file structure where a reader cannot tell the difference
  (PD-66).
- The reference's clip rectangles in PDF (PD-22): the effect is compared.
- The samples of an EPS image beyond their mean color, until PD-65 is a
  bar.
- Font hinting and the font program embedded (PD-31): the bar asks for the
  same strings at the same glyph positions.

## Unsettled

1. **PD-65.** No pixel bar. PDFs have no picture check; EPS images have the
   mean color only.
2. **The ink box of translucent text (PD-54 step 1).** Taken as the
   bounding box of the glyphs' ink, from two runs: `wm` at size 7.64 with
   origin (88, 118) gives the rectangle (88, 114)–(98, 118) on Linux and
   (88, 113)–(98, 118) on macOS, and the tag gives a column 7 points wide.
   It follows from the reference's hinted glyph extents, which cannot be
   derived from the scene, so the images it moves are not compared one by
   one (PD-64: 19 documents in 18 vectors compare them as a group), and
   `eps-regions` takes text boxes from the images. A rule a writer could
   follow exactly, from outlines without hinting, is not known.
3. **What an image shows at its edges.** Whether an element that crosses a
   rectangle's edge is cut exactly there in both the image and the vectors
   was not examined; the mean color would not show it.
4. **Runs in a composite font.** The reader decodes their strings but not
   their widths, so their glyph positions are not in the vectors
   (`pdf-text-010`, and `pdf-text-001` on macOS).
5. **Glyph positions in EPS.** Not read (PD-64): a glyph moved inside an
   EPS `TJ` array is not seen. Reading them would need the advance widths
   of the embedded Type 42 and Type 3 fonts.
6. **Miter joins.** Every stroke with a miter join in the vectors is a
   single segment, as in SVG (SV-13), so the ink box of PD-22 was not
   tested for a mitered corner, and a dash that turns a mitered corner is
   not modelled.
7. **Operands rewritten inside a trusted procedure.** PD-64 checks which
   operators an EPS `Tj`, `TJ` or other ISO procedure can use, not what it
   computes, so one that replaces or reorders the string it is given with
   neutral operators before showing it passes. Seeing it would need the
   reader to run the prolog.
8. **Glyph drift at other zooms.** The 0.05 of PD-63 for zoomed cases is
   the vectors' largest drift (0.039) with a margin. The reference's drift
   grows with the text size and the run's length (0.123 at `--zoom 4` in a
   probe), so a writer that places glyphs exactly would not match the
   reference there within 0.05; a test of such a graph would need a larger
   tolerance or the reference's rounding.
9. **Native x86_64.** The amd64 image ran under emulation, as for SVG.
10. **Type 3 fonts in the vectors.** The reference writes Type 3 fonts only
   on macOS, for blanks, with a glyph space of one unit to the em; the
   rules of PD-62 and PD-63 for Type 3 glyphs that paint were checked on
   the self-test's font only.
11. **Other readers.** Files were opened with poppler and Ghostscript, and
   by the validation with qpdf. Whether print pipelines that require
   `EPSF-3.0` in the first line accept the reference's EPS was not tested;
   Rondi keeps the reference's line.
