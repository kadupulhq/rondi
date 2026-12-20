# PDF and EPS graph output

- Branch: `docs/graph-pdf-spec` (specification and vectors); the
  implementation branch is not started
- Pull request: none yet
- Replaces: new feature (Rondi refuses `--imgformat PDF` and `EPS`)

## Investigation context

- Who: Claude (Fable 5.2), an agent session started for this investigation
  on 2026-12-13; a second agent reviewed the first draft and a third
  validated it, and their findings were worked in by the first; a later
  agent session (Claude, Opus 5.5) finished that work from the first
  session's uncommitted state, under the same rules; a third session
  (Claude, Opus 5.5) worked in the findings of a second validation and of
  its independent review
- Read:
  - `AGENTS.md`, `docs/PROVENANCE.md`, `docs/plans/graph-rendering.md`,
    `docs/ROADMAP.md`, `docs/compatibility/README.md`, `graph-svg.md`,
    `graph-png.md` and parts of `graph.md`; `scripts/graph-svg-vectors.py`;
  - `rrdgraph(1)`;
  - the PDF 1.7 reference (ISO 32000-1) and Adobe's PostScript language,
    document structuring and EPS specifications, from memory of the
    published texts (the validator checked the ISO section numbers cited;
    the Adobe documents are cited by title only);
  - black-box runs of RRDtool 1.11.0 on macOS and in the pinned Linux
    images (arm64, and amd64 under emulation), and the PDF, EPS, SVG and
    PNG files those runs wrote, read with the reader in
    `scripts/graph-pdf-vectors.py`, poppler and Ghostscript;
  - RRDtool's shell test scripts `tests/graph4` and `tests/graph5`, and
    `tests/functions`, the shell helpers they source; all three were also
    run (by the first session); the third session read `graph4` and
    `graph5` once more, only to compare their commands with the vectors'
    (Exposure 1);
  - the validator's probe scripts and logs.
- Not opened: any RRDtool C source, and any Cairo, Pango, fontconfig or
  FreeType source.
- Produced: `docs/compatibility/graph-pdf.md` rules PD-1 to PD-80,
  `scripts/graph-pdf-vectors.py`, `scripts/graph-pdf-pixels.py`,
  `crates/rondi-cli/tests/data/graph_pdf_vectors.json` (156 vectors)

## Implementation context

- Who: not started; to be a different agent or person
- Given: the specification, the vector table and the scripts above
- Did not open: to be recorded
- Produced: to be recorded

## Exposure

Two things reached the investigation that are not specifications or plain
output, and both are recorded so that a reviewer can judge them.

1. RRDtool's shell test scripts `tests/graph4` and `tests/graph5`, and
   the helper file `tests/functions` they source (GPL, shell, not C), were
   read and run by the first session. An earlier draft of PD-70 and PD-71
   (in this branch's history) quoted their patterns and thresholds; on the
   maintainer's instruction both rules were restated as black-box facts:
   `pdftotext` output of the reference's PDFs for existing vectors
   (`pdf-doc-002`, `pdf-more-011`, `-014`, `-016`, `-017`), written with
   `graph-pdf-vectors.py raw` in the pinned arm64 image and on macOS and
   read with the host's poppler, tagged `bb`.

   An earlier version of this note said that no command from the scripts
   was in the vector table. That was not true: the second validation found
   that `pdf-draw-019` had `graph5`'s label angle command (options, values
   and order) and `pdf-more-017` its right axis command apart from one
   value; `pdf-draw-018` also had its pair of axis labels. The third
   session replaced the three with commands designed from the rules they
   test (the opposite angles, a right axis mapping and range of their own,
   other labels and option order), re-recorded the table on the three
   hosts and restated PD-30 and PD-71 from the new vectors. It then
   compared every vector command and the fixture's commands with every
   command in `graph4` and `graph5`, by their option and value pairs and
   their element arguments (a script in its scratch directory; the files
   were read only for this comparison). What remains in common: `--imgformat
   PDF`; `--right-axis 1:0` in `pdf-more-016`, the identity mapping; and
   `--step 60` in the fixture's `create` commands, which come from the SVG
   vectors' fixture. No pattern, threshold or other text from the three
   files is in the specification or the scripts, and none of the files is
   in the repository.
