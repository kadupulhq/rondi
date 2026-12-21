#!/usr/bin/env python3
"""Capture PDF and EPS graph vectors from a reference rrdtool.

Usage (run with `python3 -I`):
  scripts/graph-pdf-vectors.py write KEY [--rrdtool PATH]
      Capture every case and replace the table. The table's reference is
      the pinned Linux aarch64 container, so run it there with KEY
      linux-aarch64, the repository mounted read-write.
  scripts/graph-pdf-vectors.py record-platform KEY OUT [--rrdtool PATH]
      Replay the table's cases on another host (KEY macos or linux-x86_64)
      and write the results that differ from the table to OUT.
  scripts/graph-pdf-vectors.py merge-platform KEY FILE
      Store the results of record-platform in the table.
  scripts/graph-pdf-vectors.py check KEY [--rrdtool PATH]
      Replay the table with any executable (the reference, or Rondi through
      its `rrdtool` compatibility link) and report, per case, what differs
      under the compatibility bar of docs/compatibility/graph-pdf.md (PD-60
      to PD-64). Exit 1 if any case differs. Opens each PDF with pdfinfo as
      well when pdfinfo is installed.
  scripts/graph-pdf-vectors.py compare-svg [--rrdtool PATH]
      Draw the command of each PDF vector as SVG too and compare the two
      scenes (PD-20, PD-22, PD-30).
  scripts/graph-pdf-vectors.py eps-regions KEY [--rrdtool PATH]
      Draw the command of each EPS vector as PDF too and compare the EPS
      images with the rectangles PD-54 predicts, and the empty files with
      the size rule of PD-56.
  scripts/graph-pdf-vectors.py facts FILE...
      Print the facts this script reads from PDF or EPS files, as JSON.
  scripts/graph-pdf-vectors.py raw DIR [--rrdtool PATH]
      Write every case's unnormalized output to DIR, for analysis and for
      scripts/graph-pdf-pixels.py.
  scripts/graph-pdf-vectors.py selftest
      Check the reader and the bar against small files built in the
      script: faults the bar has to see and files it has to accept.

Where to run it. The reference chooses fonts from whatever is installed, so
its output changes when a package brings fonts along (installing Ghostscript
in the pinned image raises the font files fontconfig lists from 8 to 117
and changes which face draws some characters). Run the reference only in
an image with the pinned fonts and nothing else. This script needs nothing
but Python there. Rasterizers and inspection tools (poppler, Ghostscript,
qpdf) belong in another container or on the host, working on files written
by `raw DIR` to a mounted directory. The table records the number of font
files of each capture host, and `check` warns when the number differs.

The table is crates/rondi-cli/tests/data/graph_pdf_vectors.json, described
by docs/compatibility/graph-pdf.md (rules PD-n). It holds no output of the
reference: each PDF or EPS is reduced to facts (page box, metadata form,
fonts, and the drawing as a list of shapes, text runs and images in image
coordinates). Every case runs in a fresh copy of the fixture directory of
scripts/graph-svg-vectors.py (f.rrd and e.rrd restored from XML dumps),
with TZ=UTC, LC_ALL=C and no RRD_DEFAULT_FONT unless the case sets `env`.
Each case runs twice; one whose facts differ between the runs is tagged
`unstable`, one whose bytes differ apart from the creation date
`bytes-differ`.

What the readers accept. A PDF is read through its objects and its page's
content stream, with the operators of ISO 32000-1 that draw paths, text,
shadings and form XObjects in DeviceRGB or DeviceGray. An EPS page (between
%%EndPageSetup and showpage) is read as a sequence of operators, without
running the prolog: the PostScript path, painting, clip, graphics state,
coordinate, `show`, `image` and `shfill` operators; any name the prolog
defines as a procedure of one such operator; any name it defines as a
procedure that calls `image`; and the names ISO 32000-1 gives the same
operations in a PDF content stream (q Q cm w J j M d m l c h re S f f* n W
W* BT ET Tf Tm Td Tj TJ g rg), which a prolog may define with those
meanings. Fonts are found in `%%BeginResource: font` blocks under any
name. Anything else is reported and fails the bar.

The readers were written from the PDF 1.7 reference (ISO 32000-1) and the
PostScript language and document structuring conventions as published by
Adobe. No RRDtool, Cairo or Pango source was read.
"""

from __future__ import annotations

import argparse
import base64
import calendar
import hashlib
import itertools
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TABLE = ROOT / 'crates/rondi-cli/tests/data/graph_pdf_vectors.json'

# ------------------------------------------------------------ fixture


def updates(start: int, step: int, count: int, value) -> list[str]:
    return [f'{start + step * (i + 1)}:{value(i + 1)}' for i in range(count)]


# The fixture of scripts/graph-svg-vectors.py: x = i, y = (-1)^i * 10 * i,
# row 8 unknown.
SEED = {
    'f.xml': [
        ['create', 'f.rrd', '--start', '1000000000', '--step', '60',
         'DS:x:GAUGE:120:U:U', 'DS:y:GAUGE:120:U:U',
         'RRA:AVERAGE:0.5:1:30', 'RRA:MAX:0.5:1:30'],
        ['update', 'f.rrd'] + updates(
            1000000000, 60, 20,
            lambda i: f'{i}:{(-1) ** i * 10 * i}' if i != 8 else 'U:U'),
    ],
    'e.xml': [
        ['create', 'e.rrd', '--start', '1000000000', '--step', '60',
         'DS:x:GAUGE:120:U:U', 'RRA:AVERAGE:0.5:1:30'],
    ],
}
FIXTURE = [['restore', 'f.xml', 'f.rrd'], ['restore', 'e.xml', 'e.rrd']]
DIRS = ['sub']
FILE_TIME = 1000000000


def base_env() -> dict[str, str]:
    env = {k: v for k, v in os.environ.items()
           if k not in ('RRDCACHED_ADDRESS', 'TZ', 'LANG', 'RRD_LOCKING',
                        'RRD_DEFAULT_FONT', 'SOURCE_DATE_EPOCH')
           and not k.startswith('LC_')}
    env.update(TZ='UTC', LC_ALL='C')
    return env


def build_seed(binary: str) -> dict[str, str]:
    files: dict[str, str] = {}
    with tempfile.TemporaryDirectory() as tmp:
        env = base_env()
        for name, commands in SEED.items():
            for command in commands:
                subprocess.run([binary] + command, cwd=tmp, env=env,
                               check=True)
            files[name] = subprocess.run(
                [binary, 'dump', commands[0][1]], cwd=tmp, env=env,
                check=True, capture_output=True, text=True).stdout
    return files


def setup(binary: str, fixture: Path, files: dict[str, str]) -> None:
    for name in DIRS:
        (fixture / name).mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        (fixture / name).write_text(text, encoding='utf-8')
    for command in FIXTURE:
        subprocess.run([binary] + command, cwd=fixture, env=base_env(),
                       check=True)
    for path in fixture.iterdir():
        os.utime(path, (FILE_TIME, FILE_TIME))


# --------------------------------------------------------------- cases

CASES: list[dict] = []
RANGE = ['--start', '1000000000', '--end', '1000001200']
DEFS = ['DEF:x=f.rrd:x:AVERAGE', 'DEF:y=f.rrd:y:AVERAGE']
SMALL = ['-w', '120', '-h', '60']
# Fixed limits, so that the y grid does not depend on the host
# (graph-svg.md SV-81).
LIM = ['-l', '0', '-u', '25', '-r']
LINE = 'LINE1:x#ff0000:xline'
# Colours without alpha for everything the default graph draws
# translucent, and no tag: nothing in such a graph needs transparency.
OPAQUE = ['--disable-rrdtool-tag', '--color', 'GRID#8f8f8f',
          '--color', 'MGRID#de4f4f']


def case(group: str, rules: str, *steps, env: dict | None = None) -> None:
    norm = [step if isinstance(step, dict) else {'args': list(step)}
            for step in steps]
    entry = {'group': group, 'rules': rules, 'steps': norm, 'tags': []}
    if env:
        entry['env'] = env
    CASES.append(entry)


def body(*args: str, size: list[str] | None = None,
         lim: bool = True) -> list[str]:
    return ((SMALL if size is None else size) + (LIM if lim else [])
            + RANGE + DEFS + list(args))


def doc(fmt: str, group: str, rules: str, *args: str,
        size: list[str] | None = None, lim: bool = True,
        env: dict | None = None) -> None:
    """`graph FILE` and the facts of the file it writes."""
    name = 'o.' + fmt.lower()
    case(f'{fmt.lower()}-{group}', rules,
         {'args': ['graph', name, '--imgformat', fmt]
          + body(*args, size=size, lim=lim), 'inspect': [name]}, env=env)


def cases() -> list[dict]:
    CASES.clear()

    def pdf(group: str, rules: str, *args: str, **kwargs) -> None:
        doc('PDF', group, rules, *args, **kwargs)

    def eps(group: str, rules: str, *args: str, **kwargs) -> None:
        doc('EPS', group, rules, *args, **kwargs)

    # ---- PDF: document and page
    pdf('doc', 'PD-10 PD-11 PD-20', LINE, size=[], lim=False)
    pdf('doc', 'PD-10 PD-11 PD-20', LINE)
    pdf('doc', 'PD-11 PD-20', 'LINE1:x#ff0000', '--only-graph')
    pdf('doc', 'PD-11', LINE, '--full-size-mode', '-w', '300', '-h', '150',
        size=[])
    pdf('doc', 'PD-11 PD-20', LINE, '--no-legend')
    pdf('doc', 'PD-20', LINE, '--border', '0')
    pdf('doc', 'PD-20', LINE, '--border', '3')
    pdf('doc', 'PD-20 PD-30', LINE, '-t', 'A Title', '-v', 'vertical')
    pdf('doc', 'PD-20 PD-30', LINE, '--watermark', 'my watermark')
    pdf('doc', 'PD-20 PD-23', LINE, *OPAQUE)
    pdf('doc', 'PD-12 PD-13', LINE, env={'TZ': 'America/New_York'})
    pdf('doc', 'PD-13', LINE, env={'SOURCE_DATE_EPOCH': '1000000000'})
    # ---- PDF: zoom
    pdf('zoom', 'PD-11 PD-21', LINE, '--zoom', '2')
    pdf('zoom', 'PD-11 PD-21', LINE, '--zoom', '0.75')
    pdf('zoom', 'PD-11 PD-21', LINE, '--zoom', '1.5')
    pdf('zoom', 'PD-21 PD-25', 'AREA:x#ff0000#0000ff:g', '--zoom', '2')
    pdf('zoom', 'PD-21 PD-22', 'LINE3:y#00ff00:y', '--zoom', '1.5')
    pdf('zoom', 'PD-21 PD-24',
        'LINE1:x#ff0000:d:dashes=5,3:dash-offset=2', '--zoom', '2')
    pdf('zoom', 'PD-21 PD-30', LINE, '-v', 'vertical label', '--zoom', '2')
    # ---- PDF: drawing
    pdf('draw', 'PD-25', 'AREA:x#ff0000#0000ff:grad', '-t', 'Title')
    pdf('draw', 'PD-25', 'AREA:x#ff0000#0000ff:grad:gradheight=20')
    pdf('draw', 'PD-25 PD-26', 'AREA:x#ff000080#0000ff10:g')
    pdf('draw', 'PD-25 PD-26', 'AREA:x#ff0000#0000ff00:g')
    pdf('draw', 'PD-25', 'AREA:x#ff0000#0000ff:g', '--slope-mode')
    pdf('draw', 'PD-23', 'AREA:x#00ff0080:a', 'LINE2:x#0000ff40:b')
    pdf('draw', 'PD-23', 'AREA:x#00ff0000:a', 'LINE1:x#ff000000:b')
    pdf('draw', 'PD-23', LINE, '--color', 'BACK#ff000080')
    pdf('draw', 'PD-23', LINE, '--color', 'BACK#00000000', '--color',
        'CANVAS#00000000')
    pdf('draw', 'PD-23', LINE, '--color', 'FONT#00ff0000')
    pdf('draw', 'PD-23', LINE, '--color', 'GRID#12ab34', '--color',
        'FONT#00f', '--color', 'ARROW#00ff00', '--color', 'AXIS#ff00ff',
        '--color', 'FRAME#0000ff', '--color', 'SHADEA#ff0000', '--color',
        'SHADEB#00ff00', '--color', 'MGRID#000000')
    pdf('draw', 'PD-24', 'LINE1:x#ff0000:d:dashes=5,3:dash-offset=2',
        'LINE2:x#0000ff:e:dashes')
    pdf('draw', 'PD-22', 'LINE3:y#00ff00:y', 'LINE2.5:x#ff0000:x')
    pdf('draw', 'PD-20 PD-24', 'TICK:x#0000ff:0.3:t', 'HRULE:12#00ff00:h',
        'VRULE:1000000600#ff00ff:v:dashes=2,2')
    pdf('draw', 'PD-20', 'AREA:x#00ff00:a', 'AREA:x#0000ff:b:STACK',
        'LINE1:x#000000::STACK')
    pdf('draw', 'PD-20', LINE, '--slope-mode')
    pdf('draw', 'PD-20', 'LINE1:x#ff0000:x', '-o', '-l', '1', '-u', '100',
        '-r', lim=False)
    pdf('draw', 'PD-20 PD-30', LINE, '-v', 'rate', '--right-axis', '2:5',
        '--right-axis-label', 'count')
    # Both labels turned the other way from their defaults.
    pdf('draw', 'PD-30', LINE, '--right-axis-label-angle', '90',
        '--right-axis', '0.5:3', '-v', 'down', '--vertical-label-angle',
        '270', '--right-axis-label', 'up')
    pdf('draw', 'PD-20', LINE, '--x-grid',
        'MINUTE:5:MINUTE:10:MINUTE:10:0:%H\\:%M')
    pdf('draw', 'PD-20', LINE, '--x-grid', 'none', '--y-grid', 'none')
    pdf('draw', 'PD-20', LINE, '--legend-position=east')
    pdf('draw', 'PD-20', 'LINE1:x#ff0000:one', 'LINE1:y#00ff00:two',
        'AREA:x#0000ff80:three\\n', 'COMMENT:c1\\n',
        'GPRINT:x:AVERAGE:avg %.1lf')
    # ---- PDF: text
    pdf('text', 'PD-30 PD-32', 'LINE1:x#ff0000:caf\u00e9 (a) \\\\ b', '-t',
        '\u00fc\u00f1 \u65e5 \u20ac')
    pdf('text', 'PD-30', 'LINE1:x#ff0000:(a) \\\\ [b] <c> %d', '-t',
        '100% (x)')
    pdf('text', 'PD-30', 'LINE1:x#ff0000:a\\tb\\tc')
    pdf('text', 'PD-30 PD-31', 'LINE1:x#ff0000:<b>bold</b> &amp; x',
        '--pango-markup')
    pdf('text', 'PD-31', LINE, '--font', 'DEFAULT:0:Serif')
    pdf('text', 'PD-31', LINE, '-t', 'Title', '--font', 'TITLE:14:')
    pdf('text', 'PD-31', LINE, env={'RRD_DEFAULT_FONT': 'Serif'})
    pdf('text', 'PD-31', LINE, '--font', 'DEFAULT:0:NoSuchFontAnywhere')
    pdf('text', 'PD-30', 'LINE1:x#ff0000:' + 'abcdefghij' * 8)
    pdf('text', 'PD-31', 'LINE1:x#ff0000:\u03b1\u03b2\u03b3 \u0416\u0434')
    # ---- PDF: options without effect
    pdf('opt', 'PD-40', LINE, '--interlaced')
    pdf('opt', 'PD-40', LINE, '--graph-render-mode', 'mono')
    pdf('opt', 'PD-40', LINE, '--font-render-mode', 'mono')
    pdf('opt', 'PD-40', LINE, '--font-render-mode', 'light')
    pdf('opt', 'PD-40', LINE, '--no-gridfit')
    pdf('opt', 'PD-40', LINE, '--add-jsontime')
    # ---- PDF: one case for each remaining group of options and elements
    more = 'more'
    pdf(more, 'PD-24', 'LINE1:x#ff0000:a:dashes=7,2,1',
        'LINE1:y#00ff00:b:dashes=4,1,2,1,3', 'LINE2:x#0000ff:c:dashes=9')
    pdf(more, 'PD-24', LINE, '--grid-dash', '2:3')
    pdf(more, 'PD-20', LINE, '--dynamic-labels')
    pdf(more, 'PD-20', LINE, 'HRULE:10#0000ff:rule', '--force-rules-legend')
    pdf(more, 'PD-20', 'LINE1:x#ff0000:one\\n', 'LINE1:y#00ff00:two\\n',
        '--legend-direction=bottomup')
    pdf(more, 'PD-20', LINE, '--no-minor')
    pdf(more, 'PD-20', LINE, '--alt-y-grid', lim=False)
    pdf(more, 'PD-20', LINE, '--alt-autoscale', lim=False)
    pdf(more, 'PD-20', LINE, '--alt-autoscale-min', lim=False)
    pdf(more, 'PD-20', LINE, '--alt-autoscale-max', lim=False)
    pdf(more, 'PD-30', 'CDEF:k=x,1000,*', 'LINE1:k#ff0000:k',
        '--units-exponent', '0', lim=False)
    pdf(more, 'PD-30', LINE, '--units-length', '8')
    pdf(more, 'PD-30', 'LINE1:x#ff0000:x', '-o', '--units=si', '-l', '1',
        '-u', '100', '-r', lim=False)
    pdf(more, 'PD-30', 'CDEF:k=x,1000,*', 'LINE1:k#ff0000:k', '--base',
        '1024', lim=False)
    pdf(more, 'PD-30', LINE, '--left-axis-format', '%.1lf')
    pdf(more, 'PD-30', LINE, '--right-axis', '1:0', '--right-axis-format',
        '%.0lf u')
    # The right axis maps the left's 0, 10 and 20 to 2.0, 7.0 and 12.0;
    # the range drops the first.
    pdf(more, 'PD-30 PD-71', LINE, '--right-axis-range', '4:',
        '--right-axis-format', '%.1lf', '--right-axis', '0.5:2')
    pdf(more, 'PD-30', 'LINE1:x#ff0000:a\\tb\\tc', '--tabwidth', '20')
    case('pdf-more', 'PD-30',
         {'args': ['graph', 'o.pdf', '--imgformat', 'PDF'] + SMALL + LIM
          + ['--start', '1000000000', '--end', '1001000000',
             '--week-fmt', 'KW %V'] + DEFS + [LINE], 'inspect': ['o.pdf']})
    pdf(more, 'PD-30', LINE, '--utc', env={'TZ': 'America/New_York'})
    pdf(more, 'PD-20', LINE, '--step', '120')
    pdf(more, 'PD-31', LINE, '-t', 'T', '-v', 'v', '--watermark', 'w',
        '--font', 'AXIS:9:', '--font', 'LEGEND:10:', '--font', 'UNIT:9:',
        '--font', 'WATERMARK:7:')
    pdf(more, 'PD-20', 'LINE1:x#ff0000:x', 'SHIFT:x:120',
        'LINE1:x#0000ff:shifted')
    pdf(more, 'PD-30', 'TEXTALIGN:right', 'LINE1:x#ff0000:x\\n',
        'COMMENT:comment\\n')
    pdf(more, 'PD-26', 'AREA:x#00ff0000#ff0000ff:g')
    # ---- PDF: sizes
    pdf('size', 'PD-14', LINE, '-w', '40000', '-h', '10', size=[])
    pdf('size', 'PD-14', LINE, '--zoom', '100')
    pdf('size', 'PD-14', 'LINE1:x#ff0000', '--only-graph', '-w', '1000000',
        '-h', '10', size=[])

    # ---- EPS
    eps('doc', 'PD-50 PD-51 PD-52', LINE, size=[], lim=False)
    eps('doc', 'PD-50 PD-51 PD-52', LINE)
    eps('doc', 'PD-51 PD-53', 'LINE1:x#ff0000', '--only-graph')
    eps('doc', 'PD-53', LINE, *OPAQUE)
    eps('doc', 'PD-53 PD-54', LINE, '--disable-rrdtool-tag')
    eps('doc', 'PD-53 PD-54', LINE, *OPAQUE, '--watermark', 'wm')
    eps('doc', 'PD-53', LINE, *OPAQUE, '-t', 'A Title', '-v', 'vertical')
    eps('doc', 'PD-50', LINE, env={'TZ': 'America/New_York'})
    eps('zoom', 'PD-51', LINE, *OPAQUE, '--zoom', '2')
    eps('zoom', 'PD-51', LINE, *OPAQUE, '--zoom', '0.75')
    eps('zoom', 'PD-51', LINE, *OPAQUE, '--zoom', '1.5')
    eps('draw', 'PD-53', 'AREA:x#ff0000#0000ff:grad', *OPAQUE)
    eps('draw', 'PD-53', 'AREA:x#ff0000#0000ff:g', '--slope-mode', *OPAQUE,
        '--zoom', '2')
    eps('draw', 'PD-54', 'AREA:x#ff000080#0000ff10:g', *OPAQUE)
    eps('draw', 'PD-54', 'LINE2:x#0000ff80:b', *OPAQUE)
    eps('draw', 'PD-54', 'AREA:x#00ff0080:a', 'LINE2:x#0000ff40:b')
    eps('draw', 'PD-53', 'LINE1:x#ff0000:d:dashes=5,3:dash-offset=2',
        'LINE3:y#00ff00:y', 'TICK:x#0000ff:0.3:t', 'HRULE:12#00ff00:h',
        *OPAQUE)
    eps('draw', 'PD-54', LINE, '--color', 'BACK#ff000080', *OPAQUE)
    eps('draw', 'PD-53', LINE, '--color', 'BACK#00000000', '--color',
        'CANVAS#00000000', *OPAQUE)
    eps('text', 'PD-55', 'LINE1:x#ff0000:caf\u00e9 (a) \\\\ b', '-t',
        '\u00fc\u00f1 \u20ac', *OPAQUE)
    eps('text', 'PD-55', 'LINE1:x#ff0000:<b>bold</b> &amp; x',
        '--pango-markup', *OPAQUE)
    eps('text', 'PD-55', LINE, '--font', 'DEFAULT:0:Serif', *OPAQUE)
    eps('size', 'PD-56', LINE, '-w', '7860', '-h', '10', size=[])
    eps('size', 'PD-56', LINE, '-w', '7861', '-h', '10', size=[])
    eps('size', 'PD-56', LINE, *OPAQUE, '-w', '20000', '-h', '10', size=[])
    # The failure follows the widest translucent rectangle, not the image:
    # a vertical label widens the image and changes nothing, an opaque
    # grid removes the failure, one translucent rule sets the limit at
    # 7864 points in either direction, and --zoom multiplies everything.
    eps('size', 'PD-56', LINE, '-w', '7860', '-h', '10', '-v', 'v', size=[])
    eps('size', 'PD-56', LINE, '-w', '7861', '-h', '10', '-v', 'v', size=[])
    eps('size', 'PD-56', LINE, '-w', '7861', '-h', '10', '--y-grid', 'none',
        size=[])
    eps('size', 'PD-56', 'HRULE:10#00ff0080', *OPAQUE, '-w', '7864', '-h',
        '10', size=[])
    eps('size', 'PD-56', 'HRULE:10#00ff0080', *OPAQUE, '-w', '7865', '-h',
        '10', size=[])
    eps('size', 'PD-56', 'VRULE:1000000600#00ff0080', *OPAQUE, '-w', '100',
        '-h', '7864', size=[])
    eps('size', 'PD-56', 'VRULE:1000000600#00ff0080', *OPAQUE, '-w', '100',
        '-h', '7865', size=[])
    eps('size', 'PD-56', LINE, '-w', '100', '-h', '9000', size=[])
    eps('size', 'PD-56', LINE, '-w', '3928', '-h', '10', '--zoom', '2',
        size=[])
    eps('size', 'PD-56', LINE, '-w', '3929', '-h', '10', '--zoom', '2',
        size=[])
    eps('size', 'PD-56', LINE, '--zoom', '20', '-w', '400', '-h', '100',
        size=[], lim=False)
    case('eps-size', 'PD-56 PD-3',
         ['graphv', '-', '--imgformat', 'EPS']
         + body(LINE, '-w', '7861', '-h', '10', size=[]))
    case('eps-size', 'PD-56 PD-3',
         {'args': ['graphv', 'o.eps', '--imgformat', 'EPS']
          + body(LINE, '--zoom', '20', '-w', '400', '-h', '100', size=[],
                 lim=False), 'inspect': ['o.eps']})
    # At --zoom 0.5 the band of a grid line ends between whole points, so
    # growing it outward adds a point: (15724 + 4) x 0.5 = 7864 fails.
    eps('size', 'PD-56', LINE, '-w', '15723', '-h', '10', '--zoom', '0.5',
        size=[])
    eps('size', 'PD-56', LINE, '-w', '15724', '-h', '10', '--zoom', '0.5',
        size=[])

    # ---- command behaviour, both formats
    for fmt in ('PDF', 'EPS'):
        low = fmt.lower()
        name = 'o.' + low

        def out(rules: str, *steps, group: str = f'{low}-out') -> None:
            case(group, rules, *steps)

        graph = ['graph', name, '-a', fmt] + body(LINE)
        out('PD-1 PD-2', ['graph', '-', '-a', fmt] + body(LINE))
        out('PD-1 PD-3', ['graphv', '-', '-a', fmt] + body(LINE))
        out('PD-1 PD-3', {'args': ['graphv', name, '-a', fmt] + body(LINE),
                          'inspect': [name]})
        out('PD-2', {'args': ['graph', 'sub/' + name, '-a', fmt]
                     + body(LINE), 'inspect': ['sub/' + name]})
        out('PD-4', {'args': ['graph', 'sub', '-a', fmt] + body(LINE),
                     'inspect': ['sub']})
        out('PD-4', {'args': ['graphv', 'nodir/' + name, '-a', fmt]
                     + body(LINE), 'inspect': ['nodir']})
        out('PD-5', {'args': graph, 'inspect': [name]},
            {'args': graph + ['--lazy', '-t', 'T'], 'inspect': [name]})
        out('PD-5', {'args': ['graph', 'f.xml', '-a', fmt, '--lazy']
                     + body(LINE), 'inspect': ['f.xml']})
        out('PD-1', {'args': ['graph', name, '-a', fmt]
                     + body('COMMENT:hello'), 'inspect': [name]})
        out('PD-1', {'args': ['graph', name, '-a', fmt]
                     + body('PRINT:x:AVERAGE:%lf', 'COMMENT:hello'),
                     'inspect': [name]})
        out('PD-1', ['graph', name, '-a', fmt]
            + body(LINE, 'VDEF:a=x,AVERAGE', 'PRINT:a:%.2lf',
                   'GPRINT:a:avg %.2lf'))
        out('PD-1', ['graph', name, '-a', fmt]
            + body(LINE, '--imginfo',
                   '<IMG SRC="%s" WIDTH="%lu" HEIGHT="%lu">'))
        out('PD-6', {'args': ['graph', name] + body(LINE),
                     'inspect': [name]})
        out('PD-6', ['graph', name, '-a', low] + body(LINE))
        other = 'EPS' if fmt == 'PDF' else 'PDF'
        out('PD-6', {'args': ['graph', name, '-a', other, '-a', fmt]
                     + body(LINE), 'inspect': [name]})
    case('pdf-out', 'PD-6', ['graph', 'o.ps', '-a', 'PS'] + body(LINE))
    case('pdf-out', 'PD-6', ['graph', 'o.eps', '-a', 'EPSF'] + body(LINE))
    counts: dict[str, int] = {}
    for entry in CASES:
        counts[entry['group']] = counts.get(entry['group'], 0) + 1
        entry['id'] = f'{entry["group"]}-{counts[entry["group"]]:03d}'
    return CASES


