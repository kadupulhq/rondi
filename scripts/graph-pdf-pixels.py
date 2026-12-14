#!/usr/bin/env python3
"""Compare PDF and EPS graphs as pixels (graph-pdf.md PD-65).

Usage (run with `python3 -I`):
  scripts/graph-pdf-pixels.py render DIR [--rrdtool PATH]
      Draw the pixel cases below as NAME.pdf and NAME.eps in DIR. Run this
      where the executable under test lives; for the reference that is an
      image with only the pinned fonts (see scripts/graph-pdf-vectors.py),
      with DIR on a mounted volume.
  scripts/graph-pdf-pixels.py measure DIR [OTHER]
      Rasterize the files of DIR and print, per case, how the EPS compares
      with the PDF of the same graph. With OTHER (the same cases drawn by
      another executable or on another host) also print PDF against PDF
      and EPS against EPS. Needs `pdftoppm` (poppler) and `gs`
      (Ghostscript) on PATH, so run it on a host or in a container that
      has them, not in the pinned image.
  scripts/graph-pdf-pixels.py compare FILE FILE
      Rasterize two PDF or EPS files and print the same two figures.

The figures are those of graph-png.md PN-8: the mean structural similarity
(SSIM) of the luma with uniform 7 by 7 windows, and the share of pixels
whose luma differs by more than 16 of 255. Both files of a pair are
rasterized by the same program at 144 per inch: PDF by pdftoppm, EPS by
Ghostscript with 4-bit text and graphics antialiasing; a PDF compared with
an EPS is rasterized by Ghostscript too.

Written from the definitions of SSIM and of the PNM formats; no RRDtool,
Cairo, Pango, poppler or Ghostscript source was read.
"""

from __future__ import annotations

import argparse
import importlib.util
import os
import shutil
import subprocess
import sys
from pathlib import Path

RESOLUTION = 144
LUMA_THRESHOLD = 16

RANGE = ['--start', '1000000000', '--end', '1000001200']
DEFS = ['DEF:x=f.rrd:x:AVERAGE', 'DEF:y=f.rrd:y:AVERAGE']
SMALL = ['-w', '120', '-h', '60', '-l', '0', '-u', '25', '-r']
LINE = 'LINE1:x#ff0000:xline'
OPAQUE = ['--disable-rrdtool-tag', '--color', 'GRID#8f8f8f',
          '--color', 'MGRID#de4f4f']

# name, arguments after the output file and format. The set has graphs
# with nothing translucent, with the default translucent grid and tag, and
# with translucent areas, lines, gradients and a watermark.
CASES = [
    ('opaque', [*SMALL, LINE, *OPAQUE]),
    ('opaque-gradient', [*SMALL, 'AREA:x#ff0000#0000ff:g', *OPAQUE]),
    ('only-graph', [*SMALL, 'LINE1:x#ff0000', '--only-graph']),
    ('base', [*SMALL, LINE]),
    ('default-size', [LINE]),
    ('titles', [*SMALL, LINE, '-t', 'A Title', '-v', 'vertical']),
    ('dashes', [*SMALL, 'LINE1:x#ff0000:d:dashes=5,3',
                'LINE2:x#0000ff:e:dashes']),
    ('stack', [*SMALL, 'AREA:x#00ff00:a', 'AREA:x#0000ff:b:STACK',
               'LINE1:x#000000::STACK']),
    ('ticks', [*SMALL, 'TICK:x#0000ff:0.3:t', 'HRULE:12#00ff00:h',
               'VRULE:1000000600#ff00ff:v:dashes=2,2']),
    ('clip', [*SMALL, 'LINE3:y#00ff00:y', 'LINE2.5:x#ff0000:x']),
    ('gradient', [*SMALL, 'AREA:x#ff0000#0000ff:g']),
    ('area-alpha', [*SMALL, 'AREA:x#00ff0080:a', 'LINE2:x#0000ff40:b']),
    ('gradient-alpha', [*SMALL, 'AREA:x#ff000080#0000ff10:g']),
    ('watermark', [*SMALL, LINE, '--watermark', 'my watermark']),
    ('area-gradient-watermark',
     [*SMALL, 'AREA:x#00ff0080:a', 'AREA:y#ff0000#0000ff80:g',
      'LINE2:x#0000ff40:b', '--watermark', 'my watermark']),
    ('back-alpha', [*SMALL, LINE, '--color', 'BACK#ff000080']),
    ('zoom-2', [*SMALL, LINE, '--zoom', '2']),
    ('zoom-1.5-alpha', [*SMALL, 'AREA:x#00ff0080:a', '--zoom', '1.5']),
]