2. The files the reference wrote contain Cairo's PostScript prolog and
   embedded font programs. They stayed in scratch directories and are not
   in the repository. The specification describes the prolog only by its
   DSC comments and by the fact that it defines procedures named after PDF
   content operators; it quotes one comment line the reference writes
   before each image (`% Fallback Image: ...`), as observed output; the
   scripts do not read that comment.

   The reader's dependencies on names private to the reference or its
   library: none. The scripts contain no name from the prolog and no font
   or resource name; grepping them for `cairo`, `CairoFont`, `f-0-0` and
   `Fallback Image` finds only the sentences that say no Cairo source was
   read. Two private names appear in the repository as observed output and
   are not used by the reader: `CairoFont-4-1`, the name of the macOS
   fallback font (graph-pdf.md PD-31, and the vector table's `fonts`
   member, which records the fonts each host embedded and is not
   compared), and the `% Fallback Image` comment (PD-54). The names the
   reader does rely on are public: DSC comments (`%%BeginProlog`,
   `%%EndProlog`, `%%BeginResource: font`, `%%EndResource`,
   `%%EndPageSetup`, and the header comments it compares) and `showpage`;
   PostScript operator, filter, font and image dictionary names
   (`definefont`, `/FontName`, `/FontType`, `/Encoding`, `Width`,
   `Height`, `BitsPerComponent`, `Decode`, `currentfile`,
   `ASCII85Decode`, `ASCIIHexDecode`, `FlateDecode`); the content
   operator, font (`/Widths`, `/FirstChar`, `/ToUnicode`), stream and
   cross-reference names of ISO 32000-1; and glyph names (`uniXXXX` and a
   short list of common ones). Names the file's prolog defines as a
   one-operator procedure, or as a procedure that calls `image`, are
   learnt from the file. Renaming the reference's fonts and
   replacing its image procedure with plain `image` leaves the facts the
   reader returns unchanged (checked on `eps-doc-002`), and the validator's
   alteration that renames the fonts passes `check`.

No source was seen.

## Verification

- `python3 -I scripts/graph-pdf-vectors.py check KEY` passes for the
  reference on `macos`, `linux-aarch64` and `linux-x86_64` (158 of 158).
- `python3 -I scripts/graph-pdf-vectors.py selftest` passes (99 checks)
  on macOS and in both Linux images.
- `compare-svg` and `eps-regions` give the figures in graph-pdf.md PD-20
  and PD-54 on Linux arm64 and macOS.
- The table was captured with `write linux-aarch64` in the pinned image and
  re-recorded with `record-platform` on macOS and `linux-x86_64` (36 and 2
  expectations of their own) after the second validation's findings were
  worked in; no case is `unstable` or `bytes-differ`.
- The dash model of PD-22 was checked against renderers: each of the 1481
  distinct dashed strokes of the reference's PDF vectors, drawn alone, was
  rasterized by poppler (149 also by Ghostscript), and its ink lies within
  1.5 pixels of the model's box.
- Alterations of the reference's files (the second validator's `fake2`
  stand-in, extended with alterations for the new rules, run in a
  throwaway container of the arm64 image) were replayed against `check`:
  99 runs. The seven that change nothing a viewer shows pass (`none`,
  `eps_none`, a rectangle as a path, a color through `cs`, a gray through
  `g`, a `TJ` array split in two, a `-600 600` pair in an array). Seven
  pass by design: renaming the EPS fonts; moving each text matrix by 0.01
  (within 0.02); changing one adjustment by 1.5 thousandths of an em (0.015
  at zoom 1, and within the 0.05 of zoomed cases); moving a glyph inside an
  EPS `TJ` array (EPS glyph positions are not read); widening EPS images by
  0.2 points (within 0.25); and turning EPS image samples half a turn or
  making them uniform (only their mean is compared). The other 85 are
  caught, among them an image moved, halved or flipped through
  `/ImageMatrix`, every EPS prolog, setup, resource and page definition the
  first validation passed, painting after `showpage`, an ISO procedure that
  paints through a helper, an array that paints on the page, an object
  number defined twice (either copy listed), and a clip into the ink of a
  wide dashed stroke, at zoom 1 and at `--zoom 100`.
- `python3 -I scripts/check-provenance.py` exits 0.
- Nothing was run against Rondi, which does not write these formats yet.