# ------------------------------------------------------------ readers

WS = b' \t\r\n\x0c\x00'
DELIM = b'()<>[]{}/%'


class Name(str):
    """A PDF name object."""


class Ref(tuple):
    """An indirect reference (number, generation)."""


class Op(str):
    """A keyword: an operator in a content stream."""


class Hex(bytes):
    """A hexadecimal string (kept apart from a literal one)."""


class Proc(list):
    """A PostScript procedure body, `{ ... }`. An array `[ ... ]` is a
    plain list: PostScript runs what lies between its brackets, and does
    not run a procedure body until it is called."""


def tokens(data: bytes, position: int = 0):
    """Yield (object, end offset) for PDF syntax starting at `position`.
    Dictionaries and arrays are returned whole."""
    size = len(data)
    stack: list = []

    def emit(value, end):
        if stack:
            stack[-1][1].append(value)
            return None
        return value, end

    while position < size:
        byte = data[position:position + 1]
        if byte in (b' ', b'\t', b'\r', b'\n', b'\x0c', b'\x00'):
            position += 1
            continue
        if byte == b'%':
            end = position
            while end < size and data[end:end + 1] not in (b'\r', b'\n'):
                end += 1
            position = end
            continue
        result = None
        if byte == b'/':
            end = position + 1
            while end < size and data[end] not in WS and data[end] not in DELIM:
                end += 1
            raw = data[position + 1:end]
            raw = re.sub(rb'#([0-9A-Fa-f]{2})',
                         lambda m: bytes([int(m.group(1), 16)]), raw)
            result = emit(Name(raw.decode('latin-1')), end)
            position = end
        elif byte == b'(':
            depth = 1
            end = position + 1
            out = bytearray()
            while end < size and depth:
                char = data[end]
                if char == 0x5c:
                    end += 1
                    nxt = data[end:end + 1]
                    simple = {b'n': 10, b'r': 13, b't': 9, b'b': 8, b'f': 12,
                              b'(': 40, b')': 41, b'\\': 92}
                    if nxt in simple:
                        out.append(simple[nxt])
                        end += 1
                    elif nxt.isdigit():
                        digits = re.match(rb'[0-7]{1,3}', data[end:end + 3])
                        out.append(int(digits.group(0), 8) & 255)
                        end += len(digits.group(0))
                    elif nxt in (b'\n', b'\r'):
                        end += 1
                        if nxt == b'\r' and data[end:end + 1] == b'\n':
                            end += 1
                    else:
                        out += nxt
                        end += 1
                    continue
                if char == 0x28:
                    depth += 1
                elif char == 0x29:
                    depth -= 1
                    if not depth:
                        end += 1
                        break
                out.append(char)
                end += 1
            result = emit(bytes(out), end)
            position = end
        elif data[position:position + 2] == b'<<':
            stack.append(('dict', [], position))
            position += 2
            continue
        elif data[position:position + 2] == b'>>':
            items = stack.pop()[1]
            position += 2
            value = {items[i]: items[i + 1] for i in range(0, len(items) - 1, 2)}
            result = emit(value, position)
        elif byte == b'<':
            end = data.index(b'>', position)
            digits = re.sub(rb'\s', b'', data[position + 1:end])
            if len(digits) % 2:
                digits += b'0'
            result = emit(Hex(bytes.fromhex(digits.decode('ascii'))), end + 1)
            position = end + 1
        elif byte in (b'[', b'{'):
            stack.append(('proc' if byte == b'{' else 'array', [], position))
            position += 1
            continue
        elif byte in (b']', b'}'):
            kind, items, _ = stack.pop()
            position += 1
            result = emit(Proc(items) if kind == 'proc' else items, position)
        else:
            end = position
            while end < size and data[end] not in WS and data[end] not in DELIM:
                end += 1
            if end == position:
                end += 1
            word = data[position:end]
            position = end
            try:
                value = int(word)
            except ValueError:
                try:
                    value = float(word)
                except ValueError:
                    value = Op(word.decode('latin-1'))
            if value == 'R' and stack and len(stack[-1][1]) >= 2:
                items = stack[-1][1]
                gen = items.pop()
                num = items.pop()
                value = Ref((num, gen))
            result = emit(value, end)
        if result is not None:
            yield result


def unfilter(dictionary: dict, raw: bytes) -> bytes:
    filters = dictionary.get('Filter', [])
    if isinstance(filters, Name):
        filters = [filters]
    for name in filters:
        if name == 'FlateDecode':
            raw = zlib.decompress(raw)
        elif name == 'ASCII85Decode':
            raw = base64.a85decode(raw.strip().removesuffix(b'~>'))
        elif name == 'ASCIIHexDecode':
            raw = bytes.fromhex(re.sub(rb'[\s>]', b'', raw).decode('ascii'))
        else:
            raise ValueError(f'filter {name}')
    return raw