def vectors_module():
    """scripts/graph-pdf-vectors.py, for its fixture."""
    path = Path(__file__).resolve().parent / 'graph-pdf-vectors.py'
    spec = importlib.util.spec_from_file_location('graph_pdf_vectors', path)
    module = importlib.util.module_from_spec(spec)
    sys.dont_write_bytecode = True
    spec.loader.exec_module(module)
    return module


def render(binary: str, out: str) -> int:
    vectors = vectors_module()
    target = Path(out).resolve()
    target.mkdir(parents=True, exist_ok=True)
    files = vectors.build_seed(binary)

    def draw(fixture: Path) -> None:
        for name, arguments in CASES:
            for kind in ('PDF', 'EPS'):
                path = target / f'{name}.{kind.lower()}'
                done = subprocess.run(
                    [binary, 'graph', str(path), '--imgformat', kind,
                     *RANGE, *DEFS, *arguments],
                    cwd=fixture, env=vectors.base_env(), capture_output=True,
                    check=False)
                if done.returncode or done.stderr:
                    print(f'{name}.{kind.lower()}: exit {done.returncode} '
                          f'{done.stderr.decode("latin-1").strip()}')

    vectors.with_fixture(binary, files, draw)
    print(f'{len(CASES)} cases drawn in {target}')
    return 0


# ---------------------------------------------------------------- pixels


def read_pnm(data: bytes) -> tuple[int, int, list[float]]:
    """A binary PPM or PGM as width, height and luma (0 to 255)."""
    fields: list[bytes] = []
    position = 0
    while len(fields) < 4:
        while data[position:position + 1].isspace():
            position += 1
        if data[position:position + 1] == b'#':
            position = data.index(b'\n', position)
            continue
        end = position
        while not data[end:end + 1].isspace():
            end += 1
        fields.append(data[position:end])
        position = end
    position += 1
    width, height = int(fields[1]), int(fields[2])
    pixels = data[position:]
    if fields[0] == b'P6':
        luma = [(299 * pixels[i] + 587 * pixels[i + 1] + 114 * pixels[i + 2])
                / 1000 for i in range(0, width * height * 3, 3)]
    elif fields[0] == b'P5':
        luma = [float(value) for value in pixels[:width * height]]
    else:
        raise ValueError(f'not a binary PPM or PGM: {fields[0]!r}')
    return width, height, luma


def rasterize(path: Path, with_ghostscript: bool) -> tuple[int, int, list]:
    is_pdf = path.read_bytes()[:4] == b'%PDF'
    if is_pdf and not with_ghostscript:
        command = ['pdftoppm', '-r', str(RESOLUTION), '-singlefile',
                   str(path)]
    else:
        command = ['gs', '-q', '-dNOPAUSE', '-dBATCH', '-dSAFER',
                   '-sDEVICE=ppmraw', '-dTextAlphaBits=4',
                   '-dGraphicsAlphaBits=4', f'-r{RESOLUTION}',
                   '-sOutputFile=-']
        if not is_pdf:
            command.append('-dEPSCrop')
        command.append(str(path))
    done = subprocess.run(command, capture_output=True, check=True)
    return read_pnm(done.stdout)


def integral(width: int, height: int, values: list[float]) -> list[list]:
    table = [[0.0] * (width + 1) for _ in range(height + 1)]
    for y in range(height):
        row, above, total = table[y + 1], table[y], 0.0
        offset = y * width
        for x in range(width):
            total += values[offset + x]
            row[x + 1] = above[x + 1] + total
    return table


