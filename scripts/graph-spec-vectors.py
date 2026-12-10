#!/usr/bin/env python3
"""Capture graph and xport vectors from a reference rrdtool.

Usage:
  scripts/graph-spec-vectors.py [--rrdtool PATH] [--out FILE]
  scripts/graph-spec-vectors.py --only GROUP          # print one group
  scripts/graph-spec-vectors.py --check PATH          # diff PATH vs FILE
  scripts/graph-spec-vectors.py --rrdtool PATH --record-platform KEY \
      --platform-out F
  scripts/graph-spec-vectors.py --merge-platform KEY F

The cases are listed here; the output file is the frozen table that
crates/rondi-cli/tests/graph_spec_vectors.rs replays and that
docs/compatibility/graph.md describes.

Every vector runs in a fresh copy of a fixture directory built by running
`restore` on XML dumps captured from the reference at generation time, so
both programs read identical data. A vector is a list of steps; each step
names its arguments and, optionally, files to inspect after it ran. The
environment is TZ=UTC, LC_ALL=C and no RRDCACHED_ADDRESS unless the vector
sets `env`. Each case runs twice; one whose two runs differ is tagged
`unstable` and is not compared frozen.

Image bytes depend on the font stack and the renderer (RD-016 in
docs/compatibility/graph.md), so they are never stored. Normalization (see
`normalize_bytes`): a PNG image in standard output or in an inspected file
becomes `<PNG WxH>` with the width and height of its IHDR chunk; an SVG,
PDF or EPS image becomes `<SVG>`, `<PDF>` or `<EPS>`; the size after
`image = BLOB_SIZE:` becomes `*`; the work directory becomes `{CWD}`; the
build stamp after `Compiled ` is dropped.

The table is captured on macOS arm64 (/opt/homebrew/bin/rrdtool 1.11.0).
Results that differ on Linux are recorded per vector under
expect_platform.<KEY> (KEY linux-x86_64 or linux-aarch64) with
--record-platform in a container that has the pinned oracle, then
--merge-platform. Regenerate only with RRDtool 1.11.0 and review the diff.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import random
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

PNG_MAGIC = b'\x89PNG\r\n\x1a\n'
BLOB = re.compile(r'BLOB_SIZE:\d+')
MMAP = re.compile(r"(mmaping file '[^\n]*?': )[^\n]*")

# ------------------------------------------------------------ fixture


def updates(start: int, step: int, count: int, value) -> list[str]:
    return [f'{start + step * (i + 1)}:{value(i + 1)}' for i in range(count)]


def wave(i: int) -> str:
    x = 50 + 40 * math.sin(i / 20)
    y = 1000 * i
    return f'{x:.2f}:{y}'


# Commands run with the reference to produce the XML the fixture restores.
SEED = {
    'f.xml': [
        ['create', 'f.rrd', '--start', '1000000000', '--step', '60',
         'DS:x:GAUGE:120:U:U', 'DS:y:GAUGE:120:U:U',
         'RRA:AVERAGE:0.5:1:30', 'RRA:MAX:0.5:1:30', 'RRA:MIN:0.5:1:30',
         'RRA:LAST:0.5:1:30'],
        ['update', 'f.rrd'] + updates(
            1000000000, 60, 20,
            lambda i: f'{i}:{(-1) ** i * 10 * i}' if i != 8 else 'U:U'),
    ],
    'd.xml': [
        ['create', 'd.rrd', '--start', '1000000000', '--step', '300',
         'DS:x:GAUGE:600:U:U', 'DS:y:GAUGE:600:U:U',
         'RRA:AVERAGE:0.5:1:600', 'RRA:AVERAGE:0.5:6:200',
         'RRA:MAX:0.5:6:200', 'RRA:MIN:0.5:6:200'],
        ['update', 'd.rrd'] + updates(1000000000, 300, 576, wave),
    ],
    'e.xml': [
        ['create', 'e.rrd', '--start', '1000000000', '--step', '60',
         'DS:x:GAUGE:120:U:U', 'RRA:AVERAGE:0.5:1:30'],
    ],
}

FIXTURE = [
    ['restore', 'f.xml', 'f.rrd'],
    ['restore', 'd.xml', 'd.rrd'],
    ['restore', 'e.xml', 'e.rrd'],
]
DIRS = ['sub']
FILE_TIME = 1000000000
TEXT_FILES = {'notes.txt': 'not an rrd\n'}


def build_seed(binary: str) -> dict[str, str]:
    files: dict[str, str] = {}
    with tempfile.TemporaryDirectory() as tmp:
        env = dict(os.environ, TZ='UTC', LC_ALL='C')
        env.pop('RRDCACHED_ADDRESS', None)
        for name, commands in SEED.items():
            for command in commands:
                subprocess.run([binary] + command, cwd=tmp, env=env,
                               check=True)
            rrd = commands[0][1]
            files[name] = subprocess.run(
                [binary, 'dump', rrd], cwd=tmp, env=env, check=True,
                capture_output=True, text=True).stdout
    files.update(TEXT_FILES)
    return files


def setup(binary: str, fixture: Path, files: dict[str, str]) -> None:
    for name in DIRS:
        (fixture / name).mkdir(parents=True, exist_ok=True)
    for name, text in files.items():
        with open(fixture / name, 'w', encoding='utf-8') as handle:
            handle.write(text)
        # --lazy compares the output file's time with the data, so files a
        # case may overwrite get a fixed, old modification time.
        os.utime(fixture / name, (FILE_TIME, FILE_TIME))
    env = dict(os.environ, TZ='UTC', LC_ALL='C')
    env.pop('RRDCACHED_ADDRESS', None)
    for command in FIXTURE:
        subprocess.run([binary] + command, cwd=fixture, env=env, check=True)


# --------------------------------------------------------------- cases

CASES: list[dict] = []

# f.rrd: step 60, rows 1000000060..1000001200 (x = 1..20, y = +-10i, row
# 8 unknown). d.rrd: step 300, two days of a sine wave from 1000000000.
T0, T1 = '1000000000', '1000001200'
RANGE = ['--start', T0, '--end', T1]
DRANGE = ['--start', '1000000000', '--end', '1000172800']
DEFX = 'DEF:x=f.rrd:x:AVERAGE'
DEFY = 'DEF:y=f.rrd:y:AVERAGE'
G = ['graph', '/dev/null'] + RANGE + [DEFX]
GV = ['graphv', '/dev/null'] + RANGE + [DEFX]
DV = ['graphv', '/dev/null'] + DRANGE + ['DEF:a=d.rrd:x:AVERAGE',
                                         'DEF:b=d.rrd:y:AVERAGE']
LINE = 'LINE1:x#ff0000'


def case(group: str, *steps: list[str] | dict,
         env: dict[str, str] | None = None,
         tags: list[str] | None = None) -> None:
    norm = []
    for step in steps:
        norm.append(step if isinstance(step, dict) else {'args': list(step)})
    entry = {'group': group, 'steps': norm, 'tags': list(tags or [])}
    if env:
        entry['env'] = env
    CASES.append(entry)


def run(group: str, *args: str, env: dict[str, str] | None = None,
        tags: list[str] | None = None) -> None:
    case(group, list(args), env=env, tags=tags)


def written(group: str, args: list[str], *paths: str,
            tags: list[str] | None = None) -> None:
    case(group, {'args': args, 'inspect': list(paths)}, tags=tags)


# Every long option of graph with a value it accepts; `None` marks a flag.
GRAPH_OPTIONS: list[tuple[str, str, str | None]] = [
    ('s', 'start', T0), ('e', 'end', T1), ('S', 'step', '120'),
    ('t', 'title', 'A title'), ('v', 'vertical-label', 'bytes'),
    ('', 'vertical-label-angle', '270'), ('w', 'width', '300'),
    ('h', 'height', '150'), ('j', 'only-graph', None),
    ('D', 'full-size-mode', None), ('u', 'upper-limit', '100'),
    ('l', 'lower-limit', '-5'), ('r', 'rigid', None),
    ('', 'allow-shrink', None), ('A', 'alt-autoscale', None),
    ('J', 'alt-autoscale-min', None), ('M', 'alt-autoscale-max', None),
    ('N', 'no-gridfit', None),
    ('x', 'x-grid', 'MINUTE:1:MINUTE:5:MINUTE:5:0:%H:%M'),
    ('', 'week-fmt', 'W%V'), ('y', 'y-grid', '5:2'),
    ('', 'left-axis-formatter', 'numeric'),
    ('', 'left-axis-format', '%.1lf'), ('Y', 'alt-y-grid', None),
    ('o', 'logarithmic', None), ('X', 'units-exponent', '3'),
    ('L', 'units-length', '8'), ('', 'units', 'si'),
    ('', 'right-axis', '2:5'), ('', 'right-axis-label', 'right'),
    ('', 'right-axis-label-angle', '90'),
    ('', 'right-axis-range', '0:100'),
    ('', 'right-axis-formatter', 'numeric'),
    ('', 'right-axis-format', '%.2lf'), ('g', 'no-legend', None),
    ('F', 'force-rules-legend', None),
    ('', 'legend-position', 'east'), ('', 'legend-direction', 'bottomup'),
    ('z', 'lazy', None), ('f', 'imginfo', '%s %lu %lu'),
    ('c', 'color', 'BACK#102030'), ('', 'grid-dash', '1:3'),
    ('', 'border', '0'), ('', 'dynamic-labels', None),
    ('m', 'zoom', '2'), ('n', 'font', 'DEFAULT:9:'),
    ('R', 'font-render-mode', 'light'),
    ('B', 'font-smoothing-threshold', '5'), ('P', 'pango-markup', None),
    ('G', 'graph-render-mode', 'mono'), ('E', 'slope-mode', None),
    ('a', 'imgformat', 'PNG'), ('i', 'interlaced', None),
    ('T', 'tabwidth', '20'), ('b', 'base', '1024'),
    ('W', 'watermark', 'mark'),
    ('Z', 'use-nan-for-all-missing-data', None),
    ('', 'add-jsontime', None), ('', 'utc', None),
    ('', 'disable-rrdtool-tag', None), ('', 'alt-y-mrtg', None),
    ('', 'no-minor', None),
]


def option_cases() -> None:
    for short, name, value in GRAPH_OPTIONS:
        if value is None:
            run('opt', 'graph', '/dev/null', f'--{name}', *RANGE, DEFX, LINE)
            if short:
                run('opt', 'graph', '/dev/null', f'-{short}', *RANGE, DEFX,
                    LINE)
            run('opt', 'graph', '/dev/null', f'--{name}=x', *RANGE, DEFX,
                LINE)
            continue
        if name in ('start', 'end'):
            run('opt', 'graph', '/dev/null', *RANGE, f'--{name}={value}',
                DEFX, LINE)
            run('opt', 'graph', '/dev/null', *RANGE, f'-{short}{value}',
                DEFX, LINE)
            continue
        run('opt', 'graph', '/dev/null', *RANGE, f'--{name}', value, DEFX,
            LINE)
        run('opt', 'graph', '/dev/null', *RANGE, f'--{name}={value}', DEFX,
            LINE)
        if short:
            run('opt', 'graph', '/dev/null', *RANGE, f'-{short}', value,
                DEFX, LINE)
            run('opt', 'graph', '/dev/null', *RANGE, f'-{short}{value}',
                DEFX, LINE)
        # A value-taking option given last has no argument.
        run('opt', 'graph', '/dev/null', *RANGE, DEFX, LINE, f'--{name}')
        if short:
            run('opt', 'graph', '/dev/null', *RANGE, DEFX, LINE, f'-{short}')

    # Grammar: clusters, abbreviations, order, separators, repeats.
    for args in [
            ['-gjE'], ['-gw', '300'], ['-gw300'], ['-jgD'], ['-g', '-j'],
            ['-wh', '300'], ['-w', '300', '-w', '200'],
            ['--wid', '300'], ['--wi', '300'], ['--w', '300'],
            ['--al'], ['--alt'], ['--alt-a'], ['--alt-autoscale-m'],
            ['--right-axis-l', 'x'], ['--no'], ['--no-l'], ['--u', '5'],
            ['--units-e', '3'], ['--force'], ['--lo'], ['--log'],
            ['--legend-p', 'east'], ['--WIDTH', '300'], ['--Width', '300'],
            ['-?'], ['-'], ['--bogus'], ['--bogus=1'], ['-K'], ['-k'],
            ['-q'], ['-1'], ['--', 'LINE2:x#00ff00'],
            ['--', '--width', '300'], ['---width', '300'],
            ['--width=', '300'], ['--width='], ['-w', ''],
            ['--no-legend=1'], ['--only-graph=yes'],
            ['-w', '300', '--', '-h', '50'], ['-x'], ['-Hw', '5']]:
        run('grammar', 'graph', '/dev/null', *RANGE, *args, DEFX, LINE)
    # Options after the elements and between them.
    run('grammar', 'graph', '/dev/null', DEFX, LINE, *RANGE, '-w', '300')
    run('grammar', 'graph', '/dev/null', *RANGE, DEFX, '-w', '300', LINE)
    run('grammar', 'graph', *RANGE, '/dev/null', DEFX, LINE)
    run('grammar', 'graph', '-w', '300', '/dev/null', *RANGE, DEFX, LINE)
    run('grammar', 'graph', '--', '/dev/null', *RANGE, DEFX, LINE)
    run('grammar', 'graph', '/dev/null', *RANGE, DEFX, LINE, '--')
    run('grammar', 'graph', '/dev/null', *RANGE, '-w', '300', '/dev/null',
        DEFX, LINE)
    run('grammar', 'graph', '/dev/null', *RANGE, DEFX, LINE, 'extra')
    run('grammar', 'graph', '/dev/null', *RANGE, DEFX, LINE, '')
    run('grammar', 'graph', '/dev/null', *RANGE, DEFX, '', LINE)
    run('grammar', 'graph', '/dev/null', *RANGE)
    run('grammar', 'graph', '/dev/null')
    run('grammar', 'graph')
    run('grammar', 'graph', '--width', '300')
    run('grammar', 'graph', '', *RANGE, DEFX, LINE)
    run('grammar', 'graphv', '/dev/null', *RANGE)
    run('grammar', 'graph', '/dev/null', *RANGE, DEFX)


# Values that a numeric option accepts or refuses.
NUMERIC = {
    'width': ['9', '10', '1e2', '0x20', ' 50', '50abc', '-1', '0', 'abc',
              '', '4294967306', '2.9', '+30', '99999999999999999999'],
    'height': ['9', '10', '1e2', '-1', '0', 'abc', '', '+30'],
    'upper-limit': ['abc', '1e400', '-1e400', 'nan', 'inf', '-inf', '5x',
                    '', '0x10', '1e-300', '-0'],
    'lower-limit': ['abc', '1e400', '-1e400', 'nan', '', '1,5'],
    'base': ['1000', '1024', '999', '0', '-1', 'abc', '1e3', '1024x', ''],
    'units-exponent': ['0', '3', '-18', '18', '21', '-21', '2', '1',
                       'abc', '', '3.5', '-3'],
    'units-length': ['0', '1', '-1', '-100', 'abc', '', '100', '2.5'],
    'zoom': ['0', '-1', 'abc', '0.5', '1e-3', '', '3', 'nan', 'inf'],
    'tabwidth': ['0', '-1', 'abc', '', '1', '100'],
    'border': ['-1', '0', '5', 'abc', '', '1000'],
    'step': ['0', '-1', 'abc', '', '1', '60', '1m', '86400', '1e3'],
    'vertical-label-angle': ['0', '45', '-90', 'abc', '', '360', '1e3'],
    'right-axis-label-angle': ['0', '45', 'abc', ''],
    'font-smoothing-threshold': ['0', '-1', 'abc', ''],
}


def numeric_cases() -> None:
    for name, values in NUMERIC.items():
        for value in values:
            run('num', 'graph', '/dev/null', *RANGE, f'--{name}', value,
                DEFX, LINE)


def value_cases() -> None:
    for value in ['PNG', 'png', 'Png', 'SVG', 'EPS', 'PDF', 'XML', 'xml',
                  'XMLENUM', 'JSON', 'JSONTIME', 'CSV', 'TSV', 'SSV',
                  'BOGUS', '', 'PNGX', 'PN', 'JPEG', 'GIF']:
        run('imgformat', 'graph', '/dev/null', *RANGE, '--imgformat', value,
            DEFX, LINE + ':x')
    for value in ['BACK#102030', 'CANVAS#ffffff', 'SHADEA#000000',
                  'SHADEB#000000', 'GRID#ff0000', 'MGRID#ff0000',
                  'FONT#000000', 'AXIS#000000', 'FRAME#000000',
                  'ARROW#00ff00', 'BACK#10203040', 'BACK#102', 'BACK#1020',
                  'BACK#10203', 'BACK#1020304', 'BACK#102030405',
                  'BACK#gg0000', 'BACK#', 'BACK', 'BACK102030', 'back#102030',
                  'BOGUS#102030', '#102030', '', 'BACK#102030x',
                  'BACK #102030', 'BACK#-10203', 'XBACK#102030', 'BAC#102030',
                  'BACKX#102030']:
        run('color', 'graph', '/dev/null', *RANGE, '--color', value, DEFX,
            LINE)
    for value in ['DEFAULT:10:', 'DEFAULT:10', 'DEFAULT:0:Courier',
                  'TITLE:13:Times', 'AXIS:8:', 'UNIT:8:', 'LEGEND:12:',
                  'WATERMARK:5:', 'BOGUS:10:', 'DEFAULT:abc:', 'DEFAULT',
                  'DEFAULT:', 'DEFAULT:-1:', 'default:10:', ':10:', '',
                  'LEGEND:10:Some Font', 'TITLE:1e1:', 'DEFAULT:10:x:y']:
        run('font', 'graph', '/dev/null', *RANGE, '--font', value, DEFX,
            LINE)
    for name, values in [
            ('font-render-mode', ['normal', 'light', 'mono', 'NORMAL',
                                  'bogus', '']),
            ('graph-render-mode', ['normal', 'mono', 'MONO', 'light',
                                   'bogus', '']),
            ('legend-position', ['north', 'south', 'east', 'west', 'North',
                                 'up', '']),
            ('legend-direction', ['topdown', 'bottomup', 'bottomup2',
                                  'TOPDOWN', 'down', '']),
            ('units', ['si', 'SI', 'Si', 'none', '']),
            ('left-axis-formatter', ['numeric', 'timestamp', 'duration',
                                     'NUMERIC', 'bogus', '']),
            ('right-axis-formatter', ['numeric', 'timestamp', 'duration',
                                      'bogus', '']),
            ('grid-dash', ['1:3', '1:0', '0:1', '0:0', '2.5:1.5', '1',
                           'abc', '', '1:', ':1', '-1:1', '1:3:5']),
            ('right-axis', ['1:0', '2:5', '0:0', '0:5', '-1:0', '1', 'abc',
                            '', '1:abc', '1e3:-1e3', '1:0:9']),
            ('right-axis-range', ['0:100', '0:', ':100', ':', '100:0',
                                  'abc', '', '1', '0:abc', 'nan:1']),
            ('left-axis-format', ['%lf', '%.2lf', '%le', '%lg', '%5.1lf %s',
                                  '%d', '%s', '%lf%lf', 'abc', '',
                                  '%%', '%lf %%', '%10.3le']),
            ('right-axis-format', ['%lf', '%d', 'abc', '']),
            ('y-grid', ['none', '1:2', '5:1', '0:1', '1:0', '-1:1', 'abc',
                        '', '1', '1:2:3', '0.5:2', 'NONE']),
            ('x-grid', ['none', 'NONE',
                        'MINUTE:1:MINUTE:5:MINUTE:5:0:%H:%M',
                        'SECOND:30:MINUTE:1:MINUTE:2:0:%M',
                        'HOUR:1:DAY:1:DAY:1:86400:%a',
                        'WEEK:1:MONTH:1:MONTH:1:2592000:%b',
                        'YEAR:1:YEAR:1:YEAR:1:0:%Y',
                        'minute:1:MINUTE:5:MINUTE:5:0:%H',
                        'MINUTE:0:MINUTE:5:MINUTE:5:0:%H',
                        'MINUTE:-1:MINUTE:5:MINUTE:5:0:%H',
                        'MINUTE:1:MINUTE:5:MINUTE:5:0',
                        'MINUTE:1:MINUTE:5:MINUTE:5',
                        'MINUTE:1:MINUTE:5', 'FOO:1:MINUTE:5:MINUTE:5:0:%H',
                        'MINUTE:x:MINUTE:5:MINUTE:5:0:%H',
                        'MINUTE:1:MINUTE:5:MINUTE:5:x:%H',
                        'MINUTE:1:MINUTE:5:MINUTE:5:0:', 'abc', '',
                        'MINUTE:1:MINUTE:5:MINUTE:5:0:' + 'x' * 120]),
            ('week-fmt', ['W%V', '', '%', 'x' * 200]),
            ('title', ['', 'x' * 300, 'a\\nb', 'a<br/>b']),
            ('vertical-label', ['', 'v' * 300]),
            ('watermark', ['', 'w' * 300]),
            ('right-axis-label', ['', 'r' * 100]),
            ('imginfo', ['%s', '%lu %lu', '%s %lu %lu %%', '', '%d', '%s%s',
                         '<IMG SRC="%s" WIDTH="%lu" HEIGHT="%lu">', 'x',
                         '%lu', '%lu %s']),
            ('daemon', ['', 'unix:/nonexistent/sock', 'bad host name x'])]:
        for value in values:
            # A label format this long overruns the reference's label
            # buffer; on some hosts Pango then reports invalid UTF-8.
            overrun = ['undefined'] if name == 'x-grid' and len(value) > 100 \
                else None
            run(name, 'graph', '/dev/null', *RANGE, f'--{name}', value,
                DEFX, LINE, tags=overrun)
    # The size line is left out when an argument word is an imginfo option.
    for args in [['-t', '-f'], ['-t', '--imginfo'],
                 ['-t', '-f', '-f', '%s %lu %lu'],
                 ['--imginfo=%s %lu %lu'], ['-f%s %lu %lu'],
                 ['-W', '--imginfo=x']]:
        run('imginfo', 'graph', '/dev/null', *RANGE, *args, DEFX, LINE)
    # Formatters with matching and mismatching formats.
    for formatter, fmt in [('timestamp', '%Y-%m-%d'), ('timestamp', '%lf'),
                           ('duration', '%H:%m'), ('duration', '%lf'),
                           ('numeric', '%Y'), ('timestamp', '')]:
        run('formatter', 'graph', '/dev/null', *RANGE,
            '--left-axis-formatter', formatter, '--left-axis-format', fmt,
            DEFX, LINE)
        run('formatter', 'graph', '/dev/null', *RANGE, '--right-axis', '1:0',
            '--right-axis-formatter', formatter, '--right-axis-format', fmt,
            DEFX, LINE)
    run('formatter', 'graph', '/dev/null', *RANGE, '--right-axis-format',
        '%lf', DEFX, LINE)
    run('formatter', 'graph', '/dev/null', *RANGE, '--right-axis-formatter',
        'timestamp', DEFX, LINE)


def time_cases() -> None:
    for start, end in [(T0, T1), ('end-10min', T1), (T0, 'start+10min'),
                       ('end-1h', 'start+1h'), (T1, T0), (T0, T0),
                       ('abc', T1), (T0, 'abc'), ('', T1), (T0, ''),
                       ('1000000000.5', T1), ('20010909', '20010910'),
                       ('noon 20010909', 'start+1h'), ('epoch', T1),
                       ('end-1', T1), ('end-1d', '20010910'),
                       ('1000000000', '1000000001')]:
        run('time', 'graphv', '/dev/null', '--start', start, '--end', end,
            DEFX, LINE)
        run('time', 'xport', '--start', start, '--end', end, DEFX, 'XPORT:x')
    for step in ['60', '120', '300', '1', '59', '61', '3600', '86400']:
        run('time', 'graphv', '/dev/null', *RANGE, '--step', step, DEFX,
            LINE, '--imgformat', 'CSV')
        run('time', 'graphv', '/dev/null', *DRANGE, '--step', step,
            'DEF:a=d.rrd:x:AVERAGE', 'LINE1:a#f00', '--imgformat', 'CSV')
    for width in ['10', '20', '100', '576', '1000']:
        run('time', 'graphv', '/dev/null', *DRANGE, '-w', width,
            'DEF:a=d.rrd:x:AVERAGE', 'LINE1:a#f00', '--imgformat', 'JSON')
    for zone in ['UTC', 'America/New_York', 'Asia/Kolkata']:
        run('time', 'graphv', '/dev/null', '--start', '20010909', '--end',
            'start+1d', 'DEF:a=d.rrd:x:AVERAGE', 'LINE1:a#f00',
            env={'TZ': zone})
        run('time', 'graphv', '/dev/null', '--start', '20010909', '--end',
            'start+1d', '--utc', 'DEF:a=d.rrd:x:AVERAGE', 'LINE1:a#f00',
            env={'TZ': zone})


# ------------------------------------------------------------- elements

DEF_FORMS = [
    'DEF:x=f.rrd:x:AVERAGE', 'DEF:x=f.rrd:x:MAX', 'DEF:x=f.rrd:x:MIN',
    'DEF:x=f.rrd:x:LAST', 'DEF:x=f.rrd:x:average', 'DEF:x=f.rrd:x:Average',
    'DEF:x=f.rrd:x:BOGUS', 'DEF:x=f.rrd:x:', 'DEF:x=f.rrd:x',
    'DEF:x=f.rrd', 'DEF:x=', 'DEF:x', 'DEF:', 'DEF', 'DEF:=f.rrd:x:AVERAGE',
    'DEF:x=f.rrd:nope:AVERAGE', 'DEF:x=missing.rrd:x:AVERAGE',
    'DEF:x=notes.txt:x:AVERAGE', 'DEF:x=sub:x:AVERAGE',
    'DEF:x=:x:AVERAGE', 'DEF:x=f.rrd::AVERAGE',
    'DEF:x=f.rrd:x:AVERAGE:step=120', 'DEF:x=f.rrd:x:AVERAGE:step=60',
    'DEF:x=f.rrd:x:AVERAGE:step=1', 'DEF:x=f.rrd:x:AVERAGE:step=0',
    'DEF:x=f.rrd:x:AVERAGE:step=abc', 'DEF:x=f.rrd:x:AVERAGE:step=-60',
    'DEF:x=f.rrd:x:AVERAGE:step=2m', 'DEF:x=f.rrd:x:AVERAGE:step=',
    'DEF:x=f.rrd:x:AVERAGE:start=1000000300',
    'DEF:x=f.rrd:x:AVERAGE:end=1000000600',
    'DEF:x=f.rrd:x:AVERAGE:start=1000000300:end=1000000600',
    'DEF:x=f.rrd:x:AVERAGE:start=end-5min:end=1000000600',
    'DEF:x=f.rrd:x:AVERAGE:start=abc', 'DEF:x=f.rrd:x:AVERAGE:end=abc',
    'DEF:x=f.rrd:x:AVERAGE:start=1000000600:end=1000000300',
    'DEF:x=f.rrd:x:AVERAGE:reduce=MAX', 'DEF:x=f.rrd:x:AVERAGE:reduce=LAST',
    'DEF:x=f.rrd:x:AVERAGE:reduce=BOGUS', 'DEF:x=f.rrd:x:AVERAGE:reduce=',
    'DEF:x=f.rrd:x:AVERAGE:bogus=1', 'DEF:x=f.rrd:x:AVERAGE:step',
    'DEF:x=f.rrd:x:AVERAGE:', 'DEF:x=f.rrd:x:AVERAGE::',
    'DEF:x=f.rrd:x:AVERAGE:step=120:step=60',
    'DEF:x=f.rrd:x:AVERAGE:daemon=unix\\:/nonexistent/sock',
    'DEF:x=f\\:rrd:x:AVERAGE', 'DEF:x=f.rrd:x:AVERAGE:start=1000000300\\:x',
    'DEF:1x=f.rrd:x:AVERAGE', 'DEF:_x=f.rrd:x:AVERAGE',
    'DEF:x-y=f.rrd:x:AVERAGE', 'DEF:x.y=f.rrd:x:AVERAGE',
    'DEF:x y=f.rrd:x:AVERAGE', 'DEF:x!=f.rrd:x:AVERAGE',
    'DEF:' + 'v' * 255 + '=f.rrd:x:AVERAGE',
    'DEF:' + 'v' * 256 + '=f.rrd:x:AVERAGE',
    'DEF:MAX=f.rrd:x:AVERAGE', 'DEF:PI=f.rrd:x:AVERAGE',
    'DEF:x =f.rrd:x:AVERAGE', 'DEF: x=f.rrd:x:AVERAGE',
    'DEF:x=f.rrd:x:AVERAGE ', 'def:x=f.rrd:x:AVERAGE',
    'DEF:x=f.rrd:x:AVERAGE:step=120:reduce=MIN:start=1000000300',
]


def def_cases() -> None:
    for form in DEF_FORMS:
        vname = form[4:].split('=', 1)[0] if '=' in form else 'x'
        if not re.fullmatch(r'[A-Za-z0-9_-]{1,255}', vname):
            vname = 'x'
        run('def', 'graph', '/dev/null', *RANGE, form,
            f'PRINT:{vname}:AVERAGE:%lf', f'LINE1:{vname}#ff0000')
    # Duplicate names and unknown references.
    for elements in [
            [DEFX, DEFX, LINE],
            [DEFX, 'DEF:x=f.rrd:y:AVERAGE', 'PRINT:x:AVERAGE:%lf'],
            [DEFX, 'CDEF:x=x,2,*', LINE],
            [DEFX, 'VDEF:x=x,AVERAGE', LINE],
            ['LINE1:x#ff0000', DEFX],
            ['CDEF:c=x,2,*', DEFX, 'LINE1:c#ff0000'],
            [DEFX, 'DEF:z=f.rrd:x:AVERAGE:start=1000000600',
             'CDEF:c=x,z,+', 'PRINT:c:AVERAGE:%lf', 'PRINT:z:AVERAGE:%lf'],
            [DEFX, 'DEF:z=f.rrd:x:AVERAGE:step=300', 'CDEF:c=x,z,+',
             'PRINT:c:AVERAGE:%lf', 'PRINT:c:MAX:%lf']]:
        run('def', 'graph', '/dev/null', *RANGE, *elements)
    run('def', 'graph', '/dev/null', *RANGE, '-Z',
        'DEF:x=missing.rrd:x:AVERAGE', 'PRINT:x:AVERAGE:%lf', LINE)
    # A data source the fetch does not hold reads memory outside the data
    # under -Z; its values change between runs and platforms (GR-124).
    run('def', 'graph', '/dev/null', *RANGE, '-Z',
        'DEF:x=f.rrd:nope:AVERAGE', 'PRINT:x:AVERAGE:%lf', LINE,
        tags=['undefined'])
    run('def', 'graph', '/dev/null', *RANGE, '-Z',
        'DEF:x=f.rrd:x:BOGUS', 'PRINT:x:AVERAGE:%lf', LINE)
    run('def', 'graph', '/dev/null', *RANGE,
        'DEF:x=e.rrd:x:AVERAGE', 'PRINT:x:AVERAGE:%lf', LINE)
    run('def', 'graph', '/dev/null', *RANGE,
        'DEF:x=d.rrd:x:AVERAGE', 'PRINT:x:AVERAGE:%lf', LINE)
    # A DEF may take a name already defined: it is still read, and every
    # reference resolves to the first definition (GR-34).
    defs = [DEFX, 'VDEF:v=x,MAXIMUM', 'CDEF:c=x,2,*']
    for elements in [
            [*defs, 'DEF:c=f.rrd:y:AVERAGE', 'PRINT:c:MAX:%lf'],
            [*defs, 'DEF:v=f.rrd:y:AVERAGE', 'PRINT:v:%lf'],
            [*defs, 'DEF:v=f.rrd:y:AVERAGE', 'PRINT:v:MAX:%lf'],
            [*defs, 'DEF:x=f.rrd:y:AVERAGE', 'CDEF:e=x,1,*',
             'PRINT:e:MAX:%lf', 'VDEF:m=x,MAXIMUM', 'PRINT:m:%lf'],
            ['DEF:x=f.rrd:x:AVERAGE:step=300', 'DEF:x=f.rrd:y:AVERAGE',
             'PRINT:x:MAX:%lf'],
            [DEFX, 'DEF:x=missing.rrd:x:AVERAGE', 'PRINT:x:MAX:%lf'],
            [DEFX, 'DEF:x=f.rrd:nope:AVERAGE', 'PRINT:x:MAX:%lf'],
            [*defs, 'CDEF:c=x,3,*', 'PRINT:c:MAX:%lf']]:
        run('def', 'graph', '/dev/null', *RANGE, *elements)
    # -Z and fetch reuse (GR-98, GR-124): a DEF that reuses the unknown
    # fetch of a missing file with its data source reads unknown values,
    # and one that names a present data source of a fetch an earlier DEF
    # with a missing data source made reads it. The other two cases read
    # a data source the fetch does not hold.
    for elements, tags in [
            (['DEF:a=missing.rrd:x:AVERAGE', 'DEF:b=missing.rrd:x:AVERAGE',
              'PRINT:a:AVERAGE:%lf', 'PRINT:b:AVERAGE:%lf'], None),
            (['DEF:a=f.rrd:nope:AVERAGE', 'DEF:b=f.rrd:x:AVERAGE',
              'PRINT:b:AVERAGE:%lf', 'PRINT:b:MAX:%lf'], None),
            (['DEF:a=missing.rrd:x:AVERAGE', 'DEF:b=missing.rrd:y:AVERAGE',
              'PRINT:a:AVERAGE:%lf', 'PRINT:b:AVERAGE:%lf'], ['undefined']),
            ([DEFX, 'DEF:b=f.rrd:nope:AVERAGE', 'PRINT:x:AVERAGE:%lf',
              'PRINT:b:AVERAGE:%lf'], ['undefined'])]:
        run('def', 'graph', '/dev/null', *RANGE, '-Z', *elements,
            'LINE1:b#ff0000', tags=tags)


def cdef_cases() -> None:
    for form in ['CDEF:c=x,2,*', 'CDEF:c=x', 'CDEF:c=', 'CDEF:c',
                 'CDEF:=x,2,*', 'CDEF:c=x,+', 'CDEF:c=nope,2,*',
                 'CDEF:c=x,2,*,', 'CDEF:c=,x', 'CDEF:c=x,,2,+', 'CDEF:c=2',
                 'CDEF:c=x,BOGUS', 'CDEF:c=x 2 *', 'CDEF:c=x,2,*:extra',
                 'CDEF:c=v,2,*', 'CDEF:c=x,v,*', 'CDEF:c=x,y,+',
                 'CDEF:c=x,UN,0,x,IF', 'CDEF:c=c,2,*', 'CDEF:x=x,2,*',
                 'CDEF:1c=x,2,*', 'CDEF:c=x,' + ','.join(['1,+'] * 200)]:
        run('cdef', 'graph', '/dev/null', *RANGE, DEFX, DEFY,
            'VDEF:v=x,AVERAGE', form, 'PRINT:c:AVERAGE:%lf', 'LINE1:c#f00')


def vdef_cases() -> None:
    for form in ['VDEF:v=x,AVERAGE', 'VDEF:v=x,MAXIMUM', 'VDEF:v=x,MINIMUM',
                 'VDEF:v=x,LAST', 'VDEF:v=x,FIRST', 'VDEF:v=x,TOTAL',
                 'VDEF:v=x,STDEV', 'VDEF:v=x,LSLSLOPE', 'VDEF:v=x,LSLINT',
                 'VDEF:v=x,LSLCORREL', 'VDEF:v=x,95,PERCENT',
                 'VDEF:v=x,95,PERCENTNAN', 'VDEF:v=x,101,PERCENT',
                 'VDEF:v=x,-1,PERCENT', 'VDEF:v=x,abc,PERCENT',
                 'VDEF:v=x,PERCENT', 'VDEF:v=x,2,*', 'VDEF:v=x',
                 'VDEF:v=x,AVERAGE,2,*', 'VDEF:v=AVERAGE', 'VDEF:v=',
                 'VDEF:v', 'VDEF:v=nope,AVERAGE', 'VDEF:v=w,AVERAGE',
                 'VDEF:v=c,MAXIMUM', 'VDEF:v=x,average', 'VDEF:v=x,BOGUS',
                 'VDEF:v=x,AVERAGE:extra', 'VDEF:=x,AVERAGE',
                 'VDEF:v=u,AVERAGE', 'VDEF:v=u,MAXIMUM', 'VDEF:v=u,TOTAL',
                 'VDEF:v=u,95,PERCENT', 'VDEF:v=u,LSLSLOPE']:
        run('vdef', 'graph', '/dev/null', *RANGE, DEFX,
            'DEF:u=e.rrd:x:AVERAGE', 'VDEF:w=x,AVERAGE', 'CDEF:c=x,2,*',
            form, 'PRINT:v:%lf', 'PRINT:v:%Y-%m-%d %H\\:%M\\:%S:strftime')


COLORS = ['#ff0000', '#FF0000', '#f00', '#ff000080', '#ff00', '#ff00000',
          '#ff0000000', '#gg0000', '#', '', 'ff0000', '#ff0000#00ff00',
          '#-10000', '# ff0000', '#ff0000 ']


def line_cases() -> None:
    for kind in ['LINE', 'LINE1', 'LINE2', 'LINE0', 'LINE0.5', 'LINE1.5',
                 'LINE-1', 'LINEabc', 'LINE1e1', 'LINE 1', 'line1',
                 'LINE100', 'LINE1x']:
        run('line', *GV, f'{kind}:x#ff0000:leg')
    for color in COLORS:
        run('line', *GV, f'LINE1:x{color}:leg')
    for tail in ['', ':', ':leg', '::STACK', ':leg:STACK', ':leg:skipscale',
                 ':leg:STACK:skipscale', ':leg:skipscale:STACK',
                 ':leg:stack', ':leg:BOGUS', ':leg:dashes',
                 ':leg:dashes=5', ':leg:dashes=5,10',
                 ':leg:dashes=5,10,15', ':leg:dashes=5,10,15,20',
                 ':leg:dashes=0', ':leg:dashes=-1', ':leg:dashes=abc',
                 ':leg:dashes=', ':leg:dashes=5,', ':leg:dash-offset=3',
                 ':leg:dashes:dash-offset=3', ':leg:dashes:dash-offset=abc',
                 ':leg:dashes:dash-offset=-3', ':leg:dashes:dash-offset=',
                 ':leg:STACK:dashes=2,2:dash-offset=1',
                 ':leg:gradheight=10', ':leg:extra:more']:
        run('line', *GV, DEFY, 'LINE1:y#00ff00:first',
            f'LINE1:x#ff0000{tail}')
    for elements in [['LINE1:x'], ['LINE1:x:leg'], ['LINE1:x::STACK'],
                     ['LINE1:x#ff0000:leg', 'LINE1:x::STACK'],
                     ['LINE1:x::STACK'], ['LINE1:x#ff0000:leg:STACK'],
                     ['LINE1:nope#ff0000'], ['LINE1:#ff0000'], ['LINE1'],
                     ['LINE1:'], ['LINE1:3#ff0000:const'],
                     ['VDEF:v=x,AVERAGE', 'LINE1:v#ff0000:vdef'],
                     ['LINE1:x\\:y#ff0000'], ['LINE1:x#ff0000:a\\:b'],
                     ['LINE1:x#ff0000:leg\\'], ['LINE1:x#ff0000:\\:'],
                     [DEFY, 'LINE1:x#ff0000:a', 'LINE2:y#00ff00:b:STACK']]:
        run('line', *GV, *elements)


def area_cases() -> None:
    for tail in ['#ff0000', '#ff0000:leg', '#ff0000#0000ff:grad',
                 '#ff0000#0000ff:grad:gradheight=10',
                 '#ff0000#0000ff:grad:gradheight=-10',
                 '#ff0000#0000ff:grad:gradheight=0',
                 '#ff0000#0000ff:grad:gradheight=abc',
                 '#ff0000:leg:gradheight=10', '#ff0000:leg:STACK',
                 '#ff0000:leg:skipscale', '#ff0000:leg:dashes', '',
                 ':leg', '::STACK', '#ff0000#', '#ff0000#00ff', '#gg0000',
                 '#ff0000#0000ff#00ff00']:
        run('area', *GV, DEFY, 'AREA:y#00ff00:base', f'AREA:x{tail}')
    run('area', *GV, 'AREA:x#ff0000:first:STACK')
    run('area', *GV, DEFY, 'AREA:x#ff0000:a', 'STACK:y#00ff00:b')
    run('area', *GV, DEFY, 'STACK:y#00ff00:b')
    run('area', *GV, DEFY, 'LINE1:x#ff0000:a', 'STACK:y#00ff00')
    run('area', *GV, DEFY, 'LINE1:x#ff0000:a', 'STACK:y')
    run('area', *GV, DEFY, 'LINE1:x#ff0000:a', 'STACK:y#00ff00:b:c')
    run('area', *GV, DEFY, 'LINE1:x#ff0000:a', 'STACK:y:b')


def tick_cases() -> None:
    for form in ['TICK:x#ff0000', 'TICK:x#ff0000:0.5', 'TICK:x#ff0000:0.5:t',
                 'TICK:x#ff0000::t', 'TICK:x#ff0000:-0.5:t',
                 'TICK:x#ff0000:2:t', 'TICK:x#ff0000:0:t',
                 'TICK:x#ff0000:abc:t', 'TICK:x', 'TICK:x:0.5',
                 'TICK:x#ff000080:1', 'TICK:nope#ff0000', 'TICK:v#ff0000',
                 'TICK:x#ff0000:0.5:t:extra', 'TICK:3#ff0000']:
        run('tick', *GV, 'VDEF:v=x,AVERAGE', form)


def print_cases() -> None:
    for form in ['PRINT:v:%lf', 'PRINT:v:%6.2lf %s', 'PRINT:v:%lf:strftime',
                 'PRINT:v:%H\\:%M:strftime', 'PRINT:v:%lf:valstrftime',
                 'PRINT:v:%Y:valstrftime', 'PRINT:v:%H\\:%M:valstrfduration',
                 'PRINT:v:%lf:bogus', 'PRINT:v', 'PRINT:v:', 'PRINT:',
                 'PRINT', 'PRINT:x:%lf', 'PRINT:c:%lf', 'PRINT:x:AVERAGE:%lf',
                 'PRINT:x:MAX:%lf', 'PRINT:x:MIN:%lf', 'PRINT:x:LAST:%lf',
                 'PRINT:x:FIRST:%lf', 'PRINT:x:TOTAL:%lf',
                 'PRINT:x:BOGUS:%lf', 'PRINT:x:average:%lf',
                 'PRINT:c:AVERAGE:%lf', 'PRINT:v:AVERAGE:%lf',
                 'PRINT:nope:%lf', 'PRINT:x:AVERAGE:%lf:extra',
                 'PRINT:v:a\\:b %lf', 'PRINT:v:%lf\\g', 'PRINT:v:%lf\\l',
                 'PRINT:v:%lf\\n', 'PRINT:v:no format',
                 'PRINT:u:%lf', 'PRINT:u:%lf %s', 'PRINT:u:%lf:strftime',
                 'PRINT:x:AVERAGE:%lf:strftime']:
        # The deprecated form has no time of its own, so :strftime formats
        # the current time.
        clock = ['clock'] if form.startswith('PRINT:x:AVERAGE:%lf:s') \
            else None
        run('print', *G, 'CDEF:c=x,2,*', 'VDEF:v=x,MAXIMUM',
            'DEF:e=e.rrd:x:AVERAGE', 'VDEF:u=e,AVERAGE', form, LINE,
            tags=clock)
    for form in ['GPRINT:v:%lf', 'GPRINT:v:%6.2lf %s', 'GPRINT:v:%lf\\g',
                 'GPRINT:v:%lf:strftime', 'GPRINT:v:%H\\:%M:strftime',
                 'GPRINT:x:AVERAGE:%lf', 'GPRINT:x:%lf', 'GPRINT:v',
                 'GPRINT:v:', 'GPRINT:v:%d', 'GPRINT:x:BOGUS:%lf',
                 'GPRINT:v:%lf\\r', 'GPRINT:v:%lf\\c', 'GPRINT:u:%lf',
                 'GPRINT:v:%lf:valstrfduration']:
        run('gprint', *GV, 'VDEF:v=x,MAXIMUM', 'DEF:e=e.rrd:x:AVERAGE',
            'VDEF:u=e,AVERAGE', LINE, form)
    run('print', *G, 'VDEF:v=x,MAXIMUM', 'PRINT:v:%lf', '--imgformat',
        'CSV')
    run('print', 'graphv', '-', *RANGE, DEFX, 'VDEF:v=x,MAXIMUM',
        'PRINT:v:%lf', LINE)
    run('print', 'graph', '-', *RANGE, DEFX, 'VDEF:v=x,MAXIMUM',
        'PRINT:v:%lf', LINE)
    run('print', 'graph', '/dev/null', *RANGE, DEFX, 'VDEF:v=x,MAXIMUM',
        'PRINT:v:%lf', 'PRINT:v:%le', 'GPRINT:v:%lf', 'PRINT:v:%lg')
    run('print', 'graph', '/dev/null', *RANGE, '--utc', DEFX,
        'VDEF:v=x,MAXIMUM', 'PRINT:v:%H\\:%M %Z:strftime',
        env={'TZ': 'Asia/Kolkata'})
    run('print', 'graph', '/dev/null', *RANGE, DEFX, 'VDEF:v=x,MAXIMUM',
        'PRINT:v:%H\\:%M %Z:strftime', env={'TZ': 'Asia/Kolkata'})
    # The CF form selects the same value as the matching VDEF, over a
    # window whose last rows are unknown (GR-39).
    tail = ['--start', T0, '--end', '1000001500', DEFX]
    run('print', 'graph', '/dev/null', *tail, 'PRINT:x:LAST:%lf',
        'PRINT:x:AVERAGE:%lf', 'PRINT:x:MIN:%lf', 'PRINT:x:MAX:%lf',
        'VDEF:l=x,LAST', 'PRINT:l:%lf', 'PRINT:l:%s:strftime',
        'VDEF:a=x,AVERAGE', 'PRINT:a:%lf', 'VDEF:n=x,MINIMUM', 'PRINT:n:%lf',
        'VDEF:m=x,MAXIMUM', 'PRINT:m:%lf', 'PRINT:m:%s:strftime')
    run('print', 'graphv', '/dev/null', *tail, 'GPRINT:x:LAST:%lf',
        'GPRINT:x:AVERAGE:%lf', 'GPRINT:x:MIN:%lf', 'VDEF:l=x,LAST',
        'GPRINT:l:%lf', 'PRINT:x:MAX:%lf', LINE)
    run('print', 'graph', '/dev/null', *tail, 'CDEF:c=x,2,*',
        'PRINT:c:LAST:%lf', 'PRINT:c:AVERAGE:%lf', 'VDEF:v=c,LAST',
        'PRINT:v:%lf')


def comment_cases() -> None:
    for form in ['COMMENT:hello', 'COMMENT:', 'COMMENT', 'COMMENT:a\\:b',
                 'COMMENT:a:b', 'COMMENT:a\\', 'COMMENT:\\n', 'COMMENT:\\s',
                 'COMMENT:\\u', 'COMMENT:x\\l', 'COMMENT:x\\r',
                 'COMMENT:x\\c', 'COMMENT:x\\j', 'COMMENT:x\\g',
                 'COMMENT:x\\.', 'COMMENT:x\\t', 'COMMENT:a\\tb',
                 'COMMENT:a\tb', 'COMMENT:%lf', 'COMMENT:' + 'c' * 300,
                 'COMMENT:' + 'c ' * 120, 'COMMENT:\xe9t\xe9',
                 'COMMENT:caf\u00e9', 'COMMENT:<b>bold</b>',
                 'COMMENT:a\\\\b', 'COMMENT:x\\q', 'COMMENT:\\']:
        run('comment', *GV, LINE, form)


def rule_cases() -> None:
    for form in ['HRULE:5#0000ff', 'HRULE:5#0000ff:five', 'HRULE:v#0000ff:v',
                 'HRULE:x#0000ff', 'HRULE:c#0000ff', 'HRULE:abc#0000ff',
                 'HRULE:5', 'HRULE:5:five', 'HRULE:500#0000ff:out',
                 'HRULE:-500#0000ff:out', 'HRULE:5#0000ff:five:dashes',
                 'HRULE:5#0000ff:five:dashes=3,1',
                 'HRULE:5#0000ff:five:dashes=3,1:dash-offset=2',
                 'HRULE:5#0000ff:five:dashes=0', 'HRULE:5#0000ff:five:STACK',
                 'HRULE:5#0000ff::dashes', 'HRULE:1e3#0000ff:sci',
                 'HRULE:5#0000ff:a\\:b', 'HRULE:nan#0000ff:nan',
                 'HRULE:inf#0000ff:inf', 'HRULE:5#gg0000:bad',
                 'HRULE:#0000ff', 'HRULE:', 'HRULE']:
        run('hrule', *GV, 'CDEF:c=x,2,*', 'VDEF:v=x,AVERAGE', LINE, form)
        run('hrule', *GV, 'CDEF:c=x,2,*', 'VDEF:v=x,AVERAGE', LINE, '-F',
            form)
    for form in ['VRULE:1000000300#0000ff', 'VRULE:1000000300#0000ff:t',
                 'VRULE:v#0000ff:v', 'VRULE:w#0000ff:w', 'VRULE:x#0000ff',
                 'VRULE:abc#0000ff', 'VRULE:1000000300', 'VRULE:0#0000ff:out',
                 'VRULE:2000000000#0000ff:out', 'VRULE:-1#0000ff:neg',
                 'VRULE:now#0000ff', 'VRULE:1000000300.5#0000ff:frac',
                 'VRULE:1000000300#0000ff:t:dashes=2,2:dash-offset=1',
                 'VRULE:1000000300#0000ff:t:dashes=-2',
                 'VRULE:1e9#0000ff:sci', 'VRULE:1000000000#0000ff:edge',
                 'VRULE:1000001200#0000ff:edge',
                 'VRULE:1000001201#0000ff:past']:
        run('vrule', *GV, 'VDEF:v=x,MAXIMUM', 'VDEF:w=x,AVERAGE', LINE, form)
        run('vrule', *GV, 'VDEF:v=x,MAXIMUM', 'VDEF:w=x,AVERAGE', LINE,
            '-F', form)


def shift_cases() -> None:
    for form in ['SHIFT:x:60', 'SHIFT:x:-60', 'SHIFT:x:0', 'SHIFT:x:600',
                 'SHIFT:x:v', 'SHIFT:x:w', 'SHIFT:x:abc', 'SHIFT:x:',
                 'SHIFT:x', 'SHIFT:nope:60', 'SHIFT:c:60', 'SHIFT:v:60',
                 'SHIFT:x:60.5', 'SHIFT:x:1e2', 'SHIFT:x:60:extra',
                 'SHIFT:x:30', 'SHIFT:x:86400000']:
        run('shift', *G, 'CDEF:c=x,2,*', 'VDEF:v=x,TOTAL',
            'VDEF:w=x,MAXIMUM', form, 'VDEF:m=x,MAXIMUM',
            'PRINT:m:%lf', 'PRINT:m:%s:strftime', 'VDEF:f=x,FIRST',
            'PRINT:f:%lf', 'PRINT:f:%s:strftime', 'PRINT:x:AVERAGE:%lf',
            LINE)
        run('shift', 'graph', '-', *RANGE, DEFX, 'CDEF:c=x,2,*',
            'VDEF:v=x,TOTAL', 'VDEF:w=x,MAXIMUM', form, LINE,
            '--imgformat', 'CSV')
    # Offset sources and the position of SHIFT among the elements that
    # use the series (GR-38).
    xp = ['xport', '--start', '1000003600', '--end', '1000021600', '-m',
          '10']
    a = 'DEF:a=d.rrd:x:AVERAGE:step=1800'
    for elements in [
            ['DEF:u=e.rrd:x:AVERAGE', 'VDEF:n=u,AVERAGE', 'SHIFT:a:n',
             'XPORT:a'],
            ['CDEF:k=a,0,*,-3600,+', 'VDEF:o=k,AVERAGE', 'SHIFT:a:o',
             'XPORT:a'],
            ['CDEF:k=a,0,*,3600,+', 'VDEF:o=k,FIRST', 'SHIFT:a:o',
             'XPORT:a'],
            ['SHIFT:a:3600', 'SHIFT:a:1800', 'XPORT:a'],
            ['SHIFT:a:3600', 'SHIFT:a:-1800', 'XPORT:a'],
            ['SHIFT:a:3600', 'SHIFT:a:0', 'XPORT:a'],
            ['XPORT:a', 'SHIFT:a:3600'],
            ['CDEF:c=a', 'SHIFT:a:3600', 'XPORT:c', 'XPORT:a'],
            ['SHIFT:a:3600', 'CDEF:c=a', 'SHIFT:a:1800', 'XPORT:c',
             'XPORT:a'],
            ['CDEF:c=a,2,*', 'SHIFT:c:3600', 'XPORT:c', 'XPORT:a'],
            ['CDEF:c=a,2,*', 'SHIFT:a:c', 'XPORT:a'],
            ['SHIFT:a:a', 'XPORT:a']]:
        run('shift', *xp, a, *elements)
    window = ['--start', '1000003600', '--end', '1000021600']
    for elements in [['VDEF:f=a,FIRST', 'SHIFT:a:3600'],
                     ['SHIFT:a:3600', 'VDEF:f=a,FIRST']]:
        run('shift', 'graph', '/dev/null', *window, a, *elements,
            'PRINT:f:%s:strftime', 'PRINT:f:%lf', 'PRINT:a:LAST:%lf',
            'PRINT:a:AVERAGE:%lf')
    run('shift', 'graph', '-', *window, '-w', '10', a, 'LINE1:a#f00:a',
        'SHIFT:a:3600', '-a', 'CSV')


def textalign_cases() -> None:
    for form in ['TEXTALIGN:left', 'TEXTALIGN:right', 'TEXTALIGN:center',
                 'TEXTALIGN:justified', 'TEXTALIGN:LEFT', 'TEXTALIGN:middle',
                 'TEXTALIGN:', 'TEXTALIGN', 'TEXTALIGN:left:x']:
        run('textalign', *GV, form, 'LINE1:x#ff0000:alpha',
            'COMMENT:beta', 'COMMENT:gamma\\n', 'COMMENT:delta')
    run('textalign', *GV, 'LINE1:x#ff0000:alpha', 'TEXTALIGN:right',
        'COMMENT:beta\\n', 'TEXTALIGN:center', 'COMMENT:gamma\\n',
        'COMMENT:delta')


def misc_element_cases() -> None:
    for form in ['FOO:x', 'foo', 'XPORT:x', 'XPORT:x:leg', 'line1:x#f00',
                 'Line1:x#f00', 'LINE1x#f00', ':x', 'GPRINT', 'STACK',
                 'AREA', 'TICK', 'SHIFT', 'VRULE', 'COMMENT',
                 'DEF:x=f.rrd:x:AVERAGE:step=60:start=1000000000']:
        run('element', *G, LINE, form)
    # Elements that refer to names defined later.
    run('element', *G, 'PRINT:v:%lf', 'VDEF:v=x,AVERAGE', LINE)
    run('element', *G, 'SHIFT:c:60', 'CDEF:c=x,2,*', LINE)
    run('element', 'xport', *RANGE, DEFX, 'XPORT:x:leg', 'LINE1:x#f00')
    run('element', 'xport', *RANGE, DEFX, 'XPORT:x:leg', 'PRINT:x:MAX:%lf')
    run('element', 'xport', *RANGE, DEFX, 'XPORT:x:leg', 'COMMENT:hi')
    # Which error wins: parsing, then reading the files, then formats
    # (GR-35).
    missing = 'DEF:x=missing.rrd:x:AVERAGE'
    for elements in [
            ['FOO:x', 'BAR:y'],
            [missing, 'FOO:x'],
            [missing, 'DEF:y=f.rrd:nope:AVERAGE', 'LINE1:x#f00'],
            ['DEF:y=f.rrd:nope:AVERAGE', missing, 'LINE1:y#f00'],
            [missing, 'CDEF:c=nope,1,+', 'LINE1:x#f00'],
            [missing, 'VDEF:v=x,BOGUS', 'LINE1:x#f00'],
            [missing, 'LINE1:nope#f00'],
            [missing, 'PRINT:nope:MAX:%lf'],
            [missing, 'LINE1:x#f00', 'SHIFT:x:abc'],
            [missing, 'PRINT:x:MAX:%d'],
            [missing, 'GPRINT:x:MAX:%d', 'LINE1:x#f00'],
            [missing, 'LINE1:x#f00', '--imginfo', '%d'],
            ['DEF:x=f.rrd:x:AVERAGE:start=abc', 'FOO:x'],
            [DEFX, 'PRINT:x:MAX:%d', 'FOO:x'],
            [DEFX, 'PRINT:x:MAX:%lf', 'DEF:z=missing.rrd:x:AVERAGE'],
            [DEFX, 'GPRINT:x:MAX:%d', 'PRINT:x:MAX:%lf %lf'],
            [DEFX, 'PRINT:x:MAX:%lf %lf', 'GPRINT:x:MAX:%d'],
            [DEFX, 'PRINT:x:MAX:%lf', 'LINE1:x#f00', '--imginfo', '%d'],
            [DEFX, 'CDEF:x=x,2,*', 'FOO:x']]:
        run('element', 'graph', '/dev/null', *RANGE, *elements)
    run('element', 'graph', '/dev/null', *RANGE, missing, '--bogus', 'FOO:x')
    run('element', 'graph', '/dev/null', 'FOO:x', *RANGE, '-w', 'abc')
    run('element', 'xport', *RANGE, missing, 'FOO:x')
    run('element', 'xport', *RANGE, missing, 'XPORT:nope')
    # A VDEF where a series is expected (GR-36); the other pairings are
    # pinned by the vectors of each element's own group.
    kinds = [DEFX, 'VDEF:v=x,MAXIMUM', 'CDEF:c=x,2,*']
    for elements in [['TICK:v#f00:0.5'], ['AREA:v#f00'], ['LINE1:v#f00:l'],
                     ['CDEF:d=v,x,+', 'PRINT:d:MAX:%lf'],
                     ['CDEF:d=x,c,v,+,+', 'PRINT:d:MAX:%lf'],
                     ['SHIFT:c:v', 'PRINT:c:MAX:%lf'],
                     ['LINE1:x#f00', 'STACK:v#f00'], ['TICK:5#f00:0.5'],
                     ['PRINT:5:%lf'], ['SHIFT:5:60'], ['VDEF:w=5,AVERAGE']]:
        run('element', 'graphv', '/dev/null', *RANGE, *kinds, *elements)
    run('element', 'xport', *RANGE, *kinds, 'XPORT:5')


# ------------------------------------------------------------ layout

def layout_cases() -> None:
    base = ['LINE1:x#ff0000:alpha', 'GPRINT:x:AVERAGE:%6.2lf',
            'COMMENT:end\\n']
    for opts in [[], ['-w', '200'], ['-h', '200'], ['-w', '10', '-h', '10'],
                 ['-j'], ['-j', '-h', '20'], ['-j', '-h', '31'],
                 ['-j', '-h', '32'], ['-j', '-h', '100'],
                 ['-D', '-w', '400', '-h', '200'], ['-D', '-w', '100',
                                                    '-h', '60'],
                 ['-D', '-w', '50', '-h', '30'], ['-D', '-j', '-w', '300',
                                                  '-h', '100'],
                 ['-g'], ['-t', 'Title'], ['-t', 'One\\nTwo'],
                 ['-t', 'One<br/>Two'], ['-v', 'units'],
                 ['-v', 'units', '--vertical-label-angle', '0'],
                 ['--right-axis', '1:0'],
                 ['--right-axis', '1:0', '--right-axis-label', 'r'],
                 ['--right-axis-label', 'r'], ['-W', 'watermark'],
                 ['--border', '0'], ['--border', '5'], ['-m', '2'],
                 ['-m', '0.5'], ['-m', '1.5', '-w', '101'],
                 ['--legend-position', 'north'],
                 ['--legend-position', 'east'],
                 ['--legend-position', 'west'],
                 ['--legend-position', 'south'],
                 ['--legend-direction', 'bottomup'],
                 ['--legend-direction', 'bottomup2'],
                 ['-L', '2'], ['-L', '10'], ['-L', '0'], ['-L', '-5'],
                 ['-y', 'none'], ['-x', 'none'], ['-y', 'none', '-L', '6'],
                 ['--disable-rrdtool-tag'], ['-n', 'DEFAULT:12:'],
                 ['-n', 'LEGEND:12:'], ['-n', 'TITLE:20:', '-t', 'T'],
                 ['-n', 'AXIS:3:'], ['-n', 'UNIT:15:', '-v', 'u'],
                 ['-n', 'WATERMARK:15:', '-W', 'w'],
                 ['-n', 'DEFAULT:0:Courier'], ['-T', '10'], ['-T', '200'],
                 ['-P'], ['--dynamic-labels'], ['-X', '0'], ['-X', '3'],
                 ['-u', '1e6', '-r'], ['-o'], ['-b', '1024'], ['-Y'],
                 ['-A'], ['-E'], ['-N'], ['-G', 'mono'], ['-R', 'mono'],
                 ['-t', 'Title', '-v', 'units', '--right-axis', '1:0',
                  '--right-axis-label', 'r', '-W', 'w'],
                 ['-t', 'T', '-j'], ['-t', 'T', '-g'],
                 ['--legend-position', 'east', '-D', '-w', '600', '-h',
                  '150'],
                 ['--legend-position', 'north', '-t', 'T']]:
        run('layout', *GV, *opts, *base)
    for opts in [[], ['-j'], ['-g'], ['--legend-position', 'east'],
                 ['-D', '-w', '600', '-h', '300']]:
        run('layout', *GV, *opts)
        run('layout', *GV, *opts, 'COMMENT:only')
        run('layout', *GV, *opts, 'HRULE:5#0000ff:rule')
        run('layout', *GV, *opts, 'PRINT:x:MAX:%lf')


LEGENDS = [
    ['LINE1:x#ff0000:a'],
    ['LINE1:x#ff0000:a', 'LINE1:x#00ff00:b', 'LINE1:x#0000ff:c'],
    ['LINE1:x#ff0000:a\\l', 'LINE1:x#00ff00:b\\r', 'LINE1:x#0000ff:c\\c'],
    ['LINE1:x#ff0000:a\\j', 'LINE1:x#00ff00:b\\n', 'COMMENT:c\\j'],
    ['COMMENT:left\\l', 'COMMENT:\\u', 'COMMENT:right\\r'],
    ['COMMENT:left\\l', 'COMMENT:\\s', 'COMMENT:next\\l'],
    ['COMMENT:a\\g', 'COMMENT:b\\g', 'COMMENT:c'],
    ['COMMENT:a  \\g', 'COMMENT:b'],
    ['COMMENT:a\\t', 'COMMENT:b\\tc\\td'],
    ['COMMENT:a\tb\tc'],
    ['COMMENT:a\\.', 'COMMENT:b\\.\\l'],
    ['COMMENT:' + ' '.join(['word'] * 40)],
    ['COMMENT:' + 'w' * 120],
    ['LINE1:x#ff0000:' + 'x' * 30] * 6,
    ['LINE1:x#ff0000:alpha', 'LINE1:x#00ff00', 'LINE1:x#0000ff:gamma'],
    ['LINE1:x#ff0000:alpha', 'LINE1:x::STACK', 'LINE1:x#0000ff:gamma'],
    ['AREA:x#ff0000:area', 'TICK:x#00ff00:0.5:tick',
     'HRULE:5#0000ff:hrule', 'VRULE:1000000600#000000:vrule'],
    ['LINE1:x#ff0000:a', 'COMMENT:\\n', 'COMMENT:b'],
    ['COMMENT:\\n', 'COMMENT:\\n', 'COMMENT:x'],
    ['COMMENT:x\\l', 'COMMENT:\\l', 'COMMENT:y\\l'],
    ['COMMENT:', 'COMMENT:', 'COMMENT:x'],
    ['LINE1:x#ff0000:', 'COMMENT:x'],
    ['GPRINT:x:AVERAGE:avg %6.2lf%s', 'GPRINT:x:MAX:max %6.2lf%s\\g',
     'GPRINT:x:MIN:min %6.2lf%s\\l'],
    ['TEXTALIGN:right', 'COMMENT:a', 'COMMENT:b'],
    ['TEXTALIGN:center', 'COMMENT:a', 'COMMENT:b'],
    ['TEXTALIGN:left', 'COMMENT:a', 'COMMENT:b\\n', 'COMMENT:c'],
    ['TEXTALIGN:justified', 'COMMENT:a', 'COMMENT:b\\n', 'COMMENT:c'],
    ['COMMENT:a\\r', 'COMMENT:b\\l', 'COMMENT:c\\c', 'COMMENT:d\\j'],
    ['COMMENT:<b>bold</b>', 'COMMENT:&amp;'],
    ['COMMENT:\u00e9\u00e8\u00ea', 'COMMENT:\u65e5\u672c'],
    ['COMMENT:a', 'COMMENT:b', 'COMMENT:c'],
    ['COMMENT:a', 'COMMENT:b'],
    ['COMMENT:aaaa', 'COMMENT:b'],
    ['COMMENT:a', 'COMMENT:b', 'COMMENT:c', 'COMMENT:d'],
    ['COMMENT:a\\g', 'COMMENT:b', 'COMMENT:c'],
    ['COMMENT:a', 'COMMENT:b\\g', 'COMMENT:c'],
    ['COMMENT:a', 'COMMENT:b', 'COMMENT:c\\g'],
    ['COMMENT:a\\g', 'COMMENT:b\\g', 'COMMENT:c\\g'],
    ['COMMENT:a\\g', 'COMMENT:b\\l'],
    ['COMMENT:a', 'COMMENT:b\\g', 'COMMENT:c\\l'],
    ['COMMENT:iiii', 'COMMENT:WWWW', 'COMMENT:....\\l'],
    ['LINE1:x#ff0000:a\\g', 'LINE1:x#00ff00:b', 'LINE1:x#0000ff:c'],
    ['COMMENT:a\\r', 'COMMENT:b\\g', 'COMMENT:c\\r'],
    ['COMMENT:a\\g', 'COMMENT:b\\c'],
]


def legend_cases() -> None:
    for elements in LEGENDS:
        run('legend', *GV, LINE, *elements)
    for opts in [['-g'], ['--legend-position', 'east'],
                 ['--legend-position', 'west'],
                 ['--legend-position', 'north'],
                 ['--legend-direction', 'bottomup'],
                 ['--legend-direction', 'bottomup2'], ['-P'],
                 ['--dynamic-labels'], ['-w', '100'], ['-D', '-w', '200',
                                                      '-h', '200']]:
        for elements in [LEGENDS[1], LEGENDS[2], LEGENDS[13],
                         ['COMMENT:head\\l', 'LINE1:x#ff0000:a\\l',
                          'LINE1:x#00ff00:b\\l', 'COMMENT:foot\\l'],
                         ['COMMENT:<b>bold</b> x', 'LINE1:x#ff0000:a']]:
            run('legend', *GV, *opts, LINE, *elements)
    # Out-of-range rules and their legends.
    for opts in [[], ['-F']]:
        run('legend', *GV, *opts, LINE, 'HRULE:500#0000ff:high',
            'VRULE:900000000#0000ff:early', 'HRULE:5#0000ff:in')


FIT_WORDS = ['a', 'bb', 'ccc', 'alpha', 'x' * 20, 'y' * 45, 'tab\\tz',
             '<b>m</b>', 'sp  ']
FIT_MARKS = ['', '', '', '\\l', '\\r', '\\c', '\\j', '\\g', '\\s', '\\n',
             '\\.']


def fit_sample(rng: random.Random) -> list[str]:
    """One random combination of layout options and legend entries."""
    def legend() -> str:
        return rng.choice(FIT_WORDS) + rng.choice(FIT_MARKS)

    args = [DEFY]
    for chance, opts in [(0.5, ['-w', rng.choice(['10', '50', '100', '237',
                                                  '400', '700'])]),
                         (0.3, ['-h', rng.choice(['10', '33', '100', '250'])])]:
        if rng.random() < chance:
            args += opts
    for tag in ['DEFAULT', 'TITLE', 'AXIS', 'UNIT', 'LEGEND', 'WATERMARK']:
        if rng.random() < 0.15:
            size = rng.choice(['3', '5.5', '7', '8.25', '9', '11.75', '14',
                               '20'])
            args += ['-n', f'{tag}:{size}']
    for chance, opts in [
            (0.3, ['-t', rng.choice(['T', 'Two\\nLines', 'a<br/>b<br/>c',
                                     ' '])]),
            (0.2, ['-v', 'units']), (0.2, ['--right-axis', '2:0']),
            (0.15, ['--right-axis-label', 'r']), (0.15, ['-W', 'mark']),
            (0.15, ['-L', rng.choice(['0', '3', '9'])]),
            (0.1, ['-y', 'none']), (0.1, ['-x', 'none']), (0.1, ['-g']),
            (0.1, ['-j']), (0.15, ['-D']), (0.1, ['--disable-rrdtool-tag']),
            (0.3, ['--legend-position',
                   rng.choice(['north', 'south', 'east', 'west'])]),
            (0.2, ['--legend-direction',
                   rng.choice(['topdown', 'bottomup', 'bottomup2'])]),
            (0.15, ['-T', rng.choice(['10', '40', '80'])]), (0.1, ['-P']),
            (0.2, [rng.choice(['-A', '-J', '-M', '-r', '-o'])]),
            (0.2, ['-u', rng.choice(['10', '100', '-5'])]),
            (0.2, ['-l', rng.choice(['0', '-100', '3'])])]:
        if rng.random() < chance:
            args += opts
    for _ in range(rng.randint(0, 7)):
        kind = rng.random()
        if kind < 0.3:
            args.append(f'COMMENT:{legend()}')
        elif kind < 0.5:
            args.append(f'LINE1:{rng.choice("xy")}#ff0000:{legend()}'
                        + rng.choice(['', ':STACK', ':skipscale']))
        elif kind < 0.6:
            args.append(f'AREA:{rng.choice("xy")}#00ff00:{legend()}')
        elif kind < 0.7:
            args.append(f'GPRINT:{rng.choice("xy")}:AVERAGE:%6.2lf'
                        + rng.choice(FIT_MARKS))
        elif kind < 0.8:
            args.append(f'HRULE:{rng.choice(["5", "500"])}#0000ff:{legend()}')
        elif kind < 0.85:
            args.append(f'VRULE:{rng.choice(["1000000600", "900000000"])}'
                        f'#0000ff:{legend()}')
        elif kind < 0.9:
            args.append('TEXTALIGN:'
                        + rng.choice(['left', 'right', 'center', 'justified']))
        else:
            args.append(f'TICK:x#00ff00:0.5:{legend()}')
    if not any(a.startswith(('LINE', 'AREA', 'HRULE', 'VRULE', 'TICK',
                             'GPRINT')) for a in args):
        args.append(LINE)
    return args


def fit_cases() -> None:
    """Layout rules fitted to black-box measurements (GR-60 to GR-66)."""
    two = ['COMMENT:a\\l', 'COMMENT:b\\l']
    # Line advance, `\s` and the space below the legend at several sizes.
    for size in ['3', '4.25', '5.5', '6.5', '8.25', '9.75', '11', '13',
                 '17.5', '20']:
        for opts in [[], ['--legend-position', 'north']]:
            run('fit', *GV, LINE, '-n', f'LEGEND:{size}', *opts,
                'COMMENT:a\\s', *two)
    # Title lines and sizes.
    for title in ['a\\nb\\nc\\nd', 'a<br>b<br/>c', '\\nb', 'a\\n',
                  'a\\n\\nb']:
        for size in ['9', '13.5']:
            run('fit', *GV, LINE, '-t', title, '-n', f'TITLE:{size}')
    # Margins from the axis, unit and watermark sizes.
    for opts in [['-n', 'AXIS:11', '-L', '4'], ['-n', 'UNIT:13', '-v', 'v'],
                 ['-n', 'UNIT:13', '--right-axis-label', 'r'],
                 ['-n', 'WATERMARK:9.5', '-W', 'w'],
                 ['-n', 'AXIS:13', '--right-axis', '1:0'],
                 ['-n', 'AXIS:9', '-x', 'none']]:
        run('fit', *GV, LINE, *opts, 'COMMENT:a')
    # Tab stops with and without the y-axis labels.
    for size in ['5', '8', '10', '20']:
        for opts in [[], ['-y', 'none'], ['-y', 'none', '-L', '0']]:
            run('fit', *GV, LINE, '-n', f'LEGEND:{size}', '-T', '10', *opts,
                'COMMENT:\\tz\\l', 'COMMENT:aaa\\tz\\l',
                'HRULE:5#0000ff:aaaaa\\tz\\l')
    # Empty lines: alignment, elements after the last marker.
    for elements in [['TEXTALIGN:right'], ['COMMENT:a\\l', 'TEXTALIGN:center'],
                     ['COMMENT:a\\l', 'COMMENT:\\r', 'COMMENT:b\\l'],
                     ['COMMENT:a\\l', 'COMMENT:\\c', 'COMMENT:b\\l'],
                     ['TEXTALIGN:right', 'COMMENT:a\\l', 'CDEF:c=x'],
                     ['TEXTALIGN:right', 'COMMENT:a\\l'],
                     ['COMMENT:a\\l', 'TEXTALIGN:right', 'LINE1:x#00ff00',
                      'COMMENT:b\\l'],
                     ['COMMENT:xx\\n', 'TEXTALIGN:center', 'COMMENT:yy\\s']]:
        run('fit', *GV, LINE, *elements)
    # Rule legends against the given limits.
    for opts in [['-u', '100'], ['-l', '10'], ['-u', '100', '-F'],
                 ['-u', 'nan']]:
        run('fit', *GV, LINE, *opts, 'HRULE:500#0000ff:high',
            'HRULE:5#0000ff:low', 'HRULE:50#0000ff:mid')
    # Entries wider than the line, glue after a wrap, overlapping justified
    # lines and right alignment in a narrow image.
    wide = 'COMMENT:' + 'y' * 45
    for opts, elements in [
            (['-w', '50'], [wide, 'TEXTALIGN:right', 'COMMENT:a']),
            (['-w', '50'], ['TEXTALIGN:right', wide, 'COMMENT:a']),
            ([], ['COMMENT:' + 'x' * 20 + '\\g', wide + '\\g', 'COMMENT:c']),
            ([], ['LINE1:x#00ff00:ccc', 'COMMENT:' + 'y' * 123 + '\\j']),
            ([], ['LINE1:x#00ff00:ccc', 'COMMENT:' + 'y' * 124 + '\\j']),
            (['-n', 'LEGEND:20'], ['COMMENT:ccc', wide + '\\j']),
            (['-D', '-w', '16'], ['COMMENT:m\\r', 'COMMENT:n\\r']),
            (['-D', '-w', '20'], ['COMMENT:m\\r', 'COMMENT:n\\r']),
            (['-g', '--legend-position', 'east'], []),
            (['-g', '--legend-position', 'east', '-D'], [])]:
        run('fit', *GV, LINE, *opts, *elements)
    # Bottom-up orders with `\s` lines and comments that share a line.
    for direction in ['bottomup', 'bottomup2']:
        for elements in [['COMMENT:a\\s', 'COMMENT:b\\l', 'COMMENT:c\\l'],
                         ['COMMENT:c1\\l', 'COMMENT:c2\\l', 'LINE1:x#0f0:A\\l',
                          'LINE1:x#0f0:B\\l', 'COMMENT:c3\\l',
                          'COMMENT:c4\\l'],
                         ['COMMENT:bb', 'LINE1:x#0f0:ccc', 'COMMENT:' + 'y' * 45
                          + '\\r', 'LINE1:x#0f0:sp\\j'],
                         ['LINE1:x#f00:tz\\j', 'LINE1:x#0f0:' + 'x' * 20,
                          'COMMENT:ccc\\r'],
                         ['COMMENT:a\\l', 'COMMENT:b\\l', 'TEXTALIGN:right']]:
            run('fit', *GV, LINE, '--legend-direction', direction, *elements)
    # Random combinations from a fixed seed.
    rng = random.Random(2026)
    for _ in range(80):
        run('fit', *GV, *fit_sample(rng))


def range_cases() -> None:
    """Value range rules found by black-box probes (GR-70 to GR-73)."""
    line = 'LINE1:y#ff0000'
    for opts in [['-o', '-u', '100'], ['-o', '-u', '57'], ['-o', '-u', '56'],
                 ['-o', '-l', '3.3'], ['-o', '-l', '3.4'],
                 ['-o', '-l', '5', '-u', '10', '-r']]:
        run('range', *GV, DEFY, line, *opts)
    for opts in [['-o', '-u', '5'], ['-o', '-u', '5.1'], ['-o', '-u', '6'],
                 ['-o', '-u', '9.99'], ['-o', '-l', '4e-9'],
                 ['-o', '-l', '5.1e-9'], ['-o', '-l', '6e-9']]:
        run('range', *GV, 'TICK:x#00ff00:0.5', *opts)
    for opts in [['-u', '5', '-l', '10', '-r'], ['-u', '-5', '-l', '-1', '-r'],
                 ['-u', '0', '-l', '0', '-r'], ['-y', '3:1'], ['-y', '7:2'],
                 ['-y', '0.25:1', '-u', '0.5']]:
        run('range', *GV, DEFY, line, *opts)
    for opts in [[], ['-A'], ['-o']]:
        run('range', *GV, 'CDEF:c=x,INF,*', 'LINE1:c#ff0000', *opts)
        run('range', *GV, 'CDEF:c=x,-1,*,0,*', 'LINE1:c#ff0000', *opts)
    # Limits that overflow the range are drawn; only an infinite limit
    # abandons the graph (GR-21).
    for opts in [['-u', '1.7e308'], ['-l', '-1.7e308'],
                 ['-u', '1e308', '-l', '-1e308'],
                 ['-u', '1e308', '-l', '-1e308', '-r']]:
        run('range', *GV, 'LINE1:x#ff0000:a', *opts)
    # --alt-autoscale with ranges narrower than the magnitude's floor.
    for opts in [['-A'], ['-A', '-b', '1024'], ['-J'], ['-M']]:
        for low, high in [('0.1', '0.2'), ('5', '5.001'), ('1000', '1001'),
                          ('0.0001', '0.0002'), ('-0.001', '0.001'),
                          ('1', '1.0199'), ('-0.2', '-0.1')]:
            run('range', *GV, f'CDEF:c=x,10,LT,{low},{high},IF',
                'LINE1:c#ff0000', *opts)


def prep_cases() -> None:
    """Data preparation: fetch steps, reduction, windows of CDEFs and
    VDEFs, SHIFT and the export grid (GR-44, GR-47 to GR-49)."""
    window = ['--start', '1000003600', '--end', '1000021600']
    odd = ['--start', '1000003700', '--end', '1000021500']
    xp = ['xport'] + window
    da = 'DEF:a=d.rrd:x:AVERAGE'
    for opts in ['', ':step=600', ':step=900', ':step=1000', ':step=1800',
                 ':step=3600', ':step=7200', ':step=86400',
                 ':step=900:reduce=MAX', ':step=900:reduce=MIN',
                 ':step=900:reduce=LAST', ':step=900:reduce=AVERAGE']:
        run('prep', *xp, da + opts, 'XPORT:a')
        run('prep', 'xport', *odd, da + opts, 'XPORT:a')
    for cf in ['MAX', 'MIN', 'LAST']:
        for step in ['', ':step=600', ':step=1800', ':step=5400']:
            run('prep', *xp, f'DEF:a=d.rrd:x:{cf}{step}', 'XPORT:a')
    for opts in [['--step', '900'], ['--step', '1000'], ['-m', '10'],
                 ['-m', '25'], ['--step', '7200']]:
        run('prep', *xp, *opts, da, 'XPORT:a')
    # Windows and steps of DEFs combined in a CDEF and exported together.
    for second in [':step=1800', ':step=900', ':step=600:start=1000007200',
                   ':end=1000014400', ':start=1000000000:end=1000043200',
                   ':start=1000007500:end=1000014500:step=900']:
        b = 'DEF:b=d.rrd:x:AVERAGE' + second
        run('prep', *xp, da, b, 'CDEF:c=a,b,+', 'XPORT:c')
        run('prep', *xp, da, b, 'XPORT:a', 'XPORT:b')
        run('prep', *xp, b, 'XPORT:b')
    # VDEF and PRINT read the whole series of their DEF.
    for b in ['DEF:b=d.rrd:x:AVERAGE:start=1000010000:end=1000012000',
              'DEF:b=d.rrd:x:AVERAGE:step=1800',
              'DEF:b=d.rrd:x:AVERAGE:start=1000000000:end=1000086400']:
        run('prep', 'graph', '/dev/null', *window, b, 'VDEF:v=b,AVERAGE',
            'VDEF:w=b,MAXIMUM', 'VDEF:f=b,FIRST', 'VDEF:l=b,LAST',
            'PRINT:v:%.6lf', 'PRINT:w:%.6lf', 'PRINT:w:%s:strftime',
            'PRINT:f:%s:strftime', 'PRINT:l:%s:strftime',
            'PRINT:b:AVERAGE:%.6lf', 'PRINT:b:MAX:%.6lf',
            'PRINT:b:LAST:%.6lf')
    # SHIFT by offsets that are and are not whole steps.
    for offset in ['30', '150', '300', '-300', '450', '-450', '1800',
                   '-1800']:
        run('prep', *xp, da, f'SHIFT:a:{offset}', 'XPORT:a')
        run('prep', *xp, da + ':step=900', f'SHIFT:a:{offset}', 'XPORT:a')
    run('prep', *xp, da, 'DEF:b=d.rrd:x:AVERAGE', 'SHIFT:a:600',
        'CDEF:c=a,b,-', 'XPORT:c', 'XPORT:a')
    # Data exports of a graph follow its width.
    for width in ['20', '60', '100']:
        run('prep', 'graph', '-', *window, '-w', width, '-a', 'CSV', da,
            'LINE1:a#f00:a')
    # A graph area one pixel wide (full-size mode with a small width)
    # under --alt-autoscale; the image step is the whole window (GR-47,
    # GR-71).
    for opts in [['-w', '10'], ['-w', '40'], ['-w', '60']]:
        run('prep', 'graphv', '/dev/null', *window, '-D', *opts, '-h', '100',
            '-A', da, 'LINE1:a#f00')
    run('prep', 'graphv', '/dev/null', *window, '-D', '-w', '10', '-h',
        '100', '-A', da + ':step=1800', 'LINE1:a#f00')
    # DEF windows that start or end inside a step of the archive (GR-48).
    for second in [':start=1000007450', ':end=1000014450',
                   ':start=1000007450:end=1000014450',
                   ':start=1000007450:end=1000014450:step=900']:
        b = 'DEF:b=d.rrd:x:AVERAGE' + second
        run('prep', *xp, da, b, 'CDEF:c=a,b,+', 'XPORT:c')
        run('prep', *xp, da, b, 'XPORT:a', 'XPORT:b')
    run('prep', 'graph', '/dev/null', *window,
        'DEF:b=d.rrd:x:AVERAGE:start=1000007450:end=1000014450',
        'VDEF:f=b,FIRST', 'VDEF:l=b,LAST', 'PRINT:f:%s:strftime',
        'PRINT:l:%s:strftime', 'PRINT:b:AVERAGE:%.6lf')
    # A step= finer than the image step does not refine the DEF (GR-47).
    run('prep', 'xport', *window, '-m', '10', da + ':step=300', 'XPORT:a')
    run('prep', 'xport', *window, '-m', '10', da + ':step=600', 'XPORT:a')
    run('prep', 'graph', '/dev/null', *window, '-w', '10',
        da + ':step=300', 'PRINT:a:AVERAGE:%lf', 'VDEF:v=a,FIRST',
        'PRINT:v:%s:strftime')
    run('prep', 'graph', '-', *window, '-w', '10', da + ':step=300',
        'LINE1:a#f00:a', '-a', 'CSV')


def up_cases() -> None:
    """`\\u` lines after and between other lines (GR-66)."""
    lines = {
        'a': 'COMMENT:a\\l', 'b': 'COMMENT:b\\l', 'c': 'COMMENT:c\\l',
        'u': 'COMMENT:\\u', 'bu': 'COMMENT:b\\u',
    }
    for size in ['6', '8', '10', '11']:
        for names in [['a', 'b', 'u'], ['a', 'b', 'u', 'u'], ['a', 'u'],
                      ['u', 'a'], ['a', 'b', 'u', 'c'], ['a', 'bu'],
                      ['u', 'a', 'b']]:
            run('up', *GV, LINE, '-n', f'LEGEND:{size}',
                *[lines[name] for name in names])


def upmix_cases() -> None:
    """Runs of `\\u` lines at the start and the end of a legend, and
    `\\u` with `\\s` (GR-66)."""
    lines = {
        'a': 'COMMENT:a\\l', 'b': 'COMMENT:b\\l', 'c': 'COMMENT:c\\l',
        'u': 'COMMENT:\\u', 'bu': 'COMMENT:b\\u', 's': 'COMMENT:\\s',
    }
    for size in ['5', '7', '7.5', '8', '10']:
        for names in [['u'], ['u', 'u'], ['u', 'u', 'a', 'b'],
                      ['a', 'b', 'c', 'u', 'u', 'u'],
                      ['u', 'u', 'u', 'a', 'b', 'u'], ['u', 'bu'],
                      ['a', 'bu', 'u'], ['u', 's'], ['s', 'u'],
                      ['u', 'u', 's', 's', 'a', 'a']]:
            run('upmix', *GV, LINE, '-n', f'LEGEND:{size}',
                *[lines[name] for name in names])
    for extra in [['--legend-position', 'north'], ['--full-size-mode'],
                  ['--legend-direction', 'bottomup']]:
        run('upmix', *GV, LINE, '-n', 'LEGEND:7', *extra,
            lines['u'], lines['u'], lines['a'], lines['b'])


def scale_cases() -> None:
    transforms = ['x', 'x,1000000,*', 'x,0.001,*', 'x,3,-', 'x,-1,*',
                  '0,x,*,7,+', '0,x,*', 'x,1e-9,*', 'x,1e12,*',
                  'x,UN,UNKN,x,IF,100,+', '0,x,*,UNKN,+', 'x,1,+,LOG',
                  'x,10,/,1,+', '0,x,*,INF,+', 'x,1024,*,1024,*']
    for expr in transforms:
        for opts in [[], ['-A'], ['-J'], ['-M'], ['-Y'], ['-o'],
                     ['-b', '1024'], ['-u', '1000', '-l', '-1000'],
                     ['-u', '1', '-l', '0', '-r'], ['-X', '3'],
                     ['--alt-y-mrtg']]:
            run('scale', *GV, f'CDEF:c={expr}', 'LINE1:c#ff0000', *opts)
    for opts in [['-u', '10'], ['-l', '-10'], ['-u', '10', '-l', '-10'],
                 ['-u', '2', '-l', '1', '-r'],
                 ['-u', '2', '-l', '1', '-r', '--allow-shrink'],
                 ['-u', '100', '-l', '0', '-r', '--allow-shrink'],
                 ['-u', '100', '-r'], ['-l', '-100', '-r'],
                 ['-u', '5', '-l', '10'], ['-u', '5', '-l', '5'],
                 ['-u', '5', '-l', '5', '-r'], ['-o', '-l', '0'],
                 ['-o', '-l', '-1'], ['-o', '-l', '1e-3'],
                 ['-o', '-u', '1e6'], ['-o', '--units=si'],
                 ['-A', '-u', '100'], ['-J', '-l', '-100'],
                 ['-M', '-u', '100'], ['-Y', '-u', '33'],
                 ['-X', '-3'], ['-X', '6'], ['-L', '3'],
                 ['-y', '2:1'], ['-y', '0.5:4'], ['-y', '1:1', '-u', '3']]:
        run('scale', *GV, DEFY, 'LINE1:y#ff0000', *opts)
    for elements in [['LINE1:x#ff0000:a', 'LINE1:y#00ff00:b:skipscale'],
                     ['AREA:x#ff0000:a', 'AREA:x#00ff00:b:STACK'],
                     ['LINE1:x#ff0000', 'LINE1:y#00ff00::STACK'],
                     ['LINE1:x', 'LINE1:y#00ff00::STACK'],
                     ['HRULE:500#0000ff', 'LINE1:x#ff0000'],
                     ['HRULE:5#0000ff'], ['VRULE:1000000300#0000ff'],
                     ['TICK:x#0000ff:1'], ['GPRINT:x:AVERAGE:%lf'],
                     ['LINE1:x#ff0000:a:skipscale'],
                     ['AREA:x#ff0000:a:skipscale', 'LINE1:y#00ff00']]:
        run('scale', *GV, DEFY, *elements)
    for opts in [[], ['-A'], ['-o'], ['-Y']]:
        run('scale', *DV, 'LINE1:a#ff0000', 'LINE1:b#0000ff', *opts)
        run('scale', *DV, 'CDEF:c=a,1000,*', 'LINE1:c#ff0000', *opts)
        run('scale', 'graphv', '/dev/null', *RANGE, 'DEF:e=e.rrd:x:AVERAGE',
            'LINE1:e#ff0000', *opts)


# ------------------------------------------------------- data formats

def data_cases() -> None:
    elements = [DEFY, 'CDEF:c=x,y,+', 'LINE1:x#ff0000:xx',
                'LINE1:y#00ff00:yy', 'AREA:c#0000ff', 'VDEF:v=x,MAXIMUM',
                'PRINT:v:%lf', 'GPRINT:v:%lf', 'COMMENT:hello']
    for fmt in ['XML', 'XMLENUM', 'JSON', 'JSONTIME', 'CSV', 'TSV', 'SSV']:
        run('data', 'graph', '-', *RANGE, DEFX, *elements, '-a', fmt)
        run('data', 'graphv', '-', *RANGE, DEFX, *elements, '-a', fmt)
        run('data', 'graph', '/dev/null', *RANGE, DEFX, *elements, '-a', fmt)
        written('data', ['graph', 'out.txt', *RANGE, DEFX, *elements,
                         '-a', fmt], 'out.txt')
        run('data', 'graph', '-', *RANGE, DEFX, *elements, '-a', fmt,
            '-x', 'MINUTE:1:MINUTE:5:MINUTE:5:0:%Y-%m-%d %H:%M:%S')
        run('data', 'graph', '-', *RANGE, DEFX, *elements, '-a', fmt, '-S',
            '300')
        written('data', ['graph', 'nodir/out.txt', *RANGE, DEFX, *elements,
                         '-a', fmt], 'nodir/out.txt')
    run('data', 'graph', '-', *RANGE, DEFX, 'LINE1:x#ff0000', '-a', 'CSV',
        '-x', 'none')
    run('data', 'graph', '-', *RANGE, DEFX, 'LINE1:x#ff0000:a,b"c',
        '-a', 'CSV')
    run('data', 'graph', '-', *RANGE, DEFX, 'LINE1:x#ff0000:a<b>&c',
        '-a', 'XML')
    run('data', 'graph', '-', *RANGE, DEFX, 'LINE1:x#ff0000:a"b\\c',
        '-a', 'JSON')
    run('data', 'graph', '-', *RANGE, DEFX, 'LINE1:x', '-a', 'CSV')
    run('data', 'graph', '-', *RANGE, DEFX, 'TICK:x#ff0000:0.5:t', '-a',
        'CSV')
    run('data', 'graph', '-', *RANGE, DEFX, 'XPORT:x:xp', '-a', 'CSV')
    run('data', 'graph', '-', *RANGE, DEFX, 'PRINT:x:MAX:%lf', '-a', 'CSV')
    run('data', 'graph', '-', *RANGE, DEFX, '-a', 'CSV')
    run('data', 'graph', '-', *RANGE, DEFX, 'SHIFT:x:120', 'LINE1:x#f00:s',
        '-a', 'CSV')
    run('data', 'graph', '-', *RANGE, DEFX, 'LINE1:x#f00:s', '-a', 'CSV',
        '-w', '5')
    run('data', 'graph', '-', *DRANGE, 'DEF:a=d.rrd:x:AVERAGE',
        'LINE1:a#f00:s', '-a', 'JSON', '-w', '10')
    run('data', 'graphv', '-', *RANGE, DEFX, 'LINE1:x#ff0000:xx',
        '--add-jsontime')
    run('data', 'graphv', '/dev/null', *RANGE, DEFX, 'LINE1:x#ff0000:xx',
        '--add-jsontime')
    run('data', 'graph', '-', *RANGE, DEFX, 'LINE1:x#ff0000:xx',
        '--add-jsontime')
    # Columns follow element order; TICK is never a column and a stacked
    # element exports its own values (GR-94).
    run('data', 'graph', '-', *RANGE, DEFX, DEFY, 'CDEF:c=x,y,+',
        'LINE1:y#f00:yy', 'XPORT:x:xx', 'AREA:c#0f0:cc', 'LINE1:x#00f',
        'TICK:x#f00:0.5:tt', 'XPORT:y', '-a', 'CSV', '-w', '10', '-S', '300')
    run('data', 'graph', '-', *RANGE, DEFX, 'LINE1:x#f00:a',
        'LINE1:x#f00:a:STACK', 'AREA:x#00f::STACK', '-a', 'CSV', '-w', '10',
        '-S', '300')


def xport_cases() -> None:
    xp = ['xport'] + RANGE
    for opts in [[], ['--json'], ['-t'], ['--showtime'], ['--enumds'],
                 ['--json', '-t'], ['--json', '--enumds'], ['-m', '5'],
                 ['--maxrows', '5'], ['-m', '1'], ['-m', '0'], ['-m', '-1'],
                 ['-m', 'abc'], ['-m', '10000'], ['--step', '120'],
                 ['-S', '120'], ['--step', '0'], ['--step', 'abc'],
                 ['--step', '1'], ['--step', '600'], ['--bogus'], ['-w', '5'],
                 ['--width', '5'], ['-d', 'unix:/nonexistent/sock'],
                 ['--daemon', ''], ['-a', 'CSV'], ['--imgformat', 'JSON'],
                 ['--json=1'], ['-x'], ['--title', 'x'], ['-j'],
                 ['--utc'], ['-e', 'start+5min'], ['--end', T0]]:
        run('xport', *xp, *opts, DEFX, DEFY, 'CDEF:c=x,y,+', 'XPORT:x:xx',
            'XPORT:c:sum')
    for elements in [[DEFX], [DEFX, 'XPORT:x'], [DEFX, 'XPORT:x:'],
                     [DEFX, 'XPORT:x:a:b'], [DEFX, 'XPORT:x:a\\:b'],
                     [DEFX, 'XPORT:nope'], [DEFX, 'XPORT:'], [DEFX, 'XPORT'],
                     [DEFX, 'VDEF:v=x,AVERAGE', 'XPORT:v'],
                     [DEFX, 'XPORT:x:a<b>&"c'], [DEFX, 'XPORT:x:\xe9'],
                     ['XPORT:x', DEFX], [DEFX, 'XPORT:x', 'XPORT:x'],
                     [DEFX, 'DEF:z=d.rrd:x:AVERAGE', 'XPORT:x', 'XPORT:z'],
                     [DEFX, 'DEF:z=f.rrd:x:AVERAGE:step=300', 'XPORT:x',
                      'XPORT:z'],
                     [DEFX, 'SHIFT:x:60', 'XPORT:x'],
                     ['DEF:x=missing.rrd:x:AVERAGE', 'XPORT:x'],
                     [DEFX, 'CDEF:c=x,+', 'XPORT:c'],
                     ['DEF:x=e.rrd:x:AVERAGE', 'XPORT:x'],
                     [DEFX, 'FOO:x', 'XPORT:x'],
                     [DEFX] + [f'XPORT:x:c{i}' for i in range(12)]]:
        run('xport', *xp, *elements)
        run('xport', *xp, '--json', '-t', *elements)
    run('xport', 'xport')
    run('xport', 'xport', DEFX)
    run('xport', 'xport', *RANGE)
    run('xport', 'xport', *RANGE, 'XPORT:x')
    run('xport', 'xport', '-s', T0, '-e', T1, DEFX, 'XPORT:x', '-a', 'XML')
    # Column order is XPORT order, not definition order (GR-94).
    for opts in [[], ['--json']]:
        run('xport', *xp, '-m', '10', *opts, DEFX, DEFY, 'CDEF:c=x,y,+',
            'XPORT:c:cc', 'LINE1:x#f00:ll', 'XPORT:x', 'XPORT:c:again')
        run('xport', *xp, '-m', '10', *opts, DEFX, DEFY, 'XPORT:y:y',
            'XPORT:x:x')


def output_cases() -> None:
    elements = [DEFX, LINE + ':x', 'VDEF:v=x,MAXIMUM', 'PRINT:v:%lf']
    written('out', ['graph', 'out.png', *RANGE, *elements], 'out.png')
    written('out', ['graphv', 'out.png', *RANGE, *elements], 'out.png')
    written('out', ['graph', 'sub/out.png', *RANGE, *elements],
            'sub/out.png')
    written('out', ['graph', 'nodir/out.png', *RANGE, *elements],
            'nodir/out.png')
    written('out', ['graph', 'sub', *RANGE, *elements], 'sub')
    written('out', ['graph', 'out.png', *RANGE, DEFX, 'FOO:x'], 'out.png')
    written('out', ['graph', 'out.png', *RANGE, DEFX,
                    'PRINT:x:MAX:%d'], 'out.png')
    written('out', ['graph', 'out.png', *RANGE, DEFX], 'out.png')
    written('out', ['graph', 'out.png', *RANGE, DEFX, 'PRINT:x:MAX:%lf'],
            'out.png')
    written('out', ['graph', 'out.png', *RANGE, '-w', '0', *elements],
            'out.png')
    written('out', ['graph', 'out.png', *RANGE, '-m', '2', *elements],
            'out.png')
    written('out', ['graph', 'out.png', *RANGE, '-j', '-h', '20',
                    *elements], 'out.png')
    written('out', ['graph', 'out.svg', *RANGE, '-a', 'SVG', *elements],
            'out.svg', tags=['rd-006'])
    run('out', 'graph', '-', *RANGE, *elements)
    run('out', 'graphv', '-', *RANGE, *elements)
    run('out', 'graph', '-', *RANGE, '-a', 'SVG', *elements,
        tags=['rd-006'])
    run('out', 'graph', '-', *RANGE, '-a', 'PDF', *elements,
        tags=['rd-006'])
    run('out', 'graph', '-', *RANGE, '-a', 'EPS', *elements,
        tags=['rd-006'])
    run('out', 'graphv', '-', *RANGE, '-a', 'SVG', *elements,
        tags=['rd-006'])
    run('out', 'graph', '-', *RANGE, '-m', '2', *elements)
    run('out', 'graph', '-', *RANGE, '-f', '%s %lu %lu', *elements)
    run('out', 'graph', 'out.png', *RANGE, '-f', '%s %lu %lu', *elements)
    run('out', 'graph', 'out.png', *RANGE, '-f',
        '<IMG SRC="%s" WIDTH="%lu" HEIGHT="%lu">', '-m', '2', *elements)
    run('out', 'graphv', 'out.png', *RANGE, '-f', '%s %lu %lu', *elements)
    run('out', 'graph', '/dev/null', *RANGE, '-f', '%s', '-a', 'CSV',
        *elements)
    # --lazy: an existing, newer file is left alone.
    case('out', {'args': ['graph', 'out.png', *RANGE, *elements]},
         {'args': ['graph', 'out.png', '-z', *RANGE, *elements],
          'inspect': ['out.png']})
    case('out', {'args': ['graph', 'out.png', *RANGE, '-w', '200',
                          *elements]},
         {'args': ['graph', 'out.png', '-z', *RANGE, *elements],
          'inspect': ['out.png']})
    case('out', {'args': ['graph', 'out.png', '-z', *RANGE, *elements],
                 'inspect': ['out.png']})
    case('out', {'args': ['graph', 'out.png', *RANGE, *elements]},
         {'args': ['graphv', 'out.png', '-z', *RANGE, *elements],
          'inspect': ['out.png']})
    case('out', {'args': ['graph', 'out.png', *RANGE, *elements]},
         {'args': ['graph', 'out.png', '-z', '-f', '%s %lu %lu', *RANGE,
                   *elements],
          'inspect': ['out.png']})
    case('out', {'args': ['graph', 'out.png', *RANGE, '-j', *elements]},
         {'args': ['graph', 'out.png', '-z', '-w', '200', *RANGE,
                   *elements],
          'inspect': ['out.png']})
    written('out', ['graph', 'notes.txt', '-z', *RANGE, *elements],
            'notes.txt')
    # An existing file is replaced.
    written('out', ['graph', 'notes.txt', *RANGE, *elements], 'notes.txt')


def limit_cases() -> None:
    elements = [DEFX, LINE]
    for opts in [['-w', '32686', '-h', '10'], ['-w', '32687', '-h', '10'],
                 ['-w', '32767', '-h', '10'], ['-w', '32768', '-h', '10'],
                 ['-D', '-w', '32767', '-h', '100'],
                 ['-D', '-w', '32768', '-h', '100'],
                 ['-D', '-w', '100', '-h', '32767'],
                 ['-j', '-w', '32767', '-h', '10'],
                 ['-j', '-w', '32768', '-h', '10'],
                 ['-h', '32000'], ['-m', '100'], ['-m', '68'], ['-m', '69'],
                 ['-D', '-w', '4096', '-h', '4096'],
                 ['-D', '-w', '4097', '-h', '4096'],
                 ['-D', '-w', '5000', '-h', '4000'],
                 ['-a', 'CSV', '-w', '100000']]:
        run('limit', 'graph', '/dev/null', *RANGE, *opts, *elements)
    for opts in [['-D', '-w', '4096', '-h', '4096'],
                 ['-D', '-w', '4097', '-h', '4096']]:
        run('limit', 'graphv', '/dev/null', *RANGE, *opts, *elements)
    # Collected fetches: 10,000,000 rows of a 60 s archive.
    for end in ['1600000000', '1600000060', '1600000120']:
        run('limit', 'graph', '/dev/null', '--start', T0, '--end', end,
            'DEF:x=f.rrd:x:AVERAGE:step=60', 'PRINT:x:AVERAGE:%lf')
        run('limit', 'xport', '--start', T0, '--end', end, '-m', '10',
            'DEF:x=f.rrd:x:AVERAGE:step=60', 'XPORT:x')
    # Exactly 10,000,000 fetched rows is within the limit (GR-92). The
    # CDEF keeps the printed value off `nan`, whose text varies by libc.
    run('limit', 'graph', '/dev/null', '--start', T0, '--end', '1599999940',
        'DEF:x=f.rrd:x:AVERAGE:step=60', 'CDEF:z=x,UN,0,x,IF',
        'PRINT:z:MAX:%lf')
    run('limit', 'xport', '--start', T0, '--end', '1599999940', '-m', '10',
        'DEF:x=f.rrd:x:AVERAGE:step=60', 'XPORT:x')


def order_cases() -> None:
    """When each option is checked relative to the others (GR-17)."""
    for opts in [['--start', 'abc', '-w', '5'], ['-w', '5', '--start', 'abc'],
                 ['--start', 'end+1d', '--end', '19750101'],
                 ['--start', '19750102', '--end', '19750101'],
                 ['--start', '1000000000', '--end', '999999999', '-c', 'X#1'],
                 ['--left-axis-format', '%d', '-w', '5'],
                 ['--left-axis-format', '%d', '--start', 'end-1h',
                  '--end', 'start+1h'],
                 ['--right-axis-format', '%d', '--left-axis-format', '%e'],
                 ['--left-axis-format', '%d', '--left-axis-formatter',
                  'timestamp'],
                 ['--left-axis-formatter', 'duration', '--left-axis-format',
                  '%d'],
                 ['--imginfo', '%d', '-w', '5'],
                 ['--imginfo', '%d', '--start', 'end-1h', '--end',
                  'start+1h']]:
        run('order', 'graph', 'x', *opts)
    run('order', 'graph', '--start', 'end-1h', '--end', 'start+1h')
    run('order', 'graph', '--imginfo', '%d')
    run('order', 'graph', '/dev/null', *RANGE, '--imginfo', '%d')
    run('order', 'graph', '/dev/null', *RANGE, '--imginfo', '%d', DEFX,
        'VDEF:v=x,AVERAGE', 'PRINT:v:%d', LINE)
    run('order', 'xport', '--start', 'end+1d', '--end', '19750101',
        DEFX, 'XPORT:x')
    # The logarithmic lower limit is checked after the axis formats and
    # before the times.
    run('order', 'graph', 'x', '-l', '0', '-o', '--start', 'end-1h', '--end',
        'start+1h')
    run('order', 'graph', 'x', '-o', '-l', '0', '--left-axis-format', '%d')


def scan_cases() -> None:
    """Value scanners of --font, --color, --x-grid, --y-grid, --right-axis
    and --grid-dash (GR-22 to GR-24)."""
    for value in ['DEFAULT:.5', 'DEFAULT:+3', 'DEFAULT:nan', 'DEFAULT:inf',
                  'DEFAULT:-', 'DEFAULT:.', 'DEFAULT:e5', 'DEFAULT: 10',
                  'DEFAULT:1e', 'DEFAULT:1e+', 'DEFAULT:0x10', 'DEFAULT:0x1',
                  'DEFAULT:10y', 'DEFAULT:10yy', 'DEFAULT:10yyy',
                  'DEFAULT:1;:', 'DEFAULT:10;Arial', 'DEFAULT:10x:Arial',
                  'DEFAULT:1.2.3', 'DEFAULT:1-', 'DEFAULT:1ee',
                  'DEFAULT:1E5x', 'DEFAULT:1exyz', 'DEFAULTx:10',
                  'ABCDEFGHIJ:10', 'ABCDEFGHIJK:10', 'BOGUS:abc',
                  'BOGUS:10yyy']:
        run('scan', 'graph', 'x', '--font', value)
    for value in ['BACK#0x1020', 'BACK#0x10203', 'BACK#+10203', 'BACK#-1020',
                  'BACK#--1020', 'BACK#-', 'BACK#0X1', 'BACK#12',
                  'BACK#12345x', 'BACK#1234x', 'BACK# 123', 'BACK#  12345',
                  'A#123', 'ABCDEFGHIJ#123', 'ABCDEFGHIJK#123', 'BACK#1#2',
                  'BA_CK#123', 'BACKx#123']:
        run('scan', 'graph', 'x', '--color', value)
    for value in ['MINUTE:1.5:MINUTE:5:MINUTE:5:0:%H',
                  'MINUTE: 1:MINUTE:5:MINUTE:5:0:%H',
                  'MINUTE:+1:MINUTE:5:MINUTE:5:0:%H',
                  'MINUTE:1:FOO:5:BAR:5:0:%H',
                  'FOO:x:MINUTE:5:MINUTE:5:0:%H',
                  'MINUTE:1:MINUTE:5:MINUTE:5:1e3:%H',
                  'MINUTE:1:MINUTE:5:MINUTE:5:0x1:%H',
                  'ABCDEFGHIJK:1:MINUTE:5:MINUTE:5:0:%H',
                  'ABCDEFGHIJ:1:MINUTE:5:MINUTE:5:0:%H']:
        run('scan', 'graph', 'x', '--x-grid', value)
    for value in ['1E1:2', '1e1:2', '+1:2', '.5:2', '1e:2', ' 1:2', '1: 2',
                  '1 :2', 'nan:1', '0x1:2', '1-:2', '1.2.3:2', '1:', '1:x',
                  '1:0x2', '1:2147483648', '1:4294967297', '1:99999999999']:
        run('scan', 'graph', 'x', '--y-grid', value)
    for value in ['0x1:0', '1 :0', 'nan:0', '1:', '1-:0', '1:0-', '1:0x',
                  '1E1:1']:
        run('scan', 'graph', 'x', '--right-axis', value)
    for value in ['0x1:2', '1 :2', 'nan:1', '1-:2', '1:2-', '1e:2e', '1E1:1']:
        run('scan', 'graph', 'x', '--grid-dash', value)
    for value in ['1 :2', '0x1:2', '1: 2', '1:2:3']:
        run('scan', 'graph', 'x', '--right-axis-range', value)


def lazy_cases() -> None:
    """--lazy with fresh files the earlier step wrote (GR-84)."""
    # Two days over 400 pixels: a file counts as fresh for 432 s, so slow
    # runners do not age it out between the steps.
    elements = ['DEF:a=d.rrd:x:AVERAGE', 'LINE1:a#ff0000:a',
                'VDEF:v=a,MAXIMUM', 'PRINT:v:%lf']
    first = {'args': ['graph', 'out.png', '-w', '200', *DRANGE, *elements]}
    case('lazy', first,
         {'args': ['graphv', 'out.png', '-z', '-f', '%s %lu %lu', *DRANGE,
                   *elements], 'inspect': ['out.png']})
    case('lazy', first,
         {'args': ['graph', 'out.png', '-z', '-u', 'inf', *DRANGE,
                   *elements], 'inspect': ['out.png']})
    case('lazy', first,
         {'args': ['graph', 'out.png', '-z', '-a', 'CSV', '-w', '10',
                   *DRANGE, *elements], 'inspect': ['out.png']})
    case('lazy', {'args': ['graph', 'out.png', '-a', 'CSV', '-w', '10',
                           *DRANGE, *elements]},
         {'args': ['graph', 'out.png', '-z', *DRANGE, *elements],
          'inspect': ['out.png']})
    case('lazy', {'args': ['graph', 'out.png', '--add-jsontime', *DRANGE,
                           *elements[:1], *elements[2:]]},
         {'args': ['graph', 'out.png', '-z', *DRANGE, *elements],
          'inspect': ['out.png']})


def jsontime_cases() -> None:
    """--add-jsontime with an output file (GR-87)."""
    line = LINE + ':xx'
    written('jsontime', ['graph', 'out.png', '--add-jsontime', *RANGE,
                         DEFX, line], 'out.png')
    written('jsontime', ['graphv', 'out.png', '--add-jsontime', *RANGE,
                         DEFX, line], 'out.png')
    written('jsontime', ['graphv', 'out.png', '--add-jsontime', '-f',
                         '%s %lu %lu', *RANGE, DEFX, line], 'out.png')
    written('jsontime', ['graphv', 'out.png', '--add-jsontime', '-a', 'CSV',
                         *RANGE, DEFX, line], 'out.png')
    run('jsontime', 'graphv', '-', '--add-jsontime', '-a', 'CSV', *RANGE,
        DEFX, line)
    written('jsontime', ['graphv', 'out.png', '--add-jsontime', '-x',
                         'MINUTE:1:MINUTE:5:MINUTE:5:0:%H:%M', *RANGE,
                         DEFX, line], 'out.png')
    written('jsontime', ['graphv', 'nodir/out.png', '--add-jsontime',
                         *RANGE, DEFX, line], 'nodir/out.png')
    written('jsontime', ['graphv', 'out.png', '--add-jsontime', '-u', 'inf',
                         *RANGE, DEFX, line], 'out.png')
    written('jsontime', ['graphv', 'out.png', '--add-jsontime', *RANGE, DEFX,
                         'VDEF:v=x,MAXIMUM', 'PRINT:v:%lf'], 'out.png')
    dline = ['DEF:a=d.rrd:x:AVERAGE', 'LINE1:a#ff0000:a']
    case('jsontime', {'args': ['graph', 'out.png', *DRANGE, *dline]},
         {'args': ['graphv', 'out.png', '-z', '--add-jsontime', '-w', '10',
                   *DRANGE, *dline], 'inspect': ['out.png']})
    # Without a drawing element there is no `datapoints` key (GR-87).
    for command, name, elements in [
            ('graphv', 'out.png', ['XPORT:x:xx']),
            ('graphv', '-', ['XPORT:x:xx']),
            ('graph', 'out.png', ['XPORT:x:xx']),
            ('graphv', 'out.png', ['VDEF:v=x,MAXIMUM', 'PRINT:v:%lf',
                                   'XPORT:x:xx']),
            ('graphv', '-', ['COMMENT:hi', 'XPORT:x:xx']),
            ('graphv', 'out.png', ['SHIFT:x:60', 'XPORT:x:xx']),
            ('graphv', 'out.png', [line, 'XPORT:x:xx']),
            ('graphv', '-', ['VDEF:v=x,MAXIMUM', 'GPRINT:v:%lf',
                             'XPORT:x:xx'])]:
        written('jsontime', [command, name, '--add-jsontime', *RANGE, DEFX,
                             *elements], 'out.png')
    for name, elements in [('out.png', ['XPORT:x:xx']),
                           ('-', ['XPORT:x:xx']),
                           ('out.png', [line, 'XPORT:x:xx'])]:
        written('jsontime', ['graphv', name, '--add-jsontime', '-a', 'XML',
                             *RANGE, DEFX, *elements], 'out.png')


def xgridtime_cases() -> None:
    """The --x-grid label format in data exports (GR-86)."""
    short = ['--start', T0, '--end', '1000000180', DEFX, LINE + ':xx']
    fmt = 'MINUTE:1:MINUTE:5:MINUTE:5:0:%H:%M %Z'
    ny = {'TZ': 'America/New_York'}
    run('xgridtime', 'graph', '-', '-a', 'CSV', '-x', fmt, *short, env=ny)
    run('xgridtime', 'graph', '-', '-a', 'CSV', '-x', fmt, '--utc', *short,
        env=ny)
    run('xgridtime', 'graph', '-', '-a', 'CSV', '-x',
        'MINUTE:1:MINUTE:5:MINUTE:5:0:', *short)
    run('xgridtime', 'graph', '-', '-a', 'CSV', '-x', 'none', *short)
    run('xgridtime', 'graph', '-', '-a', 'CSV', '-x', fmt, '-x', 'none',
        *short)
    run('xgridtime', 'graph', '-', '-a', 'XML', '-x',
        'MINUTE:1:MINUTE:5:MINUTE:5:0:', *short)
    run('xgridtime', 'graph', '-', '-a', 'JSON', '-x', fmt, *short)
    run('xgridtime', 'graph', '-', '-a', 'TSV', '-x',
        'MINUTE:1:MINUTE:5:MINUTE:5:0:%%a"b', *short)
    run('xgridtime', 'xport', '--start', T0, '--end', '1000000180', DEFX,
        'XPORT:x')
    # `none` hides the grid even before a spec; the spec's format stays.
    run('xgridtime', 'graph', '-', '-a', 'CSV', '-x', 'none', '-x', fmt,
        *short)
    run('xgridtime', 'graph', '/dev/null', '-x', 'none', '-x', fmt, *short)
    run('xgridtime', 'graph', '/dev/null', '-x', fmt, '-x', 'none', *short)


def duration_cases() -> None:
    """A value format under the duration axis formatter (GR-25)."""
    bad = ['--left-axis-formatter', 'duration', '--left-axis-format', '%lf']
    rbad = ['--right-axis-formatter', 'duration', '--right-axis-format',
            '%lf']
    for opts in [bad, bad + ['-y', 'none'], bad + ['-j'], bad + ['-o'],
                 bad + ['-u', 'inf'], bad + ['-f', '%s %lu %lu'],
                 ['--left-axis-formatter', 'duration', '--left-axis-format',
                  ''],
                 ['--left-axis-formatter', 'duration', '--left-axis-format',
                  '%X'],
                 ['--left-axis-formatter', 'duration'], rbad,
                 rbad + ['--right-axis', '1:0', '-y', 'none'],
                 bad + ['-a', 'CSV']]:
        run('duration', *G, LINE, *opts)
    run('duration', *GV, LINE + ':xx', *bad)
    run('duration', *G, LINE, 'VDEF:v=x,MAXIMUM', 'PRINT:v:%lf', *bad)
    run('duration', 'graph', '-', *RANGE, DEFX, LINE, *bad)
    run('duration', 'graph', 'nodir/x.png', *RANGE, DEFX, LINE, *bad)


def repeat_cases() -> None:
    """Options that may be given once, --graph-type and -I (GR-18)."""
    for opts in [['--units', 'si', '--units', 'si'],
                 ['--units', 'si', '--units', 'si', '-w', '5'],
                 ['--units', 'xx', '--units', 'si'],
                 ['--add-jsontime', '--add-jsontime'],
                 ['-d', 'a', '-d', 'b'], ['-d', '', '--daemon', 'b'],
                 ['--lazy', '--lazy'],
                 ['--graph-type', 'TIME'], ['--graph-type', 'time'],
                 ['--graph-type', ''], ['--graph-type', 'XY'],
                 ['--graph-type', 'XY', '--graph-type', 'TIME'],
                 ['--graph-type', 'XY', '-a', 'CSV'], ['-I']]:
        run('repeat', *G, LINE, *opts)
    run('repeat', 'graph', 'x', '--graph-type', 'XY')
    run('repeat', 'graph', 'x', '--graph-type', 'XY', '-w', '5')
    run('repeat', *G, 'VDEF:v=x,MAXIMUM', 'PRINT:v:%lf', '--graph-type',
        'XY')
    run('repeat', 'xport', '-d', 'a', '-d', 'b', '-m', '5')


def ruleexport_cases() -> None:
    """HRULE and VRULE entries of the `<rules>` section (GR-99)."""
    for rules in [['HRULE:5#ff0000'], ['HRULE:5#ff0000:five'],
                  ['VDEF:v=x,MAXIMUM', 'HRULE:v#ff0000'],
                  ['VRULE:1000000300#ff0000'],
                  ['VDEF:v=x,MAXIMUM', 'VRULE:v#ff0000'],
                  ['HRULE:-2.5#ff0000', 'VRULE:1000000300#ff0000',
                   'HRULE:1e3#00ff00']]:
        for opts in [[], ['--json']]:
            run('ruleexport', 'xport', *RANGE, *opts, DEFX, 'XPORT:x:xx',
                *rules)
        for fmt in ['XML', 'JSON']:
            run('ruleexport', 'graph', '-', *RANGE, DEFX, 'LINE1:x#ff0000:xx',
                *rules, '-a', fmt)


def exportdoc_cases() -> None:
    """The byte layout of the export documents and of the graphv keys
    (GR-102 to GR-107): which meta sections appear and how they are
    joined, the element kinds, value text and string escaping."""
    short = ['--start', T0, '--end', '1000000180']
    meta = {'P': 'PRINT:x:AVERAGE:p%2.0lf', 'G': 'COMMENT:c',
            'R': 'HRULE:5#00ff00'}
    for combo in ['', 'P', 'G', 'R', 'PG', 'PR', 'GR', 'PGR']:
        extra = [meta[key] for key in combo]
        run('exportdoc', 'xport', *short, '--json', DEFX, 'XPORT:x:xx',
            *extra)
        run('exportdoc', 'xport', *short, DEFX, 'XPORT:x:xx', *extra)
    kinds = ['LINE1:x#ff0000:L1', 'LINE3:x#ff0000:L3', 'AREA:x#ff0000:AR',
             'STACK:x#ff0000:ST', 'LINE1:x#ff0000:L', 'STACK:x#00ff00:S',
             'TICK:x#000000:1:TK', 'HRULE:5#00ff00:HR',
             'VRULE:1000000060#00ff00:VR', 'GPRINT:x:LAST:G%2.0lf',
             'COMMENT:CM', 'TEXTALIGN:left', 'LINE1:x#ff0000',
             'AREA:x#ff0000']
    run('exportdoc', 'xport', *short, DEFX, 'XPORT:x', *kinds)
    run('exportdoc', 'xport', *short, '--json', DEFX, 'XPORT:x', *kinds)
    for legend in ['q"b', 'b\\s', 'n\nl', 't\tt', 'r\rr', 'f\ff', 'b\bb',
                   'c\x01c', 'c\x1fc', 'd\x7fd', 's/l', 'u\u00e9u', "a'<&>"]:
        run('exportdoc', 'xport', *short, '--json', DEFX, f'XPORT:x:{legend}')
    run('exportdoc', 'xport', *short, '--json', DEFX, 'XPORT:x',
        'PRINT:x:AVERAGE:p"r\\%2.0lf', 'COMMENT:q"b\tt')
    run('exportdoc', 'xport', *short, DEFX, 'XPORT:x:q"b<&>')
    for fmt in ['CSV', 'TSV', 'SSV']:
        run('exportdoc', 'graph', '-', *short, DEFX, 'LINE1:x#ff0000:x\ty"z',
            '-a', fmt)
    infinite = ['CDEF:p=x,0,/', 'CDEF:n=x,-1,*,0,/']
    run('exportdoc', 'xport', *short, DEFX, *infinite, 'XPORT:p', 'XPORT:n')
    run('exportdoc', 'xport', *short, '--json', DEFX, *infinite, 'XPORT:p',
        'XPORT:n')
    for fmt in ['CSV', 'XML', 'JSON', 'JSONTIME']:
        run('exportdoc', 'graph', '-', *short, DEFX, *infinite,
            'LINE1:p#ff0000:p', 'LINE1:n#0000ff:n', '-a', fmt)
    for opts in [['--json', '--enumds'], ['--json', '-t'],
                 ['--json', '--enumds', '-t'], ['--enumds', '-t']]:
        run('exportdoc', 'xport', *short, *opts, DEFX, 'XPORT:x',
            'XPORT:x:b')
    run('exportdoc', 'graphv', 'o.png', *short, DEFX,
        'PRINT:x:AVERAGE:q"b %2.0lf', 'LINE1:x#ff0000:L"x', 'COMMENT:c\tt',
        'COMMENT:z\\ w', '--imginfo', '<img "%s" %lu %lu>')
    run('exportdoc', 'graph', '-', *short, DEFX, 'LINE1:x#ff0000:L',
        'AREA:x#00ff00', 'STACK:x#0000ff', '-a', 'XMLENUM')
    # Leading white space of column names and LINE entries (GR-108).
    for legend in ['  two', '\tt', '\nn', '\x0bv', '\x0cf', '\rr', ' i n']:
        run('exportdoc', 'xport', *short, DEFX, f'XPORT:x:{legend}',
            f'LINE1:x#ff0000:{legend}', f'AREA:x#00ff00:{legend}',
            f'COMMENT:{legend}')
        run('exportdoc', 'graph', '-', *short, DEFX,
            f'LINE1:x#ff0000:{legend}', '-a', 'CSV')
    # Time labels longer than the label buffer (GR-109).
    # From 254 bytes the label overflows the reference's buffer on Linux,
    # where the result depends on the C library and on memory: undefined.
    for size in [250, 253, 254, 255, 274, 480]:
        run('exportdoc', 'graph', '-', *short, DEFX, 'LINE1:x#ff0000:x',
            '--x-grid', 'MINUTE:1:MINUTE:1:MINUTE:1:0:' + 'L' * (size - 2)
            + '%M', '-a', 'CSV', tags=['undefined'] if size >= 254 else None)
    # A print format the numeric check refuses (GR-110).
    vmax = 'VDEF:v=x,MAXIMUM'
    for item in ['PRINT:v:%Y:valstrftime', 'GPRINT:v:%H:valstrfduration',
                 'PRINT:v:%s%%']:
        run('exportdoc', 'xport', *short, DEFX, vmax, 'XPORT:x', item)
        run('exportdoc', 'xport', *short, '--json', DEFX, vmax, 'XPORT:x',
            item)
        run('exportdoc', 'graph', '-', *short, DEFX, vmax,
            'LINE1:x#ff0000:x', item, '-a', 'XML')
        written('exportdoc', ['graph', 'o.xml', *short, DEFX, vmax,
                              'LINE1:x#ff0000:x', item, '-a', 'XML'], 'o.xml')
        run('exportdoc', 'graph', '-', *short, DEFX, vmax,
            'LINE1:x#ff0000:x', item, '-a', 'CSV')
    # `:strftime` over a VDEF without a time (GR-111).
    vavg = 'VDEF:a=x,AVERAGE'
    for items in [['PRINT:a:%H%M:strftime'],
                  ['PRINT:v:%H%M:strftime', 'PRINT:a:%H%M:strftime'],
                  ['PRINT:v:%3.1lf', 'PRINT:a:%H%M:strftime'],
                  ['PRINT:v:%H%M:strftime', 'GPRINT:a:%M:strftime',
                   'PRINT:a:%3.1lf', 'PRINT:a:%S:strftime']]:
        run('exportdoc', 'xport', *short, DEFX, vmax, vavg, 'XPORT:x', *items)
    # A label cut inside a multi-byte character keeps the raw bytes (GR-109).
    for fmt in ['CSV', 'JSON']:
        run('exportdoc', 'graph', '-', *short, DEFX, 'LINE1:x#ff0000:x',
            '--x-grid', 'MINUTE:1:MINUTE:1:MINUTE:1:0:' + 'L' * 253 + '\u00e9%M',
            '-a', fmt, tags=['undefined'] if fmt == 'CSV' else None)
    # --add-jsontime repeats the print output (GR-87).
    prints = ['PRINT:x:AVERAGE:%lf', 'PRINT:x:MAX:m%lf']
    for command in ['graph', 'graphv']:
        written('exportdoc', [command, 'o.out', '--add-jsontime', *short, DEFX,
                              'LINE1:x#ff0000:l', *prints], 'o.out')
        run('exportdoc', command, '-', '--add-jsontime', *short, DEFX,
            'LINE1:x#ff0000:l', *prints)
    # No exportable element: a missing output file is created empty (GR-86,
    # GR-87).
    for command in ['graph', 'graphv']:
        for opts in [['--add-jsontime'], ['-a', 'JSON'], ['-a', 'CSV']]:
            written('exportdoc', [command, 'new.out', *opts, *short, DEFX,
                                  prints[0]], 'new.out')
    # The start and end meta lines are limited to 255 bytes (GR-112).
    for size in [235, 236, 238, 239, 241]:
        for fmt in ['XML', 'JSON']:
            run('exportdoc', 'graph', '-', *short, DEFX, 'LINE1:x#ff0000:x',
                '--x-grid', 'MINUTE:1:MINUTE:1:MINUTE:1:0:' + 'L' * size,
                '-a', fmt)
    # JSONTIME row labels are not cut (GR-109, GR-112).
    for size in [255, 260]:
        run('exportdoc', 'graph', '-', *short, DEFX, 'LINE1:x#ff0000:x',
            '--x-grid', 'MINUTE:1:MINUTE:1:MINUTE:1:0:' + 'L' * size,
            '-a', 'JSONTIME')
    # A data export to a file opens it before the data are read (GR-86).
    missing = 'DEF:x=nope.rrd:x:AVERAGE'
    for command, out, opts, defs in [
            ('graph', 'new.out', ['-a', 'CSV'], [missing]),
            ('graph', 'new.out', ['-a', 'JSON'], ['DEF:x=f.rrd:nods:AVERAGE']),
            ('graph', 'new.out', ['-a', 'XML'], [DEFX, 'CDEF:z=x,POP,POP']),
            ('graph', 'notes.txt', ['-a', 'XML'], [missing]),
            ('graphv', 'new.out', ['-a', 'JSON'], [missing]),
            ('graph', 'new.out', ['-a', 'CSV'], [DEFX, 'LINE1:q#ff0000']),
            ('graph', 'new.out', ['-a', 'PNG'], [missing]),
            ('graph', 'new.out', ['--add-jsontime'], [missing])]:
        line = [] if any(d.startswith('LINE') for d in defs) else \
            ['LINE1:x#ff0000:l' if 'CDEF:z' not in defs[-1] else 'LINE1:z#ff0000:l']
        written('exportdoc', [command, out, *opts, *short, *defs, *line], out)


# Groups added after the first capture; --add appends them to the table
# without regenerating the others.
LATER_GROUPS = ['order', 'scan', 'lazy', 'jsontime', 'xgridtime', 'duration',
                'repeat', 'ruleexport', 'exportdoc']


def all_cases() -> list[dict]:
    CASES.clear()
    option_cases()
    numeric_cases()
    value_cases()
    time_cases()
    def_cases()
    cdef_cases()
    vdef_cases()
    line_cases()
    area_cases()
    tick_cases()
    print_cases()
    comment_cases()
    rule_cases()
    shift_cases()
    textalign_cases()
    misc_element_cases()
    layout_cases()
    legend_cases()
    fit_cases()
    range_cases()
    up_cases()
    upmix_cases()
    prep_cases()
    scale_cases()
    data_cases()
    xport_cases()
    output_cases()
    limit_cases()
    order_cases()
    scan_cases()
    lazy_cases()
    jsontime_cases()
    xgridtime_cases()
    duration_cases()
    repeat_cases()
    ruleexport_cases()
    exportdoc_cases()
    counters: dict[str, int] = {}
    for entry in CASES:
        n = counters.get(entry['group'], 0) + 1
        counters[entry['group']] = n
        entry['id'] = f'graph-{entry["group"]}-{n:03d}'
    return CASES


# ------------------------------------------------------------ execution

def image_tag(data: bytes) -> tuple[str, int] | None:
    """The placeholder for an image at the start of `data` and its length."""
    if data.startswith(PNG_MAGIC):
        width = int.from_bytes(data[16:20], 'big')
        height = int.from_bytes(data[20:24], 'big')
        end = data.find(b'IEND')
        length = end + 8 if end >= 0 else len(data)
        return f'<PNG {width}x{height}>', length
    if data.startswith(b'%PDF'):
        end = data.rfind(b'%%EOF')
        return '<PDF>', (end + 6 if end >= 0 else len(data))
    if data.startswith(b'%!PS'):
        end = data.rfind(b'%%EOF')
        return '<EPS>', (end + 6 if end >= 0 else len(data))
    if data.startswith(b'<?xml') and b'<svg' in data[:400]:
        end = data.find(b'</svg>')
        return '<SVG>', (end + 7 if end >= 0 else len(data))
    return None


def normalize_bytes(data: bytes, cwd: Path) -> str:
    """Replaces image bytes with placeholders, then normalizes the text."""
    out = bytearray()
    position = 0
    while position < len(data):
        found = None
        for magic in (PNG_MAGIC, b'%PDF', b'%!PS', b'<?xml'):
            index = data.find(magic, position)
            if index >= 0 and (found is None or index < found):
                head = data[index:index + 400]
                if magic == b'<?xml' and b'<svg' not in head:
                    continue
                found = index
        if found is None:
            out += data[position:]
            break
        tag = image_tag(data[found:])
        out += data[position:found]
        if tag is None:
            out += data[found:found + 1]
            position = found + 1
            continue
        out += tag[0].encode()
        position = found + tag[1]
        # The image ends the output of `graph -`; keep any text after it.
    text = out.decode('latin-1')
    text = BLOB.sub('BLOB_SIZE:*', text)
    # Mapping a directory fails with EINVAL or ENODEV depending on the file
    # system.
    text = MMAP.sub(r'\1{ERRNO}', text)
    paths = sorted({str(cwd), os.path.realpath(cwd)}, key=len, reverse=True)
    lines = []
    for line in text.split('\n'):
        position = line.find('Compiled ')
        if position >= 0:
            line = line[:position + len('Compiled ')]
        for path in paths:
            line = line.replace(path, '{CWD}')
        lines.append(line)
    return '\n'.join(lines)


def inspect(path: Path, cwd: Path) -> str:
    if path.is_dir():
        return '<dir>'
    if not path.exists():
        return '<missing>'
    return normalize_bytes(path.read_bytes(), cwd)


def run_case(binary: str, fixture: Path, entry: dict) -> list[dict]:
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp) / 'w'
        shutil.copytree(fixture, work, symlinks=True)
        env = {k: v for k, v in os.environ.items()
               if k not in ('RRDCACHED_ADDRESS', 'TZ', 'LANG', 'RRD_LOCKING',
                            'RRD_DEFAULT_FONT')
               and not k.startswith('LC_')}
        env.update(TZ='UTC', LC_ALL='C')
        env.update(entry.get('env', {}))
        results = []
        for step in entry['steps']:
            try:
                proc = subprocess.run(
                    [binary] + step['args'], cwd=work, env=env,
                    capture_output=True, timeout=120, stdin=subprocess.DEVNULL)
            except subprocess.TimeoutExpired:
                results.append({'status': None, 'timeout': True})
                break
            if proc.returncode < 0:
                results.append({'status': None, 'crash': True})
                break
            result = {'status': proc.returncode,
                      'stdout': normalize_bytes(proc.stdout, work),
                      'stderr': normalize_bytes(proc.stderr, work)}
            if 'inspect' in step:
                result['files'] = {name: inspect(work / name, work)
                                   for name in step['inspect']}
            results.append(result)
        return results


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
    keys = ['id', 'group', 'env', 'steps', 'tags', 'expect',
            'expect_platform']
    return {key: entry[key] for key in keys if key in entry}


def read_table(path: str) -> dict:
    with open(path, encoding='utf-8') as handle:
        return json.load(handle)


def write_text(path: str, text: str) -> None:
    with open(path, 'w', encoding='utf-8') as handle:
        handle.write(text)


def add_tags(entry: dict, result: list[dict]) -> None:
    """Tags a case whose reference result cannot be compared: a crash or
    timeout is `undefined`; Pango and GLib warnings carry a process id and
    a clock time, so such a case is `unstable`."""
    tags = entry['tags']
    if any(step.get('crash') or step.get('timeout') for step in result):
        if 'undefined' not in tags:
            tags.append('undefined')
    if any('(process:' in step.get('stderr', '') for step in result):
        if 'unstable' not in tags:
            tags.append('unstable')
    # `--lazy` on /dev/null reads the device only when the host keeps its
    # modification time current, so only a live run on the same host is a
    # valid expectation.
    lazy_null = any('/dev/null' in step['args']
                    and ('-z' in step['args'] or '--lazy' in step['args'])
                    for step in entry['steps'])
    if lazy_null and 'host' not in tags:
        tags.append('host')


def merge_platform(out: str, key: str, source: str) -> int:
    table = read_table(out)
    results = read_table(source)
    for entry in table['vectors']:
        entry.get('expect_platform', {}).pop(key, None)
        if entry['id'] in results:
            entry.setdefault('expect_platform', {})[key] = results[entry['id']]
            add_tags(entry, results[entry['id']])
        if entry.get('expect_platform') == {}:
            del entry['expect_platform']
    table['vectors'] = [ordered(entry) for entry in table['vectors']]
    write_text(out, render(table))
    print(f'{len(results)} {key} expectations merged')
    return 0


def compare(binary: str, fixture: Path, table: dict, check: bool,
            platform_out: str | None, only: str | None) -> int:
    results = {}
    diverged = 0
    for entry in table['vectors']:
        if 'unstable' in entry['tags']:
            continue
        if only and entry['group'] not in only.split(','):
            continue
        got = run_case(binary, fixture, entry)
        if got != entry['expect']:
            diverged += 1
            results[entry['id']] = got
            if check:
                print(json.dumps({'id': entry['id'], 'steps': entry['steps'],
                                  'expect': entry['expect'], 'got': got},
                                 ensure_ascii=False))
    if platform_out:
        write_text(platform_out, json.dumps(results, indent=1, sort_keys=True,
                                            ensure_ascii=False) + '\n')
    print(f'{diverged} divergent of {len(table["vectors"])}', file=sys.stderr)
    return 0


def add_groups(binary: str, fixture: Path, out: str,
               groups: list[str]) -> int:
    """Captures `groups` against the table's own fixture files and puts
    them in place of any earlier capture, leaving the other vectors
    untouched. A re-captured group keeps its place in the table, and a
    case whose steps and environment are unchanged keeps its platform
    expectations and tags, which only a Linux run can refresh."""
    table = read_table(out)
    setup(binary, fixture, table['files'])
    old = {entry['id']: entry for entry in table['vectors']}
    captured: dict[str, list[dict]] = {}
    for entry in all_cases():
        if entry['group'] not in groups:
            continue
        entry['expect'] = run_case(binary, fixture, entry)
        again = run_case(binary, fixture, entry)
        if again != entry['expect']:
            entry['tags'].append('unstable')
        add_tags(entry, entry['expect'])
        previous = old.get(entry['id'])
        if (previous and previous['steps'] == entry['steps']
                and previous.get('env') == entry.get('env')):
            if 'expect_platform' in previous:
                entry['expect_platform'] = previous['expect_platform']
            for tag in previous['tags']:
                if tag not in entry['tags']:
                    entry['tags'].append(tag)
        captured.setdefault(entry['group'], []).append(ordered(entry))
    count = sum(len(entries) for entries in captured.values())
    vectors = []
    for entry in table['vectors']:
        if entry['group'] not in groups:
            vectors.append(entry)
        elif entry['group'] in captured:
            vectors.extend(captured.pop(entry['group']))
    for entries in captured.values():
        vectors.extend(entries)
    table['vectors'] = vectors
    write_text(out, render(table))
    print(f'{count} vectors captured for {",".join(groups)}')
    return 0


def main() -> int:
    root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser()
    parser.add_argument('--rrdtool', default='rrdtool')
    parser.add_argument('--out', default=str(
        root / 'crates/rondi-cli/tests/data/graph_spec_vectors.json'))
    parser.add_argument('--check')
    parser.add_argument('--record-platform', metavar='KEY')
    parser.add_argument('--platform-out')
    parser.add_argument('--merge-platform', nargs=2, metavar=('KEY', 'FILE'))
    parser.add_argument('--only', help='print results of one group only')
    parser.add_argument('--add', metavar='GROUPS',
                        help='capture these comma-separated groups and '
                             'replace them in the table, keeping the rest')
    options = parser.parse_args()

    if options.merge_platform:
        return merge_platform(options.out, *options.merge_platform)

    binary = shutil.which(options.rrdtool) or options.rrdtool
    with tempfile.TemporaryDirectory() as tmp:
        fixture = Path(tmp) / 'fixture'
        if options.check or options.record_platform:
            table = read_table(options.out)
            if options.check:
                link = Path(tmp) / 'bin' / 'rrdtool'
                link.parent.mkdir()
                link.symlink_to(Path(options.check).resolve())
                binary = str(link)
            setup(binary, fixture, table['files'])
            return compare(binary, fixture, table, bool(options.check),
                           options.platform_out, options.only)

        version = subprocess.run([binary, '--version', 'x'],
                                 capture_output=True, text=True).stdout
        if not version.startswith('RRDtool 1.11.0 '):
            sys.exit(f'expected RRDtool 1.11.0, found {version[:40]!r}')
        if options.add:
            return add_groups(binary, fixture, options.out,
                              options.add.split(','))
        files = build_seed(binary)
        setup(binary, fixture, files)
        vectors = []
        for entry in all_cases():
            if options.only and entry['group'] != options.only:
                continue
            entry['expect'] = run_case(binary, fixture, entry)
            again = run_case(binary, fixture, entry)
            if again != entry['expect']:
                entry['tags'].append('unstable')
            add_tags(entry, entry['expect'])
            vectors.append(ordered(entry))
            if options.only:
                print(json.dumps(ordered(entry), ensure_ascii=False))
        if options.only:
            return 0
        table = {
            'comment': 'Generated by scripts/graph-spec-vectors.py from '
                       'RRDtool 1.11.0; see docs/compatibility/graph.md.',
            'oracle': version.splitlines()[0],
            'dirs': DIRS,
            'files': files,
            'fixture': FIXTURE,
            'vectors': vectors,
        }
        Path(options.out).parent.mkdir(parents=True, exist_ok=True)
        write_text(options.out, render(table))
        print(f'{len(vectors)} vectors written to {options.out}')
    return 0


if __name__ == '__main__':
    sys.exit(main())