class Pdf:
    """The objects of a PDF file. Each object is the one its
    cross-reference entry names, as a viewer reads it; objects the
    cross-reference does not list are found by scanning the file for
    `N G obj` (outside stream data) and are a fault (xref_problems)."""

    def __init__(self, data: bytes):
        self.data = data
        self.objects: dict[int, object] = {}
        self.streams: dict[int, bytes] = {}
        self.raw_streams: dict[int, bytes] = {}
        self.trailer: dict = {}
        self.xref_kind = 'none'
        self.object_streams = 0
        self.stream_filters: list[str] = []
        # Where each object number is defined: file offsets, and
        # ('c', stream, index) for a member of an object stream.
        self.definitions: dict[int, list] = {}
        # References the reader followed and could not resolve, and the
        # offsets of the top-level objects the scan found.
        self.unresolved: set[int] = set()
        self.top_offsets: set[int] = set()
        (self.entries, xref_trailer, self.xref_errors,
         xref_kinds) = cross_reference(data)
        self._scan()
        if xref_trailer and not self.xref_errors:
            self.trailer = dict(xref_trailer)
            self.xref_kind = ('hybrid' if len(xref_kinds) > 1
                              else next(iter(xref_kinds), 'none'))

    def _length(self, value) -> int | None:
        if isinstance(value, int):
            return value
        if isinstance(value, Ref):
            match = re.search(rb'(?<![0-9])%d %d obj\s+(\d+)\s+endobj'
                              % (value[0], value[1]), self.data)
            if match:
                return int(match.group(1))
        return None

    def _scan(self) -> None:
        data = self.data
        # Every top-level `N G obj` in the file, in order. Stream data is
        # skipped, so that bytes inside a stream are not taken for an
        # object.
        found: dict[int, tuple] = {}
        pattern = re.compile(rb'(?<![0-9])(\d+) (\d+) obj\b')
        position = 0
        while True:
            match = pattern.search(data, position)
            if not match:
                break
            number = int(match.group(1))
            position = match.end()
            try:
                value, end = next(tokens(data, match.end()))
            except (StopIteration, ValueError, IndexError):
                continue
            position = end
            stream = None
            rest = re.match(rb'\s*stream\r?\n', data[end:end + 20])
            if rest and isinstance(value, dict):
                start = end + rest.end()
                length = self._length(value.get('Length'))
                if length is None:
                    stop = data.find(b'endstream', start)
                    length = (len(data) if stop < 0 else stop) - start
                stream = data[start:start + length]
                position = start + length
            self.definitions.setdefault(number, []).append(match.start())
            self.top_offsets.add(match.start())
            found[match.start()] = (number, value, stream)
        chosen: dict[int, tuple] = {}
        for offset, (number, value, stream) in found.items():
            entry = self.entries.get(number)
            if entry and entry[0] == 'n':
                if entry[1] != offset:
                    continue
            elif number in chosen:
                # Not listed: the last definition, as a fallback.
                pass
            chosen[number] = (value, stream)
        for number, (value, stream) in chosen.items():
            self.objects[number] = value
            if stream is None:
                continue
            self.raw_streams[number] = stream
            filters = value.get('Filter', [])
            if isinstance(filters, Name):
                filters = [filters]
            self.stream_filters.append('+'.join(filters) or 'none')
            try:
                self.streams[number] = unfilter(value, stream)
            except (ValueError, zlib.error):
                self.streams[number] = b''
        members: dict[int, object] = {}
        for number, value in list(self.objects.items()):
            if isinstance(value, dict) and value.get('Type') == 'ObjStm':
                self.object_streams += 1
                body = self.streams.get(number, b'')
                first = value.get('First', 0)
                try:
                    head = [int(x) for x in body[:first].split()]
                except ValueError:
                    head = []
                for index in range(0, len(head) - 1, 2):
                    member = head[index]
                    self.definitions.setdefault(member, []).append(
                        ('c', number, index // 2))
                    entry = self.entries.get(member)
                    if entry and entry[0] == 'c' and (
                            entry[1], entry[2]) != (number, index // 2):
                        continue
                    try:
                        members[member] = next(
                            tokens(body, first + head[index + 1]))[0]
                    except (StopIteration, ValueError, IndexError):
                        pass
        for member, value in members.items():
            if self.entries.get(member, ('c',))[0] == 'c' or \
                    member not in self.objects:
                self.objects[member] = value
        # Without a readable cross-reference: the trailer as a scan finds
        # it (xref_problems fails such a file).
        for value in self.objects.values():
            if isinstance(value, dict) and value.get('Type') == 'XRef':
                self.xref_kind = 'stream'
                self.trailer.update(value)
        match = None
        for match in re.finditer(rb'\btrailer\s*<<', data):
            pass
        if match:
            self.xref_kind = 'table' if self.xref_kind == 'none' else 'hybrid'
            try:
                self.trailer.update(next(tokens(data, match.end() - 2))[0])
            except (StopIteration, ValueError, IndexError):
                pass

    def get(self, value):
        seen = 0
        while isinstance(value, Ref) and seen < 20:
            if value[0] not in self.objects:
                self.unresolved.add(value[0])
            value = self.objects.get(value[0])
            seen += 1
        return value

    def stream_of(self, value) -> bytes:
        if isinstance(value, Ref):
            if value[0] not in self.streams:
                self.unresolved.add(value[0])
            return self.streams.get(value[0], b'')
        return b''

    def pages(self) -> list[dict]:
        root = self.get(self.trailer.get('Root')) or {}
        found: list[dict] = []

        def walk(node, inherited):
            node = self.get(node)
            if not isinstance(node, dict):
                return
            inherited = dict(inherited)
            for key in ('MediaBox', 'CropBox', 'Rotate', 'Resources'):
                if key in node:
                    inherited[key] = node[key]
            if node.get('Type') == 'Pages':
                for kid in self.get(node.get('Kids')) or []:
                    walk(kid, inherited)
            else:
                page = dict(inherited)
                page.update(node)
                found.append(page)

        walk(root.get('Pages'), {})
        return found


def parse_cmap(text: bytes) -> dict[bytes, str]:
    """The bfchar and bfrange entries of a ToUnicode CMap."""
    table: dict[bytes, str] = {}

    def uni(raw: bytes) -> str:
        return raw.decode('utf-16-be', 'replace')

    for block in re.findall(rb'beginbfchar(.*?)endbfchar', text, re.DOTALL):
        items = [bytes.fromhex(x.decode()) for x in
                 re.findall(rb'<([0-9A-Fa-f]*)>', block)]
        for index in range(0, len(items) - 1, 2):
            table[items[index]] = uni(items[index + 1])
    for block in re.findall(rb'beginbfrange(.*?)endbfrange', text, re.DOTALL):
        for low, high, target in re.findall(
                rb'<([0-9A-Fa-f]+)>\s*<([0-9A-Fa-f]+)>\s*'
                rb'(<[0-9A-Fa-f]+>|\[[^\]]*\])', block):
            start, stop = int(low, 16), int(high, 16)
            width = len(low) // 2
            if target.startswith(b'['):
                values = re.findall(rb'<([0-9A-Fa-f]+)>', target)
                for offset, value in enumerate(values):
                    table[(start + offset).to_bytes(width, 'big')] = uni(
                        bytes.fromhex(value.decode()))
            else:
                base = bytes.fromhex(target[1:-1].decode())
                head, last = base[:-2], int.from_bytes(base[-2:], 'big')
                for offset in range(stop - start + 1):
                    table[(start + offset).to_bytes(width, 'big')] = uni(
                        head + (last + offset).to_bytes(2, 'big'))
    return table


# Glyph names a PostScript font's Encoding uses (EPS only), beyond single
# letters and `uniXXXX`. From the Adobe Glyph List.
GLYPH_NAMES = {
    'space': ' ', 'exclam': '!', 'quotedbl': '"', 'numbersign': '#',
    'dollar': '$', 'percent': '%', 'ampersand': '&', 'quotesingle': "'",
    'parenleft': '(', 'parenright': ')', 'asterisk': '*', 'plus': '+',
    'comma': ',', 'hyphen': '-', 'period': '.', 'slash': '/', 'zero': '0',
    'one': '1', 'two': '2', 'three': '3', 'four': '4', 'five': '5',
    'six': '6', 'seven': '7', 'eight': '8', 'nine': '9', 'colon': ':',
    'semicolon': ';', 'less': '<', 'equal': '=', 'greater': '>',
    'question': '?', 'at': '@', 'bracketleft': '[', 'backslash': '\\',
    'bracketright': ']', 'asciicircum': '^', 'underscore': '_',
    'grave': '`', 'braceleft': '{', 'bar': '|', 'braceright': '}',
    'asciitilde': '~', 'eacute': '\u00e9', 'udieresis': '\u00fc',
    'ntilde': '\u00f1', 'Euro': '\u20ac', 'minus': '\u2212',
    'mu': '\u00b5', 'degree': '\u00b0', 'nbspace': '\u00a0',
}


# Stands for a character code the font's maps do not explain.
UNKNOWN = '\ufffd'


def glyph_text(name: str) -> str:
    if name in GLYPH_NAMES:
        return GLYPH_NAMES[name]
    if len(name) == 1:
        return name
    match = re.fullmatch(r'uni([0-9A-F]{4})', name)
    if match:
        return chr(int(match.group(1), 16))
    match = re.fullmatch(r'u([0-9A-F]{4,6})', name)
    if match:
        return chr(int(match.group(1), 16))
    return UNKNOWN


def mul(a, b):
    """The matrix product a then b (PDF row-vector convention)."""
    return (a[0] * b[0] + a[1] * b[2], a[0] * b[1] + a[1] * b[3],
            a[2] * b[0] + a[3] * b[2], a[2] * b[1] + a[3] * b[3],
            a[4] * b[0] + a[5] * b[2] + b[4], a[4] * b[1] + a[5] * b[3] + b[5])


def apply(m, x, y):
    return (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])


IDENTITY = (1.0, 0.0, 0.0, 1.0, 0.0, 0.0)


def rnd(value: float, places: int = 3) -> float:
    value = round(value, places)
    return 0.0 if value == 0 else value


# The PostScript operators that paint an image.
IMAGE_OPERATORS = ('image', 'imagemask', 'colorimage')

# The PostScript operators that do what a PDF content operator does. An EPS
# page may use either spelling (a prolog can define the short ones).
POSTSCRIPT_NAMES = {
    'gsave': 'q', 'grestore': 'Q', 'setlinewidth': 'w', 'setlinecap': 'J',
    'setlinejoin': 'j', 'setmiterlimit': 'M', 'setdash': 'd', 'moveto': 'm',
    'lineto': 'l', 'curveto': 'c', 'closepath': 'h', 'stroke': 'S',
    'fill': 'f', 'eofill': 'f*', 'newpath': 'n', 'setgray': 'g',
    'setrgbcolor': 'rg',
}


# PDF content operators that are not part of what an EPS page may use
# (graph-pdf.md PD-64). The shared interpreter knows them for PDF; on an
# EPS page they fail the case.
PDF_ONLY = {'gs', 'G', 'RG', 's', 'b', 'b*', 'B', 'B*', 'F', 'cs', 'CS',
            'sc', 'scn', 'SC', 'SCN', 'sh', 'ri', 'i', 'BMC', 'BDC', 'EMC',
            'MP', 'DP', 'Do', 'Tc', 'Tw', 'Tz', 'TL', 'Tr', 'Ts', 'T*', 'TD',
            "'", '"', 'v', 'y', 'k', 'K', 'd0', 'd1', 'BX', 'EX', 'BI'}

# ISO 32000-1 names whose meaning is one PostScript operator. A prolog may
# define them, but only as that operator.
ISO_SINGLE = {pdf: ps for ps, pdf in POSTSCRIPT_NAMES.items()}
ISO_SINGLE.update({'W': 'clip', 'W*': 'eoclip'})

# The operator names of the PostScript language (PostScript Language
# Reference, third edition, chapter 8), as far as the reader knows them. No
# EPS may define one of these names; a procedure the reader checks
# (prolog_procedures) may use one only where the tables below allow it.
POSTSCRIPT_OPERATORS = frozenset('''
pop exch dup copy index roll clear count mark cleartomark counttomark
add div idiv mod mul sub abs neg ceiling floor round truncate sqrt atan cos
sin exp ln log rand srand rrand
array packedarray setpacking currentpacking length get put getinterval
putinterval astore aload forall
dict maxlength begin end def load store undef known where currentdict
countdictstack dictstack cleardictstack
string anchorsearch search token
eq ne ge gt le lt and not or xor true false bitshift null
exec if ifelse for repeat loop exit stop stopped countexecstack execstack
quit start
type cvlit cvx xcheck executeonly noaccess readonly rcheck wcheck cvi cvn
cvr cvrs cvs
file filter closefile read write readhexstring writehexstring readstring
writestring readline bytesavailable flush flushfile resetfile status run
currentfile deletefile renamefile filenameforall setfileposition
fileposition print = == stack pstack printobject writeobject
setobjectformat currentobjectformat
defineresource undefineresource findresource findcolorrendering
resourcestatus resourceforall
save restore setglobal currentglobal gcheck startjob defineuserobject
execuserobject undefineuserobject
bind version realtime usertime languagelevel product revision
serialnumber executive echo prompt
gsave grestore clipsave cliprestore grestoreall initgraphics gstate
setgstate currentgstate setlinewidth currentlinewidth setlinecap
currentlinecap setlinejoin currentlinejoin setmiterlimit currentmiterlimit
setstrokeadjust currentstrokeadjust setdash currentdash setcolorspace
currentcolorspace setcolor currentcolor setgray currentgray sethsbcolor
currenthsbcolor setrgbcolor currentrgbcolor setcmykcolor currentcmykcolor
sethalftone currenthalftone setscreen currentscreen setcolorscreen
currentcolorscreen settransfer currenttransfer setcolortransfer
currentcolortransfer setblackgeneration currentblackgeneration
setundercolorremoval currentundercolorremoval setcolorrendering
currentcolorrendering setflat currentflat setoverprint currentoverprint
setsmoothness currentsmoothness setpattern makepattern
matrix initmatrix identmatrix defaultmatrix currentmatrix setmatrix
translate scale rotate concat concatmatrix transform dtransform itransform
idtransform invertmatrix
newpath currentpoint moveto rmoveto lineto rlineto arc arcn arct arcto
curveto rcurveto closepath flattenpath reversepath strokepath ustrokepath
charpath uappend clippath setbbox pathbbox pathforall upath initclip clip
eoclip rectclip ucache
erasepage stroke fill eofill rectstroke rectfill ustroke ufill ueofill
shfill image colorimage imagemask infill ineofill inufill inueofill
instroke inustroke execform
showpage copypage setpagedevice currentpagedevice nulldevice banddevice
framedevice renderbands
definefont composefont undefinefont findfont scalefont makefont setfont
rootfont currentfont selectfont show ashow widthshow awidthshow xshow
xyshow yshow glyphshow stringwidth cshow kshow findencoding setcachedevice
setcachedevice2 setcharwidth
setsystemparams currentsystemparams setuserparams currentuserparams
setdevparams currentdevparams vmreclaim setvmthreshold vmstatus
cachestatus setcachelimit setcacheparams currentcacheparams
setucacheparams ucachestatus handleerror
userdict systemdict globaldict errordict statusdict FontDirectory
GlobalFontDirectory
'''.split())

# Operators that paint nothing, leave the graphics state alone and only
# compute or look up: what any procedure the reader checks may use.
# `translate`, `scale` and `rotate` count here only right after `matrix`,
# where they return a matrix instead of changing the CTM.
NEUTRAL_OPERATORS = frozenset('''
pop exch dup copy index roll clear count mark cleartomark counttomark
add div idiv mod mul sub abs neg ceiling floor round truncate sqrt atan cos
sin exp ln log
array length get put getinterval putinterval astore aload forall
dict maxlength begin end def known where currentdict string
eq ne ge gt le lt and not or xor true false bitshift null
if ifelse for repeat loop exit
type cvlit xcheck executeonly noaccess readonly cvi cvr cvrs cvs
bind matrix identmatrix currentmatrix concatmatrix transform dtransform
itransform idtransform invertmatrix currentpoint
'''.split())

# Neutral control operators and how many procedure bodies they take, which
# must be written just before them in a procedure the reader checks.
CONTROL_OPERATORS = {'if': 1, 'ifelse': 2, 'for': 1, 'repeat': 1,
                     'loop': 1, 'forall': 1}

FONT_OPERATORS = frozenset({'findfont', 'scalefont', 'makefont', 'setfont',
                            'selectfont'})

# ISO 32000-1 names whose meaning takes several PostScript operators. A
# prolog may define them as procedures; the reader then trusts their ISO
# meaning when every operator the procedure reaches, through the prolog's
# other procedures, is neutral or one of the first set, and it reaches one
# of each set in the list.
ISO_PROCEDURES = {
    'cm': ({'concat'}, [{'concat'}]),
    're': ({'moveto', 'lineto', 'rlineto', 'closepath'},
           [{'moveto'}, {'closepath'}]),
    'BT': (set(), []),
    'ET': (set(), []),
    'Tf': (FONT_OPERATORS | {'moveto'}, [{'setfont', 'selectfont'}]),
    'Tm': (FONT_OPERATORS | {'moveto'}, [{'moveto'}]),
    'Td': (FONT_OPERATORS | {'moveto'}, [{'moveto'}]),
    'Tj': ({'show'}, [{'show'}]),
    'TJ': ({'show', 'rmoveto'}, [{'show'}]),
}
ISO_NAMES = frozenset(ISO_SINGLE) | frozenset(ISO_PROCEDURES)

# What a prolog procedure that paints an image may reach, and what a
# procedure called in the setup or page setup sections may reach.
IMAGE_PROCEDURE_OPERATORS = (set(IMAGE_OPERATORS), [set(IMAGE_OPERATORS)])
IMAGE_PROCEDURE_OPERATORS[0].update({'status', 'flushfile'})
SETUP_PROCEDURE_OPERATORS = ({'setpagedevice', 'currentpagedevice'}, [])

# Stands for `currentfile` among an operator's operands on an EPS page.
CURRENT_FILE = Op('currentfile')


def sample_mean(samples: bytes, pixels: list, components: int, bits,
                decode) -> list[float] | None:
    """The mean of each color component of an image's samples, from 0 to
    1, or None when the samples do not fill the image exactly. Rows start
    on a byte; Decode maps the sample range as in the PostScript language."""
    width, height = pixels
    if not (isinstance(width, int) and isinstance(height, int)
            and width > 0 and height > 0 and bits in (1, 2, 4, 8)):
        return None
    row = (width * components * bits + 7) // 8
    if len(samples) != row * height:
        return None
    top = (1 << bits) - 1
    sums = [0] * components
    if bits == 8:
        for c in range(components):
            sums[c] = sum(samples[c::components])
    else:
        per_row = width * components
        for y in range(height):
            value = int.from_bytes(samples[y * row:(y + 1) * row], 'big')
            shift = row * 8
            for i in range(per_row):
                shift -= bits
                sums[i % components] += (value >> shift) & top
    count = width * height
    mean = [total / (top * count) for total in sums]
    if isinstance(decode, list) and len(decode) >= 2 * components:
        mean = [float(decode[2 * c]) + v * (float(decode[2 * c + 1])
                                            - float(decode[2 * c]))
                for c, v in enumerate(mean)]
    return mean


class Interpreter:
    """Runs the drawing operators the PDF content stream and the EPS page
    body share, and records what they paint."""

    def __init__(self, width: float, height: float, fonts, extgstates=None,
                 shadings=None, xobjects=None, patterns=None,
                 pdf: Pdf | None = None):
        self.width = width
        self.height = height
        self.fonts = fonts
        self.extgstates = extgstates or {}
        self.shadings = shadings or {}
        self.xobjects = xobjects or {}
        self.patterns = patterns or {}
        self.pdf = pdf
        self.postscript = pdf is None
        self.ops: list[dict] = []
        self.unknown: dict[str, int] = {}
        self.images = 0
        self.state = {
            'ctm': IDENTITY, 'fill': [0.0, 0.0, 0.0], 'stroke': [0.0, 0.0, 0.0],
            'fa': 1.0, 'sa': 1.0, 'width': 1.0, 'cap': 0, 'join': 0,
            'miter': 10.0, 'dash': [[], 0.0], 'clip': None, 'font': None,
            'size': 1.0, 'fillpat': None, 'smask': False,
            'space': 'DeviceRGB', 'stroke_space': 'DeviceRGB',
            'clip_shape': 'R'}
        self.stack: list[dict] = []
        self.path: list[list] = []
        self.pending_clip: str | None = None
        self.tm = IDENTITY
        self.tlm = IDENTITY
        self.run: dict | None = None
        self.defs: dict[str, object] = {}
        self.known = True
        self.after_gap = False
        # EPS only: procedure names the prolog defines as one operator, the
        # names of its image procedures, the current point in user space,
        # the font being built by findfont/scalefont, the image color
        # space, and where the last image's data ended.
        self.aliases: dict[str, str] = {}
        self.image_procs: set[str] = set()
        # EPS only: the names the prolog defines, and the names nothing
        # after the prolog may define (Prolog.protected).
        self.defined: set[str] = set()
        self.protected: set[str] = set()
        self.cp: tuple[float, float] | None = None
        self.pending_font: dict | None = None
        self.image_space = 'DeviceGray'
        self.last_image_end = 0

    # ---- coordinates
    def point(self, x, y):
        px, py = apply(self.state['ctm'], x, y)
        return [rnd(px), rnd(self.height - py)]

    def scale(self) -> float:
        m = self.state['ctm']
        return math.sqrt(abs(m[0] * m[3] - m[1] * m[2]))

    # ---- painting
    def bbox(self, path):
        xs = [v for seg in path for v in seg[1::2]]
        ys = [v for seg in path for v in seg[2::2]]
        if not xs:
            return None
        return [min(xs), min(ys), max(xs), max(ys)]

    def paint(self, kind: str, rule: str | None = None) -> None:
        path = self.path
        if kind in ('fill', 'both') and path:
            entry = {'op': 'fill', 'rule': rule or 'nonzero',
                     'color': self.state['fill'], 'alpha': self.state['fa'],
                     'path': path}
            if self.state['fillpat']:
                entry['pattern'] = self.state['fillpat']
            self.add(entry)
        if kind in ('stroke', 'both') and path:
            s = self.scale()
            self.add({'op': 'stroke', 'color': self.state['stroke'],
                      'alpha': self.state['sa'],
                      'width': rnd(self.state['width'] * s),
                      'cap': self.state['cap'], 'join': self.state['join'],
                      'miter': self.state['miter'],
                      'dash': [[rnd(v * s) for v in self.state['dash'][0]],
                               rnd(self.state['dash'][1] * s)],
                      'path': path})
        if self.pending_clip and path:
            box = self.bbox(path)
            old = self.state['clip']
            if old and box:
                box = [max(box[0], old[0]), max(box[1], old[1]),
                       min(box[2], old[2]), min(box[3], old[3])]
            self.state['clip'] = box
            if canonical_path(path)[:1] and canonical_path(path)[0][0] != 'R':
                self.state['clip_shape'] = 'path'
            self.add({'op': 'clip', 'rule': self.pending_clip, 'path': path})
        elif self.pending_clip:
            # A clip to an empty path leaves nothing visible.
            self.state['clip'] = [0.0, 0.0, 0.0, 0.0]
            self.note('clip to an empty path')
        self.pending_clip = None
        self.path = []

    def add(self, entry: dict) -> None:
        clip = self.state['clip']
        if clip is not None and entry['op'] in ('fill', 'stroke', 'text',
                                                'shading'):
            # A clip that is the whole page (EPS starts with one) says
            # nothing.
            page = [0.0, 0.0, self.width, self.height]
            if any(abs(a - b) > 0.001 for a, b in zip(clip, page)):
                entry['clip'] = clip
                if self.state['clip_shape'] != 'R':
                    entry['clip_shape'] = self.state['clip_shape']
        if self.state['smask'] and entry['op'] in ('fill', 'stroke', 'text'):
            entry['masked'] = True
        self.ops.append(entry)

    # ---- text
    def glyph_matrix(self, font_matrix) -> tuple:
        """The matrix from a glyph's em space (1 unit to the em) to the
        page's default space: the font matrix (identity except for a Type 3
        font), the font size, the text matrix and the CTM."""
        size = self.state['size']
        return mul(mul(font_matrix, (size, 0, 0, size, 0, 0)),
                   mul(self.tm, self.state['ctm']))

    @staticmethod
    def geometry(m) -> dict:
        """What PD-63 compares of a run's matrix: the em's height and
        width, whether it is mirrored or sheared, and the angle."""
        # m maps em space to the page's default space (y up), where text
        # that reads normally has a positive determinant.
        cross = m[0] * m[3] - m[1] * m[2]
        dot = m[0] * m[2] + m[1] * m[3]
        return {'size': rnd(math.hypot(m[2], m[3])),
                'xsize': rnd(math.hypot(m[0], m[1])),
                'mirrored': cross < 0,
                # How far the em's axes are from square, in degrees.
                'skew': rnd(90 - math.degrees(math.atan2(abs(cross), dot)), 1),
                # Angle of the baseline in image coordinates (y down),
                # counter-clockwise positive as on screen.
                'angle': rnd(math.degrees(math.atan2(m[1], m[0])), 1)}

    def show(self, items) -> None:
        font = self.fonts.get(self.state['font'], {})
        decode = font.get('decode', {})
        widths = font.get('widths', {})
        type3 = 'glyphs' in font
        if type3 and font.get('matrix') is None:
            self.note('Type 3 font without a usable /FontMatrix')
        # Numbers next to each other in an array move the text as their
        # sum does.
        merged: list = []
        for item in items:
            if isinstance(item, (int, float)) and merged and isinstance(
                    merged[-1], (int, float)):
                merged[-1] += item
            else:
                merged.append(item)
        for item in merged:
            if isinstance(item, (int, float)):
                # A displacement of more than half an em starts a new run:
                # the writer joined two runs of one font in one array.
                if abs(item) > 500:
                    self.end_run()
                    self.after_gap = not self.known
                self.tm = mul((1, 0, 0, 1, -item / 1000 * self.state['size'],
                               0), self.tm)
                continue
            if not isinstance(item, (bytes, bytearray)):
                self.note('text operand that is not a string')
                continue
            if not item:
                continue
            raw = bytes(item)
            step = font.get('code_bytes', 1)
            for start in range(0, len(raw), step):
                key = raw[start:start + step]
                byte = int.from_bytes(key, 'big')
                char = decode.get(key, UNKNOWN)
                # A Type 3 glyph is drawn by its procedure: one has to
                # exist, and one that paints nothing stands only for a
                # blank. A blank's matrix does not show, so it does not
                # set the run's geometry.
                inked = True
                font_matrix = IDENTITY
                if type3:
                    status = font['glyphs'].get(byte, 'missing')
                    if status == 'missing':
                        self.note('Type 3 glyph without a procedure')
                    elif status == 'blank':
                        inked = False
                        if not char.isspace():
                            self.note('Type 3 glyph that paints nothing for '
                                      'a visible character')
                    if inked and font.get('matrix'):
                        font_matrix = font['matrix']
                m = self.glyph_matrix(font_matrix)
                if self.run is None:
                    unknown = self.after_gap
                    self.after_gap = False
                    self.known = True
                    self.run = {'op': 'text', 'text': '',
                                'x': rnd(m[4]), 'y': rnd(self.height - m[5]),
                                **self.geometry(m),
                                'color': self.state['fill'],
                                'alpha': self.state['fa'], 'fonts': [],
                                'glyphs': 0, 'offsets': [],
                                '_origin': (m[4], m[5]), '_inked': inked}
                    if unknown:
                        # No glyph widths (EPS): the start of a run that
                        # follows a gap in one array cannot be computed.
                        self.run['x'] = self.run['y'] = None
                elif inked and not self.run['_inked']:
                    # The first glyph that paints sets the geometry of a
                    # run that started with blanks.
                    self.run.update(self.geometry(m), _inked=True)
                elif inked and any(
                        self.geometry(m)[k] != self.run[k]
                        for k in ('size', 'xsize', 'mirrored', 'skew',
                                  'angle')):
                    self.end_run()
                    self.after_gap = False
                    self.show([key])
                    continue
                name = font.get('name', '?')
                if name not in self.run['fonts']:
                    self.run['fonts'].append(name)
                self.run['text'] += char
                self.run['glyphs'] += 1
                if self.known:
                    # Where this glyph starts, as a distance along the
                    # baseline from the run's origin.
                    origin = self.run['_origin']
                    self.run['offsets'].append(rnd(math.hypot(
                        m[4] - origin[0], m[5] - origin[1])))
                else:
                    self.run['offsets'] = None
                advance = widths.get(byte)
                if advance is None:
                    self.known = False
                else:
                    self.tm = mul((1, 0, 0, 1,
                                   advance / 1000 * self.state['size'], 0),
                                  self.tm)

    def end_run(self) -> None:
        if self.run is not None:
            self.run.pop('_origin', None)
            self.run.pop('_inked', None)
            if self.known:
                m = mul(self.tm, self.state['ctm'])
                self.run['end'] = [rnd(m[4]), rnd(self.height - m[5])]
            self.add(self.run)
            self.run = None

    # ---- operators
    def execute(self, data: bytes) -> None:
        operands: list = []
        position = 0
        while position is not None:
            restart = None
            for value, end in tokens(data, position):
                if not isinstance(value, Op):
                    if self.postscript:
                        self.page_operand(value)
                    operands.append(value)
                    continue
                op = str(value)
                if op in ('true', 'false', 'null'):
                    operands.append(op)
                    continue
                if self.postscript:
                    if op in ISO_NAMES and op not in self.defined:
                        self.note(f'{op} on the page without a definition '
                                  f'in the prolog')
                    op = self.aliases.get(op, op)
                    if op in PDF_ONLY:
                        self.note(f'PDF operator {op} on an EPS page')
                        operands = []
                        continue
                    if op == 'currentfile':
                        # Part of an image's data source, or of a name
                        # defined as one: the operands before it still
                        # belong to the operator that follows.
                        operands.append(CURRENT_FILE)
                        continue
                    if op == 'filter':
                        continue
                if op == 'BI' and not self.postscript:
                    self.note('inline image')
                    stop = data.find(b'EI', end)
                    restart = len(data) if stop < 0 else stop + 2
                elif self.postscript and (op in IMAGE_OPERATORS
                                          or op in self.image_procs):
                    restart = self.image(operands, data, end)
                else:
                    self.operator(op, operands)
                operands = []
                if restart is not None:
                    break
            position = restart

    def page_operand(self, value) -> None:
        """EPS: an operand on the page. PostScript runs what an array or a
        dictionary holds while building it, so only names the page defined
        may be there (and the data source operators); a procedure body
        has no place on the page."""
        if isinstance(value, Proc):
            self.note('procedure body on the page')
            return
        for word in executed(value):
            if word not in self.defs and word not in (
                    'true', 'false', 'null', 'currentfile', 'filter'):
                self.note(f'{word} inside an array or dictionary on the '
                          f'page')

    def image(self, operands: list, data: bytes, end: int) -> int:
        """EPS: record an image and return where to read on. The sample
        data may follow the operator in the file, as ASCII85 or hexadecimal
        text, optionally Flate-compressed; then its mean color is read."""
        description = next((v for v in reversed(operands)
                            if isinstance(v, dict) and 'Width' in v), None)
        numbers = [v for v in operands if isinstance(v, (int, float))]
        decode = None
        if description is not None:
            pixels = [description.get('Width'), description.get('Height')]
            components = {'DeviceGray': 1, 'DeviceRGB': 3,
                          'DeviceCMYK': 4}.get(self.image_space, 1)
            bits = description.get('BitsPerComponent', 8)
            decode = description.get('Decode')
            matrix = description.get('ImageMatrix')
        else:
            pixels = [int(v) for v in numbers[:2]] or [None, None]
            components = int(numbers[-1]) if len(numbers) >= 4 else 1
            bits = numbers[2] if len(numbers) >= 3 else 8
            matrix = next((v for v in operands if isinstance(v, list)
                           and not isinstance(v, Proc) and len(v) == 6),
                          None)
        window = data[max(self.last_image_end, end - 2000):end]
        place = self.image_place(pixels, matrix)
        if place is None:
            self.note('image without a usable size and /ImageMatrix, or '
                      'whose samples do not fill an upright rectangle')
            place = (self.unit_box(), None)
        entry = {'op': 'image', 'box': place[0], 'orient': place[1],
                 'pixels': pixels, 'mean': None}
        stop = end
        if b'currentfile' in window:
            samples = None
            if b'ASCII85Decode' in window:
                stop = data.find(b'~>', end)
                stop = len(data) if stop < 0 else stop + 2
                try:
                    samples = base64.a85decode(
                        re.sub(rb'\s', b'', data[end:stop - 2]))
                except ValueError:
                    samples = None
            elif b'ASCIIHexDecode' in window:
                stop = data.find(b'>', end)
                stop = len(data) if stop < 0 else stop + 1
                try:
                    samples = bytes.fromhex(re.sub(
                        rb'\s', b'', data[end:stop - 1]).decode('ascii'))
                except ValueError:
                    samples = None
            else:
                self.note('image data the reader cannot skip')
            if samples is not None and b'FlateDecode' in window:
                try:
                    samples = zlib.decompress(samples)
                except zlib.error:
                    samples = None
            if samples and any(name in window for name in
                               (b'LZWDecode', b'RunLengthDecode',
                                b'DCTDecode')):
                samples = None
            mean = None
            if samples and components in (1, 3):
                mean = sample_mean(samples, pixels, components, bits, decode)
            if mean is not None:
                entry['mean'] = [round(v, 3) for v in
                                 (mean * 3 if components == 1 else mean)]
        self.last_image_end = stop
        self.images += 1
        self.add(entry)
        return stop

    def image_place(self, pixels, matrix):
        """EPS: where an image's samples land, from its size in samples,
        its /ImageMatrix (user space to sample space) and the CTM: the box
        in image coordinates, and the orientation, as the corner where the
        first sample of the first row lies (`tl` is top left) and whether
        rows run across (`x`) or down (`y`). None when the size or the
        matrix cannot be used."""
        width, height = pixels
        if not (isinstance(width, int) and isinstance(height, int)
                and width > 0 and height > 0 and isinstance(matrix, list)
                and len(matrix) == 6
                and all(isinstance(v, (int, float)) for v in matrix)):
            return None
        a, b, c, d, e, f = (float(v) for v in matrix)
        det = a * d - b * c
        if abs(det) < 1e-12:
            return None
        inverse = (d / det, -b / det, -c / det, a / det,
                   (c * f - d * e) / det, (b * e - a * f) / det)
        corners = [self.point(*apply(inverse, x, y)) for x, y in
                   ((0, 0), (width, 0), (width, height), (0, height))]
        xs = [p[0] for p in corners]
        ys = [p[1] for p in corners]
        box = [min(xs), min(ys), max(xs), max(ys)]
        if not all(min(abs(p[0] - box[0]), abs(p[0] - box[2]))
                   <= PATH_TOLERANCE
                   and min(abs(p[1] - box[1]), abs(p[1] - box[3]))
                   <= PATH_TOLERANCE for p in corners):
            # Sheared or turned by other than a quarter turn: the samples
            # do not fill their box.
            return None
        first, row_end = corners[0], corners[1]
        orient = (('t' if abs(first[1] - box[1]) <= abs(first[1] - box[3])
                   else 'b')
                  + ('l' if abs(first[0] - box[0]) <= abs(first[0] - box[2])
                     else 'r')
                  + ('x' if abs(row_end[0] - first[0])
                     >= abs(row_end[1] - first[1]) else 'y'))
        return box, orient

    def unit_box(self):
        corners = [self.point(0, 0), self.point(1, 0), self.point(1, 1),
                   self.point(0, 1)]
        xs = [c[0] for c in corners]
        ys = [c[1] for c in corners]
        return [min(xs), min(ys), max(xs), max(ys)]

    def operator(self, op: str, a: list) -> None:
        op = POSTSCRIPT_NAMES.get(op, op) if self.postscript else op
        s = self.state
        num = [v for v in a if isinstance(v, (int, float))]
        if op == 'q':
            self.stack.append(dict(s))
        elif op == 'Q':
            self.end_run()
            if self.stack:
                self.state = self.stack.pop()
        elif self.postscript and self.postscript_operator(op, a, num):
            pass
        elif op in ('cm', 'concat'):
            values = a[-1] if op == 'concat' and a else num[-6:]
            if isinstance(values, list) and len(values) == 6:
                s['ctm'] = mul(tuple(float(v) for v in values), s['ctm'])
            else:
                self.note(f'{op} without a matrix')
        elif op == 'w':
            s['width'] = float(num[-1])
        elif op == 'J':
            s['cap'] = int(num[-1])
        elif op == 'j':
            s['join'] = int(num[-1])
        elif op == 'M':
            s['miter'] = float(num[-1])
        elif op == 'd':
            s['dash'] = [[float(v) for v in a[-2]], float(a[-1])]
        elif op == 'm':
            self.path.append(['M'] + self.point(*num[-2:]))
            self.cp = (float(num[-2]), float(num[-1]))
        elif op == 'l':
            self.path.append(['L'] + self.point(*num[-2:]))
            self.cp = (float(num[-2]), float(num[-1]))
        elif op == 'c':
            self.path.append(['C'] + self.point(*num[0:2])
                             + self.point(*num[2:4]) + self.point(*num[4:6]))
            self.cp = (float(num[4]), float(num[5]))
        elif op == 'h':
            self.path.append(['Z'])
        elif op == 're':
            x, y, w, h = num[-4:]
            self.path += [['M'] + self.point(x, y), ['L'] + self.point(x + w, y),
                          ['L'] + self.point(x + w, y + h),
                          ['L'] + self.point(x, y + h), ['Z']]
        elif op in ('S', 's'):
            if op == 's':
                self.path.append(['Z'])
            self.paint('stroke')
        elif op in ('f', 'F'):
            self.paint('fill', 'nonzero')
        elif op == 'f*':
            self.paint('fill', 'evenodd')
        elif op in ('B', 'B*', 'b', 'b*'):
            self.paint('both', 'evenodd' if '*' in op else 'nonzero')
        elif op == 'n':
            self.paint('none')
        elif op == 'W':
            self.pending_clip = 'nonzero'
        elif op == 'W*':
            self.pending_clip = 'evenodd'
        elif op in ('clip', 'eoclip'):
            self.pending_clip = 'evenodd' if op == 'eoclip' else 'nonzero'
            kept = self.path
            self.paint('none')
            self.path = kept
        elif op == 'rectfill':
            self.operator('re', a)
            self.paint('fill', 'nonzero')
        elif op == 'rectclip':
            self.operator('re', a)
            self.pending_clip = 'nonzero'
            self.paint('none')
        elif op == 'g':
            s['fill'] = [float(num[-1])] * 3
            s['fillpat'] = None
            if self.postscript:
                s['stroke'] = s['fill']
        elif op == 'G':
            s['stroke'] = [float(num[-1])] * 3
        elif op == 'rg':
            s['fill'] = [float(v) for v in num[-3:]]
            s['fillpat'] = None
            if self.postscript:
                # PostScript has one current colour for fills and strokes.
                s['stroke'] = s['fill']
        elif op == 'RG':
            s['stroke'] = [float(v) for v in num[-3:]]
        elif op == 'gs':
            entry = self.extgstates.get(str(a[-1]), {})
            if 'CA' in entry:
                s['sa'] = float(entry['CA'])
            if 'ca' in entry:
                s['fa'] = float(entry['ca'])
            if 'SMask' in entry:
                s['smask'] = self.soft_mask(entry['SMask'])
            if 'LW' in entry:
                s['width'] = float(entry['LW'])
            if 'LC' in entry:
                s['cap'] = int(entry['LC'])
            if 'LJ' in entry:
                s['join'] = int(entry['LJ'])
            if 'ML' in entry:
                s['miter'] = float(entry['ML'])
            if 'D' in entry:
                pattern = self.pdf.get(entry['D']) if self.pdf else entry['D']
                s['dash'] = [[float(v) for v in pattern[0]],
                             float(pattern[1])]
            for key in entry:
                if str(key) not in ('Type', 'CA', 'ca', 'SMask', 'AIS', 'BM',
                                    'LW', 'LC', 'LJ', 'ML', 'D'):
                    self.note(f'graphics state parameter {key}')
            if str(entry.get('BM', 'Normal')) not in ('Normal', 'Compatible'):
                self.note(f'blend mode {entry["BM"]}')
        elif op in ('cs', 'CS'):
            space = str(a[-1]) if a else ''
            s['space' if op == 'cs' else 'stroke_space'] = space
            if space not in ('DeviceRGB', 'DeviceGray', 'Pattern'):
                self.note(f'color space {space}')
        elif op in ('scn', 'sc', 'SCN', 'SC'):
            fill = op in ('scn', 'sc')
            space = s['space' if fill else 'stroke_space']
            if a and isinstance(a[-1], Name):
                if fill:
                    s['fillpat'] = str(a[-1])
                else:
                    self.note('stroke with a pattern')
            elif space == 'DeviceGray' and len(num) == 1:
                s['fill' if fill else 'stroke'] = [float(num[0])] * 3
            elif space == 'DeviceRGB' and len(num) == 3:
                s['fill' if fill else 'stroke'] = [float(v) for v in num]
            else:
                self.note(f'{op} with {len(num)} numbers in {space}')
            if fill and not (a and isinstance(a[-1], Name)):
                s['fillpat'] = None
        elif op == 'sh':
            shading = self.shadings.get(str(a[-1]), str(a[-1]))
            if isinstance(shading, dict) and shading.get('coords'):
                c = [float(v) for v in shading['coords']]
                shading = dict(shading)
                shading['coords'] = self.point(*c[0:2]) + self.point(*c[2:4])
            entry = {'op': 'shading', 'shading': shading}
            if isinstance(s['smask'], list):
                entry['alpha_stops'] = s['smask']
            self.add(entry)
        elif op == 'def' and self.postscript:
            # EPS: the page may name a dictionary (a shading's function)
            # or a data source read from the file for an image, under a
            # name nothing else uses; it may define nothing else (PD-64).
            key = a[0] if a and isinstance(a[0], Name) else None
            rest = a[1:]
            if key is None or not (
                    (len(rest) == 1 and isinstance(rest[0], dict))
                    or (rest and rest[0] is CURRENT_FILE)):
                self.note('definition on the page that is not a '
                          'dictionary or a data source')
            elif str(key) in self.protected:
                self.note(f'page defines {key}')
            else:
                self.defs[str(key)] = rest[-1]
        elif op == 'shfill':
            shading = a[-1] if a and isinstance(a[-1], dict) else {}
            function = shading.get('Function')
            if isinstance(function, Op):
                function = self.defs.get(str(function), {})
            function = function if isinstance(function, dict) else {}
            entry = {'type': shading.get('ShadingType'),
                     'C0': function.get('C0'), 'C1': function.get('C1'),
                     'N': function.get('N'),
                     'function': function.get('FunctionType'),
                     'extend': shading.get('Extend')}
            if shading.get('Coords'):
                c = [float(v) for v in shading['Coords']]
                entry['coords'] = self.point(*c[0:2]) + self.point(*c[2:4])
            self.add({'op': 'shading', 'shading': entry})
        elif op == 'Do':
            self.do(str(a[-1]))
        elif op == 'BT':
            self.tm = self.tlm = IDENTITY
        elif op == 'ET':
            self.end_run()
        elif op == 'Tf':
            s['font'] = str(a[0])
            s['size'] = float(a[1])
        elif op == 'Tm':
            self.end_run()
            self.after_gap = False
            self.tm = self.tlm = tuple(float(v) for v in num[-6:])
        elif op == 'Td':
            # Relative to the start of the line, so known without widths.
            self.end_run()
            self.after_gap = False
            self.tlm = mul((1, 0, 0, 1, float(num[-2]), float(num[-1])),
                           self.tlm)
            self.tm = self.tlm
        elif op == 'TJ':
            self.show(a[-1])
        elif op == 'Tj':
            self.show([a[-1]])
        elif op == 'BDC':
            if a and str(a[0]) == 'OC':
                self.note('optional content')
        elif op in ('EMC', 'BMC', 'ri', 'i'):
            pass
        else:
            self.note(op)

    def postscript_operator(self, op: str, a: list, num: list) -> bool:
        """The PostScript operators that have no PDF counterpart here.
        True when `op` was one of them."""
        s = self.state
        if op == 'translate' and len(num) >= 2:
            s['ctm'] = mul((1, 0, 0, 1, float(num[-2]), float(num[-1])),
                           s['ctm'])
        elif op == 'scale' and len(num) >= 2:
            s['ctm'] = mul((float(num[-2]), 0, 0, float(num[-1]), 0, 0),
                           s['ctm'])
        elif op == 'rotate' and num:
            turn = math.radians(float(num[-1]))
            s['ctm'] = mul((math.cos(turn), math.sin(turn), -math.sin(turn),
                            math.cos(turn), 0, 0), s['ctm'])
        elif op in ('rmoveto', 'rlineto') and len(num) >= 2 and self.cp:
            target = (self.cp[0] + float(num[-2]),
                      self.cp[1] + float(num[-1]))
            self.path.append(['M' if op == 'rmoveto' else 'L']
                             + self.point(*target))
            self.cp = target
        elif op == 'rectstroke' and len(num) >= 4:
            self.operator('re', a)
            self.paint('stroke')
        elif op == 'setcolorspace':
            self.image_space = str(a[-1]) if a else ''
            if self.image_space not in ('DeviceGray', 'DeviceRGB'):
                self.note(f'color space {self.image_space}')
        elif op == 'findfont' and a:
            self.pending_font = {'name': str(a[-1]), 'matrix': IDENTITY}
        elif op == 'scalefont' and num and self.pending_font:
            size = float(num[-1])
            self.pending_font['matrix'] = mul(
                (size, 0, 0, size, 0, 0), self.pending_font['matrix'])
        elif op == 'makefont' and a and self.pending_font:
            self.pending_font['matrix'] = mul(
                tuple(float(v) for v in a[-1]), self.pending_font['matrix'])
        elif op == 'setfont' and self.pending_font:
            s['font'] = self.pending_font['name']
            s['font_matrix'] = self.pending_font['matrix']
        elif op == 'selectfont' and len(a) >= 2:
            s['font'] = str(a[0])
            s['font_matrix'] = (
                tuple(float(v) for v in a[1]) if isinstance(a[1], list)
                else (float(a[1]), 0, 0, float(a[1]), 0, 0))
        elif op == 'show' and a and 'font_matrix' in s:
            # Text at the current point, in the font set by setfont or
            # selectfont. Without glyph widths the point after it is
            # unknown.
            self.end_run()
            if self.path and self.path[-1][0] == 'M':
                self.path.pop()
            matrix = s['font_matrix']
            self.after_gap = self.cp is None
            point = self.cp or (0.0, 0.0)
            self.tm = (matrix[0], matrix[1], matrix[2], matrix[3],
                       point[0], point[1])
            s['size'] = 1.0
            self.show([a[-1]])
            self.end_run()
            self.cp = None
        else:
            return False
        return True

    def note(self, what: str) -> None:
        """Count something the reader does not interpret. Any such note
        fails the bar: the scene may not be the whole picture."""
        self.unknown[what] = self.unknown.get(what, 0) + 1

    def soft_mask(self, value):
        """False without a soft mask, the two alpha stops of a mask drawn
        by one axial shading, or True for any other mask."""
        mask = self.pdf.get(value) if self.pdf else value
        if not isinstance(mask, dict):
            return False
        group = self.pdf.get(mask.get('G')) or {}
        resources = self.pdf.get(group.get('Resources')) or {}
        shadings = self.pdf.get(resources.get('Shading')) or {}
        if len(shadings) == 1:
            shading = describe_shading(self.pdf, self.pdf.get(
                next(iter(shadings.values()))))
            c0, c1 = shading.get('C0'), shading.get('C1')
            if c0 and c1 and len(c0) == 1 and len(c1) == 1:
                return [float(c0[0]), float(c1[0])]
        return True

    def do(self, name: str) -> None:
        target = self.xobjects.get(name)
        if target is None or self.pdf is None:
            self.add({'op': 'xobject', 'name': name})
            return
        dictionary = self.pdf.get(target)
        if dictionary.get('Subtype') == 'Image':
            self.images += 1
            self.add({'op': 'image', 'box': self.unit_box(),
                      'pixels': [dictionary.get('Width'),
                                 dictionary.get('Height')]})
            return
        group = self.pdf.get(dictionary.get('Group')) or {}
        self.add({'op': 'form-begin',
                  'group': str(group.get('S', 'none'))})
        saved = (self.state, self.stack, self.path, self.fonts,
                 self.extgstates, self.shadings, self.xobjects, self.patterns)
        self.state = dict(self.state)
        self.stack = []
        matrix = dictionary.get('Matrix')
        if matrix:
            self.state['ctm'] = mul(tuple(float(v) for v in matrix),
                                    self.state['ctm'])
        resources = self.pdf.get(dictionary.get('Resources')) or {}
        (self.fonts, self.extgstates, self.shadings, self.xobjects,
         self.patterns) = load_resources(self.pdf, resources)
        self.execute(self.pdf.stream_of(target))
        self.end_run()
        (self.state, self.stack, self.path, self.fonts, self.extgstates,
         self.shadings, self.xobjects, self.patterns) = saved
        self.add({'op': 'form-end'})


def font_name(base: str) -> str:
    return re.sub(r'^[A-Z]{6}\+', '', base)


def load_resources(pdf: Pdf, resources: dict):
    fonts: dict[str, dict] = {}
    for key, ref in (pdf.get(resources.get('Font')) or {}).items():
        font = pdf.get(ref) or {}
        entry = {'name': font_name(str(font.get('BaseFont', '')))
                 or f'({font.get("Subtype")})',
                 'subtype': str(font.get('Subtype')),
                 'decode': parse_cmap(pdf.stream_of(font.get('ToUnicode'))),
                 # A composite font is read with two-byte codes (the
                 # Identity-H encoding); its widths are not read.
                 'code_bytes': 2 if font.get('Subtype') == 'Type0' else 1,
                 'widths': {}}
        first = font.get('FirstChar', 0)
        widths = pdf.get(font.get('Widths')) or []
        scale = 1.0
        if font.get('Subtype') == 'Type3':
            matrix = pdf.get(font.get('FontMatrix'))
            if (isinstance(matrix, list) and len(matrix) == 6
                    and all(isinstance(v, (int, float)) for v in matrix)):
                # Read as every other font kind is read, with 1000 glyph
                # units to the em: the matrix from that em space to text
                # space (graph-pdf.md PD-63).
                entry['matrix'] = tuple(
                    [float(v) * 1000 for v in matrix[:4]]
                    + [float(v) for v in matrix[4:]])
                scale = float(matrix[0]) * 1000
            else:
                entry['matrix'] = None
            entry['glyphs'] = type3_glyphs(pdf, font)
        for index, width in enumerate(widths):
            entry['widths'][first + index] = float(width) * scale
        fonts[str(key)] = entry
    extgstates = {str(k): pdf.get(v) for k, v in
                  (pdf.get(resources.get('ExtGState')) or {}).items()}
    shadings = {}
    for key, ref in (pdf.get(resources.get('Shading')) or {}).items():
        shadings[str(key)] = describe_shading(pdf, pdf.get(ref))
    patterns = {}
    for key, ref in (pdf.get(resources.get('Pattern')) or {}).items():
        pattern = pdf.get(ref) or {}
        patterns[str(key)] = {
            'type': pattern.get('PatternType'),
            'matrix': pattern.get('Matrix'),
            'shading': describe_shading(pdf, pdf.get(pattern.get('Shading')))}
    xobjects = {str(k): v for k, v in
                (pdf.get(resources.get('XObject')) or {}).items()}
    return fonts, extgstates, shadings, xobjects, patterns


# Content operators that put marks on the page (in a glyph procedure: the
# operators that draw the glyph).
PDF_PAINTING = {'f', 'F', 'f*', 'B', 'B*', 'b', 'b*', 'S', 's', 'sh', 'Do',
                'BI', 'Tj', 'TJ', "'", '"'}


def type3_glyphs(pdf: Pdf, font: dict) -> dict[int, str]:
    """For each character code a Type 3 font's /Encoding names: 'ink'
    when /CharProcs has a procedure for the glyph that paints, 'blank'
    when the procedure paints nothing, 'missing' when there is none."""
    encoding = pdf.get(font.get('Encoding'))
    names: dict[int, str] = {}
    if isinstance(encoding, dict):
        code = 0
        for item in pdf.get(encoding.get('Differences')) or []:
            if isinstance(item, int):
                code = item
            elif isinstance(item, Name):
                names[code] = str(item)
                code += 1
    procedures = pdf.get(font.get('CharProcs'))
    procedures = procedures if isinstance(procedures, dict) else {}
    glyphs = {}
    for code, name in names.items():
        reference = procedures.get(name)
        if not (isinstance(reference, Ref)
                and isinstance(pdf.get(reference), dict)
                and reference[0] in pdf.streams):
            glyphs[code] = 'missing'
            continue
        try:
            ops = {str(value) for value, _ in tokens(pdf.stream_of(reference))
                   if isinstance(value, Op)}
        except (ValueError, IndexError):
            ops = set()
        glyphs[code] = 'ink' if ops & PDF_PAINTING else 'blank'
    return glyphs


def describe_shading(pdf: Pdf, shading) -> dict:
    if not isinstance(shading, dict):
        return {}
    function = pdf.get(shading.get('Function')) or {}
    result = {'type': shading.get('ShadingType'),
              'space': str(pdf.get(shading.get('ColorSpace'))),
              'coords': pdf.get(shading.get('Coords')),
              'extend': pdf.get(shading.get('Extend')),
              'function': function.get('FunctionType')}
    for key in ('C0', 'C1', 'N', 'Domain'):
        if key in function:
            result[key] = pdf.get(function[key])
    return result


def font_file(pdf: Pdf, font: dict, descriptor: dict) -> str:
    """Which font program a font embeds; for a composite font, that of its
    descendant, with the descendant's kind."""
    kind = ''
    for descendant in pdf.get(font.get('DescendantFonts')) or []:
        descendant = pdf.get(descendant) or {}
        descriptor = pdf.get(descendant.get('FontDescriptor')) or {}
        kind = f'{descendant.get("Subtype")}:'
    return kind + next((k for k in ('FontFile', 'FontFile2', 'FontFile3')
                        if k in descriptor), 'none')


def pdf_date(value) -> str:
    if isinstance(value, bytes):
        return value.decode('latin-1')
    return str(value)


def predictor(raw: bytes, parameters) -> bytes:
    """Undo the PNG row predictors a cross-reference stream may use."""
    if not isinstance(parameters, dict) or parameters.get('Predictor', 1) < 10:
        return raw
    columns = int(parameters.get('Columns', 1))
    out = bytearray()
    previous = bytes(columns)
    for start in range(0, len(raw), columns + 1):
        kind, row = raw[start], bytearray(raw[start + 1:start + 1 + columns])
        for index in range(len(row)):
            left = row[index - 1] if index else 0
            up = previous[index]
            corner = previous[index - 1] if index else 0
            if kind == 1:
                row[index] = (row[index] + left) & 255
            elif kind == 2:
                row[index] = (row[index] + up) & 255
            elif kind == 3:
                row[index] = (row[index] + (left + up) // 2) & 255
            elif kind == 4:
                guess = left + up - corner
                near = min((abs(guess - left), 0, left),
                           (abs(guess - up), 1, up),
                           (abs(guess - corner), 2, corner))[2]
                row[index] = (row[index] + near) & 255
        out += row
        previous = bytes(row)
    return bytes(out)


def cross_reference(data: bytes) -> tuple[dict, dict, list[str], set]:
    """Read the cross-reference of a PDF (ISO 32000-1 7.5.4, 7.5.8) from
    `startxref` back through each section's /Prev. Return the entries in
    use, newest section first: object number to ('n', offset) for an
    object in the file or ('c', stream, index) for one in an object
    stream; the trailer (the newest section's keys win); the problems
    found; and the kinds of section read ('table', 'stream')."""
    found = re.search(rb'startxref\s+(\d+)\s+%%EOF\s*$', data)
    if not found:
        return {}, {}, ['no startxref before %%EOF'], set()
    offset = int(found.group(1))
    problems: list[str] = []
    entries: dict[int, tuple] = {}
    merged: dict = {}
    kinds: set = set()
    seen: set[int] = set()
    try:
        while True:
            if offset in seen or offset >= len(data):
                problems.append('a cross-reference offset is out of range')
                break
            seen.add(offset)
            if data[offset:offset + 4] == b'xref':
                position = offset + 4
                while True:
                    head = re.match(rb'\s*(\d+)[ \t]+(\d+)[ \t]*\r?\n',
                                    data[position:position + 40])
                    if not head:
                        break
                    position += head.end()
                    for index in range(int(head.group(2))):
                        line = re.match(rb'(\d{10}) (\d{5}) ([nf])[ \r][\r\n]',
                                        data[position:position + 20])
                        if not line:
                            problems.append('malformed cross-reference entry')
                            break
                        if line.group(3) == b'n':
                            entries.setdefault(
                                int(head.group(1)) + index,
                                ('n', int(line.group(1))))
                        position += 20
                mark = re.match(rb'\s*trailer\s*', data[position:position + 30])
                if not mark:
                    problems.append('no trailer after the cross-reference '
                                    'table')
                    break
                trailer = next(tokens(data, position + mark.end()))[0]
                kinds.add('table')
            else:
                head = re.match(rb'(\d+) (\d+) obj\b', data[offset:offset + 30])
                trailer, end = (next(tokens(data, offset + head.end()))
                                if head else ({}, 0))
                if not (isinstance(trailer, dict)
                        and trailer.get('Type') == 'XRef'):
                    problems.append('startxref does not point at a '
                                    'cross-reference table or stream')
                    break
                entries.setdefault(int(head.group(1)), ('n', offset))
                mark = re.match(rb'\s*stream\r?\n', data[end:end + 20])
                start = end + mark.end()
                rows = predictor(
                    unfilter(trailer, data[start:start + trailer['Length']]),
                    trailer.get('DecodeParms'))
                widths = [int(v) for v in trailer['W']]
                index = trailer.get('Index') or [0, trailer['Size']]
                position = 0
                for first, count in zip(index[0::2], index[1::2]):
                    for number in range(first, first + count):
                        fields = []
                        for width in widths:
                            fields.append(int.from_bytes(
                                rows[position:position + width], 'big'))
                            position += width
                        kind = fields[0] if widths[0] else 1
                        if kind == 1:
                            entries.setdefault(number, ('n', fields[1]))
                        elif kind == 2:
                            entries.setdefault(number, (
                                'c', fields[1],
                                fields[2] if len(fields) > 2 else 0))
                kinds.add('stream')
            if isinstance(trailer, dict):
                for key, value in trailer.items():
                    merged.setdefault(key, value)
            previous = trailer.get('Prev') if isinstance(trailer, dict) else None
            if not isinstance(previous, int):
                break
            offset = previous
    except (StopIteration, KeyError, IndexError, ValueError, TypeError,
            AttributeError, zlib.error):
        problems.append('the cross-reference cannot be read')
    return entries, merged, problems, kinds


def xref_problems(pdf: Pdf) -> list[str]:
    """Check the cross-reference of a PDF (ISO 32000-1 7.5.4, 7.5.8):
    `startxref` points at a table or a cross-reference stream, every entry
    in use points at the object it names, every object in the file is
    listed, and no object number is defined twice (a viewer shows the
    object the cross-reference names, and a reader that scans the file
    may find the other). A reader that repairs files hides these faults."""
    data = pdf.data
    entries = pdf.entries
    problems = list(pdf.xref_errors)
    for number, entry in sorted(entries.items()):
        if entry[0] == 'n':
            # The entry must point at an object the file holds at the top
            # level, not at bytes inside another object's stream.
            if entry[1] not in pdf.top_offsets or not re.match(
                    rb'%d \d+ obj\b' % number, data[entry[1]:entry[1] + 30]):
                problems.append(f'object {number} is not at its '
                                f'cross-reference offset')
        elif entries.get(entry[1], ('',))[0] != 'n':
            problems.append(f'object {number} is in an object stream that '
                            f'is not listed')
    for number, places in sorted(pdf.definitions.items()):
        if len(places) > 1:
            problems.append(f'object {number} is defined {len(places)} times')
    if not problems:
        for number in sorted(pdf.definitions):
            if number not in entries:
                problems.append(f'object {number} is not in the '
                                f'cross-reference')
                break
    return problems[:5]


def read_pdf(data: bytes) -> dict:
    """The facts of a PDF: file structure, page, metadata and drawing."""
    pdf = Pdf(data)
    lines = data.split(b'\n', 2)
    pages = pdf.pages()
    info = pdf.get(pdf.trailer.get('Info')) or {}
    root = pdf.get(pdf.trailer.get('Root')) or {}
    facts: dict = {
        'header': lines[0].decode('latin-1'),
        'binary_comment': len(lines) > 1 and lines[1].startswith(b'%')
        and sum(byte > 127 for byte in lines[1]) >= 4,
        'eof': data.rstrip(b'\r\n').endswith(b'%%EOF'),
        'xref_problems': xref_problems(pdf),
        'xref': pdf.xref_kind,
        'object_streams': pdf.object_streams,
        'stream_filters': sorted(set(pdf.stream_filters)),
        'pages': len(pages),
        'info_keys': sorted(str(key) for key in info),
        'info': {str(key): pdf_date(pdf.get(value)) for key, value in
                 info.items()},
        'catalog_keys': sorted(str(key) for key in root),
        'trailer_keys': sorted(str(key) for key in pdf.trailer
                               if key not in ('Type', 'Length', 'Filter', 'W',
                                              'Index', 'DecodeParms')),
    }
    if not pages:
        return facts
    page = pages[0]
    box = [float(v) for v in pdf.get(page.get('MediaBox'))]
    facts['mediabox'] = box
    facts['page_keys'] = sorted(str(key) for key in page)
    facts['rotate'] = page.get('Rotate', 0)
    group = pdf.get(page.get('Group'))
    if group:
        facts['page_group'] = {str(k): str(pdf.get(v)) for k, v in
                               group.items()}
    resources = pdf.get(page.get('Resources')) or {}
    fonts, extgstates, shadings, xobjects, patterns = load_resources(
        pdf, resources)
    font_facts = []
    for key, ref in sorted((pdf.get(resources.get('Font')) or {}).items()):
        font = pdf.get(ref) or {}
        descriptor = pdf.get(font.get('FontDescriptor')) or {}
        base = str(font.get('BaseFont', ''))
        font_facts.append({
            'resource': str(key), 'name': font_name(base),
            'subset_tag': bool(re.match(r'[A-Z]{6}\+', base)),
            'subtype': str(font.get('Subtype')),
            'encoding': str(pdf.get(font.get('Encoding')))
            if isinstance(pdf.get(font.get('Encoding')), Name) else
            ('custom' if font.get('Encoding') else 'none'),
            'tounicode': 'ToUnicode' in font,
            'file': font_file(pdf, font, descriptor)})
    facts['fonts'] = font_facts
    facts['extgstate'] = sorted(
        {(float(v.get('CA', 1)), float(v.get('ca', 1)))
         for v in extgstates.values() if isinstance(v, dict)})
    contents = page.get('Contents')
    refs = contents if isinstance(pdf.get(contents), list) else [contents]
    if isinstance(pdf.get(contents), list):
        refs = pdf.get(contents)
    body = b'\n'.join(pdf.stream_of(ref) for ref in refs)
    interp = Interpreter(box[2], box[3], fonts, extgstates, shadings,
                         xobjects, patterns, pdf)
    interp.execute(body)
    interp.end_run()
    facts['content_head'] = body[:60].split(b'\n')[0].decode('latin-1')
    facts['xref_problems'] = (facts['xref_problems'] + [
        f'object {number} is referenced and cannot be read'
        for number in sorted(pdf.unresolved)])[:5]
    facts['ops'] = interp.ops
    facts['patterns'] = patterns
    facts['unknown_operators'] = interp.unknown
    facts['images'] = interp.images
    return facts


def executed(value):
    """The operator names that run when PostScript reads `value`: the
    value itself if it is one, and those inside an array or a dictionary
    (which PostScript runs while building it), not those in a procedure
    body, which runs only when called."""
    if isinstance(value, Op):
        yield str(value)
    elif isinstance(value, dict):
        for item in [*value.keys(), *value.values()]:
            yield from executed(item)
    elif isinstance(value, list) and not isinstance(value, Proc):
        for item in value:
            yield from executed(item)


def language_test(items: list, index: int, level: int) -> int:
    """The length of the language level test at `index`, or 0. It is the
    usual way to stop a job on an interpreter of a lower language level:
    `/languagelevel where { pop languagelevel } { 1 } ifelse N lt { ...
    quit } if`, with N at most the file's %%LanguageLevel, so that it never
    runs where the file's level is supported."""
    words = items[index:index + 9]
    if len(words) < 9:
        return 0
    name, where, known, unknown, ifelse, needed, less, stop, run = words
    plain = [str(v) for v in (where, ifelse, less, run)]
    if not (isinstance(name, Name) and str(name) == 'languagelevel'
            and plain == ['where', 'ifelse', 'lt', 'if']
            and all(isinstance(v, Op) for v in (where, ifelse, less, run))
            and isinstance(known, Proc)
            and [str(v) for v in known] == ['pop', 'languagelevel']
            and isinstance(unknown, Proc) and unknown == [1]
            and isinstance(needed, int) and needed <= level
            and isinstance(stop, Proc) and stop
            and isinstance(stop[-1], Op) and str(stop[-1]) == 'quit'):
        return 0
    return 9


class Prolog:
    """What the reader takes from an EPS prolog without running it
    (graph-pdf.md PD-64): the procedures it defines, the one-operator
    aliases among them, the names of the procedures that paint an image,
    and the problems that fail the file."""

    def __init__(self, prolog: bytes, level: int):
        self.procedures: dict[str, Proc] = {}
        self.aliases: dict[str, str] = {}
        self.images: set[str] = set()
        self.problems: list[str] = []
        try:
            items = [value for value, _ in tokens(prolog)]
        except (ValueError, IndexError):
            self.problems.append('prolog the reader cannot read')
            return
        index = 0
        while index < len(items):
            skip = language_test(items, index, level)
            if skip:
                index += skip
                continue
            value = items[index]
            body = items[index + 1] if index + 1 < len(items) else None
            after = [str(v) for v in items[index + 2:index + 4]
                     if isinstance(v, Op)]
            span = 3 if after[:1] == ['def'] else \
                4 if after[:2] == ['bind', 'def'] else 0
            if not (isinstance(value, Name) and isinstance(body, Proc)
                    and span):
                self.problems.append('prolog code that is not a procedure '
                                     'definition')
                index += 1
                continue
            name = str(value)
            if name in self.procedures:
                self.problems.append(f'prolog defines {name} twice')
            if name in POSTSCRIPT_OPERATORS:
                self.problems.append(f'prolog redefines the operator {name}')
            self.procedures[name] = body
            index += span
        for name, body in self.procedures.items():
            if (len(body) == 1 and isinstance(body[0], Op)
                    and str(body[0]) in POSTSCRIPT_OPERATORS):
                self.aliases[name] = str(body[0])
            if name in ISO_SINGLE and [str(v) for v in body] != [
                    ISO_SINGLE[name]]:
                self.problems.append(f'prolog redefines {name}')
            if any(isinstance(v, Op) and str(v) in IMAGE_OPERATORS
                   for v in body):
                self.images.add(name)
        for name, rule in ISO_PROCEDURES.items():
            if name in self.procedures and name not in self.aliases:
                self.problems += self.reach(name, rule, constants=False)
        for name in sorted(self.images):
            # The image operator comes first, on the operands the page
            # gave, and only cleanup may follow.
            body = self.procedures[name]
            if not (isinstance(body[0], Op)
                    and str(body[0]) in IMAGE_OPERATORS):
                self.problems.append(f'{name} does something before '
                                     f'painting its image')
            self.problems += self.reach(name, IMAGE_PROCEDURE_OPERATORS,
                                        constants=False,
                                        banned={'put', 'def', 'astore',
                                                'putinterval'})

    def protected(self) -> set[str]:
        """Names no other part of the file may define."""
        return set(POSTSCRIPT_OPERATORS) | set(ISO_NAMES) | set(
            self.procedures)

    def reach(self, name: str, rule, constants: bool = True,
              banned: set | None = None) -> list[str]:
        """Check what the procedure `name` does when called: every operator
        it reaches through the prolog's procedures is neutral or allowed
        by `rule` (and not `banned`), it reaches each required set, and it
        defines none of the protected names. Other names are taken for
        data. Without `constants`, no string or array constant may appear
        in what it reaches: an ISO procedure has no text or numbers of its
        own to show."""
        allowed, required = rule
        banned = banned or set()
        protected = self.protected()
        used: set[str] = set()
        problems: list[str] = []
        seen = {name}

        def walk(body: list) -> None:
            defines = any(isinstance(v, Op) and str(v) in ('def', 'store',
                                                           'put')
                          for v in body)
            previous = None
            for position, item in enumerate(body):
                if not constants and (
                        isinstance(item, (bytes, dict))
                        or (isinstance(item, list)
                            and not isinstance(item, Proc))):
                    problems.append(f'{name} holds a constant')
                if isinstance(item, dict):
                    walk([*item.keys(), *item.values()])
                elif isinstance(item, list):
                    walk(item)
                elif isinstance(item, Name) and str(item) in protected:
                    nxt = body[position + 1:position + 4]
                    words = [str(v) for v in nxt if isinstance(v, Op)]
                    if defines and words[:1] not in (['where'], ['known']):
                        problems.append(f'{name} may define {item}')
                    if 'get' in words or 'load' in words:
                        # `/rg where pop /rg get` fetches code to run.
                        problems.append(f'{name} fetches {item}')
                elif isinstance(item, Op):
                    word = str(item)
                    if word in ('translate', 'scale', 'rotate') \
                            and previous == 'matrix':
                        pass
                    elif word in banned:
                        problems.append(f'{name} uses {word}')
                    elif word in CONTROL_OPERATORS and not all(
                            isinstance(v, Proc) for v in body[
                                max(position - CONTROL_OPERATORS[word], 0):
                                position]) or (
                            word in CONTROL_OPERATORS
                            and position < CONTROL_OPERATORS[word]):
                        # Control operators run only bodies written just
                        # before them, not code fetched or made.
                        problems.append(f'{name} runs {word} on a body it '
                                        f'did not write')
                    elif word in NEUTRAL_OPERATORS or word in allowed:
                        used.add(word)
                    elif word in self.procedures:
                        if word not in seen:
                            seen.add(word)
                            walk(self.procedures[word])
                    elif word in POSTSCRIPT_OPERATORS or word in ISO_NAMES:
                        problems.append(f'{name} uses {word}')
                previous = str(item) if isinstance(item, Op) else None

        walk(self.procedures[name])
        for group in required:
            if not used & group:
                problems.append(f'{name} uses none of {sorted(group)}')
        return problems

    def setup_problems(self, section: bytes) -> list[str]:
        """The setup and page setup sections, without font resources,
        may only call prolog procedures that reach nothing but neutral
        operators and page device ones, with numbers as operands; no
        definition and no other operator."""
        problems: list[str] = []
        try:
            items = [value for value, _ in tokens(section)]
        except (ValueError, IndexError):
            return ['setup section the reader cannot read']
        for item in items:
            if not isinstance(item, (Op, int, float)):
                # Only numbers: a dictionary could carry a page device
                # hook (/EndPage) that paints over the page.
                problems.append('an operand other than a number in the '
                                'setup')
                continue
            for word in executed(item):
                if word in self.procedures:
                    problems += self.reach(word, SETUP_PROCEDURE_OPERATORS)
                else:
                    problems.append(f'{word} in the setup')
        return problems

    def resource_problems(self, resource: bytes) -> list[str]:
        """A font resource builds a font: it runs nothing but neutral
        operators, `definefont` and `findfont`, and it defines or puts
        names only inside a dictionary it made (`N dict begin`, or
        `N dict dup begin`), so it cannot change the dictionaries the page
        reads. Procedures it hands to a control operator (`for`, `if` and
        the like) run there and are checked the same way; the others (a
        Type 3 font's glyphs, its BuildChar) are glyph programs, taken on
        trust as in PDF."""
        problems: list[str] = []
        allowed = (NEUTRAL_OPERATORS - {'where'}) | {'definefont',
                                                       'findfont'}
        control = {'if', 'ifelse', 'for', 'repeat', 'loop', 'forall'}
        try:
            items = [value for value, _ in tokens(resource)]
        except (ValueError, IndexError):
            return ['font resource the reader cannot read']

        def run(items: list, depth: int) -> int:
            words: list[str] = []
            for index, item in enumerate(items):
                if isinstance(item, Proc):
                    after = next((v for v in items[index + 1:]
                                  if not isinstance(v, Proc)), None)
                    if isinstance(after, Op) and str(after) in control:
                        run(item, depth)
                    continue
                for word in executed(item):
                    if word == 'begin':
                        if words[-1:] != ['dict'] and words[-2:] != [
                                'dict', 'dup']:
                            problems.append('a font resource begins a '
                                            'dictionary it did not make')
                        depth += 1
                    elif word == 'end':
                        depth -= 1
                    elif word in ('def', 'put', 'store', 'undef',
                                  'currentdict') and depth <= 0:
                        problems.append(f'{word} outside the font in a font '
                                        f'resource')
                    elif word in allowed:
                        pass
                    elif (word in POSTSCRIPT_OPERATORS or word in ISO_NAMES
                          or word in self.procedures):
                        problems.append(f'{word} in a font resource')
                    words.append(word)
            return depth

        run(items, 0)
        return problems


def eps_fonts(text: str) -> tuple[dict[str, dict], list[dict]]:
    """The fonts an EPS declares in `%%BeginResource: font` blocks, under
    every name the block gives them (the key passed to `definefont`, and
    `/FontName`), with the characters their encoding names."""
    fonts: dict[str, dict] = {}
    listed = []
    for name, body in re.findall(
            r'%%BeginResource: font ?(.*?)\n(.*?)%%EndResource', text,
            re.DOTALL):
        font_type = re.search(r'/FontType (\d+)', body)
        keys = set(re.findall(r'/(\S+)\s+(?:\S+\s+){0,3}definefont', body))
        keys |= set(re.findall(r'/FontName\s+/(\S+)', body))
        decode = {bytes([int(code)]): glyph_text(glyph) for code, glyph in
                  re.findall(r'(?:Encoding|dup) (\d+) /(\S+) put', body)}
        array = re.search(r'/Encoding\s*\[(.*?)\]', body, re.DOTALL)
        if array:
            for code, glyph in enumerate(re.findall(r'/(\S+)',
                                                    array.group(1))):
                decode.setdefault(bytes([code]), glyph_text(glyph))
        kind = int(font_type.group(1)) if font_type else None
        listed.append({'name': font_name(name.strip()), 'type': kind})
        for key in keys:
            fonts[key] = {'name': font_name(name.strip()) or f'(Type{kind})',
                          'decode': decode, 'widths': {}}
    return fonts, listed


def read_eps(data: bytes) -> dict:
    """The facts of an EPS: DSC comments, fonts and drawing. The page is
    read as a sequence of operators; the prolog is not run (PD-64)."""
    text = data.decode('latin-1')
    head = text.split('%%EndComments', 1)[0].split('\n')
    comments: dict[str, str] = {}
    order = []
    for line in head:
        if line.startswith('%!'):
            comments['magic'] = line
        elif line.startswith('%%'):
            key, _, value = line[2:].partition(':')
            comments[key] = value.strip()
            order.append(key)
    facts: dict = {'dsc': comments, 'dsc_order': order,
                   'sections': re.findall(
                       r'^%%(Begin\w+|End\w+|Page|Trailer|EOF)\b', text,
                       re.MULTILINE),
                   'page_comments': re.findall(
                       r'^%%(Page\w*: .*)$', text, re.MULTILINE),
                   'seven_bit': all(byte < 128 for byte in data),
                   'ends_eof': text.rstrip('\n').endswith('%%EOF')}
    fonts, facts['fonts'] = eps_fonts(text)
    box = [float(v) for v in comments.get('BoundingBox', '0 0 0 0').split()]
    start = text.find('%%EndPageSetup')
    end = text.rfind('showpage')
    facts['showpage'] = end >= 0
    facts['ops'] = []
    facts['unknown_operators'] = {}
    facts['images'] = 0
    if start < 0 or end < 0 or len(box) != 4:
        facts['unknown_operators'] = {'no page between %%EndPageSetup and '
                                      'showpage': 1}
        return facts
    try:
        level = int(comments.get('LanguageLevel', '0'))
    except ValueError:
        level = 0
    head_end = text.find('%%EndComments')
    prolog_start = text.find('%%BeginProlog')
    prolog_end = text.find('%%EndProlog')
    interp = Interpreter(box[2], box[3], fonts)
    if 0 <= prolog_start < prolog_end:
        prolog = Prolog(data[prolog_start:prolog_end], level)
        prolog_end += len('%%EndProlog')
    else:
        prolog = Prolog(b'', level)
        prolog_start = prolog_end = max(head_end, 0)
    interp.aliases, interp.image_procs = prolog.aliases, prolog.images
    interp.defined = set(prolog.procedures)
    interp.protected = prolog.protected()
    for problem in prolog.problems:
        interp.note(problem)
    # Nothing runs outside the prolog, the setup and page setup sections
    # and the page but comments.
    page_start = start + len('%%EndPageSetup')
    for part in (text[:max(prolog_start, 0)], text[end + len('showpage'):]):
        try:
            if next(tokens(part.encode('latin-1')), None) is not None:
                interp.note('PostScript outside the prolog, setup and page')
        except (ValueError, IndexError):
            interp.note('a part of the file the reader cannot read')
    # The setup and page setup sections: font resources, and calls of
    # page device procedures (PD-64).
    setup = text[prolog_end:start]
    for resource in re.findall(r'%%BeginResource.*?%%EndResource', setup,
                               flags=re.DOTALL):
        for problem in prolog.resource_problems(resource.encode('latin-1')):
            interp.note(problem)
    setup = re.sub(r'%%BeginResource.*?%%EndResource', '', setup,
                   flags=re.DOTALL)
    for problem in prolog.setup_problems(setup.encode('latin-1')):
        interp.note(problem)
    interp.execute(data[page_start:end])
    interp.end_run()
    facts['ops'] = interp.ops
    facts['unknown_operators'] = interp.unknown
    facts['images'] = interp.images
    return facts


# ------------------------------------------------------------- scene

# Two text runs closer than this (in points) are one run: writers split a
# run where the font changes (a bold span, a blank drawn in another font).
TEXT_JOIN = 0.02


def canonical_path(path: list) -> list:
    """A path without the lone trailing move some writers add, and with an
    axis-aligned closed rectangle written as ['R', x0, y0, x1, y1]."""
    path = [list(seg) for seg in path]
    while path and path[-1][0] == 'M':
        path.pop()
    if (len(path) == 5 and [seg[0] for seg in path] == ['M', 'L', 'L', 'L', 'Z']):
        xs = sorted({seg[1] for seg in path[:4]})
        ys = sorted({seg[2] for seg in path[:4]})
        turns = all((path[i][1] == path[(i + 1) % 4][1])
                    != (path[i][2] == path[(i + 1) % 4][2]) for i in range(4))
        if len(xs) == 2 and len(ys) == 2 and turns:
            return [['R', xs[0], ys[0], xs[1], ys[1]]]
    return path


def scene(ops: list) -> list:
    """The drawing as the compatibility bar compares it: one entry per
    painted shape or text run, in painting order."""
    out: list = []
    index = 0
    while index < len(ops):
        op = ops[index]
        kind = op['op']
        if kind == 'clip':
            following = ops[index + 1] if index + 1 < len(ops) else {}
            if following.get('op') == 'shading':
                entry = {'op': 'fill', 'rule': op['rule'],
                         'gradient': gradient(following['shading']),
                         'path': canonical_path(op['path'])}
                entry['gradient']['alpha'] = following.get(
                    'alpha_stops', [1.0, 1.0])
                # The clip in force when the shading is painted: the
                # outline, cut by any clip around it.
                if 'clip' in following:
                    entry['clip'] = following['clip']
                out.append(entry)
                index += 2
                continue
            index += 1
            continue
        entry = dict(op)
        if 'path' in entry:
            entry['path'] = canonical_path(entry['path'])
        if 'color' in entry:
            entry['color'] = [round(c, 4) for c in entry['color']]
        if 'pattern' in entry:
            entry.pop('color', None)
        if kind == 'stroke':
            dash = entry['dash'][0]
            if len(dash) % 2:
                dash = dash * 2
            entry['dash'] = [dash, entry['dash'][1] if dash else 0.0]
        if kind == 'text':
            entry.pop('fonts', None)
            end = entry.pop('end', None)
            last = out[-1] if out else {}
            if (last.get('op') == 'text' and last.get('_end')
                    and entry['x'] is not None
                    and abs(last['_end'][0] - entry['x']) <= TEXT_JOIN
                    and abs(last['_end'][1] - entry['y']) <= TEXT_JOIN
                    and all(last[key] == entry[key] for key in
                            ('size', 'xsize', 'mirrored', 'skew', 'angle',
                             'color', 'alpha'))):
                gap = math.hypot(entry['x'] - last['x'],
                                 entry['y'] - last['y'])
                if last['offsets'] is None or entry['offsets'] is None:
                    last['offsets'] = None
                else:
                    last['offsets'] += [rnd(gap + v) for v in
                                        entry['offsets']]
                last['text'] += entry['text']
                last['glyphs'] += entry['glyphs']
                last['_end'] = end
                index += 1
                continue
            entry['_end'] = end
        out.append(entry)
        index += 1
    for entry in out:
        entry.pop('_end', None)
    return out


def gradient(shading: dict) -> dict:
    if not isinstance(shading, dict):
        return {'kind': str(shading)}
    return {'kind': 'axial' if shading.get('type') == 2 else
            str(shading.get('type')),
            'coords': shading.get('coords'),
            'c0': [float(v) for v in shading.get('C0') or []],
            'c1': [float(v) for v in shading.get('C1') or []],
            # An exponential function of exponent 1 is linear.
            'linear': shading.get('function') == 2
            and float(shading.get('N') or 0) == 1.0,
            'extend': [str(v) == 'true' for v in shading.get('extend') or []]}


# -------------------------------------------------------------- facts

# Seconds a creation date may lie from the moment the file is read and
# still count as "the time of the run".
DATE_WINDOW = 600


def number(value: float) -> str:
    text = f'{value:.3f}'.rstrip('0').rstrip('.')
    return '0' if text in ('-0', '') else text


def path_text(path: list) -> str:
    return ' '.join(' '.join([seg[0]] + [number(v) for v in seg[1:]])
                    for seg in path)


def compact(entries: list) -> list:
    """The scene with paths as text and numbers rounded for the table."""
    out = []
    for entry in entries:
        kind = entry['op']
        if kind == 'text':
            item = {'op': 'text', 'text': entry['text'],
                    'at': [entry['x'], entry['y']], 'size': entry['size'],
                    'xsize': entry['xsize'], 'mirrored': entry['mirrored'],
                    'skew': entry['skew'],
                    'angle': entry['angle'], 'color': entry['color'],
                    'alpha': round(entry['alpha'], 4)}
            if entry.get('offsets') is not None:
                item['offsets'] = entry['offsets']
            for key in ('clip', 'clip_shape', 'masked'):
                if key in entry:
                    item[key] = entry[key]
        elif kind == 'image':
            item = {'op': 'image', 'box': entry['box'],
                    'orient': entry.get('orient'),
                    'pixels': entry.get('pixels'), 'mean': entry.get('mean')}
        elif kind in ('fill', 'stroke'):
            item = {'op': kind}
            if 'gradient' in entry:
                item['gradient'] = entry['gradient']
            else:
                item['color'] = entry.get('color')
                item['alpha'] = round(entry['alpha'], 4)
            if kind == 'fill':
                item['rule'] = entry['rule']
            else:
                item.update(width=entry['width'], cap=entry['cap'],
                            join=entry['join'], miter=entry['miter'],
                            dash=entry['dash'])
            item['path'] = path_text(entry['path'])
            for key in ('clip', 'clip_shape', 'masked'):
                # The outline of a gradient is a clip of any shape.
                if key in entry and not (key == 'clip_shape'
                                         and 'gradient' in entry):
                    item[key] = entry[key]
        else:
            item = dict(entry)
        out.append(item)
    return out


def utc_offset(env: dict) -> int:
    """The current offset from UTC, in seconds, under the case's TZ."""
    text = subprocess.run(['date', '+%z'], env=env, capture_output=True,
                          text=True, check=False).stdout.strip() or '+0000'
    sign = -1 if text.startswith('-') else 1
    return sign * (int(text[1:3]) * 3600 + int(text[3:5]) * 60)


MONTHS = ('Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep',
          'Oct', 'Nov', 'Dec')


def pdf_date_facts(value: str, now: float | None = None) -> dict:
    """The form of a PDF date (ISO 32000-1 7.9.4) and whether it is the
    present moment. The fields are local time; the zone part says how far
    local time is from UTC."""
    match = re.fullmatch(r'D:(\d{4})(\d\d)(\d\d)(\d\d)(\d\d)(\d\d)(.*)',
                         value or '')
    if not match:
        return {'form': 'other'}
    zone = match.group(7)
    offset = 0
    if zone == 'Z':
        form = 'utc'
    elif re.fullmatch(r"[+-]\d\d'\d\d", zone):
        form = 'offset'
        offset = (int(zone[1:3]) * 3600 + int(zone[4:6]) * 60) \
            * (-1 if zone[0] == '-' else 1)
    elif zone == '':
        form = 'none'
    else:
        # For example an offset with a closing apostrophe, which PDF 1.7
        # does not write.
        return {'form': f'other zone {zone!r}'}
    stamp = calendar.timegm(tuple(int(match.group(i)) for i in range(1, 7)))
    now = time.time() if now is None else now
    return {'form': form, 'now': abs(stamp - offset - now) <= DATE_WINDOW}


def eps_date_facts(value: str, env: dict, now: float | None = None,
                   offset: int | None = None) -> dict:
    """The form of a `%%CreationDate` value and whether it is the present
    moment in the case's time zone. Read without the C library's local
    time rules, so that daylight saving time cannot shift it."""
    match = re.fullmatch(
        r'(Mon|Tue|Wed|Thu|Fri|Sat|Sun) (\w{3}) ( [1-9]|[1-3]\d) '
        r'(\d\d):(\d\d):(\d\d) (\d{4})', value or '')
    if not match or match.group(2) not in MONTHS:
        return {'form': 'other'}
    try:
        weekday = calendar.weekday(int(match.group(7)),
                                   MONTHS.index(match.group(2)) + 1,
                                   int(match.group(3)))
    except ValueError:
        return {'form': 'other'}
    if ('Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun')[weekday] != match.group(1):
        return {'form': 'other'}
    stamp = calendar.timegm((
        int(match.group(7)), MONTHS.index(match.group(2)) + 1,
        int(match.group(3)), int(match.group(4)), int(match.group(5)),
        int(match.group(6))))
    offset = utc_offset(env) if offset is None else offset
    now = time.time() if now is None else now
    return {'form': 'asctime', 'now': abs(stamp - offset - now) <= DATE_WINDOW}


# What the reference's catalog, page and page group hold. Any other key
# may change what a reader shows (an open action, a crop box, a user unit,
# annotations, a knockout group) and fails the bar.
CATALOG_KEYS = {'Type', 'Pages'}
PAGE_KEYS = {'Type', 'Parent', 'MediaBox', 'Contents', 'Resources', 'Group',
             'StructParents', 'Rotate'}
GROUP_VALUES = {'Type': 'Group', 'S': 'Transparency', 'I': 'true',
                'CS': 'DeviceRGB', 'K': 'false'}


def pdf_facts(data: bytes) -> dict:
    read = read_pdf(data)
    info = read.get('info', {})
    group = read.get('page_group', {})
    extra = sorted(set(read.get('page_keys', [])) - PAGE_KEYS)
    extra += sorted(f'catalog {key}' for key in
                    set(read['catalog_keys']) - CATALOG_KEYS)
    extra += sorted(f'group {key} {value}' for key, value in group.items()
                    if GROUP_VALUES.get(key) != value)
    return {
        'format': 'PDF',
        'header': read['header'],
        'binary_comment': read['binary_comment'],
        'eof': read['eof'],
        'xref_problems': read['xref_problems'],
        'pages': read['pages'],
        'box': read.get('mediabox'),
        'rotate': read.get('rotate'),
        'extra_keys': extra,
        'info_keys': read['info_keys'],
        'date': pdf_date_facts(info.get('CreationDate', '')),
        'producer': re.sub(r'\d+(\.\d+)+', '{version}',
                           info.get('Producer', '')),
        'structure': {
            'xref': read['xref'],
            'object_streams': read['object_streams'] > 0,
            'filters': read['stream_filters'],
            'page_keys': read.get('page_keys'),
            'page_group': f'{group.get("S")} {group.get("CS")}'
            if group else None,
            'content_head': read.get('content_head')},
        'fonts': sorted({f'{font["name"] or "-"} {font["subtype"]} '
                         f'{font["encoding"]} {font["file"]} '
                         f'{"ToUnicode" if font["tounicode"] else "-"}'
                         for font in read.get('fonts', [])}),
        'images': read.get('images', 0),
        'unknown_operators': read.get('unknown_operators', {}),
        'scene': compact(scene(read.get('ops', []))),
    }


def eps_facts(data: bytes, env: dict) -> dict:
    read = read_eps(data)
    dsc = []
    for key in read['dsc_order']:
        value = read['dsc'][key]
        if key == 'Creator':
            value = re.sub(r'\d+(\.\d+)+', '{version}', value)
        if key == 'CreationDate':
            value = eps_date_facts(value, env)
        dsc.append([key, value])
    sections = []
    for name in read['sections']:
        if name in ('BeginResource', 'EndResource'):
            continue
        sections.append(name)
    return {
        'format': 'EPS',
        'magic': read['dsc'].get('magic'),
        'dsc': dsc,
        'sections': sections,
        'page_comments': read['page_comments'],
        'seven_bit': read['seven_bit'],
        'ends_eof': read['ends_eof'],
        'showpage': read['showpage'],
        'fonts': sorted({f'{font["name"] or "-"} Type{font["type"]}'
                         for font in read['fonts']}),
        'images': read.get('images', 0),
        'unknown_operators': read.get('unknown_operators', {}),
        'scene': compact(scene(read.get('ops', []))),
    }


def document_facts(data: bytes, env: dict):
    if data.startswith(b'%PDF'):
        return pdf_facts(data)
    if data.startswith(b'%!PS'):
        return eps_facts(data, env)
    return None


BLOB = re.compile(rb'image = BLOB_SIZE:(\d+)\n')


def normalize_output(data: bytes, cwd: Path, env: dict) -> dict:
    """Standard output or error: text, with a document reduced to facts."""
    result: dict = {}
    match = BLOB.search(data)
    blob = None
    if match:
        blob = data[match.end():]
        if int(match.group(1)) != len(blob):
            raise ValueError(f'BLOB_SIZE:{match.group(1).decode()} but '
                             f'{len(blob)} bytes follow')
        data = data[:match.start()] + b'image = BLOB_SIZE:*\n'
    elif data.startswith((b'%PDF', b'%!PS')):
        blob, data = data, b''
    text = data.decode('latin-1')
    for path in sorted({str(cwd), os.path.realpath(cwd)}, key=len,
                       reverse=True):
        text = text.replace(path, '{CWD}')
    result['text'] = text
    if blob is not None:
        facts = document_facts(blob, env)
        result['document'] = facts if facts else f'<{len(blob)} bytes>'
    return result


# Set by `check`: also open each PDF with pdfinfo when it is installed.
EXTERNAL_READER = False


def external_reader(path: Path) -> str:
    """What pdfinfo (poppler) says against a PDF: empty when it reads the
    file without a warning, or when pdfinfo is not installed."""
    tool = shutil.which('pdfinfo')
    if not (EXTERNAL_READER and tool):
        return ''
    done = subprocess.run([tool, str(path)], capture_output=True, text=True,
                          check=False)
    said = done.stderr.strip().split('\n')[0]
    if done.returncode:
        return said or f'exit status {done.returncode}'
    return said


def masked_digest(data: bytes) -> str:
    """A digest of a document without its creation date, to tell whether
    two runs wrote the same file. A PDF is read first, because its date
    sits in a compressed stream. The output of `graphv -` is its keys and
    the document after them."""
    blob = re.search(rb'image = BLOB_SIZE:\d+\n', data)
    if blob and not data.startswith((b'%PDF', b'%!PS')):
        head = hashlib.sha256(data[:blob.end()]).hexdigest()
        return head + masked_digest(data[blob.end():])
    if data.startswith(b'%PDF'):
        pdf = Pdf(data)
        parts = []
        for number in sorted(pdf.objects):
            value = pdf.objects[number]
            if isinstance(value, (int, float)) or (
                    isinstance(value, dict) and value.get('Type') == 'XRef'):
                continue
            parts.append(re.sub(r"'Length': \d+", '', repr(value)).encode())
            parts.append(pdf.streams.get(number, b''))
        data = b'\x00'.join(parts)
        data = re.sub(rb"D:\d{14}[^)']*(?:'\d\d'?)?", b'D:', data)
    elif data.startswith(b'%!PS'):
        data = re.sub(rb'%%CreationDate:[^\n]*', b'', data)
    return hashlib.sha256(data).hexdigest()


def inspect(path: Path, env: dict):
    if path.is_dir():
        return '<dir>'
    if not path.exists():
        return '<missing>'
    data = path.read_bytes()
    if not data:
        return '<empty>'
    if data.startswith(b'\x89PNG'):
        return '<PNG>'
    facts = document_facts(data, env)
    if facts and facts['format'] == 'PDF':
        said = external_reader(path)
        if said:
            facts['external'] = said
    return facts if facts else '<other>'


def run_case(binary: str, fixture: Path, entry: dict,
             raw: Path | None = None,
             digests: list | None = None) -> list[dict]:
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp) / 'w'
        shutil.copytree(fixture, work, symlinks=True)
        env = base_env()
        env.update(entry.get('env', {}))
        results = []
        for index, step in enumerate(entry['steps']):
            proc = subprocess.run(
                [binary] + step['args'], cwd=work, env=env,
                capture_output=True, timeout=900, stdin=subprocess.DEVNULL,
                check=False)
            if raw is not None:
                stem = f'{entry["id"]}.{index}'
                (raw / f'{stem}.stdout').write_bytes(proc.stdout)
                (raw / f'{stem}.stderr').write_bytes(proc.stderr)
                (raw / f'{stem}.status').write_text(f'{proc.returncode}\n')
                for name in step.get('inspect', []):
                    if (work / name).is_file():
                        shutil.copy(work / name, raw / (
                            f'{stem}.{name.replace("/", "_")}'))
            if digests is not None:
                digests.append(masked_digest(proc.stdout))
                for name in step.get('inspect', []):
                    if (work / name).is_file():
                        digests.append(masked_digest(
                            (work / name).read_bytes()))
            out = normalize_output(proc.stdout, work, env)
            result = {'status': proc.returncode, 'stdout': out['text'],
                      'stderr': normalize_output(proc.stderr, work,
                                                 env)['text']}
            if 'document' in out:
                result['document'] = out['document']
            if 'inspect' in step:
                result['files'] = {name: inspect(work / name, env)
                                   for name in step['inspect']}
            results.append(result)
            if proc.returncode < 0:
                break
        return results


def pdf_twin(binary: str, fixture: Path, entry: dict, index: int,
             name: str) -> bytes | None:
    """The PDF of step `index` of an EPS case: the same command with the
    image format PDF, in a fresh copy of the fixture; `name` is the file
    the document is in, or '-' for standard output."""
    args = ['PDF' if arg == 'EPS' else arg
            for arg in entry['steps'][index]['args']]
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp) / 'w'
        shutil.copytree(fixture, work, symlinks=True)
        env = base_env()
        env.update(entry.get('env', {}))
        proc = subprocess.run([binary] + args, cwd=work, env=env,
                              capture_output=True, timeout=900,
                              stdin=subprocess.DEVNULL, check=False)
        if name == '-':
            data = proc.stdout
            blob = BLOB.search(data)
            if blob:
                data = data[blob.end():]
        else:
            data = (work / name).read_bytes() if (work / name).is_file() \
                else b''
    return data if data.startswith(b'%PDF') else None


def mark_text_images(binary: str, fixture: Path, entry: dict,
                     results: list[dict]) -> None:
    """Capture only: mark `text` each EPS image whose place depends on
    translucent text (PD-54 step 1): every image that is not where the
    rule puts one when only the translucent shapes count. The shapes come
    from the PDF of the same command (pdf_twin). The bar compares such
    images as a group (text_image_differences)."""
    for index, result in enumerate(results):
        documents = list(result.get('files', {}).items())
        if 'document' in result:
            documents.append(('-', result['document']))
        for name, facts in documents:
            if not (isinstance(facts, dict) and facts.get('format') == 'EPS'
                    and any(e['op'] == 'image' for e in facts['scene'])):
                continue
            # With --lazy the file may be the one an earlier step wrote.
            writer = index
            while writer > 0 and '--lazy' in entry['steps'][writer]['args']:
                writer -= 1
            pdf = pdf_twin(binary, fixture, entry, writer, name)
            if pdf is None:
                raise ValueError(f'{entry["id"]}: no PDF for step {writer}')
            twin = pdf_facts(pdf)
            regions = [image_box(region) for region in bands(
                translucent_boxes(twin['scene'], twin['box']))]
            for image in facts['scene']:
                if image['op'] == 'image' and not any(
                        same_image(image['box'], region)
                        for region in regions):
                    image['text'] = True


# ----------------------------------------------------- compatibility bar

# Tolerances of the bar (graph-pdf.md PD-62 to PD-64), in points.
PATH_TOLERANCE = 0.002
TEXT_TOLERANCE = 0.02
VALUE_TOLERANCE = 0.002
ANGLE_TOLERANCE = 0.1
# The far edges of an EPS image lie a whole number of samples from its
# near edges; one sample at 300 per inch is 0.24 points.
IMAGE_EDGE_TOLERANCE = 0.25
# The mean color of an image, per channel of 0 to 1.
IMAGE_MEAN_TOLERANCE = 0.03
# Past 1500 points (reached only by the eps-size-* vectors), the
# reference's fallback images scale coordinates by 1067/256 samples per
# point (300.09375 per inch) rather than 300/72, shifting narrow grid
# strokes across 5-to-9-sample boxes and changing their mean color by up
# to 0.292 (PD-64).
FAR_IMAGE_COORD = 1500.0
FAR_IMAGE_MEAN_TOLERANCE = 0.30
# How far, in points, the images that depend on translucent text may lie
# from the marked images (PD-64): a text box may differ by a point, and
# growing it to whole points can add one more.
TEXT_IMAGE_MARGIN = 2.0
# Text origins and glyph positions in a case run with a --zoom other than
# 1. The reference writes each glyph adjustment as a whole number of
# thousandths of the text size, and at such zooms its glyphs drift from
# the layout positions by up to 0.039 in the vectors (PD-63).
ZOOM_TEXT_TOLERANCE = 0.05


def case_text_tolerance(entry: dict) -> float:
    """The tolerance for text origins and glyph positions in a case."""
    for step in entry['steps']:
        args = step['args']
        for index, arg in enumerate(args):
            value = None
            if arg in ('--zoom', '-m') and index + 1 < len(args):
                value = args[index + 1]
            elif arg.startswith('--zoom='):
                value = arg.split('=', 1)[1]
            try:
                if value is not None and float(value) != 1.0:
                    return ZOOM_TEXT_TOLERANCE
            except ValueError:
                pass
    return TEXT_TOLERANCE


def near(a, b, tolerance: float) -> bool:
    if a is None or b is None:
        return a is b
    return abs(float(a) - float(b)) <= tolerance


def near_list(a, b, tolerance: float) -> bool:
    return (isinstance(a, list) and isinstance(b, list) and len(a) == len(b)
            and all(near(x, y, tolerance) for x, y in zip(a, b)))


def path_near(a: str, b: str) -> bool:
    left, right = a.split(), b.split()
    if len(left) != len(right):
        return False
    for x, y in zip(left, right):
        if x.isalpha() or y.isalpha():
            if x != y:
                return False
        elif not near(x, y, PATH_TOLERANCE):
            return False
    return True


def path_points(path: str) -> list[tuple[float, float]]:
    words = path.split()
    numbers = []
    points = []
    for word in words:
        if word.isalpha():
            continue
        numbers.append(float(word))
        if len(numbers) == 2:
            points.append((numbers[0], numbers[1]))
            numbers = []
    return points


def ink_box(entry: dict) -> list[float] | None:
    """The bounding box of what a fill or stroke paints, before clipping.
    A stroke reaches half its width beyond its path, except along a single
    butt-capped horizontal or vertical segment. (For miter joins this is
    an underestimate at the corners.)"""
    points = path_points(entry.get('path', ''))
    if not points:
        return None
    xs = [x for x, _ in points]
    ys = [y for _, y in points]
    box = [min(xs), min(ys), max(xs), max(ys)]
    if entry['op'] == 'stroke':
        half = entry['width'] / 2
        grow_x = grow_y = half
        if entry['cap'] == 0 and len(points) == 2:
            if points[0][1] == points[1][1]:
                grow_x = 0.0
            elif points[0][0] == points[1][0]:
                grow_y = 0.0
        box = [box[0] - grow_x, box[1] - grow_y, box[2] + grow_x,
               box[3] + grow_y]
    return box


def polylines(path: str) -> list[list] | None:
    """The subpaths of a path in table form as [points, closed], or None
    when the path has a curve or a rectangle written as `R` (whose start
    corner and direction the table form does not keep)."""
    words = path.split()
    out: list[list] = []
    start = None
    index = 0
    try:
        while index < len(words):
            word = words[index]
            if word in ('M', 'L'):
                point = (float(words[index + 1]), float(words[index + 2]))
                if word == 'M' or not out or out[-1][1]:
                    if word == 'L' and start is not None:
                        # A segment after a close starts a new subpath at
                        # the closed one's start.
                        out.append([[start, point], False])
                    elif word == 'M':
                        out.append([[point], False])
                    else:
                        return None
                    start = out[-1][0][0]
                else:
                    out[-1][0].append(point)
                index += 3
            elif word == 'Z' and out:
                out[-1][1] = True
                index += 1
            else:
                return None
    except (IndexError, ValueError):
        return None
    return out


def dash_boxes(entry: dict) -> list[list[float]] | None:
    """The boxes of the ink a dashed stroke paints, one for each part of a
    dash along one segment, with its caps, and round joins where a dash
    turns a corner (miter joins are not modelled). Each subpath starts
    the dash pattern afresh at the phase, as poppler and Ghostscript draw
    it. None when the stroke is not dashed or its path is not made of
    straight segments."""
    dash = [float(v) for v in entry['dash'][0]]
    if not dash or sum(dash) <= 0 or min(dash) < 0:
        return None
    if len(dash) % 2:
        dash *= 2
    parsed = polylines(entry.get('path', ''))
    if parsed is None:
        return None
    half = entry['width'] / 2
    cap = entry['cap']
    total = sum(dash)
    boxes: list[list[float]] = []

    def box_of(points):
        xs = [p[0] for p in points]
        ys = [p[1] for p in points]
        boxes.append([min(xs), min(ys), max(xs), max(ys)])

    def round_end(point):
        return [(point[0] - half, point[1]), (point[0] + half, point[1]),
                (point[0], point[1] - half), (point[0], point[1] + half)]

    def end(point, outward, normal):
        """The points a cap adds at a dash's end."""
        if cap == 1:
            return round_end(point)
        if cap == 2:
            tip = (point[0] + half * outward[0], point[1] + half * outward[1])
            return [(tip[0] + half * normal[0], tip[1] + half * normal[1]),
                    (tip[0] - half * normal[0], tip[1] - half * normal[1])]
        return []

    for points, closed in parsed:
        segments = list(itertools.pairwise(points))
        if closed and len(points) > 1 and points[-1] != points[0]:
            segments.append((points[-1], points[0]))
        index, left = 0, entry['dash'][1] % total
        while left >= dash[index]:
            left -= dash[index]
            index = (index + 1) % len(dash)
        remaining = dash[index] - left
        running = False
        direction = None
        for number, (p, q) in enumerate(segments):
            length = math.hypot(q[0] - p[0], q[1] - p[1])
            if length <= 0:
                continue
            u = ((q[0] - p[0]) / length, (q[1] - p[1]) / length)
            normal = (-u[1], u[0])
            direction = (q, u, normal)
            t = 0.0
            while t < length:
                if remaining <= 1e-9:
                    index = (index + 1) % len(dash)
                    remaining = dash[index]
                    if index % 2 == 0 and remaining <= 1e-9 and cap:
                        # A dash of length 0 is a dot of its caps.
                        here = (p[0] + u[0] * t, p[1] + u[1] * t)
                        box_of(end(here, u, normal)
                               + end(here, (-u[0], -u[1]), normal))
                    running = False
                    continue
                step = min(remaining, length - t)
                if index % 2 == 0:
                    a = (p[0] + u[0] * t, p[1] + u[1] * t)
                    b = (p[0] + u[0] * (t + step), p[1] + u[1] * (t + step))
                    piece = [(x + s * half * normal[0], y + s * half * normal[1])
                             for x, y in (a, b) for s in (-1, 1)]
                    if t == 0 and running:
                        piece += round_end(a) if entry['join'] == 1 else []
                    else:
                        piece += end(a, (-u[0], -u[1]), normal)
                    goes_on = (t + step >= length and remaining - step > 1e-9
                               and number + 1 < len(segments))
                    if not goes_on:
                        piece += end(b, u, normal)
                    box_of(piece)
                    running = goes_on
                else:
                    running = False
                t += step
                remaining -= step
        # A subpath that ends just where a gap ends starts the next dash
        # with no length: its caps still paint (seen with poppler and
        # Ghostscript).
        if direction and remaining <= 1e-6 and index % 2 == 1 and cap:
            here, u, normal = direction
            box_of(end(here, u, normal) + end(here, (-u[0], -u[1]), normal))
    return boxes


def cut_box(box: list[float], clip) -> list[float] | None:
    if clip is None:
        return box
    cut = [max(box[0], clip[0]), max(box[1], clip[1]),
           min(box[2], clip[2]), min(box[3], clip[3])]
    return cut if cut[0] <= cut[2] and cut[1] <= cut[3] else None


def visible_box(entry: dict, dashes: bool = True) -> list[float] | None:
    """The ink box cut by the entry's clip: what the bar compares in
    place of the clip itself (PD-22). For a dashed stroke of straight
    segments it is the box of what the dashes paint inside the clip;
    with `dashes` False, the box of the stroke as if it were solid, which
    is what PD-54 places EPS images by."""
    pieces = dash_boxes(entry) if dashes and entry['op'] == 'stroke' \
        else None
    if pieces is not None:
        cut = [c for c in (cut_box(p, entry.get('clip')) for p in pieces)
               if c is not None]
        if not cut:
            return None
        return [rnd(min(c[0] for c in cut)), rnd(min(c[1] for c in cut)),
                rnd(max(c[2] for c in cut)), rnd(max(c[3] for c in cut))]
    box = ink_box(entry)
    if box is None:
        return None
    return cut_box(box, entry.get('clip'))


def text_clip_harmless(entry: dict) -> bool:
    """A clip on a text run is accepted only when it is far from the run:
    the reader does not know glyph shapes, so it allows the run's length
    and two sizes on every side."""
    clip = entry.get('clip')
    if clip is None:
        return True
    if entry.get('clip_shape') or entry['at'][0] is None:
        return False
    reach = entry['size'] * (len(entry['text']) + 2)
    x, y = entry['at']
    return (clip[0] <= x - reach and clip[1] <= y - reach
            and clip[2] >= x + reach and clip[3] >= y + reach)


def image_differences(where: str, a: dict, b: dict) -> list[str]:
    """One EPS image against the vector's: place, orientation, and the
    mean color of its samples (PD-64)."""
    notes = []
    if not same_image(b['box'], a['box']):
        notes.append(f'{where}: image at {b["box"]}, expected {a["box"]}')
    if a.get('orient') != b.get('orient'):
        notes.append(f'{where}: image orientation {b.get("orient")}, '
                     f'expected {a.get("orient")}')
    if a.get('mean') is not None:
        if b.get('mean') is None:
            notes.append(f'{where}: image samples cannot be read')
        elif (IMAGE_SIDE_LIMIT in (a.get('pixels') or ())
              and a['mean'] == [1.0, 1.0, 1.0]):
            # At 32767 samples on a side the reference writes a blank
            # white image over translucent lines (PD-56, PD-64); a writer
            # that rasterizes the lines need only produce readable samples.
            pass
        else:
            far = max(a['box'][2], a['box'][3]) >= FAR_IMAGE_COORD
            tol = FAR_IMAGE_MEAN_TOLERANCE if far else IMAGE_MEAN_TOLERANCE
            if not near_list(a['mean'], b['mean'], tol):
                notes.append(f'{where}: image mean color {b["mean"]}, '
                             f'expected {a["mean"]}')
    return notes


def covered(box: list[float], boxes: list[list[float]]) -> bool:
    """Whether the union of `boxes` covers `box` (an empty box is)."""
    if box[0] >= box[2] or box[1] >= box[3]:
        return True
    parts = bands([[max(b[0], box[0]), max(b[1], box[1]), min(b[2], box[2]),
                    min(b[3], box[3])] for b in boxes
                   if b[0] < box[2] and box[0] < b[2]
                   and b[1] < box[3] and box[1] < b[3]])
    area = sum((p[2] - p[0]) * (p[3] - p[1]) for p in parts)
    return area >= (box[2] - box[0]) * (box[3] - box[1]) - 1e-6


def area_mean(images: list[dict]) -> list[float] | None:
    """The mean color of a group of images, each weighted by its area;
    None when one of them has no readable samples."""
    total = 0.0
    sums = [0.0, 0.0, 0.0]
    for image in images:
        if image.get('mean') is None:
            return None
        box = image['box']
        area = max(box[2] - box[0], 0.0) * max(box[3] - box[1], 0.0)
        total += area
        sums = [s + area * v for s, v in zip(sums, image['mean'])]
    return [round(s / total, 3) for s in sums] if total else None


def text_image_differences(expect: list, got: list,
                           text_tolerance: float) -> list[str]:
    """An EPS scene whose vector has images that depend on translucent
    text (PD-54 step 1, marked `text` in the vector). Where those images
    lie follows from the glyphs' hinted ink, which the specification does
    not fix, so their places, number and order are not compared: the
    vector content is compared in order, each image that does not depend
    on text is found in order with its place, orientation and mean color,
    and the other images are compared as a group, by their presence,
    orientation and mean color weighted by area."""
    notes = scene_differences([e for e in expect if e['op'] != 'image'],
                              [e for e in got if e['op'] != 'image'],
                              text_tolerance)
    first = next((i for i, e in enumerate(got) if e['op'] == 'image'),
                 len(got))
    if any(e['op'] != 'image' for e in got[first:]):
        notes.append('an image is painted before vector content')
    wanted = [e for e in expect if e['op'] == 'image']
    found = [e for e in got if e['op'] == 'image']
    used: set[int] = set()
    position = 0
    for a in wanted:
        if a.get('text'):
            continue
        match = next((k for k in range(position, len(found))
                      if same_image(found[k]['box'], a['box'])), None)
        if match is None:
            notes.append(f'no image at {a["box"]}')
            continue
        notes += image_differences(f'image at {a["box"]}', a, found[match])
        used.add(match)
        position = match + 1
    text = [e for e in wanted if e.get('text')]
    group = [e for k, e in enumerate(found) if k not in used]
    if not group:
        notes.append(f'no image for translucent text, expected '
                     f'{len(text)}')
        return notes
    orients = {e.get('orient') for e in group}
    if orients != {e.get('orient') for e in text}:
        notes.append(f'text images with orientation {sorted(orients)}, '
                     f'expected {sorted({e.get("orient") for e in text})}')
    # The group lies where the marked images lie, give or take the point
    # a text box may differ by: each of its images inside some marked image
    # grown by the margin, and each marked image, shrunk by the margin,
    # covered by the group.
    def grown(box: list[float], by: float) -> list[float]:
        return [box[0] - by, box[1] - by, box[2] + by, box[3] + by]

    def inside(box: list[float], other: list[float]) -> bool:
        return (box[0] >= other[0] and box[1] >= other[1]
                and box[2] <= other[2] and box[3] <= other[3])

    stray = [e['box'] for e in group if not any(
        inside(e['box'], grown(t['box'], TEXT_IMAGE_MARGIN)) for t in text)]
    if stray:
        notes.append(f'text image at {stray[0]}, away from the marked '
                     f'images')
    def core(box: list[float]) -> list[float]:
        # Shrunk by the margin, but never below a point across, so that a
        # small image still has to be covered.
        dx = min(TEXT_IMAGE_MARGIN, max((box[2] - box[0] - 1) / 2, 0))
        dy = min(TEXT_IMAGE_MARGIN, max((box[3] - box[1] - 1) / 2, 0))
        return [box[0] + dx, box[1] + dy, box[2] - dx, box[3] - dy]

    bare = [t['box'] for t in text
            if not covered(core(t['box']), [e['box'] for e in group])]
    if bare:
        notes.append(f'no text image covers {bare[0]}')
    want, have = area_mean(text), area_mean(group)
    if want is not None:
        if have is None:
            notes.append('text image samples cannot be read')
        elif not near_list(want, have, IMAGE_MEAN_TOLERANCE):
            notes.append(f'text images mean color {have}, expected {want}')
    return notes


def scene_differences(expect: list, got: list,
                      text_tolerance: float = TEXT_TOLERANCE) -> list[str]:
    if any(e['op'] == 'image' and e.get('text') for e in expect):
        return text_image_differences(expect, got, text_tolerance)
    notes = []
    if len(expect) != len(got):
        notes.append(f'scene has {len(got)} entries, expected {len(expect)}')
    for index, (a, b) in enumerate(zip(expect, got)):
        where = f'scene[{index}]'
        if a['op'] != b['op']:
            notes.append(f'{where}: {b["op"]}, expected {a["op"]}')
            break
        if a.get('masked') != b.get('masked'):
            notes.append(f'{where}: soft mask differs')
        if a['op'] == 'image':
            notes += image_differences(where, a, b)
            continue
        if a['op'] == 'text':
            if a['text'] != b['text']:
                notes.append(f'{where}: text {b["text"]!r}, expected '
                             f'{a["text"]!r}')
            # An EPS run that follows a gap in one array has no origin the
            # reader can compute; any origin passes there.
            if a['at'][0] is not None and not near_list(
                    a['at'], b['at'], text_tolerance):
                notes.append(f'{where}: text at {b["at"]}, expected '
                             f'{a["at"]}')
            if not near(a['size'], b['size'], VALUE_TOLERANCE):
                notes.append(f'{where}: size {b["size"]}, expected '
                             f'{a["size"]}')
            if not near(a['angle'], b['angle'], ANGLE_TOLERANCE):
                notes.append(f'{where}: angle {b["angle"]}, expected '
                             f'{a["angle"]}')
            if (not near(a['xsize'], b['xsize'], VALUE_TOLERANCE)
                    or a['mirrored'] != b['mirrored']
                    or not near(a['skew'], b['skew'], ANGLE_TOLERANCE)):
                notes.append(f'{where}: text is stretched, sheared or '
                             f'mirrored')
            if 'offsets' in a and not near_list(
                    a['offsets'], b.get('offsets'), text_tolerance):
                notes.append(f'{where}: glyph positions '
                             f'{b.get("offsets")}, expected {a["offsets"]}')
            if not near_list(a['color'], b['color'], VALUE_TOLERANCE) or \
                    not near(a['alpha'], b['alpha'], VALUE_TOLERANCE):
                notes.append(f'{where}: text color {b["color"]} '
                             f'{b["alpha"]}, expected {a["color"]} '
                             f'{a["alpha"]}')
            if 'clip' not in a and not text_clip_harmless(b):
                notes.append(f'{where}: text is clipped to {b["clip"]}')
            continue
        if not path_near(a['path'], b['path']):
            notes.append(f'{where}: path {b["path"][:80]}, expected '
                         f'{a["path"][:80]}')
        if ('gradient' in a) != ('gradient' in b):
            notes.append(f'{where}: gradient presence differs')
        elif 'gradient' in a:
            for key in ('coords', 'c0', 'c1', 'alpha'):
                if not near_list(a['gradient'].get(key),
                                 b['gradient'].get(key), VALUE_TOLERANCE):
                    notes.append(f'{where}: gradient {key} '
                                 f'{b["gradient"].get(key)}, expected '
                                 f'{a["gradient"].get(key)}')
            for key in ('kind', 'linear', 'extend'):
                if a['gradient'].get(key) != b['gradient'].get(key):
                    notes.append(f'{where}: gradient {key} '
                                 f'{b["gradient"].get(key)}, expected '
                                 f'{a["gradient"].get(key)}')
        else:
            if not near_list(a['color'], b['color'], VALUE_TOLERANCE):
                notes.append(f'{where}: color {b["color"]}, expected '
                             f'{a["color"]}')
            if not near(a['alpha'], b['alpha'], VALUE_TOLERANCE):
                notes.append(f'{where}: alpha {b["alpha"]}, expected '
                             f'{a["alpha"]}')
        # A clip is compared by what it leaves of the element (PD-22),
        # and has to be a rectangle.
        seen, wanted = visible_box(b), visible_box(a)
        if b.get('clip_shape') != a.get('clip_shape') or not (
                seen is None and wanted is None
                or near_list(seen, wanted, PATH_TOLERANCE)):
            notes.append(f'{where}: clip {b.get("clip")} leaves '
                         f'{seen}, expected {wanted}')
        if a['op'] == 'fill' and a['rule'] != b.get('rule'):
            notes.append(f'{where}: rule {b.get("rule")}, expected '
                         f'{a["rule"]}')
        if a['op'] == 'stroke':
            if not near(a['width'], b['width'], VALUE_TOLERANCE):
                notes.append(f'{where}: width {b["width"]}, expected '
                             f'{a["width"]}')
            if (a['cap'], a['join']) != (b['cap'], b['join']):
                notes.append(f'{where}: cap/join {b["cap"]}/{b["join"]}, '
                             f'expected {a["cap"]}/{a["join"]}')
            # The miter limit only matters where the join is a miter.
            if a['join'] == 0 and not near(a['miter'], b['miter'],
                                           VALUE_TOLERANCE):
                notes.append(f'{where}: miter limit {b["miter"]}, expected '
                             f'{a["miter"]}')
            if not (near_list(a['dash'][0], b['dash'][0], VALUE_TOLERANCE)
                    and near(a['dash'][1], b['dash'][1], VALUE_TOLERANCE)):
                notes.append(f'{where}: dash {b["dash"]}, expected '
                             f'{a["dash"]}')
    return notes


def document_differences(expect, got,
                         text_tolerance: float = TEXT_TOLERANCE) -> list[str]:
    """What the bar compares between two documents' facts."""
    if not isinstance(expect, dict) or not isinstance(got, dict):
        return [] if expect == got else [f'{got!r}, expected {expect!r}']
    notes = []
    if expect['format'] != got['format']:
        return [f'format {got["format"]}, expected {expect["format"]}']
    if expect['format'] == 'PDF':
        for key in ('header', 'binary_comment', 'eof', 'pages', 'rotate',
                    'extra_keys', 'info_keys', 'date'):
            if expect[key] != got[key]:
                notes.append(f'{key} {got[key]!r}, expected {expect[key]!r}')
        notes += [f'cross-reference: {problem}' for problem in
                  got['xref_problems']]
        if not near_list(expect['box'], got['box'], 0.001):
            notes.append(f'box {got["box"]}, expected {expect["box"]}')
        if got['images']:
            notes.append(f'{got["images"]} images in a PDF')
    else:
        if expect['magic'] != got['magic']:
            notes.append(f'magic {got["magic"]!r}, expected '
                         f'{expect["magic"]!r}')
        # The creator is the writer's name.
        left = [[k, v] for k, v in expect['dsc'] if k != 'Creator']
        right = [[k, v] for k, v in got['dsc'] if k != 'Creator']
        if left != right or ([k for k, _ in expect['dsc']]
                             != [k for k, _ in got['dsc']]):
            notes.append(f'DSC header {got["dsc"]!r}, expected '
                         f'{expect["dsc"]!r}')
        for key in ('page_comments', 'seven_bit', 'ends_eof', 'showpage'):
            if expect[key] != got[key]:
                notes.append(f'{key} {got[key]!r}, expected {expect[key]!r}')
        # Images that depend on translucent text are compared as a group
        # (text_image_differences), so their number is not compared.
        if expect['images'] != got['images'] and not any(
                e.get('text') for e in expect['scene']):
            notes.append(f'{got["images"]} images, expected '
                         f'{expect["images"]}')
    notes += scene_differences(expect['scene'], got['scene'], text_tolerance)
    if got.get('unknown_operators'):
        notes.append(f'what the reader does not interpret: '
                     f'{got["unknown_operators"]}')
    if got.get('external'):
        notes.append(f'pdfinfo: {got["external"]}')
    return notes


def differences(expect: list[dict], got: list[dict],
                text_tolerance: float = TEXT_TOLERANCE) -> list[str]:
    notes = []
    if len(expect) != len(got):
        notes.append(f'{len(got)} steps ran, expected {len(expect)}')
    for index, (a, b) in enumerate(zip(expect, got)):
        for key in ('status', 'stdout', 'stderr'):
            if a[key] != b[key]:
                notes.append(f'step {index} {key}: {b[key]!r}, expected '
                             f'{a[key]!r}')
        if ('document' in a) != ('document' in b):
            notes.append(f'step {index}: document on standard output '
                         f'differs in presence')
        elif 'document' in a:
            notes += [f'step {index} stdout: {note}' for note in
                      document_differences(a['document'], b['document'],
                                           text_tolerance)]
        for name, facts in a.get('files', {}).items():
            notes += [f'step {index} {name}: {note}' for note in
                      document_differences(facts,
                                           b.get('files', {}).get(name),
                                           text_tolerance)]
    return notes


# ---------------------------------------------------------------- table


def render(table: dict) -> str:
    def items(values: list) -> str:
        return ',\n'.join(json.dumps(value, ensure_ascii=False,
                                     separators=(',', ':'))
                          for value in values)
    return ('{\n'
            f'"comment": {json.dumps(table["comment"])},\n'
            f'"oracle": {json.dumps(table["oracle"])},\n'
            f'"dirs": {json.dumps(table["dirs"])},\n'
            f'"files": {json.dumps(table["files"], ensure_ascii=False)},\n'
            f'"fixture": [\n{items(table["fixture"])}\n],\n'
            f'"environment": '
            f'{json.dumps(table["environment"], sort_keys=True)},\n'
            f'"fonts": {json.dumps(table["fonts"], sort_keys=True)},\n'
            f'"vectors": [\n{items(table["vectors"])}\n]\n'
            '}\n')


def split_fonts(results: list[dict]) -> dict:
    """Take the font lists out of a case's results and return them, keyed
    by step and file. Fonts differ on every host, so the table keeps them
    apart from the expectations (its `fonts` member)."""
    fonts = {}
    for index, result in enumerate(results):
        documents = dict(result.get('files', {}))
        if 'document' in result:
            documents['-'] = result['document']
        for name, facts in documents.items():
            if isinstance(facts, dict) and 'fonts' in facts:
                fonts[f'{index}:{name}'] = facts.pop('fonts')
    return fonts


def environment() -> dict:
    """What the host offers that changes the reference's output: the
    number of font files fontconfig lists. The reference picks other faces
    when more fonts are installed, so the vectors are captured, and the
    reference replayed, in an image with only the pinned fonts."""
    tool = shutil.which('fc-list')
    if not tool:
        return {'font_files': None}
    listed = subprocess.run([tool], capture_output=True, text=True,
                            check=False).stdout
    return {'font_files': len([line for line in listed.split('\n') if line])}


def ordered(entry: dict) -> dict:
    keys = ['id', 'group', 'rules', 'env', 'steps', 'tags', 'expect',
            'expect_platform']
    return {key: entry[key] for key in keys if key in entry}


def with_fixture(binary: str, files: dict[str, str], action):
    with tempfile.TemporaryDirectory() as tmp:
        fixture = Path(tmp) / 'fixture'
        fixture.mkdir()
        setup(binary, fixture, files)
        return action(fixture)


def write(binary: str, key: str) -> int:
    files = build_seed(binary)

    fonts: dict = {}

    def capture(fixture: Path) -> list[dict]:
        vectors = []
        for entry in cases():
            first: list = []
            second: list = []
            entry['expect'] = run_case(binary, fixture, entry, digests=first)
            if run_case(binary, fixture, entry,
                        digests=second) != entry['expect']:
                entry['tags'].append('unstable')
            if first != second:
                # The two runs wrote different bytes apart from the date.
                entry['tags'].append('bytes-differ')
            mark_text_images(binary, fixture, entry, entry['expect'])
            fonts[entry['id']] = split_fonts(entry['expect'])
            vectors.append(ordered(entry))
        return vectors

    vectors = with_fixture(binary, files, capture)
    version = subprocess.run([binary, '--version'], capture_output=True,
                             text=True, check=True).stdout.split('\n', 1)[0]
    table = {
        'comment': 'Generated by scripts/graph-pdf-vectors.py; see '
                   'docs/compatibility/graph-pdf.md. Do not edit.',
        'oracle': f'{version.strip()} ({key})',
        'dirs': DIRS, 'files': files, 'fixture': FIXTURE,
        'environment': {key: environment()},
        'fonts': {key: {name: value for name, value in fonts.items()
                        if value}},
        'vectors': vectors}
    TABLE.write_text(render(table), encoding='utf-8')
    print(f'{len(vectors)} vectors written to {TABLE}')
    return 0


def expected(entry: dict, key: str) -> list[dict]:
    return entry.get('expect_platform', {}).get(key, entry['expect'])


def record_platform(binary: str, key: str, out: str) -> int:
    table = json.loads(TABLE.read_text(encoding='utf-8'))

    fonts: dict = {}

    def replay(fixture: Path) -> dict:
        results = {}
        for entry in table['vectors']:
            got = run_case(binary, fixture, entry)
            mark_text_images(binary, fixture, entry, got)
            found = split_fonts(got)
            if found:
                fonts[entry['id']] = found
            if got != entry['expect']:
                results[entry['id']] = got
        return results

    results = with_fixture(binary, table['files'], replay)
    Path(out).write_text(json.dumps({'results': results, 'fonts': fonts,
                                     'environment': environment()},
                                    indent=1, sort_keys=True,
                                    ensure_ascii=False) + '\n',
                         encoding='utf-8')
    print(f'{key}: {len(results)} of {len(table["vectors"])} differ')
    return 0


def merge_platform(key: str, source: str) -> int:
    table = json.loads(TABLE.read_text(encoding='utf-8'))
    recorded = json.loads(Path(source).read_text(encoding='utf-8'))
    results = recorded['results']
    table['fonts'][key] = recorded['fonts']
    table['environment'][key] = recorded['environment']
    for entry in table['vectors']:
        entry.get('expect_platform', {}).pop(key, None)
        if entry['id'] in results:
            entry.setdefault('expect_platform', {})[key] = results[entry['id']]
        if entry.get('expect_platform') == {}:
            del entry['expect_platform']
    table['vectors'] = [ordered(entry) for entry in table['vectors']]
    TABLE.write_text(render(table), encoding='utf-8')
    print(f'{len(results)} {key} expectations merged')
    return 0


ALL_HOSTS = ('linux-aarch64', 'linux-x86_64', 'macos')
LINUX_HOSTS = ('linux-aarch64', 'linux-x86_64')
MACOS_HOSTS = ('macos',)

# Vectors where Rondi differs from the host's recorded font or zoomed-text
# metrics, with the hosts affected and the reason (graph-pdf.md section 8,
# matching crates/rondi-cli/tests/graph_svg_vectors.rs). Checked under
# `check --pending`: a pending vector is still run, structural faults in
# its output still fail, and a pending vector that starts to match fails
# so that it is removed from here.
PENDING: tuple[tuple[str, tuple[str, ...], str], ...] = (
    ('pdf-zoom-001', LINUX_HOSTS,
     'graph-svg.md SV-80: host font metrics of zoomed text; Rondi follows '
     'the macOS ones'),
    ('pdf-zoom-002', LINUX_HOSTS,
     'graph-svg.md SV-80: host font metrics of zoomed text; Rondi follows '
     'the macOS ones'),
    ('pdf-zoom-003', LINUX_HOSTS,
     'graph-svg.md SV-80: host font metrics of zoomed text; Rondi follows '
     'the macOS ones'),
    ('pdf-zoom-004', LINUX_HOSTS,
     'graph-svg.md SV-80: host font metrics of zoomed text; Rondi follows '
     'the macOS ones'),
    ('pdf-zoom-005', LINUX_HOSTS,
     'graph-svg.md SV-80: host font metrics of zoomed text; Rondi follows '
     'the macOS ones'),
    ('pdf-zoom-006', LINUX_HOSTS,
     'graph-svg.md SV-80: host font metrics of zoomed text; Rondi follows '
     'the macOS ones'),
    ('pdf-zoom-007', LINUX_HOSTS,
     'graph-svg.md SV-80: host font metrics of zoomed text; Rondi follows '
     'the macOS ones'),
    ('pdf-size-002', LINUX_HOSTS,
     'graph-svg.md SV-80: host font metrics of zoomed text; Rondi follows '
     'the macOS ones'),
    ('eps-zoom-002', LINUX_HOSTS,
     'graph-svg.md SV-80: host font metrics of zoomed text; Rondi follows '
     'the macOS ones'),
    ('eps-size-016', LINUX_HOSTS,
     'graph.md GR-81: zoomed legend coords differ by host; Rondi follows '
     'macOS'),
    ('eps-size-017', LINUX_HOSTS,
     'graph-svg.md SV-80: host font metrics of zoomed text; Rondi follows '
     'the macOS ones'),
    ('pdf-text-001', ALL_HOSTS,
     'graph-svg.md SV-141: fallback fonts on macOS and hex-box title '
     'baseline and digit size on Linux (unsettled 28)'),
    ('pdf-text-008', MACOS_HOSTS,
     'PD-31, graph-svg.md SV-134: macOS fallback face uses fractional '
     'glyph advances where Rondi snaps advances to whole pixels'),
)


def pending_reason(case_id: str, key: str) -> str | None:
    for entry_id, hosts, reason in PENDING:
        if entry_id == case_id and key in hosts:
            return reason
    return None


def structural_faults(got: list[dict]) -> list[str]:
    """Document-structure faults that are never excused by PENDING."""
    faults: list[str] = []
    for index, step in enumerate(got):
        docs = []
        if isinstance(step.get('document'), dict):
            docs.append((f'step {index} stdout', step['document']))
        for name, facts in (step.get('files') or {}).items():
            if isinstance(facts, dict):
                docs.append((f'step {index} {name}', facts))
        for where, doc in docs:
            for problem in doc.get('xref_problems') or ():
                faults.append(f'{where}: cross-reference: {problem}')
            if doc.get('unknown_operators'):
                faults.append(f'{where}: what the reader does not '
                              f'interpret: {doc["unknown_operators"]}')
            if doc.get('external'):
                faults.append(f'{where}: pdfinfo: {doc["external"]}')
            if doc.get('format') == 'PDF':
                if doc.get('extra_keys'):
                    faults.append(f'{where}: extra keys {doc["extra_keys"]}')
                if doc.get('images'):
                    faults.append(f'{where}: {doc["images"]} images in a PDF')
            elif doc.get('format') == 'EPS':
                for flag in ('seven_bit', 'ends_eof', 'showpage'):
                    if not doc.get(flag):
                        faults.append(f'{where}: {flag} is false')
    return faults


def check(binary: str, key: str, allow_pending: bool = False) -> int:
    global EXTERNAL_READER
    EXTERNAL_READER = True
    table = json.loads(TABLE.read_text(encoding='utf-8'))
    pinned = table['environment'].get(key, {}).get('font_files')
    here = environment()['font_files']
    if pinned != here:
        print(f'warning: fontconfig lists {here} font files here and '
              f'{pinned} where the {key} vectors were captured; the '
              f'reference chooses other faces when the fonts differ',
              file=sys.stderr)

    def replay(fixture: Path) -> tuple[int, list[str]]:
        failed = 0
        pending_seen: list[str] = []
        for entry in table['vectors']:
            reason = pending_reason(entry['id'], key) if allow_pending \
                else None
            faults: list[str] = []
            try:
                got = run_case(binary, fixture, entry)
                split_fonts(got)
                faults = structural_faults(got)
                notes = differences(expected(entry, key), got,
                                    case_text_tolerance(entry))
            except Exception as error:  # noqa: BLE001
                # Any reader failure fails this case, not the replay.
                notes = [f'could not be read: {error!r}']
                faults = notes
            if reason is not None:
                if faults:
                    failed += 1
                    print(f'{entry["id"]} ({entry["rules"]}, pending '
                          f'but structurally broken):')
                    for fault in faults[:8]:
                        print(f'  {fault}')
                elif not notes:
                    failed += 1
                    print(f'{entry["id"]}: matches now; remove it from '
                          f'PENDING ({reason})')
                else:
                    pending_seen.append(entry['id'])
                continue
            if notes:
                failed += 1
                print(f'{entry["id"]} ({entry["rules"]}):')
                for note in notes[:8]:
                    print(f'  {note}')
                if len(notes) > 8:
                    print(f'  ... and {len(notes) - 8} more')
        return failed, pending_seen

    failed, pending_seen = with_fixture(binary, table['files'], replay)
    if pending_seen:
        print(f'{key}: {len(pending_seen)} known pending cases still '
              f'differ: {pending_seen}')
    matched = len(table['vectors']) - failed - len(pending_seen)
    suffix = (f' ({len(pending_seen)} pending on {key})'
              if pending_seen else '')
    print(f'{key}: {matched} of {len(table["vectors"])} cases within '
          f'the bar{suffix}')
    return 1 if failed else 0


def facts(paths: list[str]) -> int:
    for path in paths:
        result = document_facts(Path(path).read_bytes(), base_env())
        print(json.dumps({path: result}, indent=1, ensure_ascii=False))
    return 0


def raw(binary: str, out: str) -> int:
    target = Path(out)
    target.mkdir(parents=True, exist_ok=True)
    files = build_seed(binary)

    def dump(fixture: Path) -> None:
        for entry in cases():
            run_case(binary, fixture, entry, raw=target)
            (target / f'{entry["id"]}.args').write_text(
                json.dumps(entry['steps']) + '\n', encoding='utf-8')

    with_fixture(binary, files, dump)
    print(f'{len(CASES)} cases written to {target}')
    return 0


# ------------------------------------------------- relation to the SVG


def svg_attributes(line: str) -> dict[str, str]:
    return dict(re.findall(r'([\w:-]+)="([^"]*)"', line))


def svg_color(text: str):
    found = re.match(r'rgb\(([\d.]+)%, ([\d.]+)%, ([\d.]+)%\)', text)
    return [round(float(v) / 100, 4) for v in found.groups()] if found \
        else text


def svg_path(data: str, matrix=None) -> list:
    words = data.split()
    out = []
    index = 0

    def point(x: str, y: str) -> list[float]:
        px, py = float(x), float(y)
        if matrix:
            px, py = apply(matrix, px, py)
        return [rnd(px, 6), rnd(py, 6)]

    while index < len(words):
        word = words[index]
        if word in ('M', 'L'):
            out.append([word] + point(*words[index + 1:index + 3]))
            index += 3
        elif word == 'C':
            out.append(['C'] + point(*words[index + 1:index + 3])
                       + point(*words[index + 3:index + 5])
                       + point(*words[index + 5:index + 7]))
            index += 7
        else:
            out.append(['Z'])
            index += 1
    return out


def read_svg(text: str) -> tuple[list[float], list[dict]]:
    """The SVG document of graph-svg.md as a scene in the form of
    `compact`, with each glyph's origin in place of text strings (the SVG
    holds glyph outlines, not characters)."""
    clips: dict[str, list[float]] = {}
    for name, data in re.findall(
            r'<clipPath id="([\w-]+)">\n<path[^>]*d="([^"]+)"', text):
        points = [seg[1:3] for seg in svg_path(data) if len(seg) > 1]
        clips[name] = [min(p[0] for p in points), min(p[1] for p in points),
                       max(p[0] for p in points), max(p[1] for p in points)]
    gradients: dict[str, dict] = {}
    for name, head, stops in re.findall(
            r'<linearGradient id="([\w-]+)"([^>]*)>\n(.*?)</linearGradient>',
            text, re.DOTALL):
        attributes = svg_attributes(head)
        coords = [float(attributes[k]) for k in ('x1', 'y1', 'x2', 'y2')]
        if 'gradientTransform' in attributes:
            m = tuple(float(v) for v in re.findall(
                r'-?[\d.]+', attributes['gradientTransform']))
            coords = list(apply(m, *coords[0:2])) + list(apply(m, *coords[2:4]))
        found = re.findall(r'stop-color="([^"]+)" stop-opacity="([^"]+)"',
                           stops)
        gradients[name] = {'coords': coords, 'c0': svg_color(found[0][0]),
                           'c1': svg_color(found[-1][0]),
                           'alpha': [float(found[0][1]), float(found[-1][1])]}
    size = [0.0, 0.0]
    entries: list[dict] = []
    clip = None
    run: dict | None = None
    in_defs = False
    for line in text.split('\n'):
        attributes = svg_attributes(line)
        if line.startswith('<svg'):
            size = [float(attributes['width']), float(attributes['height'])]
        elif line.startswith('<defs>'):
            in_defs = True
        elif line.startswith('</defs>'):
            in_defs = False
        elif in_defs:
            continue
        elif line.startswith('<rect'):
            entries.append({'op': 'fill', 'rule': 'nonzero',
                            'color': svg_color(attributes['fill']),
                            'alpha': float(attributes['fill-opacity']),
                            'path': f'R 0 0 {number(size[0])} '
                                    f'{number(size[1])}'})
        elif line.startswith('<path'):
            matrix = None
            if 'transform' in attributes:
                matrix = tuple(float(v) for v in re.findall(
                    r'-?[\d.]+', attributes['transform']))
            path = path_text(canonical_path(svg_path(attributes['d'],
                                                     matrix)))
            if attributes.get('fill') == 'none':
                zoom = matrix[0] if matrix else 1.0
                dash = [float(v) * zoom for v in
                        attributes.get('stroke-dasharray', '').split()]
                if len(dash) % 2:
                    dash *= 2
                entry = {
                    'op': 'stroke', 'color': svg_color(attributes['stroke']),
                    'alpha': float(attributes['stroke-opacity']),
                    'width': float(attributes['stroke-width']) * zoom,
                    'cap': ('butt', 'round', 'square').index(
                        attributes['stroke-linecap']),
                    'join': ('miter', 'round', 'bevel').index(
                        attributes['stroke-linejoin']),
                    'miter': float(attributes['stroke-miterlimit']),
                    'dash': [dash, float(attributes.get(
                        'stroke-dashoffset', 0)) * zoom if dash else 0.0],
                    'path': path}
            else:
                entry = {'op': 'fill', 'rule': attributes.get('fill-rule'),
                         'path': path}
                paint = svg_color(attributes['fill'])
                if isinstance(paint, str):
                    entry['gradient'] = gradients[re.search(
                        r'#([\w-]+)', paint).group(1)]
                else:
                    entry['color'] = paint
                    entry['alpha'] = float(attributes.get('fill-opacity', 1))
            if clip:
                entry['clip'] = clips[clip]
            entries.append(entry)
        elif line.startswith('<g clip-path'):
            clip = re.search(r'#([\w-]+)', attributes['clip-path']).group(1)
        elif line.startswith('<g fill'):
            run = {'op': 'text', 'color': svg_color(attributes['fill']),
                   'alpha': float(attributes['fill-opacity']), 'glyphs': []}
        elif line.startswith('<use') and run is not None:
            run['glyphs'].append([float(attributes['x']),
                                  float(attributes['y'])])
        elif line.startswith('</g>'):
            if run is not None:
                entries.append(run)
                run = None
            else:
                clip = None
    return size, entries


def svg_differences(svg: list[dict], pdf: list[dict]) -> dict[str, list]:
    """Compare the SVG scene with the PDF scene of one command, by kind of
    fact: shapes (path, paint, pen), the effect of clips, and glyph
    origins."""
    notes: dict[str, list] = {'shapes': [], 'clips': [], 'glyphs': [],
                              'unread': []}
    shapes_svg = [e for e in svg if e['op'] != 'text']
    shapes_pdf = [e for e in pdf if e['op'] != 'text']

    def kinds(entries: list[dict]) -> list[str]:
        out: list[str] = []
        for entry in entries:
            kind = 'text' if entry['op'] == 'text' else 'shape'
            if not (kind == 'text' and out[-1:] == ['text']):
                out.append(kind)
        return out

    if kinds(svg) != kinds(pdf):
        notes['shapes'].append('shapes and text interleave differently')
    without_clip = [[{k: v for k, v in e.items()
                      if k not in ('clip', 'clip_shape')} for e in entries]
                    for entries in (shapes_svg, shapes_pdf)]
    for entry in without_clip[0] + without_clip[1]:
        if 'gradient' in entry:
            entry['gradient'] = {k: entry['gradient'].get(k) for k in
                                 ('coords', 'c0', 'c1', 'alpha')}
    notes['shapes'] += scene_differences(*without_clip)
    for index, (a, b) in enumerate(zip(shapes_svg, shapes_pdf)):
        seen, wanted = visible_box(b), visible_box(a)
        if not (seen is None and wanted is None
                or near_list(seen, wanted, PATH_TOLERANCE)):
            notes['clips'].append(
                f'shape {index}: the SVG clip {a.get("clip")} leaves '
                f'{wanted}, the PDF clip {b.get("clip")} leaves {seen}')
    origins_svg = sorted(tuple(g) for e in svg if e['op'] == 'text'
                         for g in e['glyphs'])
    origins_pdf = []
    for entry in pdf:
        if entry['op'] != 'text':
            continue
        if 'offsets' not in entry or entry['at'][0] is None:
            notes['unread'].append(entry['text'])
            continue
        turn = math.radians(entry['angle'])
        for offset in entry['offsets']:
            origins_pdf.append((entry['at'][0] + offset * math.cos(turn),
                                entry['at'][1] - offset * math.sin(turn)))
    if not notes['unread']:
        if len(origins_svg) != len(origins_pdf):
            notes['glyphs'].append(f'{len(origins_pdf)} glyphs in the PDF, '
                                   f'{len(origins_svg)} in the SVG')
        else:
            # Each SVG glyph against the nearest PDF glyph not yet taken.
            left = list(origins_pdf)
            worst = 0.0
            for origin in origins_svg:
                best = min(left, key=lambda other: max(
                    abs(other[0] - origin[0]), abs(other[1] - origin[1])))
                left.remove(best)
                worst = max(worst, abs(best[0] - origin[0]),
                            abs(best[1] - origin[1]))
            if worst > TEXT_TOLERANCE:
                notes['glyphs'].append(f'a glyph origin differs by '
                                       f'{worst:.3f}')
    return notes


def run_twice(binary: str, fixture: Path, entry: dict, old: str,
              new: str) -> tuple[bytes, bytes]:
    """Run a one-step file case as it is and with its image format changed
    from `old` to `new`; return the two files."""
    step = entry['steps'][0]
    name = step['inspect'][0]
    other = [new if arg == old else arg for arg in step['args']]
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp) / 'w'
        shutil.copytree(fixture, work, symlinks=True)
        env = base_env()
        env.update(entry.get('env', {}))
        out = []
        for args in (step['args'], other):
            if (work / name).exists():
                (work / name).unlink()
            subprocess.run([binary] + args, cwd=work, env=env,
                           capture_output=True, timeout=900,
                           stdin=subprocess.DEVNULL, check=False)
            out.append((work / name).read_bytes()
                       if (work / name).is_file() else b'')
        return out[0], out[1]