def similarity(a, b, window: int = 7) -> tuple[float, float] | None:
    """Mean SSIM and the share of pixels differing by more than the
    threshold, or None when the sizes differ."""
    width, height, x = a
    if (width, height) != (b[0], b[1]):
        return None
    y = b[2]
    tables = [integral(width, height, values) for values in (
        x, y, [p * p for p in x], [q * q for q in y],
        [p * q for p, q in zip(x, y)])]
    c1, c2 = (0.01 * 255) ** 2, (0.03 * 255) ** 2
    count = window * window

    def box(table, left, top):
        return (table[top + window][left + window] - table[top][left + window]
                - table[top + window][left] + table[top][left])

    total = 0.0
    windows = 0
    for top in range(height - window + 1):
        for left in range(width - window + 1):
            mean_x = box(tables[0], left, top) / count
            mean_y = box(tables[1], left, top) / count
            var_x = box(tables[2], left, top) / count - mean_x * mean_x
            var_y = box(tables[3], left, top) / count - mean_y * mean_y
            cov = box(tables[4], left, top) / count - mean_x * mean_y
            total += ((2 * mean_x * mean_y + c1) * (2 * cov + c2)) / (
                (mean_x * mean_x + mean_y * mean_y + c1)
                * (var_x + var_y + c2))
            windows += 1
    differing = sum(1 for p, q in zip(x, y)
                    if abs(p - q) > LUMA_THRESHOLD) / (width * height)
    return total / windows, differing


def figures(a: Path, b: Path) -> str:
    if not (a.is_file() and b.is_file()
            and a.stat().st_size and b.stat().st_size):
        return 'missing'
    mixed = a.read_bytes()[:4] != b.read_bytes()[:4]
    result = similarity(rasterize(a, mixed), rasterize(b, mixed))
    if result is None:
        return 'sizes differ'
    return f'{result[0]:.4f} {100 * result[1]:.2f}%'


def need_tools() -> None:
    missing = [tool for tool in ('pdftoppm', 'gs') if not shutil.which(tool)]
    if missing:
        sys.exit(f'{", ".join(missing)} not found on PATH; run this where '
                 f'poppler and Ghostscript are installed')


def measure(first: str, second: str | None) -> int:
    need_tools()
    here = Path(first)
    there = Path(second) if second else None
    head = 'case | EPS vs PDF'
    if there:
        head += ' | PDF vs other PDF | EPS vs other EPS'
    print(head + '   (mean SSIM, share of pixels differing)')
    for name, _ in CASES:
        row = [name, figures(here / f'{name}.eps', here / f'{name}.pdf')]
        if there:
            row.append(figures(here / f'{name}.pdf', there / f'{name}.pdf'))
            row.append(figures(here / f'{name}.eps', there / f'{name}.eps'))
        print(' | '.join(row))
    return 0


def main() -> int:
    # __doc__ is None under -OO.
    summary = (__doc__ or '').partition('\n')[0]
    parser = argparse.ArgumentParser(description=summary)
    parser.add_argument('mode', choices=['render', 'measure', 'compare'])
    parser.add_argument('args', nargs='+')
    parser.add_argument('--rrdtool', default='rrdtool')
    options = parser.parse_args()
    os.environ.setdefault('PYTHONDONTWRITEBYTECODE', '1')
    if options.mode == 'render' and len(options.args) == 1:
        return render(options.rrdtool, options.args[0])
    if options.mode == 'measure' and len(options.args) in (1, 2):
        return measure(options.args[0], (options.args + [None])[1])
    if options.mode == 'compare' and len(options.args) == 2:
        need_tools()
        print(figures(Path(options.args[0]), Path(options.args[1])))
        return 0
    parser.error(f'wrong number of arguments for {options.mode}')
    return 2


if __name__ == '__main__':
    sys.exit(main())
