#!/usr/bin/env python3
"""Rebuild the frozen `rrdtool create` and `rrdtool resize` vectors.

The vectors live in crates/rondi-cli/tests/data/create and
crates/rondi-cli/tests/data/resize and are replayed by
crates/rondi-cli/tests/create_spec_vectors.rs and resize_spec_vectors.rs.
The behavior they pin is described in docs/compatibility/create.md and
docs/compatibility/resize.md.

    scripts/gen-create-resize-vectors.py write [--rrdtool PATH] [--rondi PATH] [--keep-inputs]
        [--suite NAME ...]
        Build the input files with the reference rrdtool (or, with
        --keep-inputs, reuse the committed ones), run every case twice and
        replace the vectors. With --rondi, also run every case
        against Rondi and fail if its result differs from the recorded one
        in a way the case table does not already declare.

    scripts/gen-create-resize-vectors.py overrides --platform linux [--rrdtool PATH]
        [--suite NAME ...]
        Replay the committed cases with the reference rrdtool on another
        platform and write expected/<suite>.<platform>.vectors holding the
        cases whose outcome differs there. Run it inside a Linux container
        that has the pinned RRDtool 1.11.0 installed.

Only the standard library is used. `create` picks a random current row for
each archive, so created files are compared in masked form: every archive is
rotated so its oldest row comes first, the current-row words are zeroed and
so is the `seasonal_smooth_idx` of SEASONAL and DEVSEASONAL archives (HW-2).
Resize output is deterministic for a frozen input and kept as is.
"""

import argparse
import os
import random
import shutil
import struct
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TESTS = os.path.join(ROOT, "crates", "rondi-cli", "tests", "data")
ENV = {"TZ": "UTC", "LC_ALL": "C", "PATH": os.environ.get("PATH", "/usr/bin:/bin")}
B = ["-b", "1000000000", "-s", "10"]
DS = "DS:x:GAUGE:20:U:U"
RRA = "RRA:AVERAGE:0.5:1:5"
TIMEOUT = 60


def read_bytes(path):
    with open(path, "rb") as handle:
        return handle.read()


def write_bytes(path, data):
    with open(path, "wb") as handle:
        handle.write(data)


def word(b, o):
    return struct.unpack_from("<Q", b, o)[0]


def masked(b):
    """Created file in comparison form: archives rotated oldest row first
    and current-row words zeroed. Anything that does not look like a
    complete 64-bit RRD is returned unchanged."""
    if len(b) < 128 or b[:4] != b"RRD\0":
        return b
    ds, rra = word(b, 24), word(b, 32)
    if ds > 4096 or rra > 4096:
        return b
    pointers = 128 + 120 * ds + 120 * rra + 16 + 112 * ds + 80 * ds * rra
    if pointers + 8 * rra > len(b):
        return b
    out = bytearray(b[:pointers]) + bytes(8 * rra)
    for i in range(rra):
        # HW-2: the initial seasonal_smooth_idx (parameter slot 4) is the
        # implementation's choice, like the current rows.
        record = 128 + 120 * ds + 120 * i
        if b[record:record + 20].rstrip(b"\0") in (b"SEASONAL", b"DEVSEASONAL"):
            out[record + 72:record + 80] = bytes(8)
    data = pointers + 8 * rra
    for i in range(rra):
        rows = word(b, 128 + 120 * ds + 120 * i + 24)
        length = rows * ds * 8
        if rows == 0 or data + length > len(b):
            return b
        archive = b[data:data + length]
        split = ((word(b, pointers + 8 * i) + 1) % rows) * ds * 8
        out += archive[split:] + archive[:split]
        data += length
    out += b[data:]
    return bytes(out)


def fold_nan(b):
    """x86_64 writes new unknowns as 0xfff8...; fold them into the quiet
    NaN the recording platform writes."""
    neg = struct.pack("<Q", 0xFFF8000000000000)
    pos = struct.pack("<Q", 0x7FF8000000000000)
    out = bytearray(b)
    for o in range(0, len(out) - 7, 8):
        if out[o:o + 8] == neg:
            out[o:o + 8] = pos
    return bytes(out)


def run(rrdtool, args, cwd, pad=0):
    env = dict(ENV)
    if pad:
        env["RONDI_VECTOR_PAD"] = "x" * pad
    try:
        p = subprocess.run([rrdtool] + args, cwd=cwd, env=env, capture_output=True,
                           timeout=TIMEOUT)
    except subprocess.TimeoutExpired:
        return "timeout", b"", b""
    return ("signal" if p.returncode < 0 else str(p.returncode)), p.stdout, p.stderr


def run_checked(rrdtool, args, cwd):
    status, _, err = run(rrdtool, args, cwd)
    if status != "0":
        sys.exit(f"setup failed: rrdtool {' '.join(args)}: {err.decode()}")


# --------------------------------------------------------------------------
# Inputs. Each is built by the reference rrdtool once and frozen, because
# create picks random rows. Some are patched afterwards to craft states that
# are hard to reach through updates (a given current row, a short file).

def series(start, step, count, fmt):
    return [fmt(i, start + step * i) for i in range(1, count + 1)]


def patch_pointers(b, values):
    out = bytearray(b)
    ds, rra = word(b, 24), word(b, 32)
    pointers = 128 + 120 * ds + 120 * rra + 16 + 112 * ds + 80 * ds * rra
    for i, value in enumerate(values):
        struct.pack_into("<Q", out, pointers + 8 * i, value)
    return bytes(out)


def number_rows(b):
    """Fills every row with a value naming its archive, physical row and
    data source, so row moves are visible in the output."""
    out = bytearray(b)
    ds, rra = word(b, 24), word(b, 32)
    o = 128 + 120 * ds + 120 * rra + 16 + 112 * ds + 80 * ds * rra + 8 * rra
    for i in range(rra):
        for r in range(word(b, 128 + 120 * ds + 120 * i + 24)):
            for k in range(ds):
                struct.pack_into("<d", out, o, (i + 1) * 1000 + r + k / 10)
                o += 8
    return bytes(out)


def patch_version(b, version):
    """Sets the stored version text (bytes 4 to 8)."""
    return b[:4] + version.encode().ljust(5, b"\0") + b[9:]


def patch_param(b, rra, slot, value):
    """Sets parameter slot `slot` of archive `rra`: a float is stored as a
    double, an int as an unsigned 64-bit word (restore.md RS-53)."""
    out = bytearray(b)
    ds = word(b, 24)
    o = 128 + 120 * ds + 120 * rra + 40 + 8 * slot
    struct.pack_into("<d" if isinstance(value, float) else "<Q", out, o, value)
    return bytes(out)


def patch_cdp(b, rra, ds_index, slot, value):
    """Sets CDP slot `slot` of archive `rra` and data source `ds_index`."""
    out = bytearray(b)
    ds, rras = word(b, 24), word(b, 32)
    o = 128 + 120 * ds + 120 * rras + 16 + 112 * ds + 80 * (rra * ds + ds_index) + 8 * slot
    struct.pack_into("<d" if isinstance(value, float) else "<Q", out, o, value)
    return bytes(out)


def patch_word(b, rra, offset, value):
    """Sets the 64-bit word at `offset` in the definition of archive `rra`
    (32 is the PDPs per row)."""
    out = bytearray(b)
    struct.pack_into("<Q", out, 128 + 120 * word(b, 24) + 120 * rra + offset, value)
    return bytes(out)


def patch_cf(b, names):
    """Renames archives: {index: name (str or bytes)}, NUL padded to 20
    bytes."""
    out = bytearray(b)
    for rra, name in names.items():
        record = 128 + 120 * word(b, 24) + 120 * rra
        raw = name if isinstance(name, bytes) else name.encode()
        out[record:record + 20] = raw.ljust(20, b"\0")
    return bytes(out)


def legacy_v1(b):
    """Version 0001 layout: the live header is a 4-byte-padded time_t
    without microseconds."""
    ds, rra = word(b, 24), word(b, 32)
    live = 128 + 120 * ds + 120 * rra
    return b[:4] + b"0001" + b[8:live + 8] + b[live + 16:]


# Update times of the `srcs1` input: steps of 1 and 2 seconds.
S1_TIMES = [1000000000 + i + sum(1 for k in range(1, i + 1) if k % 5 in (1, 3))
            for i in range(1, 151)]