def compare_svg(binary: str) -> int:
    """PD-20: draw each PDF vector's command as SVG as well and compare
    the two scenes."""
    table = json.loads(TABLE.read_text(encoding='utf-8'))
    chosen = [entry for entry in table['vectors']
              if entry['group'] in ('pdf-doc', 'pdf-zoom', 'pdf-draw',
                                    'pdf-text', 'pdf-opt', 'pdf-more')]
    counts = {'commands': 0, 'shapes': 0, 'clips': 0, 'glyphs': 0,
              'unread': 0}

    def replay(fixture: Path) -> None:
        for entry in chosen:
            pdf, svg = run_twice(binary, fixture, entry, 'PDF', 'SVG')
            facts_pdf = pdf_facts(pdf)
            size, scene_svg = read_svg(svg.decode('utf-8'))
            notes = svg_differences(scene_svg, facts_pdf['scene'])
            if size != facts_pdf['box'][2:]:
                notes['shapes'].append('page size differs')
            counts['commands'] += 1
            for key in ('shapes', 'clips', 'glyphs', 'unread'):
                if notes[key]:
                    counts[key] += 1
                    print(f'{entry["id"]} {key}: {str(notes[key][0])[:150]}')

    with_fixture(binary, table['files'], replay)
    total = counts['commands']
    print(f'{total} commands drawn as PDF and as SVG: shapes equal in '
          f'{total - counts["shapes"]}, clips of equal effect in '
          f'{total - counts["clips"]}, glyph origins equal in '
          f'{total - counts["glyphs"] - counts["unread"]} '
          f'({counts["unread"]} with a font whose widths the reader does '
          f'not read)')
    # Glyph origins are reported and do not fail the run: the reference's
    # own PDF and SVG differ in them at fractional zoom (PD-20).
    return 1 if counts['shapes'] or counts['clips'] else 0


