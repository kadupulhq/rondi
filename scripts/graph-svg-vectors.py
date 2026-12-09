#!/usr/bin/env python3
"""Capture SVG, PDF and EPS graph vectors from a reference rrdtool.

Usage (run with `python3 -I`):
  scripts/graph-svg-vectors.py write KEY [--rrdtool PATH]
      Capture every case and replace the table. The table's reference is
      the pinned Linux aarch64 container, so run it there with KEY
      linux-aarch64, the repository mounted read-write.
  scripts/graph-svg-vectors.py record-platform KEY OUT [--rrdtool PATH]
      Replay the table's cases on another host (KEY macos or linux-x86_64)
      and write the results that differ from the table to OUT.
  scripts/graph-svg-vectors.py merge-platform KEY FILE
      Store the results of record-platform in the table.
  scripts/graph-svg-vectors.py raw DIR [--rrdtool PATH]
      Write every case's unnormalized output to DIR, for analysis.

The table is crates/rondi-cli/tests/data/graph_svg_vectors.json, replayed by
crates/rondi-cli/tests/graph_svg_vectors.rs and described by
docs/compatibility/graph-svg.md (rules SV-n). Every case runs in a fresh copy
of a fixture directory built by `restore` from XML dumps captured from the
reference, with TZ=UTC, LC_ALL=C and no RRD_DEFAULT_FONT unless the case
sets `env`. Each case runs twice; one whose two runs differ after
normalization is tagged `unstable`.

Normalization (SV-60 to SV-64 of the specification):
  - the body of each glyph definition `<g id="glyph-F-G">` becomes
    `{outline}`: outlines depend on the host's fonts and hinting;
  - an empty image and mask pair that no element refers to any more is
    dropped (macOS writes blank glyphs that way);
  - `source-N` ids are renumbered from 0 in order of first appearance;
  - the size after `image = BLOB_SIZE:` is checked against the byte length
    of the document that follows and then becomes `*`;
  - the work directory becomes `{CWD}`;
  - a PDF or EPS becomes a structural summary (`<PDF>` or `<EPS>` and a few
    lines), since their streams are compressed and carry dates.
Output bytes are read as Latin-1 so that every byte maps to one character.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TABLE = ROOT / 'crates/rondi-cli/tests/data/graph_svg_vectors.json'

# ------------------------------------------------------------ fixture


def updates(start: int, step: int, count: int, value) -> list[str]:
    return [f'{start + step * (i + 1)}:{value(i + 1)}' for i in range(count)]


# Commands run with the reference to produce the XML the fixture restores.
# f.rrd matches the graph.md fixture: x = i, y = (-1)^i * 10 * i, row 8
# unknown. g.rrd holds positive values only, for --logarithmic.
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


def base_env() -> dict[str, str]:
    env = {k: v for k, v in os.environ.items()
           if k not in ('RRDCACHED_ADDRESS', 'TZ', 'LANG', 'RRD_LOCKING',
                        'RRD_DEFAULT_FONT')
           and not k.startswith('LC_')}
    env.update(TZ='UTC', LC_ALL='C')
    return env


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
# Fixed limits for x (1 to 20): the autoscaled grid of that range differs
# between the arm64 and x86_64 builds (SV-81), which only the `doc` cases
# that leave it autoscaled pin.
LIM = ['-l', '0', '-u', '25', '-r']


def case(group: str, rules: str, *steps, env: dict | None = None) -> None:
    norm = [step if isinstance(step, dict) else {'args': list(step)}
            for step in steps]
    entry = {'group': group, 'rules': rules, 'steps': norm, 'tags': []}
    if env:
        entry['env'] = env
    CASES.append(entry)


def svg(group: str, rules: str, *args: str, fmt: str = 'SVG',
        size: list[str] | None = None, lim: bool = True,
        env: dict | None = None) -> None:
    """`graph -` with the image on standard output."""
    case(group, rules,
         ['graph', '-', '--imgformat', fmt] + (SMALL if size is None else size)
         + (LIM if lim else []) + RANGE + DEFS + list(args), env=env)


def out(rules: str, *steps: dict) -> None:
    case('out', rules, *steps)


def cases() -> list[dict]:
    CASES.clear()
    # Document, background, canvas, frame, grid, axis and labels.
    svg('doc', 'SV-1 SV-3 SV-20', 'LINE1:x#ff0000:xline', lim=False)
    svg('doc', 'SV-1 SV-20', 'LINE1:x#ff0000:xline', size=[], lim=False)
    svg('doc', 'SV-20 SV-81', 'AREA:x#00ff00:x', lim=False)
    svg('doc', 'SV-2 SV-21', 'LINE1:x#ff0000', '--only-graph')
    svg('doc', 'SV-21', 'LINE1:x#ff0000', '--full-size-mode')
    svg('doc', 'SV-23', 'LINE1:x#ff0000', '--border', '0')
    svg('doc', 'SV-23', 'LINE1:x#ff0000', '--border', '5')
    svg('doc', 'SV-20', 'LINE1:x#ff0000', '--no-legend',
        '--disable-rrdtool-tag')
    svg('doc', 'SV-24', 'LINE1:x#ff0000', '--x-grid', 'none',
        '--y-grid', 'none')
    svg('doc', 'SV-24', 'LINE1:x#ff0000', '--grid-dash', '3:1')
    svg('doc', 'SV-24', 'LINE1:x#ff0000', '--no-minor')
    svg('doc', 'SV-24', 'LINE1:y#ff0000', '--alt-y-grid', lim=False)
    svg('doc', 'SV-24', 'LINE1:x#ff0000', '--logarithmic', '-l', '1')
    svg('doc', 'SV-25', 'LINE1:y#ff0000', '--right-axis', '2:0',
        '--right-axis-label', 'right', lim=False)
    svg('doc', 'SV-25', 'LINE1:x#ff0000', '-t', 'Title', '-v', 'vlabel',
        '-W', 'watermark')
    svg('doc', 'SV-26', 'LINE1:x#ff0000:x', '--legend-position', 'east')
    svg('doc', 'SV-26', 'LINE1:x#ff0000:line', 'AREA:x#00ff0080:area',
        'TICK:x#0000ff:0.5:tick', 'HRULE:5#ff00ff:hrule',
        'VRULE:1000000600#00ffff:vrule', '--dynamic-labels')
    svg('doc', 'SV-14', 'LINE1:x#ff0000', '--zoom', '2')
    svg('doc', 'SV-2 SV-14', 'LINE1:x#ff0000', '--zoom', '0.75')
    svg('doc', 'SV-82', 'LINE1:x#ff0000', '--graph-render-mode', 'mono',
        '--font-render-mode', 'mono')
    svg('doc', 'SV-13', 'LINE1:x#ff0000', size=['-w', '10', '-h', '10'])
    # Colors.
    svg('color', 'SV-11 SV-22', 'LINE1:x#ff0000',
        '--color', 'BACK#102030', '--color', 'CANVAS#405060',
        '--color', 'SHADEA#708090', '--color', 'SHADEB#a0b0c0',
        '--color', 'GRID#d0e0f0', '--color', 'MGRID#010203',
        '--color', 'FONT#040506', '--color', 'AXIS#070809',
        '--color', 'FRAME#0a0b0c', '--color', 'ARROW#0d0e0f')
    svg('color', 'SV-11 SV-15', 'LINE1:x#ff000001:x',
        '--color', 'BACK#ffffff80', '--color', 'CANVAS#00000000',
        '--color', 'FONT#ff00007f', '--color', 'FRAME#00ff0080',
        '-W', 'mark')
    svg('color', 'SV-11', 'LINE1:x#123', '--color', 'BACK#fed')
    svg('color', 'SV-15', 'LINE1:x#ff000000:a', 'AREA:x#00ff0000:b',
        '--color', 'BACK#00000000')
    # LINE and its fields.
    svg('line', 'SV-30', 'LINE1:x#ff0000')
    svg('line', 'SV-30', 'LINE2.5:y#00ff0080:wide', lim=False)
    svg('line', 'SV-30', 'LINE0:x#ff0000:zero')
    svg('line', 'SV-30', 'LINE:x#ff0000')
    svg('line', 'SV-30', 'LINE1:x:nocolor')
    svg('line', 'SV-31', 'LINE1:x#ff0000:dash:dashes')
    svg('line', 'SV-31', 'LINE1:x#ff0000:dash:dashes=5,3,1:dash-offset=2')
    svg('line', 'SV-32', 'LINE1:x#ff0000', '--slope-mode')
    svg('line', 'SV-30', 'LINE1:y#0000ff:y', 'LINE1:x#ff0000:x:STACK',
        lim=False)
    svg('line', 'SV-30', 'DEF:z=e.rrd:x:AVERAGE', 'LINE1:z#ff0000:none')
    svg('line', 'SV-13', 'LINE3:x#ff0000', '-u', '15')
    svg('line', 'SV-13', 'LINE3:x#ff0000', '-l', '5')
    svg('line', 'SV-13 SV-15', 'CDEF:c=x,1000,*', 'LINE3:c#ff0000:big')
    # AREA, STACK and gradients.
    svg('area', 'SV-33', 'AREA:x#00ff0080:area')
    svg('area', 'SV-33', 'AREA:y#00ff00:a', 'AREA:x#0000ff:b:STACK',
        lim=False)
    svg('area', 'SV-33 SV-32', 'AREA:x#00ff00:a', '--slope-mode')
    svg('area', 'SV-13 SV-33', 'AREA:x#ff0000', '-u', '15')
    svg('area', 'SV-34', 'AREA:x#ff0000#0000ff:grad')
    svg('area', 'SV-34', 'AREA:x#ff0000#0000ff:grad:gradheight=0')
    svg('area', 'SV-34', 'AREA:x#ff0000#0000ff:grad:gradheight=-20')
    svg('area', 'SV-34 SV-32', 'AREA:x#ff000080#0000ff40:grad:gradheight=30',
        '--slope-mode')
    # TICK, HRULE, VRULE.
    svg('tick', 'SV-35 SV-13', 'TICK:x#0000ff80:0.3:tick',
        size=['-w', '20', '-h', '40'])
    svg('tick', 'SV-35 SV-13', 'TICK:y#0000ff:-0.5', size=['-w', '20', '-h',
                                                           '40'], lim=False)
    svg('rule', 'SV-36', 'LINE1:x#ff0000', 'HRULE:10#0000ff:hrule')
    svg('rule', 'SV-36', 'LINE1:x#ff0000', 'HRULE:10#0000ff:h:dashes=4,2')
    svg('rule', 'SV-36', 'LINE1:x#ff0000', 'VRULE:1000000600#00ff00:vrule')
    svg('rule', 'SV-36', 'LINE1:x#ff0000',
        'VRULE:1000000600#00ff00:v:dashes:dash-offset=1')
    svg('rule', 'SV-36', 'LINE1:x#ff0000', 'HRULE:1000#0000ff:above',
        'VRULE:2000000000#00ff00:after')
    # Text: legends, escaping, spaces, tabs, fonts, markup.
    svg('text', 'SV-40', 'LINE1:x#ff0000:a <&> "quoted"',
        '-t', "T <&>\"'")
    svg('text', 'SV-40', 'LINE1:x#ff0000:caf\u00e9 \u00fc',
        'COMMENT:spaces  and\ttab')
    svg('text', 'SV-40', 'LINE1:x#ff0000:x', 'GPRINT:x:AVERAGE:avg %6.2lf',
        'COMMENT:\\n', 'TEXTALIGN:center', 'COMMENT:centered')
    svg('text', 'SV-41', 'LINE1:x#ff0000:legend', '--font', 'DEFAULT:10:')
    svg('text', 'SV-41 SV-83', 'LINE1:x#ff0000:legend', '--font',
        'LEGEND:8:Sans', '-t', 'title')
    svg('text', 'SV-41 SV-83', 'LINE1:x#ff0000:legend', '--font',
        'TITLE:12:DejaVu Sans Mono Bold', '-t', 'title')
    svg('text', 'SV-41 SV-83', 'LINE1:x#ff0000:legend',
        env={'RRD_DEFAULT_FONT': 'Sans'})
    svg('text', 'SV-42', 'LINE1:x#ff0000:<b>bold</b> &amp; x',
        '--pango-markup')
    svg('text', 'SV-40', 'LINE1:x#ff0000:legend', '-v', 'left',
        '--right-axis', '1:0', '--right-axis-label', 'right',
        '--vertical-label-angle', '90', '--right-axis-label-angle', '270')
    # graphv, standard output, files, --lazy, --imginfo and errors.
    base = SMALL + LIM + RANGE + DEFS + ['LINE1:x#ff0000:x']
    out('SV-70', {'args': ['graphv', '-', '--imgformat', 'SVG'] + base})
    out('SV-70', {'args': ['graphv', 'o.svg', '--imgformat', 'SVG',
                           '--imginfo', '%s %lu %lu'] + base,
                  'inspect': ['o.svg']})
    out('SV-70 SV-14', {'args': ['graphv', 'o.svg', '--imgformat', 'SVG',
                                 '--zoom', '1.5'] + base})
    out('SV-71', {'args': ['graph', 'o.svg', '--imgformat', 'SVG',
                           '-f', '<img src="%s" %lux%lu>'] + base
                  + ['PRINT:x:AVERAGE:%.1lf'], 'inspect': ['o.svg']})
    out('SV-71', {'args': ['graph', 'o.svg', '-a', 'svg'] + base,
                  'inspect': ['o.svg']})
    out('SV-72', {'args': ['graph', 'sub', '--imgformat', 'SVG'] + base,
                  'inspect': ['sub']})
    out('SV-72', {'args': ['graph', 'none/o.svg', '--imgformat', 'SVG']
                  + base, 'inspect': ['none']})
    lazy = ['graph', 'o.svg', '--lazy', '--imgformat', 'SVG'] + SMALL \
        + LIM + RANGE + DEFS
    out('SV-73', {'args': lazy + ['LINE1:x#ff0000:x']},
        {'args': lazy + ['LINE1:x#0000ff:x'], 'inspect': ['o.svg']})
    out('SV-73', {'args': ['graph', 'o.png'] + base},
        {'args': ['graph', 'o.png', '--lazy', '--imgformat', 'SVG'] + base,
         'inspect': ['o.png']})
    out('SV-74', {'args': ['graph', '-', '--imgformat', 'SVG', '-w',
                           '40000', '-h', '10', '--only-graph'] + LIM
                  + RANGE + DEFS + ['LINE1:x#ff0000']})
    # PDF and EPS samples (structure only).
    svg('pdf', 'SV-90', 'LINE1:x#ff0000:xline', fmt='PDF')
    svg('pdf', 'SV-90', 'AREA:x#ff0000#0000ff:grad', '-t', 'Title',
        fmt='PDF')
    svg('eps', 'SV-92', 'LINE1:x#ff0000:xline', fmt='EPS')
    svg('eps', 'SV-92', 'AREA:x#ff0000#0000ff:grad', '-t', 'Title',
        fmt='EPS')
    # COMMENT-only graphs (graph.md GR-3, GR-4), appended so that the ids
    # above stay stable.
    note = SMALL + LIM + RANGE + DEFS + ['COMMENT:hi']
    out('SV-71', {'args': ['graph', 'c.svg', '--imgformat', 'SVG'] + note,
                  'inspect': ['c.svg']},
        {'args': ['graph', 'c.png'] + note, 'inspect': ['c.png']})
    out('SV-71', {'args': ['graph', 'c.svg', '--imgformat', 'SVG'] + note
                  + ['PRINT:x:AVERAGE:%.1lf'], 'inspect': ['c.svg']},
        {'args': ['graph', 'c.png'] + note + ['PRINT:x:AVERAGE:%.1lf'],
         'inspect': ['c.png']})
    right_axis_cases()
    alt_y_grid_cases()
    log_grid_cases()
    log_data_cases()
    gradient_cases()
    log_right_prefix_cases()
    clip_group_cases()
    font_selection_cases()
    first_column_tick_cases()
    infinite_value_cases()
    markup_layout_cases()
    for number, entry in enumerate(CASES, 1):
        entry['id'] = f'svg-{entry["group"]}-{number:03d}'
    return CASES


def right_axis_cases() -> None:
    """`--right-axis` labels, vertical label and axis (SV-105 to SV-111),
    appended so that the ids above stay stable. The default limits put
    left labels at 0, 10 and 20."""
    line = 'LINE1:x#ff0000'
    svg('raxis', 'SV-27 SV-105 SV-107', line, '--right-axis', '1:0')
    svg('raxis', 'SV-105 SV-111', line, '--right-axis', '2:0',
        '--right-axis-label', 'right')
    svg('raxis', 'SV-107 SV-109', line, '--right-axis', '0.0999:0')
    svg('raxis', 'SV-107 SV-108', line, '--right-axis', '0.05:0')
    svg('raxis', 'SV-108 SV-109', line, '--right-axis', '80:0')
    svg('raxis', 'SV-108 SV-109', line, '--right-axis', '100:0')
    svg('raxis', 'SV-106 SV-108', line, '--right-axis', '1:1000')
    svg('raxis', 'SV-106 SV-107', line, '--right-axis', '1:-12.5')
    svg('raxis', 'SV-106', line, '--right-axis', '-1:0')
    svg('raxis', 'SV-107', line, '--right-axis', '1e-21:0')
    svg('raxis', 'SV-107', line, '--right-axis', '1e18:0')
    svg('raxis', 'SV-109', line, '--right-axis', '1:0', '-u', '1000')
    svg('raxis', 'SV-109', line, '--right-axis', '1:0', '-u', '1000',
        '-X', '0')
    svg('raxis', 'SV-109', line, '--right-axis', '1000:0', '-u', '5')
    svg('raxis', 'SV-108', line, '--right-axis', '83:0', '-l', '3',
        '-u', '23')
    svg('raxis', 'SV-108', line, '--right-axis', '80:0', '-l', '4',
        '-u', '23')
    svg('raxis', 'SV-108', line, '--right-axis', '580:0', '-l', '0.3',
        '-u', '3')
    svg('raxis', 'SV-108', line, '--right-axis', '1000:0', '-l', '-25')
    svg('raxis', 'SV-108', line, '--right-axis', '100:0', '--base', '1024')
    svg('raxis', 'SV-110', line, '--right-axis', '1e8:0',
        '--right-axis-formatter', 'timestamp')
    svg('raxis', 'SV-110', line, '--right-axis', '1000:0',
        '--right-axis-formatter', 'duration')
    svg('raxis', 'SV-110', line, '--right-axis', '1000:0',
        '--right-axis-format', '%.1le')
    svg('raxis', 'SV-110', line, '--right-axis', '1:0',
        '--right-axis-format', '%5.2lf %%')
    svg('raxis', 'SV-106', line, '--right-axis', '1:0',
        '--right-axis-range', '5:15')
    svg('raxis', 'SV-106', line, '--right-axis', '1:0',
        '--right-axis-range', 'nan:15')
    svg('raxis', 'SV-105 SV-111', line, '--right-axis-label', 'right')
    svg('raxis', 'SV-105', line, '--right-axis', '1:0', '--y-grid', 'none')
    svg('raxis', 'SV-111 SV-41', line, '-v', 'left', '--right-axis', '1:0',
        '--right-axis-label', 'right', '--right-axis-label-angle', '270')
    svg('raxis', 'SV-111', line, '-v', 'left', '--vertical-label-angle',
        '270', '--right-axis', '1:0', '--right-axis-label', 'right')
    svg('raxis', 'SV-111', line, '--right-axis', '1:0',
        '--right-axis-label', 'right', '--right-axis-label-angle', '0')
    svg('raxis', 'SV-111', line, '--right-axis', '1:0',
        '--right-axis-label', 'right', '--right-axis-label-angle', '45')
    svg('raxis', 'SV-111', 'LINE1:x#ff0000:x', '--right-axis', '1:0',
        '--right-axis-label', 'right', '--legend-position', 'east')
    svg('raxis', 'SV-111', 'LINE1:x#ff0000:x', '-v', 'left',
        '--right-axis', '1:0', '--right-axis-label', 'right',
        '--legend-position', 'north')
    svg('raxis', 'SV-111', line, '--right-axis', '1:0',
        '--right-axis-label', 'right', '--font', 'UNIT:12:')
    svg('raxis', 'SV-105', line, '--right-axis', '1:0', '--font',
        'AXIS:10:')
    svg('raxis', 'SV-105 SV-14', line, '--right-axis', '1:0',
        '--right-axis-label', 'right', '--zoom', '1.5')
    svg('raxis', 'SV-108 SV-112', line, '--right-axis', '0.19:0', '-u', '11',
        '--alt-y-grid')
    svg('raxis', 'SV-110', line, '--right-axis', '2:0', '--logarithmic',
        '-l', '1', '-u', '100')


def alt_y_grid_cases() -> None:
    """`--alt-y-grid` lines and labels (SV-112 to SV-116), appended so that
    the ids above stay stable. Each case fixes its range with --rigid."""
    line = 'LINE1:x#ff0000'

    def alty(rules: str, low: str, high: str, *args: str,
             size: list[str] | None = None) -> None:
        svg('alty', rules, line, '--alt-y-grid', '-l', low, '-u', high, '-r',
            *args, lim=False, size=size)

    alty('SV-112 SV-114', '0', '1')
    alty('SV-112 SV-114', '0', '7')
    alty('SV-112 SV-114', '0', '7', size=['-w', '120', '-h', '200'])
    alty('SV-112 SV-114', '0', '13')
    alty('SV-112 SV-114', '0', '60')
    alty('SV-112 SV-114', '0', '150')
    alty('SV-112 SV-114', '0', '600')
    alty('SV-112 SV-114', '0', '1000')
    alty('SV-112 SV-114', '0', '6000')
    alty('SV-114', '69.998', '70.001')
    alty('SV-114', '1000', '1001.2')
    alty('SV-114', '1e9', '1.1e9')
    alty('SV-112', '0.5', '0.6')
    alty('SV-113', '-5', '5')
    alty('SV-113', '3', '13')
    alty('SV-114', '-150', '0')
    alty('SV-114', '-0.5', '0.25')
    alty('SV-114', '0', '3e21')
    alty('SV-114', '0', '3e-27')
    alty('SV-115', '0', '1024', '--base', '1024')
    alty('SV-115', '0', '1e6', '--base', '1024')
    alty('SV-115', '0', '60', '-X', '3')
    alty('SV-115', '0', '6', '-X', '-3')
    alty('SV-115', '0', '25', '-y', '5:2')
    alty('SV-115', '0', '25', '--left-axis-format', '%.2lf')
    alty('SV-116', '0', '9.95')
    alty('SV-116', '1.03', '7')
    alty('SV-113', '0', '0.001')
    alty('SV-109 SV-112', '0', '2.5', '--right-axis', '1:0')
    # The tolerance of SV-116 applies to the default grid too.
    svg('grid', 'SV-116', line, '-l', '0', '-u', '9.92', '-r', lim=False)
    svg('grid', 'SV-116', line, '-l', '0', '-u', '9.91', '-r', lim=False)
    svg('grid', 'SV-103', line, '-l', '0', '-u', '3e21', '-r', lim=False)


def log_grid_cases() -> None:
    """The logarithmic y grid (SV-119 to SV-123), appended so that the ids
    above stay stable. Each case fixes its range with --rigid."""
    line = 'LINE1:x#ff0000'

    def log(rules: str, low: str, high: str, *args: str,
            height: str = '60') -> None:
        svg('log', rules, line, '--logarithmic', '-l', low, '-u', high, '-r',
            *args, lim=False, size=['-w', '120', '-h', height])

    # Rows by pixels per decade (SV-119).
    log('SV-119 SV-121', '1', '1e6')
    log('SV-119 SV-121', '1', '1e12')
    log('SV-119 SV-120', '1', '1e30')
    log('SV-119', '1', '1e6', height='150')
    log('SV-119', '1', '1e6', height='143')
    log('SV-119', '1', '1e6', height='400')
    log('SV-119', '1', '316', height='300')
    log('SV-119', '1', '10', height='200')
    log('SV-119', '0.8', '1.6', height='200')
    # Sub-decade ranges and the alignment of the major lines (SV-120).
    log('SV-120', '2', '9')
    log('SV-120', '3', '7')
    log('SV-120', '1.1', '1.9')
    log('SV-120', '7', '13')
    log('SV-120 SV-121', '0.03', '0.07')
    log('SV-120', '100', '1e8')
    log('SV-120', '3', '3e6')
    log('SV-120', '1e-8', '1e-2')
    log('SV-120', '10', '1e13')
    # The ends of the range (SV-120).
    log('SV-120', '1', '1.1e6')
    log('SV-120', '1', '1.2e6')
    log('SV-120', '2.0001', '1000', height='120')
    log('SV-120', '1', '2070', height='120')
    # Labels (SV-121).
    log('SV-121', '1e-18', '1e18', '--units=si', height='400')
    log('SV-121', '1', '1e6', '--units=si', height='400')
    log('SV-121', '1e24', '1e30', '--units=si')
    log('SV-121', '1e-30', '1e-24', '--units=si')
    log('SV-120 SV-121', '1e100', '1e106')
    # Options without effect, or with another one (SV-122).
    log('SV-122', '1', '1e6', '--alt-y-grid')
    log('SV-122', '1', '1e6', '--units-exponent', '3', '--no-minor')
    log('SV-122', '1', '1e6', '--y-grid', '2:3', '--base', '1024',
        '--units=si')
    log('SV-122', '1', '1e6', '--left-axis-format', '%.1lf')
    log('SV-122', '1', '1e6', '--y-grid', 'none')
    # The right axis (SV-123).
    log('SV-123', '1', '1e6', '--right-axis', '2:0')
    log('SV-123', '1', '1e6', '--right-axis', '-1:5')
    log('SV-123', '1', '1e6', '--right-axis', '1000:0', '--units=si')
    log('SV-123', '1', '1e6', '--right-axis', '1:-1', '--units=si')
    log('SV-123', '1', '1e6', '--right-axis', '0.9999:0', '--units=si')
    log('SV-123', '1', '1e6', '--right-axis', '-2.5:0', '--units=si')
    log('SV-123', '1', '1e6', '--right-axis', '1e30:0', '--units=si')
    log('SV-123', '1', '1e6', '--right-axis', '1:0',
        '--right-axis-format', '%.2lf')
    log('SV-123', '1', '1e6', '--right-axis', '1000:0',
        '--right-axis-formatter', 'duration', '--right-axis-range', '0:10')
    # Autoscaled (graph.md GR-72) and an unsettled extreme range.
    svg('log', 'SV-119 SV-120', line, '--logarithmic', lim=False)
    log('SV-120', '1', '1e60', height='600')


def log_data_cases() -> None:
    """Data under --logarithmic (SV-124)."""
    def log(low: str, high: str, *args: str) -> None:
        svg('logd', 'SV-124', '--logarithmic', '-l', low, '-u', high, '-r',
            *args, lim=False)

    log('1', '250', 'LINE1:y#ff0000', 'AREA:y#00ff0080')
    log('3', '25', 'LINE1:x#ff0000', 'AREA:x#00ff0080')
    log('3', '25', 'CDEF:z=x,5,GT,x,0,IF', 'LINE1:z#ff0000')
    log('1', '250', 'AREA:y#00ff00', 'AREA:x#0000ff::STACK',
        'LINE1:x#ff0000::STACK', 'HRULE:0#ff00ff', 'HRULE:0.5#00ffff',
        'HRULE:5#888888')
    log('3', '10', 'LINE1:x#ff0000', 'AREA:x#00ff0080', '--slope-mode')
    svg('logd', 'SV-124 SV-125', '--logarithmic', '-l', '1', '-u', '25',
        '-r', 'AREA:x#ff0000#0000ff:grad', '--slope-mode', lim=False)


def gradient_cases() -> None:
    """Gradient areas over the AREA outline (SV-125)."""
    def grad(*args: str) -> None:
        svg('grad', 'SV-125', *args, lim=False)

    mixed = ['-l', '-200', '-u', '200', '-r']
    grad(*mixed, 'AREA:y#ff0000#0000ff:grad')
    grad(*mixed, 'AREA:y#ff0000#0000ff:grad', '--slope-mode')
    grad(*mixed, 'AREA:y#ff000080#0000ff:grad:gradheight=0', '--slope-mode')
    grad(*mixed, 'AREA:y#ff0000#0000ff40:grad:gradheight=-20')
    grad('-l', '0', '-u', '25', '-r', 'CDEF:d=25,x,-',
         'AREA:d#ff0000#0000ff:grad', '--slope-mode')
    grad('-l', '0', '-u', '25', '-r', 'AREA:x#ff0000#0000ff:grad:gradheight=0',
         '--slope-mode')
    grad('-l', '0', '-u', '50', '-r', 'AREA:x#00ff00:a',
         'AREA:x#ff0000#0000ff:grad:STACK')
    grad('-l', '0', '-u', '50', '-r', 'AREA:x#00ff00:a',
         'AREA:x#ff0000#0000ff:grad:STACK', '--slope-mode')
    grad(*mixed, 'AREA:x#00ff00', 'AREA:y#ff0000#0000ff:grad:STACK',
         '--slope-mode')
    grad('-l', '50', '-u', '300', '-r', 'AREA:y#ff0000#0000ff:grad')
    grad('-l', '50', '-u', '300', '-r', 'AREA:y#ff0000#0000ff:grad',
         '--slope-mode')
    grad('-l', '-300', '-u', '-50', '-r', 'AREA:y#ff0000#0000ff:grad',
         '--slope-mode')
    grad(*mixed, 'CDEF:c=y,20,/,FLOOR,20,*', 'AREA:c#ff0000#0000ff:grad',
         '--slope-mode')
    grad('-l', '0', '-u', '10', '-r', 'AREA:x#ff0000#0000ff:grad',
         '--slope-mode')


def log_right_prefix_cases() -> None:
    """The SI prefixes of the right labels of a logarithmic grid (SV-123),
    which stop at `a` and `E` while the left ones go on to `y` and `Y`."""
    def log(low: str, high: str, height: str, scale: str) -> None:
        svg('log', 'SV-121 SV-123', 'LINE1:x#ff0000', '--logarithmic', '-l',
            low, '-u', high, '-r', '--right-axis', scale, '--units=si',
            lim=False, size=['-w', '120', '-h', height])

    log('1e-24', '1e-15', '250', '1:0')
    log('1e18', '1e26', '250', '1:0')
    log('1e-20', '1e-3', '500', '-1:0')


def clip_group_cases() -> None:
    """Consecutive clipped elements with the same clip rectangle share one
    clip group (SV-13), gradient quads included (SV-125)."""
    def clip(rules: str, *args: str) -> None:
        svg('clip', rules, '-l', '0', '-u', '40', '-r', *args, lim=False)

    clip('SV-13', 'LINE1:y#ff0000', 'LINE1:y#0000ff')
    # A line wholly inside the clip rectangle ends the group.
    clip('SV-13', 'LINE1:y#ff0000', 'LINE1:x#00ff00', 'LINE1:y#0000ff')
    # Elements left out (wholly outside, alpha 0, no color, no data) and
    # rules, drawn later, do not.
    clip('SV-13', 'LINE1:y#ff0000', 'CDEF:h=x,100,+', 'LINE3:h#00ff00',
         'LINE1:y#ff000000', 'LINE1:x', 'CDEF:u=x,UNKN,+', 'LINE1:u#00ff00',
         'HRULE:30#0000ff', 'LINE1:y#0000ff', 'LINE1:x#00ff00',
         'LINE1:y#000000')
    clip('SV-13 SV-125', 'AREA:y#00ff00', 'AREA:x#0000ff#ff0000::STACK')
    clip('SV-13 SV-125', 'LINE2:y#ff0000', 'AREA:x#00ff00#0000ff',
         'AREA:x#0000ff#ff0000::STACK', 'LINE1:y#000000')
    clip('SV-13 SV-118', '-v', 'abc', '--vertical-label-angle', 'nan',
         'LINE1:y#ff0000', 'LINE1:y#0000ff')
    # The same rectangle after another one gets a new group.
    svg('clip', 'SV-13', '-l', '0', '-u', '15', '-r', 'LINE1:x#0000ff',
        'AREA:x#00ff00', 'LINE1:x#ff0000', lim=False)
    # The ink box comes from the points rounded to 1/256 px (SV-12): the
    # line at y 50.4999 is written at 50.5, and its box starts at 50.
    svg('clip', 'SV-12 SV-13', '-l', '0', '-u', '60', '-r',
        'CDEF:c=x,UN,24.5001,24.5001,IF', 'LINE1:c#ff0000', lim=False)


def font_selection_cases() -> None:
    """Which face a font specification selects (SV-127 to SV-134). The
    outlines are masked (SV-60), so each case checks the face through its
    advances, font numbers and the layout."""
    def font(rules: str, *args: str, legend: str = 'legend',
             env: dict | None = None) -> None:
        svg('font', rules, f'LINE1:x#ff0000:{legend}', *args, env=env)

    font('SV-127 SV-129', '--font', 'DEFAULT:0:Serif')
    font('SV-130', '--font', 'DEFAULT:0:NoSuchFont,Serif')
    font('SV-130', '--font', 'DEFAULT:0:Times,Monospace')
    font('SV-130', '--font', 'DEFAULT:0:Courier,Times')
    font('SV-128', '--font', 'DEFAULT:0:Bold')
    font('SV-131', '--font', 'LEGEND:0:Sans Bold Italic')
    font('SV-128', '--font', 'LEGEND:0:Serif 30')
    font('SV-127', '--font', 'WATERMARK:0:Serif', '--watermark', 'wm')
    font('SV-128', '--font', 'DEFAULT:0:Arial Black')
    font('SV-128 GR-114', env={'RRD_DEFAULT_FONT': ''})
    font('SV-133', '--pango-markup',
         legend='<span font="Serif Bold 12">x</span>')
    font('SV-133', '--pango-markup', '--font', 'LEGEND:0:Serif',
         legend='<tt>x</tt>')
    font('SV-133', '--pango-markup', legend='<big>x</big><sub>x</sub>')
    # Beyond the proposed list: matching, order, precedence and every
    # text in a proportional face.
    font('SV-129 SV-132', '--font', 'DEFAULT:0:dejavusansmono')
    font('SV-127', '--font', 'LEGEND:0:Serif', '--font', 'DEFAULT:0:Sans')
    font('SV-127', '--font', 'LEGEND:12:Serif', '--font', 'LEGEND:0:')
    font('SV-127 GR-114', '--font', 'LEGEND:0:',
         env={'RRD_DEFAULT_FONT': 'Sans Bold'})
    font('SV-127 GR-114', '--font', 'LEGEND:0:Monospace',
         env={'RRD_DEFAULT_FONT': 'Serif'})
    font('SV-128', '--font', 'LEGEND:0:Serif:Bold')
    font('SV-131', '--font', 'LEGEND:0:Monospace Italic')
    font('SV-134', '--font', 'LEGEND:0:Sans', legend='AVATo')
    font('SV-127 SV-134', '--font', 'DEFAULT:0:Sans', '-t', 'Title',
         '-v', 'vlabel', '--right-axis', '2:0', '--right-axis-label',
         'right', '--watermark', 'mark')
    font('SV-134', '--font', 'AXIS:0:Sans')


# ------------------------------------------------------- normalization

GLYPH = re.compile(r'(<g id="glyph-\d+-\d+">)\n.*?</g>\n', re.DOTALL)
MASK = re.compile(r'<image id="(source-\d+)" x="0" y="0" width="0" '
                  r'height="0"/>\n<mask id="(mask-\d+)">\n'
                  r'<use xlink:href="#\1"/>\n</mask>\n')
SOURCE = re.compile(r'source-(\d+)')
BLOB = re.compile(rb'BLOB_SIZE:(\d+)\n')
SVG_END = b'</svg>\n'


def first_column_tick_cases() -> None:
    """Ticks from the first graph column on, with a line over them and
    under --zoom."""
    svg('tick', 'SV-35 SV-13', 'TICK:x#00ff0080:1.2', 'TICK:y#00f:-0.5',
        'LINE3:x#00f')
    svg('tick', 'SV-35 SV-14', 'TICK:x#0000ff80:0.3', '--zoom', '1.5')


def infinite_value_cases() -> None:
    """INF and NEGINF data values lie on the top and bottom edges (SV-135)."""
    high = 'CDEF:i=x,10,GT,INF,x,IF'
    low = 'CDEF:n=x,10,GT,NEGINF,x,IF'

    def inf(*args: str, lim: bool = True) -> None:
        svg('inf', 'SV-135', *args, lim=lim)

    inf(high, low, 'LINE1:i#ff0000', 'LINE2:n#0000ff')
    inf(high, low, 'AREA:i#ff0000', 'AREA:n#0000ff')
    inf('CDEF:c=x,POP,INF', 'AREA:c#ff0000')
    inf('CDEF:t=x,10,GT,INF,UNKN,IF', 'CDEF:u=x,5,LT,NEGINF,UNKN,IF',
        'TICK:t#ff0000:0.5', 'TICK:u#0000ff:-0.3')
    inf(high, low, 'AREA:x#00ff00', 'STACK:n#ff0000', 'LINE1:x#000000',
        'STACK:i#0000ff')
    inf(high, 'CDEF:m=x,POP,NEGINF', 'AREA:i#00ff00', 'STACK:m#ff0000',
        'AREA:i#0000ff40', 'STACK:x#ff00ff')
    inf(high, low, 'AREA:i#ff000080#0000ff40', 'LINE1:n#000000',
        '--slope-mode', lim=False)
    svg('inf', 'SV-135 SV-124', '--logarithmic', '-l', '1', '-u', '100',
        '-r', high, low, 'AREA:i#ff0000', 'LINE1:n#0000ff', lim=False)


def markup_layout_cases() -> None:
    """Sizes, scripts, rises and colours of marked-up legend text (SV-136)."""
    def markup(legend: str, *args: str) -> None:
        svg('markup', 'SV-136 SV-133', f'LINE1:x#ff0000:{legend}',
            '--pango-markup', *args)

    markup('x<sub>y<sub>z</sub></sub>')
    markup('x<sup>y</sup><sub>z</sub>')
    markup('<big>x<sub>y</sub></big> <small>s</small>')
    markup('<b>y</b>  <sup>x</sup>')
    markup('<b>x</b>  <i>y</i>')
    markup('<span rise="5461">x</span><span rise="-341">y</span>')
    markup('<sub><span rise="2048">x</span></sub>'
           '<span foreground="#0000ff">b</span><span size="20000">c</span>')
    markup('a\t<b>b</b>\tc')
    markup('plain', 'COMMENT:<sup>x</sup>y', 'COMMENT:<sub>x</sub>\\l',
           'COMMENT:<small><span rise="5461">x</span></small>')
    markup('<sup>x</sup><sub><sub>y</sub></sub>', '--font', 'LEGEND:10')
    # The title, the watermark and the turned labels are marked up too.
    markup('plain', '-t', '<b>a</b>  <sup>b</sup><span size="20000">c</span>')
    markup('plain', '--watermark', 'x<sup>y</sup> <i>z</i>')
    markup('plain', '-v', 'a <i>b</i>  <sup>c</sup>',
           '--right-axis', '1:0', '--right-axis-label',
           '<big>x</big><span rise="4096">y</span>')
    markup('plain', '-t', '<sub>x</sub>y', '-v', '<small>s</small>t',
           '--vertical-label-angle', '270')

    # Lines under and through runs, colour names and opacity.
    def marked(legend: str, *args: str) -> None:
        svg('markup', 'SV-137 SV-133', f'LINE1:x#ff0000:{legend}',
            '--pango-markup', *args)

    marked('a<u>b</u>c<u>d<span foreground="#00f">e</span></u>f')
    marked('<span underline="double">a</span>'
           '<span underline="single" underline_color="#f00">b</span>c')
    marked('a<span foreground="red">b</span><span color="Light Blue">c</span>'
           '<span fgcolor="grey50">d</span><span foreground="#0f08">e</span>'
           '<span alpha="50%">f</span>', '--color', 'FONT#00000080')
    marked('a<s>b</s>c<span strikethrough="true" '
           'strikethrough_color="#00f">d</span>')
    marked('plain', '-t', '<u>ab</u>c', '-v',
           '<span underline="double">a</span>b')
    marked('<u>a\tb</u><sub><u>c</u></sub><big><u>d</u></big>')


def normalize_svg(text: str) -> str:
    """SV-60 to SV-62: glyph outlines, the empty masks some hosts write for
    blank glyphs, and `source-N` numbers."""
    text = GLYPH.sub(lambda m: m.group(1) + '{outline}</g>\n', text)

    def unused_mask(match: re.Match) -> str:
        return '' if f'url(#{match.group(2)})' not in text else match.group(0)

    text = MASK.sub(unused_mask, text)
    order: dict[str, int] = {}

    def source(match: re.Match) -> str:
        return f'source-{order.setdefault(match.group(1), len(order))}'

    return SOURCE.sub(source, text)


def pdf_objects(data: bytes) -> bytes:
    """The file with every Flate stream decompressed in place."""
    parts = []
    position = 0
    for match in re.finditer(rb'(?<!end)stream\r?\n', data):
        if match.start() < position:
            continue
        end = data.find(b'endstream', match.end())
        if end < 0:
            break
        parts.append(data[position:match.end()])
        try:
            parts.append(zlib.decompress(data[match.end():end]))
        except zlib.error:
            parts.append(b'<binary>')
        position = end
    parts.append(data[position:])
    return b''.join(parts)


def summarize_pdf(data: bytes) -> str:
    """SV-90: the structure of a PDF, without dates, subset tags or
    stream bytes."""
    text = pdf_objects(data)
    head = data.split(b'\n', 1)[0].decode('latin-1')

    def found(pattern: bytes) -> list[str]:
        return sorted({re.sub(r'^[A-Z]{6}\+', 'XXXXXX+', m.decode('latin-1'))
                       for m in re.findall(pattern, text)})

    return '\n'.join([
        '<PDF>', head,
        'pages: ' + ' '.join(found(rb'/Count (\d+)')),
        'mediabox: ' + ' '.join(found(rb'/MediaBox \[ ([^\]]*) \]')),
        'fonts: ' + ' '.join(found(rb'/BaseFont /([^\s/>]+)')),
        'subtypes: ' + ' '.join(found(rb'/Subtype /(\w+)')),
        'font files: ' + ' '.join(found(rb'/(FontFile\d?) ')),
        'text objects: ' + str(len(re.findall(rb'\nBT\n', text))),
        'transparency groups: ' + str(text.count(b'/S /Transparency')),
        'shadings: ' + str(len(re.findall(rb'/ShadingType \d', text))),
        '</PDF>'])


def summarize_eps(data: bytes) -> str:
    """SV-92: the DSC comments of the PostScript header and the font types,
    without the creation date and the Cairo version."""
    text = data.decode('latin-1')
    keep = []
    for line in text.split('\n'):
        if line.startswith('%%CreationDate'):
            continue
        if line.startswith(('%%', '%!', '/FontType')):
            line = re.sub(r'cairo [0-9.]+', 'cairo {version}', line)
            keep.append(re.sub(r'[A-Z]{6}\+', 'XXXXXX+', line))
    keep.append('shfill: ' + str(text.count(' shfill')))
    return '\n'.join(['<EPS>'] + keep + ['</EPS>'])


def check_blob_sizes(data: bytes) -> None:
    """SV-63: every `BLOB_SIZE:<n>` counts the bytes of the document that
    follows it, up to and including its closing `</svg>` line."""
    for match in BLOB.finditer(data):
        end = data.find(SVG_END, match.end())
        length = end + len(SVG_END) - match.end() if end >= 0 else -1
        if int(match.group(1)) != length:
            raise ValueError(f'BLOB_SIZE:{match.group(1).decode()} but the '
                             f'document has {length} bytes')


def normalize_bytes(data: bytes, cwd: Path) -> str:
    if data.startswith(b'%PDF'):
        return summarize_pdf(data)
    if data.startswith(b'%!PS'):
        return summarize_eps(data)
    check_blob_sizes(data)
    text = data.decode('latin-1')
    if '<svg' in text:
        text = normalize_svg(text)
    text = re.sub(r'BLOB_SIZE:\d+', 'BLOB_SIZE:*', text)
    for path in sorted({str(cwd), os.path.realpath(cwd)}, key=len,
                       reverse=True):
        text = text.replace(path, '{CWD}')
    return text


def inspect(path: Path, cwd: Path) -> str:
    if path.is_dir():
        return '<dir>'
    if not path.exists():
        return '<missing>'
    data = path.read_bytes()
    if data.startswith(b'\x89PNG'):
        return f'<PNG {int.from_bytes(data[16:20], "big")}x' \
               f'{int.from_bytes(data[20:24], "big")}>'
    return normalize_bytes(data, cwd)


def run_case(binary: str, fixture: Path, entry: dict,
             raw: Path | None = None) -> list[dict]:
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp) / 'w'
        shutil.copytree(fixture, work, symlinks=True)
        env = base_env()
        env.update(entry.get('env', {}))
        results = []
        for index, step in enumerate(entry['steps']):
            proc = subprocess.run(
                [binary] + step['args'], cwd=work, env=env,
                capture_output=True, timeout=300, stdin=subprocess.DEVNULL,
                check=False)
            if raw is not None:
                stem = f'{entry["id"]}.{index}'
                (raw / f'{stem}.stdout').write_bytes(proc.stdout)
                (raw / f'{stem}.stderr').write_bytes(proc.stderr)
                (raw / f'{stem}.status').write_text(f'{proc.returncode}\n')
                for name in step.get('inspect', []):
                    if (work / name).is_file():
                        shutil.copy(work / name,
                                    raw / f'{entry["id"]}.{index}.{name}')
            result = {'status': proc.returncode,
                      'stdout': normalize_bytes(proc.stdout, work),
                      'stderr': normalize_bytes(proc.stderr, work)}
            if 'inspect' in step:
                result['files'] = {name: inspect(work / name, work)
                                   for name in step['inspect']}
            results.append(result)
            if proc.returncode < 0:
                break
        return results


# ---------------------------------------------------------------- table


def render(table: dict) -> str:
    def items(values: list) -> str:
        return ',\n'.join(json.dumps(value, ensure_ascii=False)
                          for value in values)
    return ('{\n'
            f'"comment": {json.dumps(table["comment"])},\n'
            f'"oracle": {json.dumps(table["oracle"])},\n'
            f'"dirs": {json.dumps(table["dirs"])},\n'
            f'"files": {json.dumps(table["files"], ensure_ascii=False)},\n'
            f'"fixture": [\n{items(table["fixture"])}\n],\n'
            f'"vectors": [\n{items(table["vectors"])}\n]\n'
            '}\n')


def ordered(entry: dict) -> dict:
    keys = ['id', 'group', 'rules', 'env', 'steps', 'tags', 'expect',
            'expect_platform']
    return {key: entry[key] for key in keys if key in entry}


def write(binary: str, key: str) -> int:
    files = build_seed(binary)
    with tempfile.TemporaryDirectory() as tmp:
        fixture = Path(tmp) / 'fixture'
        fixture.mkdir()
        setup(binary, fixture, files)
        vectors = []
        for entry in cases():
            entry['expect'] = run_case(binary, fixture, entry)
            if run_case(binary, fixture, entry) != entry['expect']:
                entry['tags'].append('unstable')
            vectors.append(ordered(entry))
    version = subprocess.run([binary, '--version'], capture_output=True,
                             text=True, check=True).stdout.split('\n', 1)[0]
    table = {
        'comment': 'Generated by scripts/graph-svg-vectors.py; see '
                   'docs/compatibility/graph-svg.md. Do not edit.',
        'oracle': f'{version.strip()} ({key})',
        'dirs': DIRS, 'files': files, 'fixture': FIXTURE,
        'vectors': vectors}
    TABLE.write_text(render(table), encoding='utf-8')
    print(f'{len(vectors)} vectors written to {TABLE}')
    return 0


def record_platform(binary: str, key: str, out: str) -> int:
    table = json.loads(TABLE.read_text(encoding='utf-8'))
    results = {}
    with tempfile.TemporaryDirectory() as tmp:
        fixture = Path(tmp) / 'fixture'
        fixture.mkdir()
        setup(binary, fixture, table['files'])
        for entry in table['vectors']:
            got = run_case(binary, fixture, entry)
            if got != entry['expect']:
                results[entry['id']] = got
    Path(out).write_text(json.dumps(results, indent=1, sort_keys=True,
                                    ensure_ascii=False) + '\n',
                         encoding='utf-8')
    print(f'{key}: {len(results)} of {len(table["vectors"])} differ')
    return 0


def merge_platform(key: str, source: str) -> int:
    table = json.loads(TABLE.read_text(encoding='utf-8'))
    results = json.loads(Path(source).read_text(encoding='utf-8'))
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


def raw(binary: str, out: str) -> int:
    target = Path(out)
    target.mkdir(parents=True, exist_ok=True)
    files = build_seed(binary)
    with tempfile.TemporaryDirectory() as tmp:
        fixture = Path(tmp) / 'fixture'
        fixture.mkdir()
        setup(binary, fixture, files)
        for entry in cases():
            run_case(binary, fixture, entry, raw=target)
            (target / f'{entry["id"]}.args').write_text(
                json.dumps(entry['steps']) + '\n', encoding='utf-8')
    print(f'{len(CASES)} cases written to {target}')
    return 0


# The positional arguments each mode takes.
MODES = {'write': ['KEY'], 'record-platform': ['KEY', 'OUT'],
         'merge-platform': ['KEY', 'FILE'], 'raw': ['DIR']}


def main() -> int:
    # __doc__ is None under -OO.
    summary = (__doc__ or '').partition('\n')[0]
    parser = argparse.ArgumentParser(description=summary)
    parser.add_argument('mode', choices=list(MODES))
    parser.add_argument('args', nargs='*')
    parser.add_argument('--rrdtool', default='rrdtool')
    options = parser.parse_args()
    expected = MODES[options.mode]
    if len(options.args) != len(expected):
        parser.error(f'usage: {options.mode} {" ".join(expected)}')
    if options.mode == 'write':
        return write(options.rrdtool, *options.args)
    if options.mode == 'record-platform':
        return record_platform(options.rrdtool, *options.args)
    if options.mode == 'merge-platform':
        return merge_platform(*options.args)
    return raw(options.rrdtool, *options.args)


if __name__ == '__main__':
    sys.exit(main())