def build_inputs(rrdtool, tmp):
    """Returns {suite: {name: bytes}}."""
    made = {"create": {}, "resize": {}, "compute": {}, "hw": {}, "numbers": {}, "hwdef": {}}

    def make(suite, name, steps, post=None):
        d = os.path.join(tmp, f"{suite}-{name}")
        os.makedirs(d)
        for step in steps:
            run_checked(rrdtool, step, d)
        data = read_bytes(os.path.join(d, "in.rrd"))
        made[suite][name] = post(data) if post else data

    def cr(*defs):
        return ["create", "in.rrd"] + list(defs)

    def up(values):
        return ["update", "in.rrd"] + values

    make("create", "tpl", [
        cr("-b", "1000000123", "-s", "60", "DS:a:GAUGE:120:nan:U", "DS:b:COUNTER:5m:0:1e9",
           "RRA:AVERAGE:0.5:1:10", "RRA:MAX:0.3:3:4"),
        up(["1000000183:5:100", "1000000243:7:400", "1000000303:9:700"])])
    make("create", "hw", [cr("-b", "1000000000", "-s", "10", DS, RRA,
                             "RRA:HWPREDICT:20:0.1:0.01:5")])
    make("create", "mhw", [cr("-b", "1000000000", "-s", "10", DS,
                              "RRA:MHWPREDICT:12:0.1:0.01:4")])
    make("create", "v5", [cr("-b", "1000000000", "-s", "10", "DS:d:DCOUNTER:20:U:U",
                             "DS:e:DDERIVE:20:0:U", RRA)])
    make("create", "cp", [cr("-b", "1000000000", "-s", "10", DS,
                             "DS:y:COMPUTE:x,2,*", RRA)])
    make("create", "src", [
        cr("-b", "1000000000", "-s", "60", "DS:a:GAUGE:120:U:U", "DS:b:COUNTER:120:U:U",
           "RRA:AVERAGE:0.5:1:10", "RRA:MAX:0.5:3:4", "RRA:MIN:0.5:2:5", "RRA:LAST:0.5:1:7"),
        up(series(1000000000, 60, 29,
                  lambda i, t: f"{t + (i % 3) * 7}:{(i * 7) % 11 if i % 5 else 'U'}:{i * i * 60}"))])
    make("create", "src2", [
        cr("-b", "1000000000", "-s", "60", "DS:a:GAUGE:120:U:U", "DS:c:GAUGE:120:U:U",
           "RRA:AVERAGE:0.5:1:10", "RRA:AVERAGE:0.5:4:5"),
        up(series(1000000000, 60, 24, lambda i, t: f"{t}:{100 + i}:{200 + i}"))])
    # Prefill inputs for create.md CR-81 to CR-96: duplicate archives, a
    # 90-second step, Holt-Winters archives and a version 0001 layout.
    make("create", "srcdup", [
        cr("-b", "1000000000", "-s", "60", "DS:a:GAUGE:120:U:U", "RRA:AVERAGE:0.5:1:30",
           "RRA:AVERAGE:0.5:1:20", "RRA:AVERAGE:0.5:1:25", "RRA:LAST:0.5:2:12",
           "RRA:MIN:0.5:1:40", "RRA:MIN:0.5:1:41"),
        up(series(1000000000, 60, 45,
                  lambda i, t: f"{t}:{'U' if i % 7 == 3 else i * 1.25 + (i % 4) / 3}"))])
    make("create", "src90", [
        cr("-b", "1000000000", "-s", "90", "DS:a:GAUGE:200:U:U", "DS:c:DERIVE:200:U:U",
           "RRA:AVERAGE:0.5:1:20", "RRA:MAX:0.5:2:10", "RRA:AVERAGE:0.5:1:3",
           "RRA:LAST:0.5:3:6"),
        up(series(1000000000, 90, 26, lambda i, t:
                  f"{t + i % 5}:{'U' if i % 6 == 4 else (i * 37) % 23 / 7}:{i * i * 90}"))])
    make("create", "srchw", [
        cr("-b", "1000000000", "-s", "60", "DS:a:GAUGE:120:U:U", "RRA:AVERAGE:0.5:1:20",
           "RRA:HWPREDICT:20:0.1:0.01:5"),
        up(series(1000000000, 60, 25, lambda i, t: f"{t}:{10 + (i % 5) * 3.5}"))])
    made["create"]["srcv1"] = legacy_v1(made["create"]["src"])
    make("create", "src10", [
        cr("-b", "1000000000", "-s", "10", "DS:a:GAUGE:30:U:U", "RRA:AVERAGE:0.5:1:70",
           "RRA:MAX:0.5:3:25"),
        up(series(1000000000, 10, 66,
                  lambda i, t: f"{t}:{'U' if i % 11 == 6 else (i * 29) % 31 + i / 4}"))])
    # A 1-second source with irregular 1 and 2 second updates, for the
    # one-second rules of create.md CR-86 and CR-91.
    make("create", "srcs1", [
        cr("-b", "1000000000", "-s", "1", "DS:a:GAUGE:600:U:U", "RRA:AVERAGE:0.5:1:200",
           "RRA:AVERAGE:0.5:4:40"),
        up([f"{t}:{'U' if i % 9 == 4 else (i * 13) % 17 + i / 8}"
            for i, t in enumerate(S1_TIMES, 1)])])
    made["create"]["text"] = b"not an rrd file\n"
    make("numbers", "gauge", [cr(*B, "DS:x:GAUGE:120:U:U", "RRA:LAST:0.5:1:2")])

    make("resize", "base", [
        cr("-b", "1000000000", "-s", "60", "DS:a:GAUGE:120:U:U", "DS:b:COUNTER:120:U:U",
           "RRA:AVERAGE:0.5:1:6", "RRA:MAX:0.5:3:4", "RRA:LAST:0.5:2:5"),
        up(series(1000000000, 60, 19, lambda i, t: f"{t}:{i}:{i * i * 60}"))])
    make("resize", "single", [
        cr("-b", "1100000000", "-s", "300", "DS:v:GAUGE:600:U:U", "RRA:AVERAGE:0.5:1:4"),
        up(series(1100000000, 300, 9, lambda i, t: f"{t}:{i * 1.5}"))])
    for name, pointers in [("ptr0", [0, 0]), ("ptrmid", [2, 1]), ("ptrlast", [4, 2])]:
        make("resize", name, [cr("-b", "1000000000", "-s", "60", "DS:a:GAUGE:120:U:U",
                                 "DS:b:GAUGE:120:U:U", "RRA:AVERAGE:0.5:1:5",
                                 "RRA:MAX:0.5:2:3")],
             post=lambda b, p=pointers: number_rows(patch_pointers(b, p)))
    make("resize", "hw", [cr("-b", "1000000000", "-s", "10", DS, "RRA:AVERAGE:0.5:1:4",
                             "RRA:HWPREDICT:6:0.1:0.01:3")],
         post=lambda b: number_rows(patch_pointers(b, [1, 2, 0, 1, 3, 2])))
    make("resize", "v5", [cr("-b", "1000000000", "-s", "10", "DS:d:DCOUNTER:20:U:U",
                             "RRA:AVERAGE:0.5:1:3")],
         post=lambda b: number_rows(patch_pointers(b, [1])))
    base = made["resize"]["ptrmid"]
    made["resize"]["v1"] = legacy_v1(base)
    made["resize"]["trailing"] = base + b"TRAILING-BYTES!!"
    made["resize"]["trailing5"] = base + b"12345"
    made["resize"]["trailing7"] = base + b"1234567"
    made["resize"]["trailing24"] = base + b"x" * 24
    made["resize"]["short"] = base[:-20]
    made["resize"]["currow"] = patch_pointers(base, [7, 1])
    made["resize"]["text"] = b"not an rrd file\n"

    # COMPUTE inputs (docs/compatibility/compute.md). Restore of COMPUTE
    # definitions is pinned by scripts/gen-restore-vectors.py instead, whose
    # normal form handles restore's random row pointers.
    two = ["DS:a:GAUGE:20:U:U", "DS:b:GAUGE:20:0:100"]
    rras = ["RRA:AVERAGE:0.5:1:10", "RRA:MAX:0.5:2:5", "RRA:LAST:0.5:1:4", "RRA:MIN:0.5:3:3"]

    def cp(name, expr, *extra, updates=()):
        make("compute", name, [cr("-b", "1000000000", "-s", "10", *two,
                                  f"DS:c:COMPUTE:{expr}", *extra, *rras)]
             + ([up(list(updates))] if updates else []))

    cp("cpsum", "a,b,+")
    cp("cpsumu", "a,b,+", updates=["1000000010:1:2", "1000000020:3:4", "1000000025:U:6",
                                    "1000000030:5:200", "1000000040:7:8"])
    cp("cpif", "a,UN,0,a,IF,b,MAX")
    cp("cpdiv", "a,b,/")
    cp("cpchain", "a,2,*", "DS:d:COMPUTE:c,b,-")
    cp("cpstack", "a,b")
    cp("cpunder", "a,+")
    cp("cpprev", "a,PREV(b),+")
    cp("cpset", "a,b,a,b,4,SORT,POP,POP,+")
    make("compute", "cprate", [cr("-b", "1000000000", "-s", "10", "DS:Requests:DERIVE:30:0:U",
                                  "DS:Duration:DERIVE:30:0:U",
                                  "DS:Avg:COMPUTE:Duration,Requests,0,EQ,1,Requests,IF,/",
                                  "RRA:AVERAGE:0.5:1:10", "RRA:AVERAGE:0.5:3:4")])

    # Holt-Winters inputs (docs/compatibility/holt-winters.md). Each is
    # created fresh by the reference; created files carry a random current
    # row and a name-dependent smoothing index (HW-2), so they are frozen.
    g = ["DS:x:GAUGE:20:U:U"]

    def hw(name, *defs, ds=g, updates=()):
        make(
            "hw",
            name,
            [cr("-b", "1000000000", "-s", "10", *ds, *defs)]
            + ([up(list(updates))] if updates else []),
        )

    def wave(count, start=1000000010, spike=None, gap=None, step=10):
        out = []
        for i in range(count):
            t = start + step * i
            if gap and gap[0] <= i < gap[1]:
                v = "U"
            elif spike and spike[0] <= i < spike[1]:
                v = "500"
            else:
                v = str([10, 20, 40, 20][i % 4] + i // 4)
            out.append(f"{t}:{v}")
        return out

    hw("hwimp", "RRA:AVERAGE:0.5:1:10", "RRA:HWPREDICT:12:0.1:0.01:4")
    hw("mhwimp", "RRA:AVERAGE:0.5:1:10", "RRA:MHWPREDICT:12:0.1:0.01:4")
    hw(
        "hwexp",
        "RRA:AVERAGE:0.5:1:10",
        "RRA:HWPREDICT:12:0.2:0.05:4:3",
        "RRA:SEASONAL:4:0.3:2",
        "RRA:DEVSEASONAL:4:0.4:2",
        "RRA:DEVPREDICT:12:4",
        "RRA:FAILURES:12:3:5:4",
    )
    hw(
        "hwsw0",
        "RRA:HWPREDICT:12:0.1:0.01:4:2",
        "RRA:SEASONAL:4:0.1:1:smoothing-window=0",
        "RRA:DEVSEASONAL:4:0.1:1:smoothing-window=0",
        "RRA:DEVPREDICT:12:4",
        "RRA:FAILURES:12:7:9:4",
    )
    hw(
        "hwsw5",
        "RRA:HWPREDICT:24:0.1:0.01:8:2",
        "RRA:SEASONAL:8:0.1:1:smoothing-window=0.5",
        "RRA:DEVSEASONAL:8:0.1:1:smoothing-window=0.5",
        "RRA:DEVPREDICT:24:4",
        "RRA:FAILURES:24:7:9:4",
    )
    hw(
        "hw2ds",
        "RRA:HWPREDICT:12:0.1:0.01:4",
        ds=["DS:x:GAUGE:20:U:U", "DS:y:COUNTER:20:U:U"],
    )
    hw("hwrun", "RRA:AVERAGE:0.5:1:10", "RRA:HWPREDICT:12:0.1:0.01:4", updates=wave(30))
    hw(
        "hwpdp3",
        "RRA:AVERAGE:0.5:3:10",
        "RRA:HWPREDICT:12:0.1:0.01:4:3",
        "RRA:SEASONAL:4:0.1:2",
        "RRA:DEVSEASONAL:4:0.1:2",
        "RRA:DEVPREDICT:12:4",
        "RRA:FAILURES:12:7:9:4",
    )

    # Stage 2 inputs (holt-winters.md section 2 and 3).
    def explicit(
        cf, period, alpha, beta, gamma, window, failures="RRA:FAILURES:60:3:5:3"
    ):
        return [
            f"RRA:{cf}:60:{alpha}:{beta}:{period}:2",
            f"RRA:SEASONAL:{period}:{gamma}:1:smoothing-window={window}",
            f"RRA:DEVSEASONAL:{period}:{gamma}:1:smoothing-window={window}",
            "RRA:DEVPREDICT:60:3",
            failures,
        ]

    hw("hwtie", *explicit("HWPREDICT", 4, 0.5, 0.5, 0.5, 0, "RRA:FAILURES:60:1:1:3"))
    hw("hwsm10", *explicit("HWPREDICT", 10, 0.37, 0.13, 0.21, 0.3))
    hw("mhwsm10", *explicit("MHWPREDICT", 10, 0.37, 0.13, 0.21, 0.4))
    # Stage 3 inputs (holt-winters.md section 4): two sources with state,
    # the same file after a reset of one source and more updates, and a
    # file without Holt-Winters archives.
    two = ["DS:x:GAUGE:1000:U:U", "DS:y:GAUGE:1000:U:U"]
    tune_defs = [
        "RRA:AVERAGE:0.5:1:10",
        "RRA:HWPREDICT:40:0.37:0.13:6:3",
        "RRA:SEASONAL:6:0.21:2:smoothing-window=0.5",
        "RRA:DEVSEASONAL:6:0.29:2:smoothing-window=0.5",
        "RRA:DEVPREDICT:40:4",
        "RRA:FAILURES:40:3:5:4",
    ]

    hw("hwtune", *tune_defs, ds=two, updates=[hw_pair(i) for i in range(20)])
    make(
        "hw",
        "hwreset",
        [
            cr("-b", "1000000000", "-s", "10", *two, *tune_defs),
            up([hw_pair(i) for i in range(20)]),
            ["tune", "in.rrd", "--aberrant-reset", "x"],
        ],
    )
    hw("hwnone", "RRA:AVERAGE:0.5:1:10", updates=wave(6))
    spikes = [f"{1000000010 + 10 * i}:500:300" for i in range(20, 23)]
    hw("hwfail", *tune_defs, ds=two, updates=[hw_pair(i) for i in range(20)] + spikes)
    hw(
        "hwpart",
        "RRA:HWPREDICT:20:0.37:0.13:4:2",
        "RRA:SEASONAL:4:0.21:1",
        updates=wave(6),
    )
    hw(
        "hwruns",
        *explicit("HWPREDICT", 5, 0.37, 0.13, 0.21, 0),
        ds=["DS:x:GAUGE:1000:U:U"],
    )

    # Stage 4 inputs (holt-winters.md HW-3, HW-4 and HW-18 versions).
    # Version patches: the `smoothing_window` key and the window an update
    # uses follow the stored version (atoi below 4: key absent, window 0.05).
    hw40 = ["DS:x:GAUGE:1000:U:U"]
    # Implicit group, period 40, created as 0003 (stored window 0), with
    # two and a half seasons of state.
    hw("hwp40", "RRA:HWPREDICT:120:0.1:0.01:40", ds=hw40, updates=wave(100))
    # The same file with its version patched to 0004: the stored 0 applies.
    made["hw"]["hwp40v4"] = patch_version(made["hw"]["hwp40"], "0004")
    # An explicit group with window 0.5 (0004), patched to 0003: 0.05 applies.
    hw(
        "hwx40",
        "RRA:HWPREDICT:120:0.1:0.01:40:2",
        "RRA:SEASONAL:40:0.1:1:smoothing-window=0.5",
        "RRA:DEVSEASONAL:40:0.1:1:smoothing-window=0.5",
        "RRA:DEVPREDICT:120:4",
        "RRA:FAILURES:120:7:9:4",
        ds=hw40,
        updates=wave(100),
    )
    made["hw"]["hwx40v3"] = patch_version(made["hw"]["hwx40"], "0003")
    # The info and dump key: window 0.5 stored but hidden at 0003, and
    # window 0 shown at 0004.
    made["hw"]["hwsw5v3"] = patch_version(made["hw"]["hwsw5"], "0003")
    made["hw"]["hwimpv4"] = patch_version(made["hw"]["hwimp"], "0004")
    # HW-34: `-s` and `-S` raise a version that reads below 4, in any
    # layout, and keep one that reads as 4 or more.
    made["hw"]["hwnonev1"] = legacy_v1(made["hw"]["hwnone"])
    made["hw"]["hwnonev2"] = patch_version(made["hw"]["hwnonev1"], "0002")
    made["hw"]["hwnonev5"] = patch_version(made["hw"]["hwnone"], "0005")
    made["hw"]["hwnonexy"] = patch_version(made["hw"]["hwnone"], "xy")
    # NaN spelling in dump: NaN in every double parameter (archives 0 to 4
    # of hwsw5: HWPREDICT, SEASONAL, DEVSEASONAL, DEVPREDICT, FAILURES) and
    # in primary_value and secondary_value of every archive.
    nan_file = made["hw"]["hwsw5"]
    for rra, slot in [(0, 1), (0, 2), (1, 1), (1, 2), (2, 1), (2, 2), (4, 1), (4, 2)]:
        nan_file = patch_param(nan_file, rra, slot, float("nan"))
    for rra in range(5):
        for slot in (8, 9):
            nan_file = patch_cdp(nan_file, rra, 0, slot, float("nan"))
    made["hw"]["hwnan"] = nan_file
    # Failure windows of 1 and 28 with set history bytes after spikes.
    spiky = [10, 20, 40, 20] * 4 + [500, 20, 40, 500, 500, 20, 40, 20, 10, 500]
    spiky = [f"{1000000010 + 10 * i}:{v}" for i, v in enumerate(spiky)]
    for w in (1, 28):
        hw(
            f"hww{w}",
            "RRA:HWPREDICT:60:0.5:0.5:4:2",
            "RRA:SEASONAL:4:0.5:1",
            "RRA:DEVSEASONAL:4:0.5:1",
            "RRA:DEVPREDICT:60:3",
            f"RRA:FAILURES:60:1:{w}:3",
            updates=spiky,
        )
    # Crafted windows above 28: window_len (FAILURES parameter 4) patched.
    for w in (29, 40):
        made["hw"][f"hww{w}"] = patch_param(made["hw"]["hww28"], 4, 4, w)
    # Stage 5 inputs (HW-12): hwimp's definitions with a NaN alpha or beta
    # set by tune (HW-31), so learning makes the intercept or the slope
    # unknown.
    for name, opt in (("hwimpna", "--alpha"), ("hwimpnb", "--beta")):
        make(
            "hw",
            name,
            [
                cr("-b", "1000000000", "-s", "10", *g, "RRA:AVERAGE:0.5:1:10",
                   "RRA:HWPREDICT:12:0.1:0.01:4"),
                ["tune", "in.rrd", opt, "nan"],
            ],
        )
    # Stage 6 inputs (HW-22 to HW-26). Two PDPs per row: hwimp's definitions
    # at step 20, updated, then stretched to step 10 by tune (TM-74).
    make(
        "hw",
        "hwppr2",
        [
            cr("-b", "1000000000", "-s", "20", *g, "RRA:AVERAGE:0.5:1:10",
               "RRA:HWPREDICT:12:0.1:0.01:4"),
            up(wave(24, step=20)),
            ["tune", "in.rrd", "--step", "10", "RRA#0:+0"],
        ],
    )
    # Two implicit groups (HW-24), with a smoothing window so the
    # file-wide pass shows.
    make(
        "hw",
        "hwtwo",
        [
            cr("-b", "1000000000", "-s", "10", *g, "RRA:AVERAGE:0.5:1:10",
               "RRA:HWPREDICT:12:0.1:0.01:4", "RRA:MHWPREDICT:10:0.2:0.05:5"),
            ["tune", "in.rrd", "--smoothing-window", "0.6"],
        ],
    )
    # An explicit group in a non-standard file order with valid links (HW-25):
    # SEASONAL, FAILURES, DEVPREDICT, DEVSEASONAL, HWPREDICT.
    hw(
        "hwperm",
        "RRA:SEASONAL:4:0.4:5",
        "RRA:FAILURES:12:2:4:4",
        "RRA:DEVPREDICT:12:4",
        "RRA:DEVSEASONAL:4:0.35:5",
        "RRA:HWPREDICT:12:0.3:0.2:4:1",
    )
    # A group whose links tune left pointing one archive too far (HW-26).
    make(
        "hw",
        "hwshift",
        [
            cr("-b", "1000000000", "-s", "10", *g, "RRA:AVERAGE:0.5:1:10",
               "RRA:HWPREDICT:12:0.1:0.01:4"),
            ["tune", "in.rrd", "--smoothing-window", "1", "DELRRA:0"],
        ],
    )
    # Stage 8 (HW-34b, HW-35a, TM-75): `tune` of version 0001 and 0002
    # files with Holt-Winters archives, a file whose SEASONAL archive is
    # last, files whose NaN counts are not 1 (HW-35) and version texts
    # that structure words accept or refuse.
    made["hw"]["hwtunev1"] = legacy_v1(made["hw"]["hwtune"])
    made["hw"]["hwtunev2"] = patch_version(made["hw"]["hwtunev1"], "0002")
    made["hw"]["hwfailv1"] = legacy_v1(made["hw"]["hwfail"])
    hw(
        "hwlast",
        "RRA:HWPREDICT:40:0.37:0.13:6:3",
        "RRA:DEVSEASONAL:6:0.29:1",
        "RRA:SEASONAL:6:0.21:1",
        ds=two,
        updates=[hw_pair(i) for i in range(20)],
    )
    made["hw"]["hwlastv1"] = legacy_v1(made["hw"]["hwlast"])
    hw(
        "mhwtune",
        *[d.replace("HWPREDICT", "MHWPREDICT") for d in tune_defs],
        ds=two,
        updates=[hw_pair(i) for i in range(20)],
    )
    for name in ("hwtune", "mhwtune"):
        counted = made["hw"][name]
        for source, slot, count in ((0, 6, 5), (0, 7, 7), (1, 6, 0), (1, 7, 2)):
            counted = patch_cdp(counted, 1, source, slot, count)
        made["hw"][f"{name}n"] = counted
    for name, text in (("3", "3"), ("sp3", " 3"), ("p3", "+3"), ("3x", "3x"),
                       ("m3", "-3"), ("0003x", "0003X"), ("pad", "3\0XYZ")):
        made["hw"][f"hwnonever{name}"] = patch_version(made["hw"]["hwnone"], text)

    # Holt-Winters DEF inputs (graph.md GR-116 to GR-123): a 60 s step and
    # a wave with a gap and a spike, so that the predictions, deviations
    # and failures all have values.
    def hw_wave(count):
        out = []
        for i in range(count):
            v = 10 + 2 * (i % 12) + (500 if 60 <= i <= 63 else 0)
            out.append(f"{1000000020 + 60 * i}:{'U' if i in (30, 31) else v}")
        return out

    base = ["-b", "999999960", "-s", "60", "DS:x:GAUGE:120:U:U"]
    classic = ["RRA:AVERAGE:0.5:1:200", "RRA:AVERAGE:0.5:5:100", "RRA:MAX:0.5:5:100"]
    implicit = "RRA:HWPREDICT:150:0.5:0.1:12"
    make("hwdef", "hw", [cr(*base, *classic, implicit), up(hw_wave(80))])
    make("hwdef", "mh", [cr(*base, "RRA:AVERAGE:0.5:1:200", "RRA:MHWPREDICT:150:0.5:0.1:12"),
                         up(hw_wave(80))])
    make("hwdef", "ho", [cr(*base, "RRA:MAX:0.5:5:100", implicit), up(hw_wave(80))])
    early = []
    for i in range(20):
        v = 10 + 5 * (i % 4) + (100 if 13 <= i <= 15 else 0)
        early.append(f"{1000000020 + 60 * i}:{'U' if i == 9 else v}")
    make("hwdef", "early", [
        cr(*base, "RRA:AVERAGE:0.5:1:100", "RRA:HWPREDICT:100:0.5:0.1:4:3",
           "RRA:SEASONAL:4:0.5:2", "RRA:DEVSEASONAL:4:0.5:2", "RRA:DEVPREDICT:100:4",
           "RRA:FAILURES:100:2:3:4"),
        up(early)])
    # Out-of-range links (create.md CR-35) and a seasonal period of 0,
    # which gives SEASONAL, DEVSEASONAL and FAILURES archives of 0 rows.
    make("hwdef", "l9", [cr(*base, "RRA:AVERAGE:0.5:1:100", "RRA:HWPREDICT:5:0.1:0.0035:3:9")])
    make("hwdef", "z0", [cr(*base, "RRA:AVERAGE:0.5:1:100", "RRA:HWPREDICT:5:0.1:0.0035:0")])
    # Two groups whose prediction archives hold 1 and 5 PDPs per row: the
    # second group's PDPs per row are set before any update.
    d = os.path.join(tmp, "hwdef-hw2")
    os.makedirs(d)
    run_checked(rrdtool, cr(*base, *classic, implicit, "RRA:HWPREDICT:40:0.5:0.1:6"), d)
    created = read_bytes(os.path.join(d, "in.rrd"))
    for rra in range(8, 13):
        created = patch_word(created, rra, 32, 5)
    write_bytes(os.path.join(d, "in.rrd"), created)
    run_checked(rrdtool, up(hw_wave(300)), d)
    made["hwdef"]["hw2"] = read_bytes(os.path.join(d, "in.rrd"))
    # Crafted archive function names: renamed so that MAX is served only by
    # the FAILURES archive, and unknown names.
    hw = made["hwdef"]["hw"]
    made["hwdef"]["pB"] = patch_cf(hw, {0: "MHWPREDICT", 1: "MHWPREDICT", 2: "MHWPREDICT",
                                        7: "MAX"})
    made["hwdef"]["bad"] = patch_cf(hw, {7: "FOO"})
    made["hwdef"]["bad2"] = patch_cf(hw, {6: "BAR", 7: "FOO"})
    made["hwdef"]["bad3"] = patch_cf(hw, {7: b"\xffA\xfe"})
    return made


# --------------------------------------------------------------------------
# Cases. Each is (expect, note, inputs, args). `inputs` names files copied
# into the working directory before the run: `name` copies inputs/name.rrd,
# `as=name` copies inputs/name.rrd as `as`, `@link:path>target` makes a
# symbolic link, `@dir:path` a directory and `@text:path` a small text file.
# `expect` is what Rondi must do relative to the recorded RRDtool result:
#   same         reproduce status, output and (masked) files
#   unsupported  a feature Rondi refuses: exit 1, ERROR: text, no change
#   divergent    a documented divergence (note names it); Rondi still differs
#   clean-error  RRDtool crashes or hangs; Rondi fails with ERROR: instead
#   undefined    RRDtool is nondeterministic; Rondi exits 0 or 1

def hw_pair(i):
    """A reading for the two-source Holt-Winters inputs, step i."""
    x = 50 + 20 * (i % 6 == 1) + i * 0.37 + (i * 7 % 5) / 3
    y = 30 + (i * 3 % 7) + 5 * (i % 6 == 4)
    return f"{1000000010 + 10 * i}:{x:.3f}:{y}"


def create_cases():
    c = []

    def add(*args, inputs=(), expect="same", note="-"):
        c.append((expect, note, list(inputs), ["create"] + list(args)))

    def mk(*defs, **kwargs):
        add("o.rrd", *B, *defs, **kwargs)

    # 1. Command shape and options.
    add()
    add("o.rrd")
    add("o.rrd", *B)
    add("o.rrd", *B, DS)
    add("o.rrd", *B, RRA)
    add("o.rrd", *B, "foo")
    add("o.rrd", *B, DS, "foo", RRA)
    add("o.rrd", *B, DS, RRA, "")
    add("o.rrd", *B, "rra:AVERAGE:0.5:1:5", DS)
    add("o.rrd", *B, "ds:x:GAUGE:20:U:U", RRA)
    add("o.rrd", *B, DS, "RRA")
    add("o.rrd", *B, "DS", RRA)
    add("o.rrd", "p.rrd", *B, DS, RRA)
    add("-b", "1000000000", "o.rrd", DS, RRA)
    add("o.rrd", DS, RRA, "-b", "1000000000", "-s", "10")
    add("o.rrd", "-b", "1000000000", "-s", "10", "--", DS, RRA)
    add("o.rrd", "-b", "1000000000", DS, RRA, "--", "-s", "20")
    add("--", "o.rrd", "-b", "1000000000", DS, RRA)
    add("o.rrd", "--start", "1000000000", "--step", "10", DS, RRA)
    add("o.rrd", "--start=1000000000", "--step=10", DS, RRA)
    add("o.rrd", "-b1000000000", "-s10", DS, RRA)
    add("o.rrd", "--sta", "1000000000", DS, RRA)
    add("o.rrd", "--st", "1000000000", DS, RRA)
    add("o.rrd", "--bogus", *B, DS, RRA)
    add("o.rrd", "-x", *B, DS, RRA)
    add("o.rrd", *B, "-s")
    add("o.rrd", "-b")
    add("o.rrd", "-b", "1000000000", "-b", "1100000000", DS, RRA)
    add("o.rrd", "-b", "1000000000", "-s", "10", "-s", "20", DS, RRA)
    add("o.rrd", "-Ob", "1000000000", DS, RRA)
    add("o.rrd", *B, "-O", "-O", DS, RRA)
    add("o.rrd", *B, "--no-overwrite", DS, RRA)
    add("o.rrd", *B, "--no-overwrite=1", DS, RRA)
    add("o.rrd", *B, "-t", "a.rrd", "-t", "b.rrd", DS, RRA)
    add("o.rrd", "--template", "a.rrd", "--template=b.rrd")

    # 2. Start time.
    for start in ["1000000000", "315360001", "999999999", "9999999999", "99999999999999",
                  "20010909", "00:00 30.12.1979", "00:00 29.12.1979 +86399 seconds",
                  "00:00 01.01.1979", "00:00 01.01.1980", "midnight 01.01.1980 -1 seconds",
                  "end-1h", "start-1h", "e-1h", "s+5min", "garbage", "1000000000.5",
                  "@1000000000", "100", "315360000", "now-60y", "12:00 15.03.2005",
                  "noon 2005-03-15", "", " "]:
        add("o.rrd", "-b", start, "-s", "10", DS, RRA)

    # 3. Step.
    for step in ["1", "10", "05", "1s", "1m", "3h", "2d", "1w", "1M", "1y", "5ss", "5sx",
                 "5mm", "5m5", "5hs", "4294967296", "18446744073709551615",
                 "18446744073709551616", "300000000000000000y", "0", "0m", "-5", "+5",
                 " 5", "5 ", "1x", "1.5", "0x10", "5:3", "5S", "5H", "5D", "5W", "5Y",
                 "m", ""]:
        add("o.rrd", "-b", "1000000000", "-s", step, DS, RRA)

    # 4. Data source names and the definition shape.
    for ds in ["DS:abcdefghijklmnopqrs:GAUGE:20:U:U", "DS:abcdefghijklmnopqrst:GAUGE:20:U:U",
               "DS::GAUGE:20:U:U", "DS:a-b:GAUGE:20:U:U", "DS:A_9:GAUGE:20:U:U",
               "DS:-:GAUGE:20:U:U", "DS:é:GAUGE:20:U:U", "DS:a b:GAUGE:20:U:U",
               "DS:a.b:GAUGE:20:U:U", "DS:x:gauge:20:U:U", "DS:x:GAUGE:20:U:U:5",
               "DS:x:GAUGE:20:U:U:extra:more", "DS:x::20:U:U", "DS:x", "DS:", "DS:x:GAUGE",
               "DS:x:GAUGE:", "DS:x:GAUGE:20", "DS:x:GAUGE:20:", "DS:x:GAUGE:20:U",
               "DS:x:GAUGE:20::U", "DS:x:GAUGE:20:U:", "DS:x:GAUGE::U:U", "DS:x:BOGUS:20:U:U",
               "DS:x:GAUGEX:20:U:U", "DS:x:COMPUTEX:20:U:U", "DS:x=y:GAUGE:20:U:U",
               "DS:x=:GAUGE:20:U:U", "DS:x=y[0]:GAUGE:20:U:U", "DS:x=y[1]:GAUGE:20:U:U",
               "DS:x=y[99]:GAUGE:20:U:U", "DS:x=y[:GAUGE:20:U:U", "DS:x=y[a]:GAUGE:20:U:U",
               "DS:x=y[-1]:GAUGE:20:U:U", "DS:x[1]:GAUGE:20:U:U",
               "DS:x=abcdefghijklmnopqrst:GAUGE:20:U:U", "DS:x=y-z:GAUGE:20:U:U",
               "DS:x=y=z:GAUGE:20:U:U"]:
        mk(ds, RRA)
    mk(DS, "DS:x:COUNTER:20:U:U", RRA)
    mk(DS, "DS:y=x:COUNTER:20:U:U", RRA)
    mk("DS:x=z:GAUGE:20:U:U", "DS:y=z:COUNTER:20:U:U", RRA)
    mk("DS:x=z:GAUGE:20:U:U", "DS:x=y:COUNTER:20:U:U", RRA)
    mk(DS, "DS:x:GAUGE:20:U:U", "DS:bad", RRA)
    mk(DS, "DS:bad", "DS:x:GAUGE:20:U:U", RRA)
    mk("DS:bad", "DS:x:FOO:1:U:U", RRA)
    mk("DS:x:FOO:1:U:U", "DS:bad", RRA)
    mk(RRA, DS, "DS:x:GAUGE:20:U:U")
    mk(*[f"DS:d{i}:GAUGE:20:U:U" for i in range(40)], RRA)

    # 5. Every type with ranges, and the heartbeat grammar.
    for dst in ["GAUGE", "COUNTER", "DERIVE", "ABSOLUTE", "DCOUNTER", "DDERIVE"]:
        for hb, lo, hi in [("20", "U", "U"), ("600", "0", "U"), ("1m", "-1.5", "100"),
                           ("2h", "U", "1e9")]:
            mk(f"DS:x:{dst}:{hb}:{lo}:{hi}", RRA)
    for hb in ["1", "7s", "1y", "999999999999y", "0", "0s", "-1", "+20", " 20", "20x", "1q",
               "0x10", "4294967296", "18446744073709551615", "18446744073709551616",
               "99999999999999999999999", "5ss", "5mm", "20 "]:
        mk(f"DS:x:GAUGE:{hb}:U:U", RRA)

    # 6. Minimum and maximum.
    for lo, hi in [("nan", "nan"), ("NaN", "U"), ("u", "U"), ("UNKN", "U"), ("inf", "U"),
                   ("-inf", "inf"), ("-Infinity", "U"), ("1e3", "1e400"), ("0x10", "U"),
                   (" 5", "U"), ("5 ", "U"), ("5", "5"), ("-0", "0"), ("1e-400", "U"),
                   ("1e-400", "-0"), (".5", "U"), ("5.", "U"), ("1,5", "U"),
                   ("123456789012345678", "U"), ("1234567890123456789", "U"),
                   ("U", "1234567890123456789"), ("U", "12345678901234567x"),
                   ("U", "123456789012345678x"), ("U", "inf"), ("inf", "-inf"), ("nan", "5"),
                   ("1", "nan"), ("nan", "-5"), ("-1e308", "1e308"), ("5", "1"),
                   ("0.1", "0.30000000000000004"), ("1e", "U"), ("+3", "U"), ("U", "+"),
                   ("0.123456789012345678", "U"), ("4.9406564584124654e-324", "U")]:
        mk(f"DS:x:GAUGE:20:{lo}:{hi}", RRA)

    # 7. Archives: CF, xff, steps and rows.
    for rra in ["RRA:MIN:0.5:1:5", "RRA:MAX:0.5:1:5", "RRA:LAST:0.5:1:5",
                "RRA:AVERAGE:0:1:5", "RRA:AVERAGE:0.999999:1:5", "RRA:AVERAGE:1.0:1:5",
                "RRA:AVERAGE:1:1:5", "RRA:AVERAGE:-0:1:5", "RRA:AVERAGE:-0.1:1:5",
                "RRA:AVERAGE:nan:1:5", "RRA:AVERAGE:U:1:5", "RRA:AVERAGE:inf:1:5",
                "RRA:AVERAGE:0.5x:1:5", "RRA:AVERAGE:.5:1:5", "RRA:AVERAGE:5e-1:1:5",
                "RRA:AVERAGE:0x0.8:1:5", "RRA:AVERAGE: 0.5:1:5", "RRA:AVERAGE:0.5 :1:5",
                "RRA:AVERAGE:0.123456789012345678:1:5",
                "RRA:AVERAGE:0.11111111111111111111111:1:5",
                "RRA:AVERAGE:0.5:1:5:", "RRA:AVERAGE:0.5:1:5::", "RRA:AVERAGE:0.5:1:5:x",
                "RRA:AVERAGE:0.5:1:5:9", "RRA::AVERAGE:0.5:1:5", "RRA:AVERAGE::0.5:1:5",
                "RRA:AVERAGE:0.5::1:5", "RRA:AVERAGE:0.5:1::5", "RRA:AVERAGE", "RRA:",
                "RRA::::", "RRA:AVERAGE:0.5:1", "RRA:LAST:0.5", "RRA:AVERAGEX:0.5:1:5",
                "RRA:AVERAGE1:0.5:1:5", "RRA:AVG:0.5:1:5", "RRA:Average:0.5:1:5",
                "RRA:average:0.5:1:5", "RRA:ABCDEFGHIJKLMNOPQRSTUVWXYZ:0.5:1:5",
                "RRA:FOO:0.5:1:5", "RRA:1AVERAGE:0.5:1:5",
                "RRA:AVERAGE:0.5:1:5x", "RRA:AVERAGE:0.5:1x:5", "RRA:AVERAGE:0.5:1m:1h",
                "RRA:AVERAGE:0.5:1m:1hx", "RRA:AVERAGE:0.5:1m:65s", "RRA:AVERAGE:0.5:1m:59s",
                "RRA:AVERAGE:0.5:1m:120s", "RRA:AVERAGE:0.5:2:30s", "RRA:AVERAGE:0.5:2:40s",
                "RRA:AVERAGE:0.5:15s:1m", "RRA:AVERAGE:0.5:7s:5", "RRA:AVERAGE:0.5:0s:1m",
                "RRA:AVERAGE:0.5:1:0s", "RRA:AVERAGE:0.5:1:5s", "RRA:AVERAGE:0.5:0:5",
                "RRA:AVERAGE:0.5:1:0", "RRA:AVERAGE:0.5:-1:5", "RRA:AVERAGE:0.5:1:-5",
                "RRA:AVERAGE:0.5:+1:5", "RRA:AVERAGE:0.5:1:+5", "RRA:AVERAGE:0.5:01:05",
                "RRA:AVERAGE:0.5:4294967296:5", "RRA:AVERAGE:0.5:18446744073709551615:5",
                "RRA:AVERAGE:0.5:99999999999999999999:5", "RRA:AVERAGE:0.5:1d:1y",
                "RRA:MAX:0.5:1w:1M", "RRA:LAST:0.5:10s:100s", "RRA:MIN:0.5:3:1",
                "RRA:AVERAGE:0.5:1:1"]:
        mk(DS, rra)
    mk(DS, RRA, RRA)
    mk(DS, "RRA:FOO:0.5:1:5", "RRA:AVERAGE:2:1:5")
    mk(DS, "RRA:AVERAGE:2:1:5", "RRA:FOO:0.5:1:5")
    mk("RRA:FOO:0.5:1:5", DS)
    mk("RRA:FOO:0.5:1:5", "DS:bad")
    mk("DS:bad", "RRA:FOO:0.5:1:5")
    mk(DS, *[f"RRA:{cf}:0.5:{p}:{r}" for cf in ["AVERAGE", "MIN", "MAX", "LAST"]
             for p, r in [(1, 3), (2, 4), (7, 2)]])

    # 8. Initial state: the start time against the step and each archive's
    # consolidation interval.
    for start, step in [("1000000007", "10"), ("1000000000", "7"), ("1000000123", "60"),
                        ("1000000299", "300"), ("1000000001", "1"), ("1099999999", "86400"),
                        ("1000000000", "1y")]:
        add("o.rrd", "-b", start, "-s", step, "DS:a:GAUGE:600:U:U", "DS:b:COUNTER:600:0:U",
            "RRA:AVERAGE:0.5:1:3", "RRA:MAX:0.5:3:2", "RRA:MIN:0.5:5:2",
            "RRA:LAST:0.5:12:2", "RRA:AVERAGE:0.25:13:2")
    mk("DS:a:DCOUNTER:20:U:U", "DS:b:GAUGE:20:U:U", RRA)
    mk("DS:a:GAUGE:20:U:U", "DS:b:DDERIVE:20:U:U", RRA)
    mk(DS, "RRA:AVERAGE:0.5:1:2000")

    # 9. Holt-Winters archives and computed sources. Rondi rejects the
    # unchecked links, zero periods and extra fields of CR-35.
    hw = dict(expect="same", note="-")
    cr35 = dict(expect="clean-error", note="CR-35")
    rejected = {"RRA:HWPREDICT:20:0.1:0.01:0", "RRA:HWPREDICT:20:0.1:0.01:5:9",
                "RRA:HWPREDICT:20:0.1:0.01:5:0", "RRA:HWPREDICT:20:0.1:0.01:5:2:3"}
    for rra in ["RRA:HWPREDICT:20:0.1:0.01:5", "RRA:MHWPREDICT:20:0.1:0.01:5",
                "RRA:HWPREDICT:20:0.1:0.01:5:2", "RRA:HWPREDICT:20:0.1:1:5",
                "RRA:HWPREDICT:20:0.1:0.01:0", "RRA:HWPREDICT:20:0.1:0.01:1m",
                "RRA:HWPREDICT:5m:0.1:0.01:1m", "RRA:HWPREDICT:20:0.1:0.01:5:9",
                "RRA:HWPREDICT:20:0.1:0.01:5:0", "RRA:SEASONAL:5:0.1:1",
                "RRA:SEASONAL:5:0.1:1:smoothing-window=0.3", "RRA:DEVSEASONAL:5:0.1:1",
                "RRA:DEVSEASONAL:5:0.1:1:smoothing-window=0", "RRA:DEVPREDICT:20:1",
                "RRA:FAILURES:20:7:9:1", "RRA:FAILURES:20:1:28:1"]:
        mk(DS, RRA, rra, **(cr35 if rra in rejected else hw))
    mk(DS, "RRA:HWPREDICT:20:0.1:0.01:5:2", "RRA:SEASONAL:5:0.2:1", **hw)
    for rra in ["RRA:HWPREDICT:20:0:0.01:5", "RRA:HWPREDICT:20:1:0.01:5",
                "RRA:HWPREDICT:20:0.1:-0.1:5", "RRA:HWPREDICT:0:0.1:0.01:5",
                "RRA:HWPREDICT:20:0.1:0.01", "RRA:HWPREDICT:20:0.1:0.01:5:2:3",
                "RRA:SEASONAL:5:0.1", "RRA:SEASONAL:5:1.5:1",
                "RRA:SEASONAL:5:0.2:1:smoothing-window=2", "RRA:SEASONAL:5:0.2:1:foo=1",
                "RRA:DEVPREDICT:20", "RRA:FAILURES:20:10:9:1", "RRA:FAILURES:20:7:29:1",
                "RRA:FAILURES:20:0:9:1", "RRA:FAILURES:20:7:9"]:
        mk(DS, rra, **(cr35 if rra in rejected else hw))
    for ds in ["DS:y:COMPUTE:x,2,*", "DS:y:COMPUTE:x,1,+,x,*",
               "DS:y:COMPUTE:z,2,*", "DS:y:COMPUTE:x,TIME,+", "DS:y:COMPUTE:y,1,+",
               "DS:y:COMPUTE:x,1,+:extra", "DS:y:COMPUTE:x,PREV,+", "DS:y:COMPUTE:x,COUNT,+"]:
        mk(DS, ds, RRA)
    mk("DS:y:COMPUTE:2,3,+", RRA)
    mk(DS, "DS:y:COMPUTE", RRA)
    mk(DS, "DS:y:COMPUTE:", RRA)

    # 10. Templates.
    for args in [[], ["-b", "1000000000"], ["-s", "30"], ["DS:c:GAUGE:60:U:U"],
                 ["DS:c:DDERIVE:60:U:U"], ["DS:a:GAUGE:60:U:U"], ["RRA:LAST:0.5:1:3"],
                 ["-s", "7", "RRA:AVERAGE:0.5:1m:1h"]]:
        add("o.rrd", "-t", "tpl.rrd", *args, inputs=["tpl"])
    add("o.rrd", "-t", "v5.rrd", inputs=["v5"])
    add("o.rrd", "-t", "v5.rrd", "DS:z:GAUGE:20:U:U", inputs=["v5"])
    add("o.rrd", "-t", "hw.rrd", inputs=["hw"])
    add("o.rrd", "-t", "mhw.rrd", inputs=["mhw"])
    add("o.rrd", "-t", "cp.rrd", inputs=["cp"])
    add("o.rrd", "-t", "text.rrd", inputs=["text"])
    add("o.rrd", "-t", "missing.rrd")
    add("o.rrd", "-t", "d.rrd", inputs=["@dir:d.rrd"])
    add("o.rrd", "-t", "tpl.rrd", "-t", "tpl.rrd", inputs=["tpl"])
    add("tpl.rrd", "-t", "tpl.rrd", "-b", "1000000000", inputs=["tpl"])

    # 11. Sources (prefill).
    src = dict(inputs=["src", "src2"])
    s_defs = ["DS:a:GAUGE:120:U:U", "DS:b:COUNTER:120:U:U"]
    s_rras = ["RRA:AVERAGE:0.5:1:10", "RRA:MAX:0.5:3:4", "RRA:MIN:0.5:2:5", "RRA:LAST:0.5:1:7"]
    add("o.rrd", "-r", "src.rrd", "-s", "60", *s_defs, *s_rras, inputs=["src", "src2"])
    for extra in ["RRA:AVERAGE:0.5:2:8", "RRA:MAX:0.5:1:12", "RRA:MIN:0.5:4:3",
                  "RRA:LAST:0.5:3:5"]:
        add("o.rrd", "-r", "src.rrd", "-s", "60", *s_defs, *s_rras, extra, **src)
    add("o.rrd", "-r", "src.rrd", "-s", "60", "DS:a:GAUGE:120:U:U", "RRA:AVERAGE:0.5:2:6",
        **src)
    add("o.rrd", "-r", "src.rrd", "-r", "src2.rrd", "-s", "60", "DS:a:GAUGE:120:U:U",
        "DS:c:GAUGE:120:U:U", "RRA:AVERAGE:0.5:1:12", **src)
    add("o.rrd", "-r", "src2.rrd", "-r", "src.rrd", "-s", "60", "DS:a:GAUGE:120:U:U",
        "DS:c:GAUGE:120:U:U", "RRA:AVERAGE:0.5:1:12", **src)
    add("o.rrd", "-r", "src.rrd", "-r", "src2.rrd", "-s", "60", "DS:a=a[2]:GAUGE:120:U:U",
        "DS:x=b:GAUGE:120:U:U", "RRA:AVERAGE:0.5:1:12", **src)
    for ds in ["DS:a=a[3]:GAUGE:120:U:U", "DS:a=a[0]:GAUGE:120:U:U", "DS:a=zz:GAUGE:120:U:U",
               "DS:a:COUNTER:120:U:U", "DS:q=b:COUNTER:120:U:U"]:
        add("o.rrd", "-r", "src.rrd", "-s", "60", ds, "RRA:AVERAGE:0.5:1:12", **src)
    for opts in [["-b", "1000000500"], ["-b", "1000005000"], ["-s", "30"], []]:
        add("o.rrd", "-r", "src.rrd", *opts, "DS:a:GAUGE:120:U:U", "RRA:AVERAGE:0.5:1:12",
            **src)
    add("src.rrd", "-r", "src.rrd", "-s", "60", "DS:a:GAUGE:120:U:U", "RRA:AVERAGE:0.5:1:12",
        **src)
    add("o.rrd", "-r", "src.rrd", "-t", "src2.rrd", **src)
    add("o.rrd", "-r", "missing.rrd", *B, DS, RRA)
    add("o.rrd", "-r", "text.rrd", *B, DS, RRA, inputs=["text"])
    add("o.rrd", "-r", "d.rrd", *B, DS, RRA, inputs=["@dir:d.rrd"])
    add("o.rrd", "-r", "missing.rrd", "-s", "0", *B, DS, RRA)
    add("o.rrd", "-s", "0", "-r", "missing.rrd", DS, RRA)

    # 12. The output file.
    add("-", *B, DS, RRA)
    add("-", "-O", *B, DS, RRA, inputs=["@text:-"])
    add("o.rrd", *B, DS, RRA, inputs=["@text:o.rrd"])
    add("o.rrd", "-O", *B, DS, RRA, inputs=["@text:o.rrd"])
    add("o.rrd", "-O", inputs=["@text:o.rrd"])
    add("o.rrd", "-O", "-t", "missing.rrd", inputs=["@text:o.rrd"])
    add("o.rrd", "-O", "-r", "missing.rrd", *B, DS, RRA, inputs=["@text:o.rrd"])
    add("o.rrd", "-O", "-s", "0", *B, DS, RRA, inputs=["@text:o.rrd"])
    add("o.rrd", "-O", *B, "DS:bad", RRA, inputs=["@text:o.rrd"])
    add("o.rrd", "-O", *B, DS, RRA, inputs=["@text:t.rrd", "@link:o.rrd>t.rrd"])
    add("o.rrd", "-O", *B, DS, RRA, inputs=["@link:o.rrd>nowhere.rrd"],
        expect="divergent", note="CR-div-noclobber-dangling")
    add("o.rrd", "-O", *B, DS, RRA, inputs=["@dir:o.rrd"])
    add("o.rrd", *B, DS, RRA, inputs=["@dir:o.rrd"])
    add("o.rrd", *B, DS, RRA, inputs=["@text:t.rrd", "@link:o.rrd>t.rrd"])
    add("o.rrd", *B, DS, RRA, inputs=["@link:o.rrd>nowhere.rrd"])
    add("sub/o.rrd", *B, DS, RRA)
    add("o.rrd/", *B, DS, RRA)
    add(".", *B, DS, RRA)
    add("", *B, DS, RRA)
    add("", "-O", *B, DS, RRA)
    add("a" * 300 + ".rrd", *B, DS, RRA)

    # 13. Sizes the reference cannot allocate.
    for rows in ["2305843009213693952", "2305843009213693953", "4611686018427387904",
                 "18446744073709551615"]:
        mk(DS, f"RRA:AVERAGE:0.5:1:{rows}")
    mk("DS:a:GAUGE:20:U:U", "DS:b:GAUGE:20:U:U", "RRA:AVERAGE:0.5:1:1152921504606846976")

    # 14. An unreachable daemon (CR-73).
    add("o.rrd", "--daemon", "unix:/nonexistent/rondi.sock", *B, DS, RRA)
    add("o.rrd", "-d", "unix:/nonexistent/rondi.sock", *B, "DS:bad", RRA)

    # 15. Order of the early checks.
    add("--step", "10")
    add("-O")
    add("o.rrd", "-b", "00:00 01.01.1979", "DS:bad", RRA)
    add("o.rrd", "-b", "00:00 01.01.1979", "-s", "0", DS, RRA)
    add("o.rrd", "-b", "00:00 01.01.1979", "-t", "missing.rrd")
    add("o.rrd", "-b", "end-1h", "-s", "0", DS, RRA)
    add("o.rrd", "-s", "0", "-b", "end-1h", DS, RRA)
    add("o.rrd", "-b", "1000000000", "-t", "missing.rrd", "DS:bad")
    add("o.rrd", "-b", "1000000000", DS, RRA, "-t", "missing.rrd")
    # 16. Number forms of the minimum, maximum and xff.
    for lo, hi in [("1e", "+3e+"), ("1.5E2", "2e3"), ("infinity", "U"), ("INF", "U"),
                   ("-nan", "U"), ("nanx", "U"), ("inf5", "U"), ("-infinityx", "U"),
                   ("banana", "U"), ("+nan", "U"), ("+inf", "U"), ("1e400", "U"),
                   ("1e-1022", "U"), ("1e1025", "U"), ("e5", "U"), (".", "U"), ("-", "U"),
                   ("0e400", "U"), ("0e1024", "U"), ("5e", "1e+")]:
        mk(f"DS:x:GAUGE:20:{lo}:{hi}", RRA)
    for xff in ["nanx", "1e-400", "0.5e", "abc", "0.99999999999999999", "0.77921045355292324"]:
        mk(DS, f"RRA:AVERAGE:{xff}:1:5")
    # 17. Long options without their value, and refusals before later errors.
    add("o.rrd", "-b", "1000000000", "--step")
    add("o.rrd", "--template")
    add("o.rrd", "--start")
    mk("RRA:HWPREDICT:20:0:0.01:5", DS)
    mk(RRA, "DS:y:COMPUTE:2,3,+", "foo")
    mk(DS, "DS:x:DCOUNTER:20:U:U", "RRA:MHWPREDICT:20:0.1:0.01:5")
    mk("DS:d:DCOUNTER:20:U:U", "RRA:MHWPREDICT:20:0.1:0.01:5")
    # COMPUTE expression grammar and encoding (docs/compatibility/compute.md
    # CP-1 to CP-9). The file bytes pin each operator's code.
    two = ["DS:a:GAUGE:20:U:U", "DS:b:GAUGE:20:0:100"]
    for expr in ["a,b,+", "b,a,+", "a", "a,b", "+", "a,2,*", "a,-2,*", "a,+02,+", "a,1e2,+",
                 "a,1.0,+", "a,-0,+", "a,32767,+", "a,-32768,+", "a,32768,+", "a,-32769,+",
                 "a,1.5,+", "a,1e10,+", "a,0x10,+", "7,a,+", "1", "a,1", "a,1,b,1",
                 "a,1,1,+,+", "a,,+", "a, b,+", "A,b,+", "a,b,+:x", "a,UN,0,a,IF",
                 "a,b,c,+,+", ",".join(["a"] * 19), ",".join(["a"] * 20),
                 ",".join(["a"] * 25), "a,PREV(b),+", "a,PREV(z),+",
                 "Duration,Requests,0,EQ,1,Requests,IF,/"]:
        mk(*two, f"DS:c:COMPUTE:{expr}", RRA)
    # Check order (CP-4): parse, operator restriction, node limit, constants.
    a19 = "a," * 19
    for expr in [f"z,{a19}+", f"{a19}z", f"TIME,{a19}+", "z,TIME,+", "TIME,z,+",
                 "40000,z,+", "z,40000,+", "40000,TIME,+", "TIME,40000,+", f"a,1,{a19}+",
                 "a,40000", "a,1,TIME", f"40000,{a19}+", f"1.5,{a19}+", "a,40000,TIME,+",
                 "a,40000,+,1.5,+"]:
        mk(*two, f"DS:c:COMPUTE:{expr}", RRA)
    for op in ["+", "-", "*", "/", "%", "ADDNAN", "POW", "SIN", "COS", "LOG", "EXP",
               "SQRT", "ATAN", "ATAN2", "FLOOR", "CEIL", "ROUND", "DEG2RAD", "RAD2DEG",
               "ABS", "LT", "LE", "GT", "GE", "EQ", "NE", "UN", "ISINF", "IF", "MIN", "MAX",
               "MINNAN", "MAXNAN", "LIMIT", "UNKN", "INF", "NEGINF", "NOW", "DUP", "POP",
               "EXC", "DEPTH", "COPY", "INDEX", "ROLL", "SORT", "REV", "AVG", "SMIN", "SMAX",
               "MEDIAN", "STDEV", "PERCENT", "TIME", "LTIME", "STEPWIDTH", "NEWDAY",
               "NEWWEEK", "NEWMONTH", "NEWYEAR", "TREND", "TRENDNAN", "PREDICT",
               "PREDICTSIGMA", "PREDICTPERC", "COUNT", "PREV"]:
        mk(*two, f"DS:c:COMPUTE:a,a,a,{op}", RRA)
    mk(*two, "DS:c:COMPUTE:a,2,*", "DS:d:COMPUTE:c,a,+", RRA)
    mk("DS:a:GAUGE:20:U:U", "DS:c:COMPUTE:a,b,+", "DS:b:GAUGE:20:U:U", RRA)
    mk(*two, "DS:c:COMPUTE:a,b,+", "RRA:AVERAGE:0.5:1:5", "RRA:MAX:0.5:2:5",
       "RRA:LAST:0.5:1:3", "RRA:MIN:0.5:3:2")
    # One trailing comma is accepted and not stored; two are not (CP-21).
    for expr in ["a,b,+,", "a,1,", "a,b,+,,"]:
        mk(*two, f"DS:c:COMPUTE:{expr}", RRA)

    # 11a. Prefill rules (create.md CR-81 to CR-96). Appended so that the
    # positional ids above stay unchanged; each note names the rule the case
    # pins.
    def pre(*args, rule, out="o.rrd", inputs=("src",)):
        add(out, *args, inputs=list(inputs), note=rule)

    da, db = "DS:a:GAUGE:120:U:U", "DS:b:COUNTER:120:U:U"
    pre("-r", "src.rrd", "-s", "60", da, db, "RRA:AVERAGE:0.5:4:6", "RRA:MIN:0.5:3:5",
        "RRA:LAST:0.5:2:9", "RRA:MAX:0.5:6:3", rule="CR-86")
    pre("-r", "src.rrd", "-s", "20", da, db, "RRA:AVERAGE:0.5:1:30", "RRA:MAX:0.5:2:20",
        "RRA:MIN:0.5:5:8", "RRA:LAST:0.5:3:12", rule="CR-85")
    pre("-r", "src.rrd", "-s", "90", da, "RRA:AVERAGE:0.5:1:12", "RRA:AVERAGE:0.5:3:5",
        "RRA:MIN:0.5:2:6", rule="CR-85")
    pre("-r", "src.rrd", "-s", "60", da, "RRA:AVERAGE:0.1:2:10", "RRA:AVERAGE:0.9:2:10",
        "RRA:LAST:0.5:2:10", rule="CR-86")
    pre("-r", "src.rrd", "-b", "1000001759", "-s", "60", da, db, "RRA:AVERAGE:0.5:1:10",
        "RRA:MAX:0.5:3:4", rule="CR-89")
    pre("-r", "src.rrd", "-b", "1000001500", "-s", "60", da, db, "RRA:AVERAGE:0.5:2:8",
        "RRA:MIN:0.5:1:6", rule="CR-88")
    pre("-r", "src.rrd", "-b", "1000002000", "-s", "60", da, "RRA:AVERAGE:0.5:1:12",
        "RRA:LAST:0.5:4:5", rule="CR-84")
    pre("-r", "src.rrd", "-s", "60", "DS:b:GAUGE:120:U:U", "DS:a:DERIVE:120:0:5",
        "RRA:AVERAGE:0.5:1:10", "RRA:MAX:0.5:3:4", rule="CR-81")
    pre("-r", "src2.rrd", "-r", "src.rrd", "-s", "60", da, "DS:x=a[2]:GAUGE:120:U:U",
        "DS:c=c[1]:GAUGE:120:U:U", "RRA:AVERAGE:0.5:1:30", "RRA:AVERAGE:0.5:4:8",
        rule="CR-81", inputs=("src", "src2"))
    pre("-r", "src.rrd", "-r", "src.rrd", "-s", "60", da, "RRA:AVERAGE:0.5:1:12",
        rule="CR-81")
    pre("-r", "src.rrd", "-s", "120", da, "RRA:AVERAGE:0.75:1:10", "RRA:AVERAGE:0.5:2:4",
        rule="CR-90")
    pre("-r", "src.rrd", "-s", "120", da, "RRA:AVERAGE:0.75:1:3", "RRA:AVERAGE:0.5:2:4",
        rule="CR-90")
    pre("-r", "src.rrd", "-s", "60", "DS:zz:GAUGE:120:U:U", "RRA:AVERAGE:0.5:3:4",
        "RRA:MAX:0.5:1:4", rule="CR-92")
    pre("-r", "src.rrd", "-s", "60", da, db, "RRA:AVERAGE:0.5:1:10",
        "RRA:HWPREDICT:12:0.1:0.01:4", rule="CR-87")
    pre("-r", "src.rrd", "-s", "30", da, "RRA:MHWPREDICT:12:0.1:0.01:4", rule="CR-93")
    pre("-r", "srchw.rrd", "-s", "60", da, "RRA:HWPREDICT:16:0.1:0.01:5",
        "RRA:AVERAGE:0.5:2:8", rule="CR-87", inputs=("srchw",))
    pre("-r", "src90.rrd", "-s", "60", "DS:a:GAUGE:200:U:U", "DS:c:DERIVE:200:U:U",
        "RRA:AVERAGE:0.5:1:30", "RRA:MAX:0.5:2:12", "RRA:LAST:0.5:5:6", rule="CR-85",
        inputs=("src90",))
    pre("-r", "src90.rrd", "-s", "270", "DS:a:GAUGE:200:U:U", "RRA:AVERAGE:0.5:1:4",
        rule="CR-85", inputs=("src90",))
    for target in ["RRA:AVERAGE:0.5:1:50", "RRA:MIN:0.5:1:50", "RRA:LAST:0.5:2:30"]:
        pre("-r", "srcdup.rrd", "-s", "60", da, target, rule="CR-83", inputs=("srcdup",))
    pre("-r", "srcv1.rrd", "-s", "60", da, db, "RRA:AVERAGE:0.5:1:10", "RRA:MAX:0.5:2:6",
        rule="CR-82", inputs=("srcv1",))
    pre("-r", "v5.rrd", "-s", "10", "DS:d:DCOUNTER:20:U:U", "DS:e:DDERIVE:20:0:U",
        "RRA:AVERAGE:0.5:2:4", rule="CR-82", inputs=("v5",))
    pre("-r", "cp.rrd", "-s", "10", DS, "DS:z=y:COMPUTE:x,3,*", "RRA:AVERAGE:0.5:1:6",
        rule="CR-81", inputs=("cp",))
    pre("-t", "tpl.rrd", "-r", "src.rrd", rule="CR-82", inputs=("src", "tpl"))
    pre("-r", "src.rrd", "-s", "60", da, db, "RRA:MAX:0.5:2:6", "RRA:AVERAGE:0.5:5:4",
        rule="CR-59", out="src.rrd")

    # 11b. One-second pieces and a 1-second step (create.md CR-86, CR-91,
    # CR-92). Appended after 11a.
    def one(*args, rule, inputs=("srcs1",), expect="same"):
        add("o.rrd", *args, inputs=list(inputs), expect=expect,
            note=rule if expect == "same" else f"CR-div-source:{rule}")

    ds = "DS:a:GAUGE:600:U:U"
    # 618 pins a one-second pattern that CR-96 leaves open (`divergent`).
    one("-r", "srcs1.rrd", "-s", "2", ds, "RRA:AVERAGE:0.75:1:100", rule="CR-86")
    one("-r", "srcs1.rrd", "-s", "2", ds, "RRA:AVERAGE:0.1:1:100", "RRA:LAST:0.1:1:100",
        "RRA:MAX:0.5:3:30", rule="CR-86")
    one("-r", "srcs1.rrd", "-s", "5", ds, "RRA:AVERAGE:0.2:1:40", "RRA:MIN:0.5:2:20",
        rule="CR-96", expect="divergent")
    one("-r", "srcs1.rrd", "-s", "1", ds, "RRA:MAX:0.7:3:20", "RRA:AVERAGE:0.5:4:10",
        "RRA:LAST:0.5:3:10", "RRA:MIN:0.9:10:5", rule="CR-91")
    one("-r", "srcs1.rrd", "-b", str(S1_TIMES[-1] + 40), "-s", "1", ds, "RRA:MAX:0.7:3:20",
        "RRA:MIN:0.6:3:20", "RRA:AVERAGE:0.95:10:5", rule="CR-92")
    for step in ["11", "9"]:
        one("-r", "src10.rrd", "-s", step, "DS:a:GAUGE:30:U:U", "RRA:AVERAGE:0.1:1:50",
            "RRA:LAST:0.1:1:50", "RRA:MAX:0.5:1:50", rule="CR-86", inputs=("src10",))
    return c


def resize_cases():
    c = []

    def add(*args, inputs=("base",), expect="same", note="-"):
        c.append((expect, note, list(inputs), ["resize"] + list(args)))

    add(inputs=())
    add("base.rrd")
    add("base.rrd", "0")
    add("base.rrd", "0", "GROW")
    add("base.rrd", "0", "GROW", "1", "extra")
    add("resize.rrd", inputs=())
    add("resize.rrd", "0", "GROW", "1", inputs=["resize.rrd=base"])
    add("./resize.rrd", "0", "GROW", "1", inputs=["resize.rrd=base"],
        expect="divergent", note="RZ-div-own-input")
    add("base.rrd", "0", "BAD", "0")
    add("base.rrd", "0", "grow", "1")
    add("base.rrd", "0", "GROWX", "1")
    add("base.rrd", "0", "SHRINK ", "1")
    add("base.rrd", "0", "GROW", "0")
    add("base.rrd", "0", "SHRINK", "0")
    add("base.rrd", "0", "GROW", "-1")
    add("base.rrd", "0", "SHRINK", "-3")
    add("base.rrd", "0", "GROW", "abc")
    add("base.rrd", "0", "BAD", "x")
    add("missing.rrd", "0", "GROW", "1", inputs=())
    add("missing.rrd", "9", "BAD", "0", inputs=())
    add("text.rrd", "0", "GROW", "1", inputs=["text"])
    add("base.rrd", "3", "GROW", "1")
    add("base.rrd", "-1", "GROW", "1")
    add("base.rrd", "4294967296", "GROW", "1")
    add("base.rrd", "18446744073709551616", "GROW", "1")
    add("base.rrd", "010", "GROW", "010")
    add("base.rrd", "0x1", "GROW", "0x2")
    add("base.rrd", "1x", "GROW", "2y")
    add("base.rrd", " 1", "GROW", " 2")
    add("base.rrd", "", "GROW", "1")
    add("base.rrd", "x", "GROW", "1")
    add("base.rrd", "+2", "SHRINK", "+1")
    add("base.rrd", "0", "SHRINK", "6")
    add("base.rrd", "0", "SHRINK", "7")
    add("base.rrd", "0", "SHRINK", "9223372036854775807")
    add("base.rrd", "0", "SHRINK", "99999999999999999999")
    for rra, rows in [(0, 6), (1, 4), (2, 5)]:
        for op, n in [("GROW", 1), ("GROW", 3), ("SHRINK", 1), ("SHRINK", rows - 1)]:
            add("base.rrd", str(rra), op, str(n))
    add("single.rrd", "0", "GROW", "4", inputs=["single"])
    add("single.rrd", "0", "SHRINK", "3", inputs=["single"])
    add("single.rrd", "0", "SHRINK", "4", inputs=["single"])
    for name in ["ptr0", "ptrmid", "ptrlast"]:
        for rra, op, n in [(0, "GROW", 2), (0, "SHRINK", 1), (0, "SHRINK", 2),
                           (0, "SHRINK", 4), (1, "GROW", 1), (1, "SHRINK", 2)]:
            add(f"{name}.rrd", str(rra), op, str(n), inputs=[name])
    for rra, op, n in [(0, "GROW", 2), (1, "GROW", 2), (1, "SHRINK", 3), (2, "GROW", 1),
                       (3, "SHRINK", 1), (5, "GROW", 2)]:
        add("hw.rrd", str(rra), op, str(n), inputs=["hw"])
    add("v5.rrd", "0", "GROW", "2", inputs=["v5"])
    add("v1.rrd", "0", "GROW", "1", inputs=["v1"])
    add("v1.rrd", "1", "SHRINK", "1", inputs=["v1"])
    add("trailing.rrd", "0", "GROW", "1", inputs=["trailing"])
    add("trailing.rrd", "1", "SHRINK", "1", inputs=["trailing"])
    add("short.rrd", "0", "GROW", "1", inputs=["short"])
    add("short.rrd", "1", "SHRINK", "1", inputs=["short"])
    add("currow.rrd", "0", "SHRINK", "1", inputs=["currow"])
    add("currow.rrd", "1", "GROW", "1", inputs=["currow"])
    add("base.rrd", "0", "GROW", "1", inputs=["base", "@text:resize.rrd"])
    add("base.rrd", "0", "GROW", "1", inputs=["base", "@text:t.rrd", "@link:resize.rrd>t.rrd"])
    add("base.rrd", "0", "GROW", "1", inputs=["base", "@dir:resize.rrd"])
    add("base.rrd", "0", "SHRINK", "9", inputs=["base", "@text:resize.rrd"])
    for name in ["trailing5", "trailing24", "trailing7"]:
        add(f"{name}.rrd", "0", "GROW", "1", inputs=[name])
    # A huge GROW is not pinned: the reference writes rows until the disk
    # fills (docs/compatibility/resize.md RZ-defect-huge-grow).
    return c


def compute_cases():
    c = []

    def add(*args, inputs=(), expect="same", note="-"):
        c.append((expect, note, list(inputs), list(args)))

    def upd(name, *values, cmd="update"):
        add(cmd, f"{name}.rrd", *values, inputs=[name])

    # Value count and templates: COMPUTE sources take no value (CP-10, CP-11).
    upd("cpsum", "1000000010:1")
    upd("cpsum", "1000000010:1:2")
    upd("cpsum", "1000000010:1:2:3")
    for template, values in [("a:c", "1:2"), ("c", "1"), ("b:a", "5:6"), ("a", "5"),
                             ("a:b:c", "1:2:99"), ("c:a:b", "99:1:2"), ("a:b:d", "1:2:3")]:
        upd("cpsum", "-t", template, f"1000000010:{values}")
    # PDPs computed from the other sources' PDPs (CP-12 to CP-15).
    upd("cpsum", "1000000010:1:2", "1000000020:3:4", "1000000025:U:6", "1000000030:5:200",
        "1000000040:7:8", "1000000045:2:2", "1000000050:1:1")
    upd("cpsum", "1000000010:1:2", "1000000055:3:4")
    upd("cpsum", "1000000010:1:2", "1000000045:3:4")
    upd("cpsum", "1000000004:1:2", "1000000017:3:4", "1000000033:5:6")
    upd("cpsumu", "1000000050:1:1", "1000000060:2:2", "1000000070:3:3")
    upd("cpsum", "1000000010:1:2", "1000000020:3:4", cmd="updatev")
    upd("cpchain", "1000000010:3:4", "1000000020:5:6", "1000000030:U:1")
    upd("cpif", "1000000010:U:2", "1000000020:3:4", "1000000030:-5:1")
    upd("cpdiv", "1000000010:-4:0", "1000000020:0:0", "1000000030:3:0", "1000000040:6:3")
    upd("cpset", "1000000010:1:2", "1000000020:9:4")
    upd("cprate", "1000000010:100:500", "1000000020:150:1000", "1000000030:150:1000",
        "1000000040:10:20")
    # Evaluation failures stop the update partway (CP-16).
    for name in ["cpstack", "cpunder", "cpprev"]:
        upd(name, "1000000005:1:2")
        upd(name, "1000000012:1:2")
        upd(name, "1000000005:1:2", "1000000012:1:2", "1000000025:1:2")
    # Reading commands (CP-17 to CP-20).
    for name in ["cpsum", "cpsumu", "cpchain", "cpif", "cprate", "cpprev", "cpset"]:
        add("info", f"{name}.rrd", inputs=[name])
        add("dump", f"{name}.rrd", inputs=[name])
    add("lastupdate", "cpsumu.rrd", inputs=["cpsumu"])
    add("last", "cpsumu.rrd", inputs=["cpsumu"])
    add("first", "cpsumu.rrd", inputs=["cpsumu"])
    for cf, res in [("AVERAGE", "10"), ("MAX", "20"), ("LAST", "10"), ("MIN", "30")]:
        add("fetch", "cpsumu.rrd", cf, "-s", "1000000000", "-e", "1000000050", "-r", res,
            inputs=["cpsumu"])
    add("xport", "-s", "1000000000", "-e", "1000000040", "--step", "10",
        "DEF:x=cpsumu.rrd:c:AVERAGE", "DEF:y=cpsumu.rrd:a:AVERAGE", "XPORT:x", "XPORT:y",
        inputs=["cpsumu"])
    add("resize", "cpsumu.rrd", "0", "GROW", "2", inputs=["cpsumu"])
    add("resize", "cpchain.rrd", "1", "SHRINK", "1", inputs=["cpchain"])
    # A template value for a computed source is kept as its text (CP-11).
    upd("cpsum", "-t", "a:b:c", "1000000010:1:2:abc",
        "1000000020:3:4:12345678901234567890123456789012345")
    return c


def hw_cases():
    c = []

    # Rondi implements info, dump, fetch, update, updatev and tune of files
    # with Holt-Winters archives (expectation `same`). Explicit expectations
    # (`clean-error`, `divergent`) are kept as given.
    implemented = {"info", "dump", "fetch", "update", "updatev", "tune"}

    def add(*args, inputs=(), expect=None, note="-"):
        if expect is None:
            expect = "same" if args[0] in implemented else "unsupported"
            note = "-" if expect == "same" else "HW-unsupported"
        c.append((expect, note, list(inputs), list(args)))

    def wave(count, start=1000000010, spike=None, gap=None, step=10):
        out = []
        for i in range(count):
            t = start + step * i
            if gap and gap[0] <= i < gap[1]:
                v = "U"
            elif spike and spike[0] <= i < spike[1]:
                v = "500"
            else:
                v = str([10, 20, 40, 20][i % 4] + i // 4)
            out.append(f"{t}:{v}")
        return out

    names = ["hwimp", "mhwimp", "hwexp", "hwsw0", "hwsw5", "hwpdp3"]
    # Reading fresh files (HW-1).
    for name in names + ["hw2ds", "hwrun"]:
        add("info", f"{name}.rrd", inputs=[name])
        add("dump", f"{name}.rrd", inputs=[name])
    for cf in ["HWPREDICT", "SEASONAL", "DEVSEASONAL", "DEVPREDICT", "FAILURES"]:
        add(
            "fetch",
            "hwrun.rrd",
            cf,
            "-s",
            "1000000000",
            "-e",
            "1000000300",
            inputs=["hwrun"],
        )
    add(
        "fetch",
        "hwrun.rrd",
        "AVERAGE",
        "-s",
        "1000000000",
        "-e",
        "1000000300",
        inputs=["hwrun"],
    )
    # Updates (stage 2 of the specification). One command per sequence; the
    # resulting file pins every archive and every CDP slot.
    for name in names:
        add("update", f"{name}.rrd", *wave(1), inputs=[name])
        add("update", f"{name}.rrd", *wave(5), inputs=[name])
        add("update", f"{name}.rrd", *wave(40), inputs=[name])
        add("update", f"{name}.rrd", *wave(40, spike=(20, 26)), inputs=[name])
        add("update", f"{name}.rrd", *wave(40, gap=(10, 17)), inputs=[name])
    add("update", "hwimp.rrd", *wave(12, step=25), inputs=["hwimp"])
    add("update", "hwimp.rrd", *wave(12, step=35), inputs=["hwimp"])
    add(
        "update",
        "hwimp.rrd",
        "1000000010:5",
        "1000000200:6",
        "1000000210:7",
        inputs=["hwimp"],
    )
    add(
        "update",
        "hwimp.rrd",
        *[f"{1000000010 + 10 * i}:{i % 3}" for i in range(40)],
        inputs=["hwimp"],
    )
    add(
        "update",
        "hwimp.rrd",
        *[f"{1000000010 + 10 * i}:-{i}" for i in range(20)],
        inputs=["hwimp"],
    )
    add(
        "update",
        "mhwimp.rrd",
        *[f"{1000000010 + 10 * i}:0" for i in range(12)],
        inputs=["mhwimp"],
    )
    add(
        "update",
        "hw2ds.rrd",
        *[f"{1000000010 + 10 * i}:{(i * 7) % 11}:{i * i * 30}" for i in range(40)],
        inputs=["hw2ds"],
    )
    add("update", "hwrun.rrd", *wave(20, start=1000000310), inputs=["hwrun"])
    add("updatev", "hwimp.rrd", *wave(10), inputs=["hwimp"])
    add("updatev", "hwexp.rrd", *wave(10), inputs=["hwexp"])

    # Stage 2: failure bounds. With alpha = beta = gamma = 0.5 and these
    # integers every value is an exact binary fraction; after them the
    # prediction is 15.558929443359375 and the deviation 1.39453125, so
    # the next value is placed on, just inside or just outside a bound.
    tie = [10, 20, 40, 20, 12, 22, 42, 22, 14, 24, 44, 24]
    pred, dev = 15.558929443359375, 1.39453125
    for x in (
        pred + 2 * dev,
        pred + 2 * dev + 2**-10,
        pred - 2 * dev,
        pred - 2 * dev - 2**-10,
    ):
        args = [f"{1000000010 + 10 * i}:{v}" for i, v in enumerate([*tie, x])]
        add("update", "hwtie.rrd", *args, inputs=["hwtie"])

    # Stage 2: smoothing passes, additive (half-width 1) and multiplicative
    # (half-width 2), with and without unknown values, all in one command.
    def season(count, period, gaps=()):
        out = []
        for i in range(count):
            high = 25 * ((i % period) in (3, 4, 5))
            v = f"{50 + high + (i * 37 % 11) / 4 + 0.2 * i:.3f}"
            out.append(f"{1000000010 + 10 * i}:{'U' if i in gaps else v}")
        return out

    for name in ("hwsm10", "mhwsm10"):
        add("update", f"{name}.rrd", *season(60, 10), inputs=[name])
        gaps = (13, 20, 21, 22, *range(33, 40))
        add("update", f"{name}.rrd", *season(60, 10, gaps), inputs=[name])
    # Stage 2b: runs of 2, 3 and 5 PDPs after three seasons.
    base = season(15, 5)
    for k in (2, 3, 5):
        for v in ("77.5", "U"):
            arg = f"{1000000150 + 10 * k}:{v}"
            add("update", "hwruns.rrd", *base, arg, inputs=["hwruns"])

    # Stage 3: tune options, their checks and failures.
    def tune(name, *args, **kwargs):
        add("tune", f"{name}.rrd", *args, inputs=[name], **kwargs)

    for opt in ("--alpha", "--beta", "--gamma", "--gamma-deviation"):
        for v in ("0.5", "0", "1", "1.5", "0.999999", "0.5x", "x", "nan", "inf"):
            tune("hwtune", opt, v)
    for opt in ("--smoothing-window", "--smoothing-window-deviation"):
        for v in ("0", "1", "0.25", "1.5", "-0.5", "x"):
            tune("hwtune", opt, v)
    for opt in ("--deltapos", "--deltaneg"):
        for v in ("3.5", "0.1", "0.05", "0", "-1", "x", "1x"):
            tune("hwtune", opt, v)
    for opt in ("--window-length", "--failure-threshold"):
        for v in ("1", "28", "0", "29", "3.7", "x", "9"):
            tune("hwtune", opt, v)
    for args in (
        ["-x", "0.5"],
        ["-p", "3"],
        ["--failure-threshold", "3"],
        ["--failure-threshold", "9", "--window-length", "9"],
        ["--aberrant-reset", "x"],
        ["--aberrant-reset", "y"],
        ["-b", "x", "-b", "y"],
        ["--aberrant-reset", "zz"],
        ["--aberrant-reset", ""],
        ["--alpha", "0.5", "--beta", "2"],
        ["--window-length", "50", "--alpha", "0.5"],
        ["--alpha", "0.5", "--alpha", "0.25"],
    ):
        tune("hwtune", *args)
    # The range check fails before any archive is looked at, so Rondi
    # already matches: the heartbeat is written, then the error.
    tune("hwtune", "-h", "x:900", "--gamma", "2", expect="same", note="-")
    for args in (["--alpha", "0.5"], ["-p", "3"], ["--aberrant-reset", "x"]):
        tune("hwnone", *args, expect="same", note="-")
    for args in (["-s", "0.5"], ["-S", "0.5"]):
        tune("hwnone", *args)
    tune("hwimp", "--gamma-deviation", "0.5")
    tune("mhwimp", "--aberrant-reset", "x")
    # A file with a failure history: setting the window or threshold, even
    # to its current value, clears it; other options and a reset of one
    # source keep the rest.
    for args in (
        ["--failure-threshold", "3"],
        ["--window-length", "5"],
        ["--deltapos", "3"],
        ["--aberrant-reset", "x"],
    ):
        tune("hwfail", *args)
    # Only HWPREDICT and SEASONAL: the DEVSEASONAL and FAILURES options fail.
    for args in (
        ["--gamma", "0.5"],
        ["--gamma-deviation", "0.5"],
        ["-S", "0.5"],
        ["-p", "3"],
    ):
        tune("hwpart", *args)
    # A reset source holds back smoothing for the other source.
    later = [hw_pair(i) for i in range(20, 45)]
    add("update", "hwreset.rrd", *later, inputs=["hwreset"])

    # Stage 4 (HW-3, HW-4, HW-5, HW-18). Appended so earlier ids keep
    # their positions.
    # The window an update uses below version 4: period 40, whose 0.05
    # default gives a half-width of 1. Many arguments, then one argument
    # that completes 45 PDPs at once (a run, HW-21) and so passes row 0.
    for name in ("hwp40", "hwp40v4", "hwx40v3"):
        add("update", f"{name}.rrd", *wave(60, start=1000001010), inputs=[name])
        add("update", f"{name}.rrd", "1000001450:30", inputs=[name])
    # The smoothing_window key follows the version, not the stored value.
    for name in ("hwsw5v3", "hwimpv4", "hwp40v4"):
        add("info", f"{name}.rrd", inputs=[name])
        add("dump", f"{name}.rrd", inputs=[name])
    # NaN parameters print `nan`, NaN CDP values `NaN`.
    add("info", "hwnan.rrd", inputs=["hwnan"])
    add("dump", "hwnan.rrd", inputs=["hwnan"])
    # Failure windows at the limits, with set history bytes.
    for name in ("hww1", "hww28"):
        add("info", f"{name}.rrd", inputs=[name])
        add("dump", f"{name}.rrd", inputs=[name])
    # Crafted windows above 28: RRDtool prints past the history, aborts or
    # crashes (HW-5); Rondi fails cleanly instead.
    for name in ("hww29", "hww40"):
        for args in (["info"], ["dump"], ["update", "1000000270:20"]):
            add(
                args[0],
                f"{name}.rrd",
                *args[1:],
                inputs=[name],
                expect="clean-error",
                note="HW-5",
            )

    # Stage 5 (HW-12, HW-12a). An intercept or slope made unknown by a NaN
    # parameter, with and without a gap.
    for name in ("hwnan", "hwimpna", "hwimpnb"):
        add("update", f"{name}.rrd", *wave(40), inputs=[name])
        add("update", f"{name}.rrd", *wave(40, gap=(10, 17)), inputs=[name])
    # Multiplicative division by a value not above 0: a level driven below
    # 0 (the reviewer's series), a first value below and at 0, coefficients
    # at or below 0, and a negative first season, whose SEASONAL mean is
    # then below 0 when it is smoothed.
    def readings(values):
        return [f"{1000000010 + 10 * i}:{v}" for i, v in enumerate(values)]

    add("update", "mhwsm10.rrd",
        *readings([*range(97, 24, -3), *["U"] * 30, 40]), inputs=["mhwsm10"])
    add("update", "mhwimp.rrd", *readings([-5, 3, 4, -2, 6, *[10, 20, 40, 20] * 6]),
        inputs=["mhwimp"])
    add("update", "mhwimp.rrd", *readings([0, 3, 4, 2, *[10, 20, 40, 20] * 6]),
        inputs=["mhwimp"])
    add("update", "mhwimp.rrd",
        *readings([[10, -20, 40, 0][i % 4] + i // 4 for i in range(40)]), inputs=["mhwimp"])
    add("update", "mhwsm10.rrd", *readings([10, *[-5 - k % 3 for k in range(29)]]),
        inputs=["mhwsm10"])
    # A negative first season, then a gap, so the pass at row 0 finds every
    # SEASONAL row known and their mean below 0.
    add("update", "mhwsm10.rrd", *readings([10, *[-5, -6, -7] * 3, *["U"] * 8]),
        inputs=["mhwsm10"])

    # Stage 6 (HW-22 to HW-26): several PDPs per row, several groups, other
    # archive orders and links to the wrong type (holt-winters.md section 5).
    add("update", "hwppr2.rrd", *wave(40, start=1000000480), inputs=["hwppr2"],
        note="HW-22")
    add("update", "hwppr2.rrd", *wave(30, start=1000000480, gap=(8, 13)),
        inputs=["hwppr2"], note="HW-22")
    add("update", "hwppr2.rrd", "1000000480:12", "1000000630:30", "1000000660:U",
        "1000000930:18", inputs=["hwppr2"], note="HW-22")
    add("update", "hwtwo.rrd", *wave(40), inputs=["hwtwo"], note="HW-24")
    add("update", "hwtwo.rrd", *wave(30, spike=(20, 23)), inputs=["hwtwo"],
        note="HW-24")
    # FAILURES reads the deviation in file order (HW-25), which the spikes
    # show.
    add("update", "hwperm.rrd", *wave(40, spike=(25, 27)), inputs=["hwperm"],
        note="HW-25")
    add("update", "hwperm.rrd", *wave(40), inputs=["hwperm"], note="HW-25")
    add("update", "hwshift.rrd", *wave(40), inputs=["hwshift"], note="HW-26")

    # Stage 7 (HW-34): which failing options leave the version raised.
    # `-s` and `-S` write it before their value and archive checks; the
    # other options and the options that fail before them do not.
    for args in (
        ["-s", "1.5"],
        ["-S", "x"],
        ["-s", ""],
        ["-h", "x:5", "-s", "0.5"],
        ["-h", "zz:5", "-s", "0.5"],
        ["-s", "0.5", "-h", "x:5"],
        ["-s", "0.5", "DS:n:GAUGE:20:U:U"],
        ["-s", "0.5", "-S", "0.5"],
        ["-x", "2"],
        ["-x", "0.5", "-s", "0.5"],
    ):
        tune("hwnone", *args)
    for name in ("hwnonev1", "hwnonev2", "hwnonev5", "hwnonexy"):
        tune(name, "-s", "0.5")
        tune(name, "-S", "x")

    # Stage 8 (HW-34b): after `-s` or `-S` raised a version 0001 or 0002
    # file to 0004, the later options and structure words still read it in
    # the layout it was opened with. HW-35a: `--aberrant-reset` writes the
    # rows and then the whole CDP state 8 bytes later in such a file.
    for name in ("hwtunev1", "hwtunev2"):
        for args in (
            ["-b", "x"],
            ["-b", "y"],
            ["-b", "x", "-b", "y"],
            ["-s", "0.5", "-x", "0.4"],
            ["-s", "0.5", "-b", "x"],
            ["-s", "0.5", "-S", "0.3", "-p", "3"],
            ["-s", "0.5", "-r", "x:z", "-b", "z"],
            ["-s", "0.5", "-d", "x:COUNTER"],
            ["-s", "0.5", "-h", "x:5", "-i", "x:0", "-a", "x:9"],
            ["-s", "0.5", "DEL:y"],
            ["-s", "0.5", "RRA#0:+2"],
            ["-s", "0.5", "RRA#1:-3"],
            ["-s", "0.5", "RRA:AVERAGE:0.5:1:5"],
            ["-s", "0.5", "DELRRA:0"],
            ["-s", "0.5", "-t", "5", "RRA#0:+0"],
            ["-s", "0.5", "-b", "x", "RRA#0:+0"],
            ["-S", "0.5", "-b", "y", "DEL:x"],
            ["RRA#0:+0"],
            ["-s", "1.5", "RRA#0:+0"],
        ):
            tune(name, *args)
    for args in (
        ["-s", "0.5", "-w", "9"],
        ["-s", "0.5", "-f", "2"],
        ["-b", "x", "-w", "9"],
        ["-b", "x", "-f", "2", "-b", "x"],
    ):
        tune("hwfailv1", *args)
    tune("hwnonev1", "-b", "x")
    tune("hwlastv1", "-b", "x")
    tune("hwlast", "-b", "y")
    # The last row's value of y would end 8 bytes past the file: RRDtool
    # fails after writing part of the reset, Rondi before writing any
    # (docs/COMPATIBILITY_DEFECTS.md ID-007).
    tune("hwlastv1", "-b", "y", expect="divergent", note="ID-007")
    tune("hwlastv1", "-s", "0.5", "-b", "y", expect="divergent", note="ID-007")
    # HW-35: the prediction archive's NaN counts restart at 1.
    tune("hwtunen", "-b", "x")
    tune("hwtunen", "-b", "y")
    tune("mhwtunen", "-b", "x")
    # TM-75: structure words need a stored version that reads as 3, 4 or 5.
    # A version field without a NUL overflows RRDtool's copy of it: macOS
    # stops the process, Linux rewrites the file (ID-008).
    for name in ("3", "sp3", "p3", "3x", "m3"):
        tune(f"hwnonever{name}", "RRA#0:+1")
    tune("hwnonexy", "RRA#0:+1")
    tune("hwnonever0003x", "RRA#0:+1", expect="clean-error", note="ID-008")
    # Bytes after the version's NUL are dropped from the written version.
    tune("hwnoneverpad", "RRA#0:+1")
    return c


def number_literals():
    """Deterministic 17-digit decimal literals spread over the double range."""
    rng = random.Random(20261109)
    out = []
    for _ in range(40):
        digits = "".join(rng.choice("0123456789") for _ in range(17))
        point = rng.randrange(1, 17)
        sign = rng.choice(["", "-"])
        out.append(
            f"{sign}{digits[:point]}.{digits[point:]}e{rng.randrange(-330, 309)}"
        )
    return out


def numbers_cases():
    c = []

    def add(*args, inputs=("gauge",), expect="same", note="-"):
        c.append((expect, note, list(inputs), list(args)))

    def reading(text):
        add("update", "gauge.rrd", f"1000000001:{text}")

    # Special spellings, recognized only at the start (update.md UP-11).
    for text in (
        "nan",
        "NaN",
        "-nan",
        "nanx",
        "inf",
        "-inf",
        "INF",
        "infinity",
        "-Infinityx",
        "Inf5",
        "+inf",
        "+nan",
        "xnan",
        "xinf",
        "U",
        "Ux",
    ):
        reading(text)
    # Accepted forms and syntax failures (restore.md RS-38 steps 1 to 5, 9).
    for text in (
        "0",
        "-0",
        "+5",
        " 5",
        "  -5",
        "5.",
        ".5",
        "-.5",
        "1e",
        "1e+",
        "1e-",
        "5e2",
        "5E2",
        "-5e-2",
        "+.5e+2",
        "007",
        "0.000",
        "",
        "-",
        "+",
        ".",
        "e5",
        ".e5",
        "--5",
        "+-5",
        "5x",
        "5 ",
        "0x10",
        "1,5",
        "1_0",
        "5e2e2",
        "5.5.5",
    ):
        reading(text)
    # Exponent limits: written exponent minus fraction digits (RS-38 step 6).
    for text in (
        "1e1024",
        "1e1025",
        "1e-1021",
        "1e-1022",
        "0.1e-1020",
        "0.1e-1021",
        "10e-1022",
        "1.5e1023",
        "1e309",
        "1e308",
        "1e-400",
        "0e400",
        "0e600",
        "0e1024",
        "1" + "0" * 400,
        "0." + "0" * 1020 + "1",
        "0." + "0" * 1021 + "1",
    ):
        reading(text)
    # Rounding of the accumulator and of the scaling (RS-38 steps 2 and 7,
    # RS-39 for the platform's multiply-add).
    for text in (
        "71.037",
        "0.1",
        "0.3",
        "1.1",
        "2.675",
        "1000000003.4",
        "0.123456789012345678",
        "0.77921045355292324",
        "1.2345678901234567890123",
        "3.141592653589793238462643383279",
        "9007199254740993",
        "9007199254740995",
        "18446744073709551616",
        "123456789012345678901234567890",
        "1.7976931348623157e308",
        "1.7976931348623158e308",
        "1.7976931348623159e308",
        "2.2250738585072014e-308",
        "2.2250738585072011e-308",
        "4.9406564584124654e-324",
        "2.4703282292062328e-324",
        "5e-324",
        "1e-320",
        "0.000001",
        "1000000.000001",
    ):
        reading(text)
    for text in number_literals():
        reading(text)
    # Epoch-sized times with fractions (update.md UP-8).
    for t in (
        "1000000003.4",
        "1000000002.9999999",
        "1000000001.000001",
        "1000000001.0000005",
        "1000000001.9999995",
        "1000000001.123456789",
        "1000000001.",
        "1000000001e0",
        "1.000000001e9",
        "100000000.15e1",
        "1000000001.5e0",
        "+1000000001.25",
        "1000000001.0000000000000000001",
        "1000000001x",
        "1000000001 ",
    ):
        add("update", "gauge.rrd", f"{t}:1")
    # tune --minimum and --maximum (numbers.md NM-6).
    for text in (
        "U",
        "Ux",
        "U ",
        "UNKN",
        "Ue",
        "UE",
        "U5",
        "UU",
        "U-",
        "U.",
        "U+",
        "u",
        "5",
        "5x",
        "5u",
        "5U",
        "5E5",
        "5e5x",
        "5-3",
        "5+",
        "5e+",
        "5.5.5",
        "0x10",
        "+.5e+2x",
        "-0",
        "nan",
        "inf",
        "-inf",
        " 5",
        "",
        "e5",
        ".",
        "1e-1021",
        "1e-1022",
        "1e1024",
        "1e1025",
        "0e600",
        "71.037",
        "1234567890123456789012345678901234567890",
        "0.77921045355292324",
    ):
        add("tune", "gauge.rrd", "-i", f"x:{text}")
    # The value is cut to 40 characters before it is converted.
    for text in (
        "0." + "0" * 37 + "1",
        "0." + "0" * 38 + "1",
        "1" * 45,
        "5" * 40 + "x",
        "1234567890123456789012345678901234567",
    ):
        add("tune", "gauge.rrd", "-i", f"x:{text}")
    for text in ("U", "5x", "UU", "nan", "-0", "1e1024"):
        add("tune", "gauge.rrd", "-a", f"x:{text}")
    return c


def hwdef_cases():
    """DEFs on Holt-Winters archives in xport, graph and graphv (graph.md
    GR-116 to GR-123). Images go to /dev/null: PNG bytes are not compared."""
    c = []
    files = ("hw", "hw2", "mh", "ho", "early", "l9", "z0", "pB", "bad", "bad2", "bad3")

    def add(*args, expect="same", note="-"):
        c.append((expect, note, list(files), list(args)))

    hw_cfs = ("HWPREDICT", "MHWPREDICT", "SEASONAL", "DEVSEASONAL", "DEVPREDICT", "FAILURES")
    w = ["-s", "1000004700", "-e", "1000004800"]
    gv = ["graphv", "/dev/null"]
    # GR-116: names, positional and named, exact case only.
    for cf in hw_cfs:
        add("xport", *w, f"DEF:a=hw.rrd:x:{cf}", f"XPORT:a:{cf}")
    add("xport", "-s", "1000004640", "-e", "1000004700", "DEF:a=mh.rrd:x:MHWPREDICT", "XPORT:a")
    for cf in ("seasonal", "Seasonal", "SEASONAL ", " SEASONAL", "FOO", "HWPREDICT2"):
        add("xport", *w, f"DEF:a=hw.rrd:x:{cf}", "XPORT:a")
    add("xport", *w, "DEF:vname=a:rrd=hw.rrd:ds=x:cf=DEVPREDICT", "XPORT:a")
    add("xport", *w, "DEF:vname=a:rrd=hw.rrd:ds=x:cf=DEVPREDICT", "XPORT:vname")
    add("xport", *w, "DEF:a=hw.rrd:x:cf=failures", "XPORT:a")
    # GR-119: archive choice and the missing-CF error.
    add("xport", *w, "DEF:a=hw.rrd:x:MHWPREDICT", "XPORT:a")
    add(*gv, *w, "DEF:a=hw.rrd:x:MHWPREDICT", "LINE1:a#ff0000")
    add("graph", "/dev/null", *w, "DEF:a=hw.rrd:x:MHWPREDICT", "LINE1:a#ff0000")
    add(*gv, "-Z", *w, "DEF:a=hw.rrd:x:MHWPREDICT", "VDEF:m=a,AVERAGE", "PRINT:m:%lf")
    add("xport", *w, "DEF:a=mh.rrd:x:MAX", "XPORT:a")
    add("xport", *w, "DEF:a=ho.rrd:x:AVERAGE", "XPORT:a")
    add("xport", *w, "DEF:a=ho.rrd:x:HWPREDICT", "XPORT:a")
    for cf in ("SEASONAL", "DEVPREDICT", "HWPREDICT", "AVERAGE"):
        add("xport", *w, f"DEF:a=l9.rrd:x:{cf}", "XPORT:a")
    add("fetch", "hw2.rrd", "HWPREDICT", "-s", "1000014000", "-e", "1000014900", "-r", "300")
    for extra in (["DEF:a=hw2.rrd:x:HWPREDICT:step=300"], ["--step", "300", "DEF:a=hw2.rrd:x:HWPREDICT"],
                  ["DEF:a=hw2.rrd:x:HWPREDICT:step=60"], ["DEF:a=hw2.rrd:x:FAILURES:step=300"],
                  ["DEF:a=hw2.rrd:x:SEASONAL:step=600"]):
        add("xport", "-s", "1000014000", "-e", "1000014900", *extra, "XPORT:a")
    add("xport", "-s", "1000006000", "-e", "1000007200", "DEF:a=hw2.rrd:x:HWPREDICT", "XPORT:a")
    add("xport", "-s", "1000006000", "-e", "1000007200", "DEF:a=hw2.rrd:x:DEVPREDICT", "XPORT:a")
    # GR-118: debug codes, CF and REDUCE.
    for cf in hw_cfs:
        add("xport", *w, f"DEF:a=hw.rrd:x:SEASONAL:reduce={cf}:debug=1", "XPORT:a")
        add("xport", *w, f"DEF:a=hw.rrd:x:{cf}:debug=1", "XPORT:a")
    # GR-117, GR-120: reduction.
    for rd in ("", ":reduce=AVERAGE", ":reduce=MIN", ":reduce=MAX", ":reduce=LAST",
               ":reduce=SEASONAL", ":reduce=FAILURES", ":reduce=MHWPREDICT"):
        add("xport", "-s", "1000003900", "-e", "1000004800", f"DEF:a=hw.rrd:x:FAILURES:step=420{rd}",
            "XPORT:a")
    for rd in ("", ":reduce=MAX", ":reduce=FAILURES", ":reduce=HWPREDICT", ":reduce=LAST"):
        add("xport", "-s", "1000004000", "-e", "1000004800", f"DEF:a=hw.rrd:x:SEASONAL:step=300{rd}",
            "XPORT:a")
    add("xport", *w, "DEF:a=hw.rrd:x:SEASONAL:reduce=seasonal", "XPORT:a")
    add("xport", "-s", "1000004000", "-e", "1000004100", "DEF:a=hw.rrd:x:FAILURES:step=3600",
        "XPORT:a")
    add(*gv, "-w", "40", "-s", "1000000000", "-e", "1000004800", "DEF:a=hw.rrd:x:FAILURES",
        "VDEF:m=a,MAXIMUM", "VDEF:n=a,AVERAGE", "PRINT:m:%lf", "PRINT:n:%lf", "LINE1:a#ff0000")
    # GR-121: fetch reuse keyed on the reduce= name as written.
    f420 = "DEF:{}=hw.rrd:x:FAILURES:step=420{}"
    for first, second in (("", ":reduce=AVERAGE"), (":reduce=AVERAGE", ""), (":reduce=MAX", ":reduce=AVERAGE"),
                          (":reduce=MAX", ""), (":reduce=FAILURES", ""), ("", ":reduce=FAILURES"),
                          (":reduce=FAILURES", ":reduce=MAX")):
        add("xport", "-s", "1000003900", "-e", "1000004800", f420.format("a", first),
            f420.format("b", second), "XPORT:b")
    # V8: early history of an explicit group.
    add("xport", "-s", "999999960", "-e", "1000001260", "DEF:p=early.rrd:x:HWPREDICT",
        "DEF:s=early.rrd:x:SEASONAL", "DEF:dv=early.rrd:x:DEVSEASONAL", "DEF:dp=early.rrd:x:DEVPREDICT",
        "DEF:f=early.rrd:x:FAILURES", "XPORT:p:pred", "XPORT:s:seas", "XPORT:dv:devseas",
        "XPORT:dp:devpred", "XPORT:f:fail")
    add("xport", "--json", "-s", "999999960", "-e", "1000001260", "DEF:s=early.rrd:x:SEASONAL",
        "XPORT:s:seas")
    add("fetch", "early.rrd", "SEASONAL", "-s", "1000001000", "-e", "1000001100")
    # GR-122: downstream elements.
    for d in ("hw.rrd:x:FAILURES", "pB.rrd:x:MAX", "hw.rrd:x:FAILURES:reduce=AVERAGE",
              "hw.rrd:x:DEVPREDICT"):
        add(*gv, "--step", "420", "-s", "1000003000", "-e", "1000004800", f"DEF:d={d}",
            "VDEF:m=d,AVERAGE", "VDEF:t=d,TOTAL", "VDEF:x=d,MAXIMUM", "VDEF:s=d,STDEV",
            "VDEF:p=d,95,PERCENT", "VDEF:f=d,FIRST", "PRINT:m:%.6lf",
            "PRINT:t:%.6lf", "PRINT:x:%Y%m%d%H%M%S:strftime", "PRINT:s:%.6lf",
            "PRINT:p:%.6lf", "PRINT:f:%.6lf", "PRINT:d:FAILURES:%.6lf", "GPRINT:m:avg %.3lf",
            "LINE1:d#ff0000:fail", "TICK:d#0000ff:0.5", "AREA:d#00ff0040")
    add("xport", "-s", "1000004640", "-e", "1000004800", "DEF:p=hw.rrd:x:HWPREDICT",
        "DEF:d=hw.rrd:x:DEVPREDICT", "CDEF:u=p,d,2,*,+", "CDEF:l=p,d,2,*,-", "XPORT:p:pred",
        "XPORT:u:upper", "XPORT:l:lower")
    add("graph", "-", "--imgformat", "CSV", *w, "DEF:a=hw.rrd:x:SEASONAL", "LINE1:a#ff0000:s")
    # GR-123: unknown stored function names.
    add("xport", *w, "DEF:a=bad.rrd:x:SEASONAL", "XPORT:a:lab")
    add("xport", *w, "DEF:a=bad.rrd:x:AVERAGE", "XPORT:a")
    add("xport", *w, "DEF:a=bad.rrd:x:FAILURES", "XPORT:a")
    add("xport", *w, "DEF:a=bad2.rrd:x:SEASONAL", "XPORT:a")
    add("xport", *w, "DEF:a=bad3.rrd:x:SEASONAL", "XPORT:a")
    add("graph", "/dev/null", *w, "DEF:a=bad3.rrd:x:SEASONAL", "PRINT:a:AVERAGE:%lf")
    add("xport", "--json", *w, "DEF:a=bad.rrd:x:SEASONAL", "XPORT:a")
    add(*gv, "-s", "1000004400", "-e", "1000004800", "DEF:a=bad.rrd:x:SEASONAL", "VDEF:m=a,MAXIMUM",
        "PRINT:m:%lf", "LINE1:a#ff0000")
    add("graph", "/dev/null", *w, "DEF:a=bad.rrd:x:SEASONAL", "LINE1:a#ff0000")
    add("graph", "/dev/null", *w, "DEF:a=bad.rrd:x:SEASONAL", "PRINT:a:AVERAGE:%lf")
    add("graph", "-", "--imgformat", "CSV", *w, "DEF:a=bad.rrd:x:SEASONAL", "LINE1:a#ff0000")
    for defs in (["DEF:a=bad.rrd:x:SEASONAL", "DEF:b=hw.rrd:x:SEASONAL"],
                 ["DEF:b=hw.rrd:x:SEASONAL", "DEF:a=bad.rrd:x:SEASONAL"],
                 ["DEF:a=bad.rrd:x:SEASONAL", "DEF:b=bad.rrd:x:SEASONAL:step=120"],
                 ["DEF:a=bad.rrd:x:SEASONAL", "DEF:b=bad.rrd:x:FAILURES"]):
        add("xport", *w, *defs, "XPORT:a")
    for defs in (["DEF:a=bad.rrd:x:SEASONAL", "DEF:b=nofile.rrd:x:SEASONAL"],
                 ["DEF:a=bad.rrd:x:SEASONAL", "DEF:b=hw.rrd:y:SEASONAL"],
                 ["DEF:b=nofile.rrd:x:SEASONAL", "DEF:a=bad.rrd:x:SEASONAL"],
                 ["DEF:a=bad.rrd:x:SEASONAL", "DEF:b=hw.rrd:x:MHWPREDICT"],
                 ["DEF:a=bad.rrd:x:FAILURES"],
                 ["DEF:a=bad.rrd:x:SEASONAL", "DEF:b=bad.rrd:x:FAILURES"],
                 ["DEF:a=bad.rrd:x:SEASONAL", "DEF:c=nofile.rrd:x:SEASONAL",
                  "DEF:b=bad.rrd:x:SEASONAL"]):
        add(*gv, "-Z", *w, *defs, "PRINT:a:AVERAGE:%lf")
    add(*gv, *w, "DEF:a=bad.rrd:y:SEASONAL", "PRINT:a:AVERAGE:%lf")
    add(*gv, "--daemon", "unix:/nonexistent/rondi.sock", *w, "DEF:a=bad.rrd:x:SEASONAL",
        "PRINT:a:AVERAGE:%lf")
    add(*gv, *w, "DEF:a=bad.rrd:x:SEASONAL",
        "DEF:b=hw.rrd:x:SEASONAL:daemon=/nonexistent/rondi.sock", "PRINT:a:AVERAGE:%lf")
    add(*gv, *w, "DEF:b=hw.rrd:x:SEASONAL:daemon=/nonexistent/rondi.sock",
        "DEF:a=bad.rrd:x:SEASONAL", "PRINT:a:AVERAGE:%lf")
    # GR-123: archives of 0 rows have no defined result (open.md OP-9). The
    # reference is deterministic on each platform, but the x86_64 one dies
    # from SIGFPE on every DEF that selects such an archive, so a window
    # before or after the last update, all unknown on the other platforms
    # and in Rondi, is `undefined`: only a clean exit is required. A window
    # that holds the last update Rondi refuses (ID-006).
    for cf in ("SEASONAL", "DEVSEASONAL", "FAILURES"):
        for window in (["999990000", "999999900"], ["1000000100", "1000000300"]):
            add("xport", "-s", window[0], "-e", window[1], f"DEF:a=z0.rrd:x:{cf}", "XPORT:a",
                expect="undefined", note="OP-9")
        add("xport", "-s", "999999000", "-e", "1000000300", f"DEF:a=z0.rrd:x:{cf}", "XPORT:a",
            expect="clean-error", note="ID-006")
    add(*gv, "-Z", "-s", "999999000", "-e", "1000000300", "DEF:a=z0.rrd:x:FAILURES",
        "VDEF:m=a,AVERAGE", "PRINT:m:%lf", expect="clean-error", note="ID-006")
    add("xport", "-s", "999999000", "-e", "1000000300", "DEF:a=z0.rrd:x:HWPREDICT", "XPORT:a")
    return c


SUITES = {
    "create": create_cases,
    "resize": resize_cases,
    "compute": compute_cases,
    "hw": hw_cases,
    "numbers": numbers_cases,
    "hwdef": hwdef_cases,
}


# --------------------------------------------------------------------------

def prepare(workdir, inputs, stored):
    for item in inputs:
        if item.startswith("@link:"):
            name, target = item[6:].split(">")
            os.symlink(target, os.path.join(workdir, name))
        elif item.startswith("@dir:"):
            os.makedirs(os.path.join(workdir, item[5:]))
        elif item.startswith("@text:"):
            write_bytes(os.path.join(workdir, item[6:]), b"hello\n")
        else:
            name, _, source = item.partition("=")
            write_bytes(os.path.join(workdir, name if source else f"{name}.rrd"),
                        stored[source or name])


def snapshot(workdir, suite):
    """Every entry under workdir as {path: (kind, bytes)}."""
    out = {}
    for root, dirs, files in os.walk(workdir):
        for name in sorted(dirs + files):
            path = os.path.join(root, name)
            rel = os.path.relpath(path, workdir)
            if os.path.islink(path):
                out[rel] = ("link", os.readlink(path).encode())
            elif os.path.isdir(path):
                out[rel] = ("dir", b"")
            else:
                data = read_bytes(path)
                out[rel] = ("file", masked(data) if suite == "create" else data)
    return out


def run_case(rrdtool, suite, case, stored, tmp, pad):
    _, _, inputs, args = case
    workdir = tempfile.mkdtemp(dir=tmp)
    prepare(workdir, inputs, stored)
    before = snapshot(workdir, suite)
    status, out, err = run(rrdtool, args, workdir, pad)
    after = snapshot(workdir, suite)
    for root, dirs, _ in os.walk(workdir):
        for name in dirs:
            os.chmod(os.path.join(root, name), 0o755)
    shutil.rmtree(workdir)
    if out[:4] == b"RRD\0":
        out = masked(out)
    sections = [("status", status.encode()), ("stdout", out), ("stderr", err)]
    for rel in sorted(after):
        kind, body = after[rel]
        if before.get(rel) == after[rel] and kind == "file":
            sections.append((f"same:{rel}", b""))
        else:
            sections.append((f"{kind}:{rel}", body))
    return sections


def render(cid, sections):
    blob = b""
    for name, body in sections:
        blob += b"@@ %s %s %d\n" % (cid.encode(), name.encode(), len(body)) + body + b"\n"
    return blob


def parse_vectors(b):
    out = {}
    i = 0
    while i < len(b):
        nl = b.index(b"\n", i)
        _, cid, name, length = b[i:nl].decode().split(" ")
        out.setdefault(cid, []).append((name, b[nl + 1:nl + 1 + int(length)]))
        i = nl + 1 + int(length) + 1
    return out


def without_build_time(b):
    """Drops the build timestamp from the usage banner's `Compiled` line."""
    mark = b"\n               Compiled "
    if mark not in b:
        return b
    start = b.index(mark) + len(mark)
    end = b.find(b"\n", start)
    return b[:start] + (b[end:] if end >= 0 else b"")


def folded(sections):
    out = []
    for name, body in sections:
        if name == "stdout" and body.startswith(b"RRDtool "):
            body = without_build_time(body)
        elif name.startswith("file:") or name == "stdout":
            body = fold_nan(body)
        out.append((name, body))
    return out


def case_id(n, args):
    s = "-".join(args[1:]).lower()
    keep = "".join(ch if ch.isalnum() else "-" for ch in s)
    while "--" in keep:
        keep = keep.replace("--", "-")
    return f"{n:03d}-{keep.strip('-')[:40] or 'noargs'}"


def suite_dir(suite):
    return os.path.join(TESTS, suite)


def rondi_check(rondi, suite, case, stored, tmp, want):
    """Whether Rondi's result is consistent with the case's expectation."""
    expect = case[0]
    got = run_case(rondi, suite, case, stored, tmp, 0)
    if expect == "same":
        return folded(got) == folded(want)
    if expect == "divergent":
        return folded(got) != folded(want)
    status = dict(got)["status"]
    if expect == "undefined":
        return status in (b"0", b"1")
    clean = status == b"1" and dict(got)["stderr"].startswith(b"ERROR: ")
    untouched = all(n.startswith(("same:", "dir:", "link:")) or n in ("status", "stdout", "stderr")
                    for n, _ in got)
    return clean and untouched


def write(rrdtool, rondi, keep_inputs, suites):
    failures = []
    with tempfile.TemporaryDirectory() as tmp:
        made = build_inputs(rrdtool, tmp)
        for suite, build in SUITES.items():
            if suite not in suites:
                continue
            base = suite_dir(suite)
            if keep_inputs:
                # Committed inputs carry their own random rows; keep them so
                # that existing vectors stay valid.
                folder = os.path.join(base, "inputs")
                for name in os.listdir(folder) if os.path.isdir(folder) else []:
                    made[suite][name[:-4]] = read_bytes(os.path.join(folder, name))
            # Platform overrides come from `overrides` runs on other hosts;
            # keep them across a rewrite and refresh them there afterwards.
            expected = os.path.join(base, "expected")
            kept = {name: read_bytes(os.path.join(expected, name))
                    for name in (os.listdir(expected) if os.path.isdir(expected) else [])
                    if name != f"{suite}.vectors"}
            if os.path.isdir(base):
                shutil.rmtree(base)
            os.makedirs(os.path.join(base, "inputs"))
            os.makedirs(expected)
            for name, data in kept.items():
                write_bytes(os.path.join(expected, name), data)
            with open(os.path.join(base, ".gitattributes"), "w") as handle:
                handle.write("# Vectors are compared byte for byte; never normalize them.\n"
                             "* -text -diff\ncases.tsv text eol=lf diff\n")
            stored = made[suite]
            for name, data in stored.items():
                write_bytes(os.path.join(base, "inputs", f"{name}.rrd"), data)
            lines = ["# id\texpect\tnote\tinputs\targs... (tab separated)"]
            blob = b""
            undefined = []
            for n, case in enumerate(build()):
                expect, note, inputs, args = case
                cid = case_id(n, args)
                first = run_case(rrdtool, suite, case, stored, tmp, 0)
                second = run_case(rrdtool, suite, case, stored, tmp, 70001)
                if first != second:
                    undefined.append(cid)
                    expect, note = "undefined", "varies-between-runs"
                    first = [s for s in first if s[0] == "status"]
                    first += [("stdout", b""), ("stderr", b"")]
                    case = (expect, note, inputs, args)
                if dict(first)["status"] in (b"signal", b"timeout") and expect == "same":
                    failures.append(f"{suite} {cid}: reference crashed; mark clean-error")
                if rondi and not rondi_check(rondi, suite, case, stored, tmp, first):
                    failures.append(f"{suite} {cid} [{expect}]: Rondi disagrees: {args}")
                blob += render(cid, first)
                lines.append("\t".join([cid, expect, note, ",".join(inputs) or "-"] + args))
            write_bytes(os.path.join(base, "expected", f"{suite}.vectors"), blob)
            with open(os.path.join(base, "cases.tsv"), "w") as handle:
                handle.write("\n".join(lines) + "\n")
            print(f"{suite}: {len(lines) - 1} cases, undefined: {undefined}")
    for failure in failures:
        print(failure)
    return 1 if failures else 0


def load_cases(suite):
    out = []
    with open(os.path.join(suite_dir(suite), "cases.tsv")) as handle:
        for line in handle:
            line = line.rstrip("\n")
            if not line or line.startswith("#"):
                continue
            cid, expect, note, inputs, *args = line.split("\t")
            out.append((cid, (expect, note, [] if inputs == "-" else inputs.split(","), args)))
    return out


def overrides(rrdtool, platform, suites):
    differing = []
    with tempfile.TemporaryDirectory() as tmp:
        for suite in suites:
            base = suite_dir(suite)
            expected = os.path.join(base, "expected")
            stored = {name[:-4]: read_bytes(os.path.join(base, "inputs", name))
                      for name in os.listdir(os.path.join(base, "inputs"))}
            recorded = parse_vectors(read_bytes(os.path.join(expected, f"{suite}.vectors")))
            blob = b""
            for cid, case in load_cases(suite):
                if case[0] == "undefined":
                    continue
                got = run_case(rrdtool, suite, case, stored, tmp, 0)
                if folded(got) == folded(recorded[cid]):
                    continue
                differing.append(f"{suite}/{cid}")
                blob += render(cid, got)
            path = os.path.join(expected, f"{suite}.{platform}.vectors")
            if blob:
                write_bytes(path, blob)
            elif os.path.exists(path):
                os.remove(path)
    print(f"{len(differing)} {platform} overrides: {' '.join(differing)}")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("mode", choices=["write", "overrides"])
    parser.add_argument("--rrdtool", default="rrdtool")
    parser.add_argument("--rondi")
    parser.add_argument("--keep-inputs", action="store_true",
                        help="reuse the committed input files instead of new ones")
    parser.add_argument("--platform", default="linux")
    parser.add_argument("--suite", action="append", choices=list(SUITES),
                        help="only this suite (repeatable); default all")
    opts = parser.parse_args()
    suites = opts.suite or list(SUITES)
    version = run(opts.rrdtool, ["--version"], None)[1].decode()
    if not version.startswith("RRDtool 1.11.0 "):
        sys.exit(f"expected RRDtool 1.11.0, found: {version.splitlines()[:1]}")
    if opts.mode == "write":
        return write(opts.rrdtool, opts.rondi, opts.keep_inputs, suites)
    return overrides(opts.rrdtool, opts.platform, suites)


if __name__ == "__main__":
    sys.exit(main())