# ---------------------------------------------- EPS image regions (PD-54)

# The reference samples its EPS images at 300 per inch and cannot make one
# with a side above 32767 samples (PD-56).
IMAGE_RESOLUTION = 300
IMAGE_SIDE_LIMIT = 32767


def bands(rectangles: list[list[float]]) -> list[list[float]]:
    """The union of rectangles as the rectangles of its horizontal bands:
    a band is a maximal range of y over which the covered x intervals are
    the same, and gives one rectangle per interval."""
    edges = sorted({r[1] for r in rectangles} | {r[3] for r in rectangles})
    rows: list[list] = []
    for top, bottom in itertools.pairwise(edges):
        spans: list[list[float]] = []
        for left, right in sorted((r[0], r[2]) for r in rectangles
                                  if r[1] <= top and r[3] >= bottom):
            if spans and left <= spans[-1][1]:
                spans[-1][1] = max(spans[-1][1], right)
            else:
                spans.append([left, right])
        if not spans:
            continue
        if rows and rows[-1][1] == top and rows[-1][2] == spans:
            rows[-1][1] = bottom
        else:
            rows.append([top, bottom, spans])
    return [[left, top, right, bottom] for top, bottom, spans in rows
            for left, right in spans]


def samples(points: float) -> int:
    return math.ceil(points * IMAGE_RESOLUTION / 72)


def translucent_boxes(pdf_scene: list[dict], page: list[float]) -> list:
    """The ink box, grown to whole points, of every translucent fill and
    stroke of a drawing (PD-54)."""
    boxes = []
    for index, entry in enumerate(pdf_scene):
        if entry['op'] not in ('fill', 'stroke'):
            continue
        if 'gradient' in entry:
            if min(entry['gradient'].get('alpha') or [1.0]) >= 1.0:
                continue
        elif entry['alpha'] >= 1.0:
            continue
        # The stroke as if it were solid: the reference's images cover a
        # dashed stroke's whole path (checked by eps-regions).
        box = visible_box(entry, dashes=False)
        if box is None:
            continue
        grown = [math.floor(box[0]), math.floor(box[1]), math.ceil(box[2]),
                 math.ceil(box[3])]
        # A translucent background that covers the page, drawn first, is
        # painted as an opaque fill instead (PD-54).
        if index == 0 and grown[0] <= 0 and grown[1] <= 0 \
                and grown[2] >= page[2] and grown[3] >= page[3]:
            continue
        boxes.append(grown)
    return boxes


def image_box(region: list[float]) -> list[float]:
    """Where the image of a region lies: from its top left corner, a whole
    number of samples wide and high."""
    return [region[0], region[1],
            region[0] + samples(region[2] - region[0]) * 72 / IMAGE_RESOLUTION,
            region[1] + samples(region[3] - region[1]) * 72 / IMAGE_RESOLUTION]


def same_image(box: list[float], want: list[float]) -> bool:
    return (near(box[0], want[0], PATH_TOLERANCE)
            and near(box[1], want[1], PATH_TOLERANCE)
            and near(box[2], want[2], IMAGE_EDGE_TOLERANCE)
            and near(box[3], want[3], IMAGE_EDGE_TOLERANCE))


def text_boxes(images: list[list[float]], shapes: list) -> list:
    """The ink boxes of translucent text, which the reader cannot compute
    (it has no glyph shapes): taken from the images that the shapes' boxes
    do not cover, one box for each group of such images that touch."""
    def whole(box: list[float]) -> list[float]:
        return [box[0], box[1], math.floor(box[2] + 1e-6),
                math.floor(box[3] + 1e-6)]

    def covered(box: list[float]) -> bool:
        parts = bands([[max(s[0], box[0]), max(s[1], box[1]),
                        min(s[2], box[2]), min(s[3], box[3])]
                       for s in shapes
                       if s[0] < box[2] and box[0] < s[2]
                       and s[1] < box[3] and box[1] < s[3]])
        area = sum((p[2] - p[0]) * (p[3] - p[1]) for p in parts)
        return area >= (box[2] - box[0]) * (box[3] - box[1])

    loose = [box for box in map(whole, images) if not covered(box)]
    groups: list[list[float]] = []
    for box in loose:
        merged = box
        rest = []
        for group in groups:
            if (merged[0] <= group[2] and group[0] <= merged[2]
                    and merged[1] <= group[3] and group[1] <= merged[3]):
                merged = [min(merged[0], group[0]), min(merged[1], group[1]),
                          max(merged[2], group[2]), max(merged[3], group[3])]
            else:
                rest.append(group)
        groups = [*rest, merged]
    return groups


def eps_regions(binary: str, key: str) -> int:
    """PD-54 and PD-56: draw each EPS vector's command as PDF as well,
    predict the image rectangles from the PDF's translucent shapes, and
    compare with the images in the EPS."""
    table = json.loads(TABLE.read_text(encoding='utf-8'))
    totals = {'files': 0, 'with_text': 0, 'images': 0, 'predicted': 0,
              'found': 0,
              'failures': 0, 'failures_predicted': 0, 'wrong': 0}

    def replay(fixture: Path) -> None:
        for entry in table['vectors']:
            step = entry['steps'][0]
            if not (entry['group'] in ('eps-doc', 'eps-zoom', 'eps-draw',
                                       'eps-text', 'eps-size')
                    and len(entry['steps']) == 1 and step['args'][0] == 'graph'
                    and step.get('inspect')):
                continue
            eps, pdf = run_twice(binary, fixture, entry, 'EPS', 'PDF')
            if not pdf.startswith(b'%PDF'):
                continue
            facts_pdf = pdf_facts(pdf)
            shapes = translucent_boxes(facts_pdf['scene'], facts_pdf['box'])
            regions = bands(shapes)
            too_big = any(samples(r[2] - r[0]) > IMAGE_SIDE_LIMIT
                          or samples(r[3] - r[1]) > IMAGE_SIDE_LIMIT
                          for r in regions)
            if not eps:
                totals['failures'] += 1
                totals['failures_predicted'] += too_big
                if not too_big:
                    print(f'{entry["id"]}: an empty file that PD-56 does '
                          f'not predict')
                continue
            if too_big:
                totals['wrong'] += 1
                print(f'{entry["id"]}: PD-56 predicts a failure, the file '
                      f'was written')
            images = [e['box'] for e in eps_facts(eps, base_env())['scene']
                      if e['op'] == 'image']
            if not images and not regions:
                continue
            texts = text_boxes(images, shapes)
            regions = bands(shapes + texts)
            totals['files'] += 1
            totals['with_text'] += bool(texts)
            totals['images'] += len(images)
            totals['predicted'] += len(regions)
            if len(regions) != len(images):
                totals['wrong'] += 1
                print(f'{entry["id"]}: {len(images)} images, '
                      f'{len(regions)} predicted')
            for region in regions:
                if any(same_image(box, image_box(region)) for box in images):
                    totals['found'] += 1
                else:
                    totals['wrong'] += 1
                    print(f'{entry["id"]}: no image at the predicted '
                          f'{image_box(region)}')

    with_fixture(binary, table['files'], replay)
    print(f'{key}: {totals["files"]} EPS files with translucent content '
          f'hold {totals["images"]} images; the rule predicts '
          f'{totals["predicted"]} rectangles and {totals["found"]} of them '
          f'are images in the file ({totals["with_text"]} files have '
          f'translucent text, whose box is taken from the images); '
          f'{totals["failures_predicted"]} of {totals["failures"]} empty '
          f'files predicted by the size rule')
    return 1 if totals['wrong'] or (totals['failures']
                                    != totals['failures_predicted']) else 0


# -------------------------------------------------------------- self-test


def stream(content: bytes) -> bytes:
    return b'<< /Length %d >>\nstream\n' % len(content) + content \
        + b'\nendstream'


def make_pdf(content: bytes, resources: bytes = b'', catalog: bytes = b'',
             date: bytes = b'D:20260101000000Z',
             extra: list[bytes] | None = None, after: bytes = b'') -> bytes:
    """A small one-page PDF with a classic cross-reference table: the
    least a writer has to produce for the reader to accept the file.
    `extra` are more objects, numbered from 6; `after` is written after
    the listed objects, outside the cross-reference."""
    bodies = [
        b'<< /Type /Catalog /Pages 2 0 R ' + catalog + b'>>',
        b'<< /Type /Pages /Kids [ 3 0 R ] /Count 1 >>',
        b'<< /Type /Page /Parent 2 0 R /MediaBox [ 0 0 100 50 ] '
        b'/Contents 4 0 R /Resources << ' + resources + b' >> >>',
        b'<< /Length %d >>\nstream\n' % len(content) + content
        + b'\nendstream',
        b'<< /Producer (selftest) /CreationDate (' + date + b') >>',
        *(extra or []),
    ]
    out = bytearray(b'%PDF-1.7\n%\xb5\xed\xae\xfb\n')
    offsets = []
    for number, body in enumerate(bodies, 1):
        offsets.append(len(out))
        out += b'%d 0 obj\n' % number + body + b'\nendobj\n'
    out += after
    start = len(out)
    out += b'xref\n0 %d\n0000000000 65535 f \n' % (len(bodies) + 1)
    for offset in offsets:
        out += b'%010d 00000 n \n' % offset
    out += (b'trailer\n<< /Size %d /Root 1 0 R /Info 5 0 R >>\n'
            b'startxref\n%d\n%%%%EOF\n' % (len(bodies) + 1, start))
    return bytes(out)


# A Type 3 font as decision D1 has Rondi write one: glyph procedures that
# draw the glyphs in 1000 units to the em, /Widths, and a /ToUnicode map.
SELFTEST_FONT = (b'/Font << /F << /Type /Font /Subtype /Type3 /FirstChar 97 '
                 b'/LastChar 98 /Widths [ 500 500 ] /FontMatrix '
                 b'[ 0.001 0 0 0.001 0 0 ] /FontBBox [ 0 0 400 700 ] '
                 b'/Encoding << /Type /Encoding /Differences [ 97 /a /b ] >> '
                 b'/CharProcs << /a 6 0 R /b 7 0 R >> /ToUnicode 8 0 R '
                 b'/Resources << >> >> >>')
SELFTEST_OBJECTS = [
    stream(b'500 0 0 0 400 700 d1 0 0 400 700 re f'),
    stream(b'500 0 0 0 400 700 d1 0 0 m 400 0 l 0 700 l h f'),
    stream(b'/CIDInit /ProcSet findresource begin 12 dict begin begincmap '
           b'1 begincodespacerange <00> <ff> endcodespacerange '
           b'2 beginbfchar <61> <0061> <62> <0062> endbfchar endcmap '
           b'end end'),
]

SELFTEST_EPS = b"""%!PS-Adobe-3.0
%%BoundingBox: 0 0 100 50
%%EndComments
%%BeginProlog
/mv { moveto } bind def
/paintimage { image } def
%%EndProlog
%%BeginSetup
%%BeginResource: font AnyName
10 dict begin /FontType 3 def /Encoding 256 array def
Encoding 65 /a put Encoding 66 /b put
/AnyName currentdict end definefont pop
%%EndResource
%%EndSetup
%%Page: 1 1
%%BeginPageSetup
%%EndPageSetup
gsave [1 0 0 -1 0 50] concat
0.5 setgray 0 0 mv 100 0 lineto 100 50 lineto 0 50 lineto closepath fill
1 0 0 setrgbcolor 2 setlinewidth 10 10 mv 90 40 lineto stroke
/AnyName findfont [10 0 0 -10 0 0] makefont setfont 5 20 mv (AB) show
gsave 20 30 translate 10 10 scale
2 1 8 [2 0 0 1 0 0] currentfile /ASCIIHexDecode filter paintimage
00ff>
grestore
grestore
showpage
%%Trailer
%%EOF
"""


def selftest() -> int:
    """Checks of the reader and of the bar that need no reference: each
    is a fault the bar has to see, or a file it has to accept."""
    failed = []
    count = 0

    def expect(name: str, condition: bool) -> None:
        nonlocal count
        count += 1
        if not condition:
            failed.append(name)

    # Dates: a summer date in a zone with daylight saving time, read at
    # the moment it names.
    july = calendar.timegm((2026, 7, 15, 19, 0, 0))
    expect('EPS date under daylight saving time', eps_date_facts(
        'Wed Jul 15 12:00:00 2026', {}, now=july, offset=-7 * 3600)
        == {'form': 'asctime', 'now': True})
    # The same through the host's clock and zone rules: the present moment
    # in two zones, one of which keeps daylight saving time on any date.
    for zone in ('America/Los_Angeles', 'Australia/Sydney'):
        env = dict(base_env(), TZ=zone)
        stamp = subprocess.run(
            ['date', '+%a %b %e %H:%M:%S %Y'], env=env, capture_output=True,
            text=True, check=False).stdout.strip()
        expect(f'EPS date now in {zone}', eps_date_facts(stamp, env)
               == {'form': 'asctime', 'now': True})
    expect('EPS date with a zone', eps_date_facts(
        'Wed Jul 15 12:00:00 2026 UTC', {}, now=july,
        offset=0)['form'] == 'other')
    expect('PDF date with an offset', pdf_date_facts(
        "D:20260715120000-07'00", now=july) == {'form': 'offset',
                                                'now': True})
    expect('PDF date with a closing apostrophe', pdf_date_facts(
        "D:20260715120000-07'00'", now=july)['form'].startswith('other'))
    expect('PDF date of another day', pdf_date_facts(
        'D:20010909014640Z', now=july) == {'form': 'utc', 'now': False})

    # A minimal PDF and faults in it.
    text = b'BT /F 10 Tf 1 0 0 -1 10 20 Tm [(a)-20(b)] TJ ET'
    page = b'1 0 0 -1 0 50 cm 1 0 0 rg 10 10 30 20 re f ' + text
    today = time.strftime('D:%Y%m%d%H%M%SZ', time.gmtime()).encode()

    def build(content: bytes, resources: bytes = SELFTEST_FONT,
              catalog: bytes = b'', date: bytes = today,
              extra: list[bytes] | None = None, after: bytes = b'') -> bytes:
        return make_pdf(content, resources, catalog, date,
                        SELFTEST_OBJECTS if extra is None else extra, after)

    good = pdf_facts(build(page))
    expect('minimal PDF has no cross-reference problem',
           good['xref_problems'] == [] and not good['unknown_operators']
           and not good['extra_keys'])
    run = good['scene'][-1]
    expect('glyph offsets', run.get('offsets') == [0.0, 5.2]
           and run['at'] == [10.0, 20.0] and not run['mirrored']
           and run['text'] == 'ab' and run['size'] == 10.0)

    def differs(other: bytes, resources: bytes = SELFTEST_FONT,
                **arguments) -> bool:
        return bool(document_differences(good, pdf_facts(
            build(other, resources, **arguments))))

    expect('same PDF again', not differs(page))
    expect('glyph moved inside an array',
           differs(page.replace(b'(a)-20(b)', b'(a)380(b)')))
    expect('adjustments that add up to the same', not differs(
        page.replace(b'(a)-20(b)', b'(a)-600 600 -20(b)')))
    expect('path moved', differs(page.replace(b'10 10 30 20 re',
                                              b'10 10.01 30 20 re')))
    expect('color in another space', differs(page.replace(
        b'1 0 0 rg', b'/DeviceCMYK cs 0 1 1 0 scn')))
    expect('text as outlines', differs(page.replace(text, b'3 3 4 6 re f')))
    expect('invisible text', differs(page.replace(b'BT ', b'BT 3 Tr ')))
    expect('open action', differs(
        page, catalog=b'/OpenAction << /S /URI /URI (x) >> '))
    expect('date of another day', differs(page, date=b'D:20010909014640Z'))
    expect('pen width from a graphics state', document_differences(
        pdf_facts(make_pdf(b'2 w 0 0 m 9 9 l S', b'')),
        pdf_facts(make_pdf(b'2 w /g gs 0 0 m 9 9 l S',
                           b'/ExtGState << /g << /LW 6 >> >>'))) != [])
    expect('harmless clip', not differs(page.replace(
        b'10 10 30 20 re f', b'q 5 5 60 40 re W n 10 10 30 20 re f Q')))
    expect('clip that cuts', differs(page.replace(
        b'10 10 30 20 re f', b'q 5 5 20 40 re W n 10 10 30 20 re f Q')))
    expect('clip to an empty path', differs(page.replace(
        b'10 10 30 20 re f', b'q W n 10 10 30 20 re f Q')))
    shaded = (b'1 0 0 -1 0 50 cm q 10 10 30 20 re W n /S sh Q', b'/Shading '
              b'<< /S << /ShadingType 2 /ColorSpace /DeviceRGB /Coords '
              b'[ 10 10 40 10 ] /Extend [ true true ] /Function << '
              b'/FunctionType 2 /Domain [ 0 1 ] /C0 [ 1 0 0 ] /C1 [ 0 0 1 ] '
              b'/N 1 >> >> >>')
    plain = pdf_facts(build(*shaded))
    expect('gradient', plain['scene'][0].get('gradient', {}).get('linear')
           is True and not plain['unknown_operators'])
    expect('clip that cuts a gradient', bool(document_differences(
        plain, pdf_facts(build(shaded[0].replace(
            b'q 10 10', b'q 10 10 5 20 re W n q 10 10') + b' Q',
            shaded[1])))))
    broken = build(page)
    moved = re.sub(rb'startxref\n\d+', b'startxref\n7', broken)
    expect('wrong startxref', pdf_facts(moved)['xref_problems'] != [])
    shifted = broken.replace(b'%PDF-1.7\n', b'%PDF-1.7\n%pad\n', 1)
    expect('stale cross-reference offsets',
           pdf_facts(shifted)['xref_problems'] != [])
    expect('PDF 1.4 header', bool(document_differences(good, pdf_facts(
        build(page).replace(b'%PDF-1.7', b'%PDF-1.4')))))
    # Two objects with one number: a viewer shows the one the
    # cross-reference names. Here that is the page without text, and a
    # copy with the text follows outside the cross-reference.
    plain_page = page.replace(text, b'')
    shadow = build(plain_page, after=b'4 0 obj\n' + stream(page)
                   + b'\nendobj\n')
    expect('content read through the cross-reference', [
        e['op'] for e in pdf_facts(shadow)['scene']] == ['fill'])
    expect('object number defined twice',
           pdf_facts(shadow)['xref_problems'] != [])
    # An object hidden in another object's stream data, which the
    # cross-reference points at and a viewer reads.
    hidden = b'7 0 obj\n' + stream(b'0 0 1 rg 0 0 100 50 re f') + b'\nendobj'
    objects = [
        b'<< /Type /Catalog /Pages 2 0 R >>',
        b'<< /Type /Pages /Kids [ 3 0 R ] /Count 1 >>',
        b'<< /Type /Page /Parent 2 0 R /MediaBox [ 0 0 100 50 ] '
        b'/Contents [ 4 0 R 7 0 R ] /Resources << >> >>',
        stream(b'1 0 0 -1 0 50 cm 1 0 0 rg 10 10 30 20 re f'),
        b'<< /Producer (selftest) /CreationDate (' + today + b') >>',
        stream(hidden)]
    out = bytearray(b'%PDF-1.7\n%\xb5\xed\xae\xfb\n')
    offsets = []
    for number, body in enumerate(objects, 1):
        offsets.append(len(out))
        out += b'%d 0 obj\n' % number + body + b'\nendobj\n'
    offsets.append(out.index(b'7 0 obj', offsets[-1] + 8))
    start = len(out)
    out += b'xref\n0 8\n0000000000 65535 f \n' + b''.join(
        b'%010d 00000 n \n' % offset for offset in offsets)
    out += (b'trailer\n<< /Size 8 /Root 1 0 R /Info 5 0 R >>\n'
            b'startxref\n%d\n%%%%EOF\n' % start)
    inside = pdf_facts(bytes(out))
    expect('object inside another stream', any(
        'object 7' in problem for problem in inside['xref_problems']))
    expect('reference that cannot be resolved', pdf_facts(build(
        plain_page, after=b'').replace(b'/Contents 4 0 R',
                                       b'/Contents [4 0 R 12 0 R]'))[
        'xref_problems'] != [])

    # Type 3 fonts: the font matrix is part of the text's geometry, and
    # every glyph shown needs a procedure that draws it.
    def font(old: bytes, new: bytes) -> bytes:
        return SELFTEST_FONT.replace(old, new)

    matrix = b'/FontMatrix [ 0.001 0 0 0.001 0 0 ]'
    for name, other in (('taller', b'[ 0.001 0 0 0.003 0 0 ]'),
                        ('upside down', b'[ 0.001 0 0 -0.001 0 0 ]'),
                        ('mirrored', b'[ -0.001 0 0 0.001 0 0 ]'),
                        ('sheared', b'[ 0.001 0 0.0003 0.001 0 0 ]'),
                        ('moved by its font matrix',
                         b'[ 0.001 0 0 0.001 0.5 0 ]')):
        expect(f'Type 3 glyphs {name}', differs(
            page, font(matrix, b'/FontMatrix ' + other)))
    expect('Type 3 font matrix undone by the text matrix', not differs(
        page.replace(b'1 0 0 -1 10 20 Tm', b'1 0 0 1 10 20 Tm'),
        font(matrix, b'/FontMatrix [ 0.001 0 0 -0.001 0 0 ]')))
    expect('Type 3 font without glyph procedures', differs(
        page, font(b'/CharProcs << /a 6 0 R /b 7 0 R >> ', b'')))
    expect('Type 3 glyph without a procedure', differs(
        page, font(b'/b 7 0 R ', b'')))
    blank = [stream(b'500 0 d0'), SELFTEST_OBJECTS[1], SELFTEST_OBJECTS[2]]
    expect('Type 3 glyph that draws nothing', differs(page, extra=blank))
    spaced = SELFTEST_OBJECTS[2].replace(b'<61> <0061>', b'<61> <0020>')
    expect('Type 3 blank for a space', not pdf_facts(build(
        page, extra=[blank[0], blank[1], spaced]))['unknown_operators'])

    # An EPS in plain PostScript, with names of its own.
    eps = eps_facts(SELFTEST_EPS, {})
    kinds = [entry['op'] for entry in eps['scene']]
    expect('plain PostScript is read', not eps['unknown_operators']
           and kinds == ['fill', 'stroke', 'text', 'image'])
    if kinds == ['fill', 'stroke', 'text', 'image']:
        expect('PostScript text', eps['scene'][2]['text'] == 'ab'
               and eps['scene'][2]['at'] == [5.0, 20.0]
               and not eps['scene'][2]['mirrored'])
        expect('PostScript image', eps['scene'][3]['box']
               == [20.0, 30.0, 30.0, 40.0]
               and eps['scene'][3]['mean'] == [0.5, 0.5, 0.5])
    blank = eps_facts(re.sub(rb'gsave \[1.*grestore\ngrestore\n', b'',
                             SELFTEST_EPS, flags=re.DOTALL), {})
    expect('blank EPS page', bool(scene_differences(eps['scene'],
                                                    blank['scene'])))
    early = eps_facts(SELFTEST_EPS.replace(
        b'%%EndSetup', b'0 0 9 9 rectfill\n%%EndSetup'), {})
    expect('painting before the page', bool(early['unknown_operators']))
    prolog_paint = eps_facts(SELFTEST_EPS.replace(
        b'%%EndProlog', b'0 0 9 9 rectfill\n%%EndProlog'), {})
    expect('painting in the prolog', bool(prolog_paint['unknown_operators']))
    redefined = eps_facts(SELFTEST_EPS.replace(
        b'%%EndProlog', b'/f { pop } def\n%%EndProlog'), {})
    expect('ISO name redefined', bool(redefined['unknown_operators']))
    pdf_only = eps_facts(SELFTEST_EPS.replace(
        b'grestore\nshowpage', b'/a0 gs\ngrestore\nshowpage'), {})
    expect('PDF operator on an EPS page', bool(pdf_only['unknown_operators']))

    def eps_fails(old: bytes, new: bytes) -> bool:
        assert old in SELFTEST_EPS, old
        return bool(eps_facts(SELFTEST_EPS.replace(old, new, 1),
                              {})['unknown_operators'])

    prolog_end = b'%%EndProlog'
    for name, old, new in (
            ('prolog redefines an operator', prolog_end,
             b'/fill { newpath } def\n' + prolog_end),
            ('prolog defines a name twice', prolog_end,
             b'/mv { moveto } bind def\n' + prolog_end),
            ('prolog calls a procedure', prolog_end,
             b'/p { 0 0 9 9 rectfill } def p\n' + prolog_end),
            ('prolog builds an array that paints', prolog_end,
             b'/p [ 0 0 9 9 rectfill ] def\n' + prolog_end),
            ('ISO procedure that paints', prolog_end,
             b'/BT { 0 0 9 9 rectfill } bind def\n' + prolog_end),
            ('ISO procedure through a helper', prolog_end,
             b'/h1 { 0 0 9 9 rectfill } def /BT { h1 } bind def\n'
             + prolog_end),
            ('show procedure that does not show', prolog_end,
             b'/Tj { pop currentpoint pop pop } bind def\n' + prolog_end),
            ('procedure that redefines a name', prolog_end,
             b'/Tj { /fill { } def show } bind def\n' + prolog_end),
            ('image procedure that paints more', b'/paintimage { image }',
             b'/paintimage { image 0 0 9 9 rectfill }'),
            ('painting before the prolog', b'%%BeginProlog',
             b'0 0 9 9 rectfill\n%%BeginProlog'),
            ('definition in the setup', b'%%EndSetup',
             b'/f { newpath } def\n%%EndSetup'),
            ('procedure call in the setup', b'%%EndSetup',
             b'0 0 mv\n%%EndSetup'),
            ('page device hook in the setup', b'%%EndSetup',
             b'<< /EndPage { pop pop true } >> pop\n%%EndSetup'),
            ('painting in a font resource', b'%%EndResource',
             b'0 0 9 9 rectfill\n%%EndResource'),
            ('definition outside a font', b'%%EndResource',
             b'/x 1 def\n%%EndResource'),
            ('procedure defined on the page', b'grestore\nshowpage',
             b'/x { newpath } def\ngrestore\nshowpage'),
            ('page defines an operator', b'grestore\nshowpage',
             b'/fill << >> def\ngrestore\nshowpage'),
            ('painting after showpage', b'%%Trailer',
             b'0 0 9 9 rectfill\n%%Trailer'),
            ('array that paints on the page', b'grestore\nshowpage',
             b'[ 0 0 9 9 rectfill ] pop\ngrestore\nshowpage'),
            ('ISO name without a definition', b'grestore\nshowpage',
             b'q Q\ngrestore\nshowpage')):
        expect(f'EPS: {name}', eps_fails(old, new))
    level = SELFTEST_EPS.replace(b'%%BoundingBox', b'%%LanguageLevel: 2\n'
                                 b'%%BoundingBox', 1)
    test = (b'/languagelevel where { pop languagelevel } { 1 } ifelse '
            b'%d lt { (old) show showpage quit } if\n%%%%EndProlog')
    expect('EPS: language level test', not eps_facts(level.replace(
        prolog_end, test % 2), {})['unknown_operators'])
    expect('EPS: language level test above the file\'s level', bool(
        eps_facts(level.replace(prolog_end, test % 3),
                  {})['unknown_operators']))
    # The image box follows from the CTM and /ImageMatrix together.
    image = b'[2 0 0 1 0 0]'
    moved = eps_facts(SELFTEST_EPS.replace(image, b'[2 0 0 1 -2 0]'), {})
    expect('EPS image moved by its matrix',
           moved['scene'][-1]['box'] == [30.0, 30.0, 40.0, 40.0]
           and bool(scene_differences(eps['scene'], moved['scene'])))
    expect('EPS image sheared by its matrix', bool(eps_facts(
        SELFTEST_EPS.replace(image, b'[2 -1 0 2 0 0]'),
        {})['unknown_operators']))
    for name, old, new in (
            ('ISO procedure with a string of its own', prolog_end,
             b'/Tj { pop (XX) show } bind def\n' + prolog_end),
            ('ISO procedure that makes code from a string', prolog_end,
             b'/BT { true (0 0 9 9 rectfill) cvx if } bind def\n'
             + prolog_end),
            ('ISO procedure that makes a name', prolog_end,
             b'/Tj { (fill) cvn {} def show } bind def\n' + prolog_end),
            ('image procedure that changes its dictionary',
             b'/paintimage { image }',
             b'/paintimage { dup /Width 1 put image }'),
            ('font resource that puts into the current dictionary',
             b'%%EndResource', b'currentdict /mv { pop pop } put\n'
             b'%%EndResource'),
            ('font resource that defines in a dictionary it did not make',
             b'%%EndResource', b'userdict begin /mv { pop pop } def end\n'
             b'%%EndResource'),
            ('ISO procedure that fetches and runs a procedure', prolog_end,
             b'/BT { true /mv where pop /mv get if } bind def\n'
             + prolog_end),
            ('image procedure with a matrix of its own',
             b'/paintimage { image }',
             b'/paintimage { exch pop [20 0 0 10 0 0] exch image }'),
            ('font resource that looks a name up', b'%%EndResource',
             b'1 dict begin /mv where pop /mv { pop pop } put end\n'
             b'%%EndResource'),
            ('font resource that paints through a control operator',
             b'%%EndResource', b'true { 0 0 9 9 rectfill } if\n'
             b'%%EndResource')):
        expect(f'EPS: {name}', eps_fails(old, new))
    flipped = eps_facts(SELFTEST_EPS.replace(image, b'[2 0 0 -1 0 1]'), {})
    expect('EPS image flipped by its matrix',
           eps['scene'][-1].get('orient') == 'tlx'
           and flipped['scene'][-1].get('orient') == 'blx'
           and bool(scene_differences(eps['scene'], flipped['scene'])))
    # A one-bit image whose rows are padded to a byte: 9 white samples a
    # row, so each row is ff 80 with seven padding bits.
    expect('one-bit image mean', sample_mean(
        bytes.fromhex('ff80ff80'), [9, 2], 1, 1, [0, 1]) == [1.0])
    expect('short image data', sample_mean(
        bytes.fromhex('ff'), [9, 2], 1, 1, None) is None)
    expect('EPS date with a wrong weekday', eps_date_facts(
        'Mon Jul 15 12:00:00 2026', {}, now=july,
        offset=-7 * 3600)['form'] == 'other')

    # Bands of a region.
    expect('bands', bands([[0, 0, 10, 2], [4, 1, 6, 5]])
           == [[0, 0, 10, 2], [4, 2, 6, 5]])

    # A clip compared by the ink of the dashes: a 2 wide round-capped
    # stroke from 0 to 18 with dashes 5 on, 5 off paints up to 16, so a
    # clip at 16.5 cuts nothing and one at 15.5 cuts ink.
    dashed = {'op': 'stroke', 'width': 2.0, 'cap': 1, 'join': 1,
              'dash': [[5.0, 5.0], 0.0], 'path': 'M 0 10 L 18 10'}
    expect('dash ink', visible_box(dashed) == [-1.0, 9.0, 16.0, 11.0]
           and visible_box(dashed, dashes=False) == [-1.0, 9.0, 19.0, 11.0])
    expect('clip in a dash gap', visible_box(
        dict(dashed, clip=[-5.0, 0.0, 16.5, 20.0])) == visible_box(dashed))
    expect('clip that cuts a dash', not near_list(visible_box(
        dict(dashed, clip=[-5.0, 0.0, 15.5, 20.0])), visible_box(dashed),
        PATH_TOLERANCE))
    # Text tolerance of zoomed cases.
    expect('zoomed text tolerance', case_text_tolerance(
        {'steps': [{'args': ['graph', '-', '--zoom', '1.5']}]})
        == ZOOM_TEXT_TOLERANCE and case_text_tolerance(
        {'steps': [{'args': ['graph', '-', '--zoom', '1']}]})
        == TEXT_TOLERANCE)
    # Images that depend on translucent text are compared as a group.
    shape_image = {'op': 'image', 'box': [0.0, 0.0, 2.16, 1.2],
                   'orient': 'tlx', 'pixels': [9, 5], 'mean': [0.5] * 3}
    text_image = {'op': 'image', 'box': [10.0, 0.0, 20.08, 4.0],
                  'orient': 'tlx', 'pixels': [42, 17], 'mean': [0.8] * 3,
                  'text': True}
    vector = [{'op': 'fill', 'rule': 'nonzero', 'color': [1.0] * 3,
               'alpha': 1.0, 'path': 'R 0 0 30 10'}, shape_image, text_image]
    split = [dict(text_image, box=[10.0, 0.0, 15.04, 4.0]),
             dict(text_image, box=[15.0, 0.0, 21.0, 4.0])]
    for part in split:
        part.pop('text')
    expect('text images split otherwise', not scene_differences(
        vector, vector[:2] + split))
    expect('text images missing', bool(scene_differences(vector, vector[:2])))
    expect('text images of another color', bool(scene_differences(
        vector, vector[:2] + [dict(part, mean=[1.0] * 3) for part in split])))
    expect('shape image missing beside text images', bool(scene_differences(
        vector, [vector[0]] + split)))
    expect('text images over the whole page', bool(scene_differences(
        vector, vector[:2] + [dict(split[0], box=[0.0, 0.0, 100.0, 50.0])])))
    expect('text images shrunk to a dot', bool(scene_differences(
        vector, vector[:2] + [dict(split[0], box=[12.0, 1.0, 13.0, 2.0])])))
    expect('text images moved', bool(scene_differences(
        vector, vector[:2] + [dict(p, box=[p['box'][0] + 40, p['box'][1],
                                           p['box'][2] + 40, p['box'][3]])
                              for p in split])))
    # 32767-sample blank white reference images and far-coordinate drift.
    wide_blank = {'op': 'image', 'box': [0.0, 0.0, 7864.08, 1.2],
                  'orient': 'tlx', 'pixels': [IMAGE_SIDE_LIMIT, 5],
                  'mean': [1.0, 1.0, 1.0]}
    expect('32767-sample blank reference image accepts painted samples',
           not image_differences('w', wide_blank,
                                 dict(wide_blank, mean=[0.766, 0.997, 0.765])))
    expect('32767-sample blank reference image rejects unreadable samples',
           bool(image_differences('w', wide_blank,
                                  dict(wide_blank, mean=None))))
    expect('32767-sample blank reference image checks box',
           bool(image_differences('w', wide_blank,
                                  dict(wide_blank,
                                       box=[1.0, 0.0, 7864.08, 1.2]))))
    far_img = {'op': 'image', 'box': [3200.0, 13.0, 3202.16, 16.12],
               'orient': 'tlx', 'pixels': [9, 13],
               'mean': [0.956, 0.879, 0.879]}
    expect('far image accepts reference dpi drift within 0.30',
           not image_differences('f', far_img,
                                 dict(far_img, mean=[0.943, 0.764, 0.764])))
    expect('far image rejects color outside 0.30',
           bool(image_differences('f', far_img,
                                  dict(far_img, mean=[0.2, 0.2, 0.2]))))
    # PENDING list invariants and structural fault detection.
    known_ids = {entry['id'] for entry in cases()}
    seen_pending: set[str] = set()
    pending_valid = True
    for entry_id, hosts, reason in PENDING:
        if (entry_id in seen_pending or entry_id not in known_ids
                or not reason or not hosts
                or any(host not in ALL_HOSTS for host in hosts)):
            pending_valid = False
        seen_pending.add(entry_id)
    expect('PENDING list names known unique cases with hosts and reasons',
           pending_valid)
    expect('structural faults detected on broken PDF',
           bool(structural_faults([{'document': pdf_facts(shifted)}])))
    expect('structural faults empty on valid PDF',
           not structural_faults([{'document': good}]))
    for name in failed:
        print(f'self-test failed: {name}')
    print(f'self-test: {count - len(failed)} of {count} checks passed')
    return 1 if failed else 0



def main() -> int:
    # __doc__ is None under -OO.
    summary = (__doc__ or '').partition('\n')[0]
    parser = argparse.ArgumentParser(description=summary)
    parser.add_argument('mode', choices=[
        'write', 'record-platform', 'merge-platform', 'check', 'facts',
        'raw', 'compare-svg', 'eps-regions', 'selftest'])
    parser.add_argument('args', nargs='*')
    parser.add_argument('--rrdtool', default='rrdtool')
    parser.add_argument('--pending', action='store_true',
                        help='allow listed PENDING host-font cases in check')
    options = parser.parse_args()
    count = {'write': 1, 'record-platform': 2, 'merge-platform': 2,
             'check': 1, 'raw': 1, 'compare-svg': 0, 'eps-regions': 1,
             'selftest': 0}.get(options.mode)
    if count is not None and len(options.args) != count:
        parser.error(f'{options.mode} takes {count} argument(s)')
    if options.mode == 'write':
        return write(options.rrdtool, *options.args)
    if options.mode == 'record-platform':
        return record_platform(options.rrdtool, *options.args)
    if options.mode == 'merge-platform':
        return merge_platform(*options.args)
    if options.mode == 'check':
        return check(options.rrdtool, *options.args,
                     allow_pending=options.pending)
    if options.mode == 'facts':
        return facts(options.args)
    if options.mode == 'compare-svg':
        return compare_svg(options.rrdtool)
    if options.mode == 'eps-regions':
        return eps_regions(options.rrdtool, *options.args)
    if options.mode == 'selftest':
        return selftest()
    return raw(options.rrdtool, *options.args)


if __name__ == '__main__':
    sys.exit(main())
