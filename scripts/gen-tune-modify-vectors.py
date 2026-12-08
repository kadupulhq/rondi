#!/usr/bin/env python3
"""Rebuild the frozen `rrdtool tune` modification vectors.

The vectors live in crates/rondi-cli/tests/data/tune_modify and are replayed
by crates/rondi-cli/tests/tune_modify_spec.rs. The behavior they pin is
described in docs/compatibility/tune-modify.md.

    scripts/gen-tune-modify-vectors.py write [--rrdtool PATH]
        Create the input files with the reference rrdtool, run every case
        and replace the vectors. Inputs get new random rows each time, so
        every expected file changes too.

    scripts/gen-tune-modify-vectors.py append [--rrdtool PATH]
        Keep the committed inputs and vectors, create only the inputs that
        are missing, run only the cases appended to cases() since the last
        recording and add their vectors. The recorded cases must be an
        unchanged prefix of cases(). cases.tsv is rewritten, so this mode
        also applies changed expectations (see COMPUTE_PENDING) without
        running anything.

    scripts/gen-tune-modify-vectors.py overrides --platform linux [--rrdtool PATH]
        Replay the committed inputs with the reference rrdtool on another
        platform and write expected/<input>.<platform>.vectors holding the
        cases whose outcome differs there. Run it inside a Linux container
        that has the pinned RRDtool 1.11.0 installed. Cases that differ on
        one Linux architecture only (x86_64's negative default NaN in a
        stored NaN count) go in expected/<input>.linux-<arch>.vectors, which
        are recorded by hand in that architecture's image; this mode neither
        writes nor removes them.

Only the standard library is used. Every reference run is repeated with a
different environment size so that bytes RRDtool leaves uninitialised show
up as variance; the script fails if any varying byte lies outside the mask
the specification documents.
"""

import argparse
import os
import shutil
import struct
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DATA = os.path.join(ROOT, "crates", "rondi-cli", "tests", "data", "tune_modify")
ENV = {"TZ": "UTC", "LC_ALL": "C", "PATH": os.environ.get("PATH", "/usr/bin:/bin")}


# --------------------------------------------------------------------------
# Inputs. Each is created and updated by the reference rrdtool exactly once;
# the resulting bytes are frozen because create picks random initial rows.

def series(start, step, count, fmt):
    return [fmt(i, start + step * i) for i in range(1, count + 1)]


def inputs():
    out = {}

    counter = [0]

    def base_sample(i, t):
        counter[0] += 7 * i
        return f"{t}:{i % 9}.5:{counter[0]}"

    out["base"] = (
        ["--start", "1000000000", "--step", "300",
         "DS:g:GAUGE:600:U:U", "DS:c:COUNTER:600:0:U",
         "RRA:AVERAGE:0.5:1:10", "RRA:MAX:0.5:3:8",
         "RRA:LAST:0.5:1:5", "RRA:MIN:0.5:2:6"],
        [series(1000000000, 300, 40, base_sample) + ["1000012170:3:99999"]],
    )

    def types_sample(i, t):
        if i % 7 == 3:
            return f"{t}:U:U:U:U"
        return f"{t}:{i * i}:{i * 3}:{i * i * 5}:{i % 11}.5"

    out["types"] = (
        ["--start", "1000000000", "--step", "60",
         "DS:a:DERIVE:120:U:U", "DS:b:ABSOLUTE:120:0:1000",
         "DS:c:COUNTER:120:U:U", "DS:g:GAUGE:120:-5:100",
         "RRA:AVERAGE:0.5:1:12", "RRA:AVERAGE:0.3:2:12",
         "RRA:MIN:0.5:2:12", "RRA:MAX:0.5:2:12", "RRA:LAST:0.5:1:12",
         "RRA:AVERAGE:0.5:3:7", "RRA:MIN:0.5:1:9", "RRA:MAX:0.5:4:5",
         "RRA:LAST:0.9:3:6"],
        [series(1000000000, 60, 50, types_sample) + ["1000003037:3000:20:400:4"]],
    )

    ties = []
    t = 1000000003
    for i in range(1, 46):
        t += 7 + (i % 5) * 3
        ties.append(f"{t}:U:{i * 13}" if i % 4 == 0 else f"{t}:{i % 13}.5:{i * 13}")
    out["ties"] = (
        ["--start", "1000000003", "--step", "10",
         "DS:a:GAUGE:15:U:U", "DS:b:COUNTER:15:U:U",
         "RRA:AVERAGE:0.5:1:10", "RRA:AVERAGE:0.1:1:10",
         "RRA:AVERAGE:0.9:2:10", "RRA:AVERAGE:0.1:2:10",
         "RRA:AVERAGE:0.5:1:5", "RRA:AVERAGE:0.2:3:4",
         "RRA:AVERAGE:0.8:3:4", "RRA:AVERAGE:0.99:1:10",
         "RRA:MAX:0.5:1:10", "RRA:MAX:0.1:1:10"],
        [ties],
    )

    out["fresh"] = (
        ["--start", "1000000007", "--step", "10", "DS:x:GAUGE:20:U:U",
         "RRA:AVERAGE:0.5:1:4", "RRA:MAX:0.5:2:3"],
        [],
    )

    out["sparse"] = (
        ["--start", "1000000000", "--step", "300",
         "DS:in:COUNTER:600:U:U", "DS:out:GAUGE:600:U:U",
         "RRA:AVERAGE:0.5:1:20", "RRA:AVERAGE:0.5:6:10", "RRA:LAST:0.5:12:4"],
        [["1000000300:100:1", "1000000600:400:2", "1000000900:900:U",
          "1000003000:1200:7"]],
    )

    out["single"] = (
        ["--start", "1100000000", "--step", "60", "DS:v:GAUGE:120:U:U",
         "RRA:AVERAGE:0.5:1:8"],
        [series(1100000000, 60, 12, lambda i, t: f"{t}:{i * 1.5}")],
    )

    def coarse_sample(i, t):
        return f"{t}:{(i * 37) % 101}.125:{i * i * 3600}"

    out["coarse"] = (
        ["--start", "1100001600", "--step", "3600",
         "DS:t:GAUGE:7200:U:U", "DS:r:COUNTER:7200:U:U",
         "RRA:AVERAGE:0.5:1:24", "RRA:AVERAGE:0.5:6:10",
         "RRA:MAX:0.5:24:5", "RRA:MIN:0.5:6:10", "RRA:LAST:0.5:1:12"],
        [series(1100001600, 3600, 60, coarse_sample) + ["1100219034:50:13000000"]],
    )

    out["neg"] = (
        ["--start", "1100000040", "--step", "60", "DS:v:GAUGE:120:U:U",
         "RRA:AVERAGE:0.5:1:20", "RRA:MAX:0.5:2:10",
         "RRA:MIN:0.5:2:10", "RRA:LAST:0.5:3:6"],
        [series(1100000040, 60, 30, lambda i, t: f"{t}:-{(i % 7) + 1}.25")],
    )

    out["maxonly"] = (
        ["--start", "1100000000", "--step", "60", "DS:v:GAUGE:120:U:U",
         "RRA:MAX:0.5:3:10", "RRA:LAST:0.5:2:10"],
        [series(1100000000, 60, 25, lambda i, t: f"{t}:{(i * 13) % 17}")],
    )

    out["v5"] = (
        ["--start", "1100000000", "--step", "60",
         "DS:d:DCOUNTER:120:U:U", "DS:e:DDERIVE:120:U:U", "DS:g:GAUGE:120:U:U",
         "RRA:AVERAGE:0.5:1:10", "RRA:MAX:0.5:2:5"],
        [series(1100000000, 60, 14,
                lambda i, t: f"{t}:{i * 10.5}:{100 - i * 3.25}:{i}")],
    )

    # cur_row ends up 0 in the one-PDP archives: the tune rewrites rows
    # oldest first with cur_row on the last row, and one more update wraps.
    out["wrap0"] = (
        ["--start", "1100000000", "--step", "60", "DS:v:GAUGE:120:U:U",
         "DS:w:GAUGE:120:U:U",
         "RRA:AVERAGE:0.5:1:6", "RRA:AVERAGE:0.5:2:6", "RRA:MIN:0.5:1:6"],
        [series(1100000000, 60, 14, lambda i, t: f"{t}:{i * i}:{100 - i}"),
         ["tune", "RRA#0:+0"],
         ["1100000900:500:50"]],
    )

    # A three-PDP archive whose cur_row is 0 while the last update sits
    # inside its next slot, so a finer target slot can start inside the
    # candidate's newest row and end after it.
    out["wrap3"] = (
        ["--start", "1100000160", "--step", "60", "DS:g:GAUGE:120:U:U",
         "RRA:AVERAGE:0.5:3:4"],
        [series(1100000160, 60, 12, lambda i, t: f"{t}:{i * 3}"),
         ["tune", "RRA#0:+0"],
         ["1100000940:40", "1100001000:41", "1100001060:42", "1100001120:43"]],
    )

    out["wrap3b"] = (
        ["--start", "1100000160", "--step", "60", "DS:g:GAUGE:120:U:U",
         "RRA:AVERAGE:0.5:3:5", "RRA:MIN:0.5:3:6"],
        [series(1100000160, 60, 12, lambda i, t: f"{t}:{i * 3}"),
         ["tune", "RRA#0:+0"],
         ["1100000940:40", "1100001000:41", "1100001060:42", "1100001120:43"]],
    )

    out["usec"] = (
        ["--start", "1100000000", "--step", "60", "DS:g:GAUGE:120:U:U",
         "RRA:AVERAGE:0.5:1:5", "RRA:MAX:0.5:2:4"],
        [series(1100000000, 60, 9, lambda i, t: f"{t}.25:{i * 2}")
         + ["1100000590.75:7"]],
    )

    out["aligned"] = (
        ["--start", "1100000700", "--step", "60", "DS:g:GAUGE:120:U:U",
         "DS:h:GAUGE:120:U:U",
         "RRA:AVERAGE:0.5:1:30", "RRA:AVERAGE:0.5:4:10", "RRA:AVERAGE:0.5:15:4"],
        [series(1100000700, 60, 35, lambda i, t: f"{t}:{i}:{i * 0.5}")],
    )

    def unkn_sample(i, t):
        return f"{t}:{i}" if i % 5 else f"{t}:U"

    out["unkn"] = (
        ["--start", "1100000000", "--step", "600", "DS:g:GAUGE:1200:U:U",
         "RRA:AVERAGE:0.5:1:12", "RRA:AVERAGE:0.5:4:6", "RRA:MAX:0.8:3:6",
         "RRA:MIN:0.5:6:3"],
        [series(1100000000, 600, 20, unkn_sample)
         + ["1100016000:4", "1100016450:U"]],
    )

    # Computed sources before and after input sources, one referring to an
    # earlier computed source (TM-61 to TM-66).
    compute_counter = [0]

    def compute_sample(i, t):
        compute_counter[0] += 13 * i
        gauge = "U" if i % 9 == 4 else f"{i % 7}.5"
        return f"{t}:{gauge}:{compute_counter[0]}:{(i * 5) % 11}"

    out["compute"] = (
        ["--start", "1100000000", "--step", "60",
         "DS:a:GAUGE:120:U:U", "DS:b:COUNTER:120:U:U", "DS:c:COMPUTE:a,b,+",
         "DS:d:GAUGE:120:U:U", "DS:e:COMPUTE:c,d,*,2,/",
         "RRA:AVERAGE:0.5:1:10", "RRA:MAX:0.5:3:8", "RRA:LAST:0.5:1:5",
         "RRA:MIN:0.5:2:6", "RRA:AVERAGE:0.5:2:9"],
        [[compute_sample(i, 1100000000 + 60 * i + (i % 3) * 7) for i in range(1, 45)]],
    )

    out["computewide"] = (
        ["--start", "1100000040", "--step", "60"]
        + [f"DS:g{i}:GAUGE:120:U:U" for i in range(8)]
        + ["DS:p:COMPUTE:g7,1,+", "RRA:LAST:0.5:1:4"],
        [["1100000100:1:2:3:4:5:6:7:1234567890123456789012345678",
          "1100000160:1:2:3:4:5:6:7:1234567890123456789012345678"]],
    )
    # Holt-Winters archives (holt-winters.md, TM-68 to TM-74): an implicit
    # group beside a classic archive, updated through two seasons with gaps.
    def hw_sample(i, t):
        a = "U" if i % 11 == 7 else str([10, 20, 40, 20][i % 4] + i // 4)
        return f"{t}:{a}:{30 + (i * 3) % 7}"

    out["hw"] = (
        ["--start", "1000000080", "--step", "60",
         "DS:a:GAUGE:120:U:U", "DS:b:GAUGE:120:U:U",
         "RRA:AVERAGE:0.5:1:6", "RRA:HWPREDICT:12:0.3:0.2:4"],
        [series(1000000080, 60, 30, hw_sample)],
    )

    # TM-76, TM-77: kept archives whose cur_row is at or past their row
    # count. `patch-cur` stores a pointer as a damaged file holds it; the
    # other archives keep the pointers RRDtool left.
    def cur_sample(i, t):
        g = "U" if i % 13 == 5 else f"{(i * 7) % 23}.5"
        return f"{t}:{g}:{100 + i}"

    cur_create = ["--start", "1100000000", "--step", "60",
                  "DS:g:GAUGE:120:U:U", "DS:h:GAUGE:120:U:U",
                  "RRA:AVERAGE:0.5:1:10", "RRA:LAST:0.5:1:6",
                  "RRA:MAX:0.5:2:5", "RRA:MIN:0.5:3:4"]
    cur_updates = series(1100000000, 60, 40, cur_sample) + ["1100002437:4:7"]
    out["curpast"] = (cur_create, [cur_updates, ["patch-cur", 0, 13]])
    out["curwrap"] = (cur_create, [cur_updates, ["patch-cur", 0, 2**64 - 5],
                                   ["patch-cur", 2, 2**32 + 1]])
    out["curlong"] = (cur_create, [cur_updates, ["patch-cur", 0, 2**40 + 997]])
    out["curout"] = (cur_create, [cur_updates, ["patch-cur", 0, 2**32 - 2**30 + 20]])
    single_g = ["--start", "1100000000", "--step", "60", "DS:g:GAUGE:120:U:U"]
    g_updates = [f"{1100000000 + 60 * i}:{(i * 7) % 23}.5" for i in range(1, 41)]
    out["cureof"] = (single_g + ["RRA:AVERAGE:0.5:3:4"],
                     [g_updates + ["1100002509:4"], ["patch-cur", 0, 4]])
    # TM-47: a start row just after the newest row folds every row.
    out["foldall"] = (single_g + ["RRA:AVERAGE:0.5:1:3", "RRA:MAX:0.5:2:4"],
                      [g_updates + ["1100002526:4"]])
    # HW-35a: on a version 0001 file `--aberrant-reset` moves the CDP state
    # over archive 0's cur_row; the MAX archive last puts a double there.
    out["curv1"] = (
        ["--start", "1000000080", "--step", "60",
         "DS:a:GAUGE:120:U:U", "DS:b:GAUGE:120:U:U",
         "RRA:AVERAGE:0.5:1:6", "RRA:HWPREDICT:12:0.3:0.2:4", "RRA:MAX:0.5:3:5"],
        [series(1000000080, 60, 30, hw_sample), ["v1"]],
    )
    return out


def patch_cur(path, rra, value):
    """Stores `value` as archive `rra`'s cur_row (version 3 layout)."""
    with open(path, "rb") as handle:
        b = bytearray(handle.read())
    nds, nrra = word(b, 24), word(b, 32)
    pointers = 128 + 120 * (nds + nrra) + 16 + 112 * nds + 80 * nds * nrra
    struct.pack_into("<Q", b, pointers + 8 * rra, value)
    with open(path, "wb") as handle:
        handle.write(b)


def legacy_v1(path):
    """Rewrites the file in the version 0001 layout, whose live head is a
    time_t without microseconds."""
    with open(path, "rb") as handle:
        b = handle.read()
    live = 128 + 120 * (word(b, 24) + word(b, 32))
    with open(path, "wb") as handle:
        handle.write(b[:4] + b"0001" + b[8:live + 8] + b[live + 16:])


def build_inputs(rrdtool, workdir, only=None):
    made = {}
    for name, (create, steps) in inputs().items():
        if only is not None and name not in only:
            continue
        path = os.path.join(workdir, f"{name}.rrd")
        run_checked(rrdtool, ["create", path] + create)
        for step in steps:
            if step and step[0] == "tune":
                run_checked(rrdtool, ["tune", path] + step[1:])
            elif step and step[0] == "patch-cur":
                patch_cur(path, step[1], step[2])
            elif step and step[0] == "v1":
                legacy_v1(path)
            else:
                for chunk in range(0, len(step), 40):
                    run_checked(rrdtool, ["update", path] + step[chunk:chunk + 40])
        made[name] = path
    return made


# --------------------------------------------------------------------------
# Cases: (input, args, rondi expectation). Expectations:
#   same        Rondi must reproduce the vector (after the documented mask).
#   refuse      RRDtool writes a file holding uninitialised bytes and then
#               fails; Rondi must fail with the same text and leave the file.
#   clean-error RRDtool crashes; Rondi must fail cleanly and leave the file.
#   unsupported Rondi refuses a feature it does not implement.
#
# A case may also name the expectation it gets once Rondi implements the
# rule (`pending`). While COMPUTE_PENDING is true such cases are recorded
# as `unsupported`, so the suite passes before the implementation lands;
# set it to false and run `append` to switch them over. The reference
# variance check always uses the final expectation.

# TM-61 to TM-67 (COMPUTE sources in structure changes): implemented, so
# their cases carry their final expectations.
COMPUTE_PENDING = False

# TM-68 to TM-74 (Holt-Winters archives in structure changes): recorded as
# `unsupported` while Rondi refused them (TM-60). Rondi implements them now;
# the Rust tests mask the bytes of TM-72 as mask_offsets() does.
HW_PENDING = False


def cases():
    """(input, args, expectation written to cases.tsv, final expectation)."""
    c = []

    def add(inp, *args, expect="same", pending=None, gate="compute"):
        final = pending or expect
        held = HW_PENDING if gate == "hw" else COMPUTE_PENDING
        written = "unsupported" if pending and held else final
        c.append((inp, list(args), written, final))

    # Data sources: add each type, delete, delete all, re-add.
    for dst, spec in [("GAUGE", "600:U:U"), ("COUNTER", "600:0:U"),
                      ("DERIVE", "900:-5:7"), ("ABSOLUTE", "300:U:100"),
                      ("DCOUNTER", "600:U:U"), ("DDERIVE", "600:U:U")]:
        add("base", f"DS:n{dst.lower()[:3]}:{dst}:{spec}")
    add("base", "DS:n1:GAUGE:600:U:U", "DS:n2:COUNTER:600:U:U")
    add("base", "DEL:g")
    add("base", "DEL:c")
    add("base", "DEL:g", "DEL:c")
    add("base", "DEL:c", "DEL:g", "DS:z:GAUGE:600:U:U")
    add("base", "DEL:g", "DS:g:GAUGE:900:0:10")
    add("base", "DEL:g", "DEL:g")
    add("base", "DEL:nonexistent")
    add("base", "DEL:G")
    add("types", "DEL:a", "DEL:b", "DEL:c")
    add("types", "DEL:b", "DS:q:DERIVE:120:U:U")
    add("types", "DS:h:GAUGE:120:U:U", "DS:k:ABSOLUTE:60:U:U")
    add("single", "DEL:v")
    add("single", "DEL:v", "DS:w:GAUGE:120:U:U")
    add("single", "DEL:v", "DELRRA:0")
    add("single", "DEL:v", "RRA:AVERAGE:0.5:2:4")
    add("single", "DEL:v", "DELRRA:0", "RRA:AVERAGE:0.5:1:4")
    add("fresh", "DS:new:DCOUNTER:600:U:U")
    add("fresh", "DEL:x")
    add("v5", "DEL:d")
    add("v5", "DEL:d", "DEL:e")
    add("v5", "DS:x:GAUGE:120:U:U")
    add("unkn", "DS:x:COUNTER:1200:U:U")
    add("usec", "DS:x:GAUGE:120:U:U")
    add("wrap0", "DEL:v")

    # Archives: delete.
    for i in range(4):
        add("base", f"DELRRA:{i}")
    add("base", "DELRRA:9")
    add("base", "DELRRA:0", "DELRRA:0")
    add("base", "DELRRA:1", "DELRRA:0")
    add("base", "DELRRA:0", "DELRRA:1", "DELRRA:2", "DELRRA:3")
    add("base", "DELRRA:x")
    add("base", "DELRRA:2junk")
    add("single", "DELRRA:0")
    add("fresh", "DELRRA:0", "DELRRA:1")

    # Archives: resize existing ones.
    for i, rows in [(0, 10), (1, 8), (2, 5), (3, 6)]:
        add("base", f"RRA#{i}:+4")
        add("base", f"RRA#{i}:-2")
        add("base", f"RRA#{i}:={rows + 7}")
    add("base", "RRA#0:=10")
    add("base", "RRA#0:+0")
    add("base", "RRA#0:-10")
    add("base", "RRA#0:-11")
    add("base", "RRA#0:=0")
    add("base", "RRA#0:=1")
    add("base", "RRA#9:+3")
    add("base", "RRA#0:+5", "RRA#0:+7")
    add("base", "RRA#0:+5", "DELRRA:0")
    add("base", "DELRRA:0", "RRA#0:+5")
    add("base", "RRA#00:+1")
    add("base", "RRA# 1:+1")
    add("base", "RRA#1:+2junk")
    add("base", "RRA#1:-+1")
    add("base", "RRA#0:+4294967291", expect="clean-error")
    # Numbers wrap the way 32-bit C conversions do.
    add("base", "RRA#0:=4294967295")
    add("base", "RRA#0:=-1")
    add("base", "RRA#4294967296:+1")
    add("base", "RRA#-1:+1")
    add("base", "DELRRA:4294967296")
    add("base", "DELRRA:99999999999")
    add("base", "DELRRA: 1")
    add("base", "DELRRA:+1")
    add("base", "DELRRA:-0")
    for i in range(9):
        add("types", f"RRA#{i}:+6")
    add("types", "RRA#2:-11")
    add("types", "RRA#6:=2")
    add("types", "RRA#7:=20")
    add("ties", "RRA#1:+10")
    add("ties", "RRA#5:+10")
    add("ties", "RRA#9:+3")
    add("sparse", "RRA#0:+10")
    add("sparse", "RRA#1:+5")
    add("sparse", "RRA#2:=1")
    add("single", "RRA#0:+5")
    add("single", "RRA#0:-7")
    add("fresh", "RRA#0:+5")
    add("coarse", "RRA#0:+30")
    add("coarse", "RRA#2:+3")
    add("coarse", "RRA#3:+4")
    add("coarse", "RRA#4:=40")
    add("neg", "RRA#1:+5")
    add("neg", "RRA#2:+5")
    add("maxonly", "RRA#0:+5")
    add("maxonly", "RRA#1:+5")
    add("wrap0", "RRA#0:+3")
    add("wrap0", "RRA#1:+3")
    add("wrap0", "RRA#2:+3")
    add("unkn", "RRA#1:+4")
    add("wrap3", "RRA#0:+2")
    add("wrap3", "RRA:AVERAGE:0.5:2:6")
    add("wrap3", "RRA:MAX:0.5:2:6")
    add("wrap3", "RRA:LAST:0.5:1:12")
    add("wrap3b", "RRA:AVERAGE:0.5:2:6")
    add("wrap3b", "RRA:MIN:0.5:2:6")
    add("wrap3b", "DELRRA:0", "RRA:AVERAGE:0.5:2:6")
    add("aligned", "RRA#2:+3")
    # The grown archive's row times are taken from the output archive that
    # sits at the grown archive's input index.
    add("base", "DELRRA:0", "RRA#1:+4")
    add("base", "DELRRA:0", "RRA#2:+3")
    add("types", "DELRRA:1", "RRA#4:+5")
    add("types", "DELRRA:0", "DELRRA:1", "RRA#3:+4")

    # Archives: add new ones, every CF from several sources.
    for cf in ["AVERAGE", "MIN", "MAX", "LAST"]:
        for pdp, rows in [(1, 30), (2, 15), (3, 9), (5, 8), (7, 4)]:
            add("base", f"RRA:{cf}:0.5:{pdp}:{rows}")
    for cf in ["AVERAGE", "MIN", "MAX", "LAST"]:
        for pdp, rows in [(1, 20), (2, 20), (5, 6)]:
            add("types", f"RRA:{cf}:0.5:{pdp}:{rows}")
    add("types", "RRA:AVERAGE:0.5:1h:1d")
    add("types", "RRA:AVERAGE:0.5:1:1")
    for cf in ["AVERAGE", "MIN", "MAX", "LAST"]:
        add("coarse", f"RRA:{cf}:0.5:3:20")
        add("neg", f"RRA:{cf}:0.5:2:12")
        add("maxonly", f"RRA:{cf}:0.5:1:12")
        add("aligned", f"RRA:{cf}:0.5:5:8")
        add("unkn", f"RRA:{cf}:0.5:2:10")
        add("wrap0", f"RRA:{cf}:0.5:1:9")
    add("aligned", "RRA:AVERAGE:0.5:15:3")
    add("aligned", "RRA:AVERAGE:0.5:60:2")
    add("coarse", "RRA:AVERAGE:0.5:24:10")
    add("coarse", "RRA:MAX:0.5:48:4")
    add("ties", "RRA:AVERAGE:0.5:2:20")
    add("ties", "RRA:MAX:0.5:3:10")
    add("sparse", "RRA:AVERAGE:0.5:6:10")
    add("sparse", "RRA:LAST:0.5:3:12")
    add("fresh", "RRA:LAST:0.5:1:40")
    add("fresh", "RRA:MIN:0.5:3:5")
    add("single", "RRA:MAX:0.5:2:6")
    add("v5", "RRA:MIN:0.5:3:4")
    add("usec", "RRA:AVERAGE:0.5:3:4")
    add("base", "DELRRA:0", "DELRRA:1", "DELRRA:2", "DELRRA:3", "RRA:AVERAGE:0.5:1:5")
    add("base", "RRA:AVERAGE:0.5:1:5", "RRA:MAX:0.5:2:5", "RRA:AVERAGE:0.5:1:5")

    # Combinations.
    add("base", "DS:g2:GAUGE:600:U:U", "DEL:g", "RRA#3:+5")
    add("base", "DEL:c", "RRA#0:+5", "RRA:MIN:0.5:2:12")
    add("base", "DS:x:GAUGE:600:U:U", "RRA:AVERAGE:0.5:2:12")
    add("types", "DS:q:DDERIVE:300:U:U", "DEL:g", "RRA#8:-2", "RRA:LAST:0.5:1:5")
    add("types", "DS:n:DCOUNTER:300:0:U", "RRA#1:+5", "RRA:AVERAGE:0.5:2:30")
    add("types", "DEL:a", "DELRRA:0", "RRA#5:+4", "RRA:MAX:0.5:3:10")
    add("ties", "DELRRA:2", "RRA#5:+3")
    add("ties", "DS:c:GAUGE:15:U:U", "RRA:AVERAGE:0.5:2:20", "RRA#3:+6")
    add("sparse", "DEL:in", "RRA#2:=1")
    add("fresh", "RRA#0:+5", "RRA:LAST:0.5:1:40")
    add("wrap0", "DEL:w", "RRA#0:+2", "RRA:AVERAGE:0.5:2:8")
    add("base", "DEL:g", "DEL:c", "DELRRA:1", "DELRRA:2", "DELRRA:3")
    add("base", "DEL:g", "DEL:c", "RRA:AVERAGE:0.5:1:5")
    add("base", "--heartbeat", "g:900", "DEL:c")
    add("base", "-r", "g:gg", "RRA#0:+2")
    add("base", "-i", "g:0", "-a", "g:50", "DS:x:GAUGE:600:U:U")
    add("base", "-r", "g:gg", "DEL:gg")
    add("base", "-h", "zz:5", "FOO")

    # Step changes.
    for step in ["1800", "1200", "900", "600", "400", "360", "300", "120", "60"]:
        add("coarse", "--step", step, "RRA#0:+2")
    add("coarse", "--step", "1800", "DEL:r")
    add("coarse", "-t", "900", "RRA:AVERAGE:0.5:2:10", "DS:k:GAUGE:7200:U:U")
    add("coarse", "--step", "1200", "RRA:MIN:0.5:3:10")
    add("coarse", "--step", "7", "DEL:r")
    add("coarse", "--step", "3600", "DEL:r")
    add("coarse", "--step", "7200", "DEL:r")
    add("coarse", "--step", "0", "DEL:r")
    add("coarse", "--step", "-60", "DEL:r")
    add("coarse", "--step", "abc", "DEL:r")
    add("coarse", "--step", "1800")
    add("coarse", "DEL:r", "--step", "900")
    add("types", "--step", "30", "RRA#0:+3")
    add("types", "--step", "20", "DEL:a")
    add("types", "--step", "30")
    add("ties", "--step", "5", "RRA:AVERAGE:0.5:2:20")
    add("unkn", "--step", "300", "DEL:g", "DS:g:GAUGE:600:U:U")
    add("unkn", "--step", "200", "RRA#2:+2")
    add("aligned", "--step", "30", "RRA:AVERAGE:0.5:4:10")
    add("usec", "--step", "20", "RRA#1:+2")
    add("single", "--step", "30", "DEL:v")

    # Invalid arguments.
    for args in [
        ["DS:g:GAUGE:600:U:U"],
        ["DS:new:GAUGE:600:U:U", "DS:new:GAUGE:600:U:U"],
        ["DS:g=newg:GAUGE:600:U:U"],
        ["RRA#0:*3"],
        ["RRA#x"],
        ["RRA#"],
        ["RRA#0"],
        ["RRA#0:+"],
        ["RRA#0: +1"],
        ["FOO"],
        ["DS:"],
        ["DEL:"],
        ["DELRRA:"],
        ["RRA:"],
        ["del:g"],
        ["rra#0:+1"],
        ["DELRRA:-1"],
        ["RRA:FOO:0.5:1:3"],
        ["RRA:AVERAGE:1.5:1:5"],
        ["RRA:AVERAGE:0.5:1"],
        ["RRA:AVERAGE:0.5:0:5"],
        ["RRA:AVERAGE:0.5:1:0"],
        ["DS:m:FOO:600:U:U", "RRA:AVERAGE:0.5:1:3"],
        ["DS:m:FOO:600:U:U", "RRA:BOGUS:0.5:1:3"],
        ["DEL:g", "FOO"],
        ["RRA:AVERAGE:0.5:1:5", "FOO"],
        ["DS:abcdefghijklmnopqrstu:GAUGE:600:U:U", "RRA:AVERAGE:0.5:1:3"],
        ["DS:bad", "RRA:AVERAGE:0.5:1:3"],
        ["--step", "7", "DS:c:GAUGE:600:U:U"],
        ["DS:c:GAUGE:600:U:U", "RRA:FOO:0.5:1:1"],
        ["RRA:FOO:0.5:1:1", "DS:c:GAUGE:600:U:U"],
    ]:
        add("base", *args)
    add("base", "DS:bad", expect="refuse")
    add("base", "DS:9bad:GAUGE:x:U:U", expect="refuse")
    add("base", "DS:z:GAUGE:600:5:1", expect="refuse")
    # The failed definition reuses the previous one's name, so RRDtool
    # reports a duplicate; Rondi reports the parse error instead.
    add("base", "DS:x:GAUGE:600:U:U", "DS:bad", expect="clean-error")
    add("base", "RRA#0:+4294967295", expect="clean-error")
    add("base", "DS:y:COMPUTE:g,2,*", pending="same")
    add("base", "RRA:HWPREDICT:100:0.1:0.0035:10", pending="same", gate="hw")
    # TM-12: any white space before a number, numbers of 2^64 or more
    # saturate before the reduction modulo 2^32, a hexadecimal prefix stops
    # at the 0.
    # (Tab, line feed and carriage return cannot appear in cases.tsv; vertical
    # tab and form feed stand for them.)
    for word in ["RRA#\v0:+1", "RRA#\f1:+1", "RRA#0:+\v2", "RRA#0:=\f7",
                 "RRA#+0:+1", "RRA#-0:+1", "RRA#0:+0x10",
                 "RRA#0:=+5", "RRA#0:=4294967303", "RRA#0:=-4294967289",
                 "RRA#4294967297:+1", "RRA#18446744073709551616:+1",
                 "RRA#0:=18446744073709551621",
                 "RRA#0:=-18446744073709551621",
                 "RRA#1:=18446744073709551615"]:
        add("base", word)
    for word in ["RRA#0:=", "RRA#0::1", "RRA#0:x", "RRA#:+1", "RRA#0:+-"]:
        add("base", word, expect="same")

    # COMPUTE sources (TM-61 to TM-66). In `compute`, c = a,b,+ and
    # e = c,d,*,2,/ refer to sources by index; deletions do not renumber.
    def cx(*args, pending="same"):
        add("compute", *args, pending=pending)

    for args in [
        ["DEL:a"], ["DEL:b"], ["DEL:c"], ["DEL:d"], ["DEL:e"],
        ["DEL:a", "DEL:b"],             # c refers to itself and to d
        ["DEL:a", "DEL:b", "DEL:d"],    # e's indices name archive CFs
        ["DEL:c", "DEL:e"],
        ["DS:x:GAUGE:120:U:U"],
        ["DS:f:COMPUTE:a,2,*"],
        ["DS:f:COMPUTE:e,c,-,d,/"],
        ["DS:f:COMPUTE:a,PREV(d),+"],
        ["DS:f:COMPUTE:-32768,a,MAX,32767,MIN,INF,NEGINF,LIMIT"],
        ["DS:f:COMPUTE:a,1,+,1,+,1,+,1,+,1,+,1,+,1,+,1,+,1,+"],
        ["DS:f:COMPUTE:a,b,+,"],
        ["DS:f:COMPUTE:a,b"],
        ["DS:f:COMPUTE:UNKN,a,SIN,COS,LOG,EXP,SQRT,ADDNAN"],
        ["DS:g:GAUGE:120:U:U", "DS:f:COMPUTE:g,a,+"],
        ["DS:f:COMPUTE:a,2,*", "DS:g:COMPUTE:f,e,+"],
        ["DEL:a", "DS:f:COMPUTE:b,2,*"],
        ["DEL:c", "DS:c:COMPUTE:d,1,+"],
        ["DS:x=zz:COMPUTE:a,1,+"],
        ["DS:f:COMPUTE:a,2,*", "RRA:AVERAGE:0.5:2:12"],
        ["DS:f:COMPUTE:a,2,*", "DEL:d", "RRA#0:+3", "DELRRA:1"],
        ["--step", "30", "DS:f:COMPUTE:a,2,*"],
        ["DELRRA:0"],
        ["DELRRA:1", "DELRRA:0"],
        ["RRA#0:+5"],
        ["RRA#1:+4"],
        ["RRA#2:-2"],
        ["RRA#3:=10"],
        ["RRA#4:+6"],
        ["RRA:AVERAGE:0.5:1:20"],
        ["RRA:MAX:0.5:2:10"],
        ["RRA:MIN:0.5:3:10"],
        ["RRA:LAST:0.5:1:12"],
        ["RRA:AVERAGE:0.5:4:6"],
        ["DEL:c", "RRA#0:+3", "RRA:LAST:0.5:2:7"],
        ["DELRRA:0", "RRA#1:+4"],
        ["--step", "30", "RRA#0:+2"],
        ["--step", "20", "DEL:a"],
        ["--step", "30", "RRA:AVERAGE:0.5:3:8"],
        # Errors the reference reports without writing.
        ["DS:a:COMPUTE:zz,1,+"],
        ["DS:f:COMPUTE:a,1,+", "DS:f:COMPUTE:zz"],
        ["DS:f:COMPUTE:zz,1,+", "DS:a:GAUGE:120:U:U"],
        ["DS:f:COMPUTE:zz,1,+", "RRA:AVERAGE:0.5:1:3"],
        ["DS:f:COMPUTE:zz,1,+", "RRA:FOO:0.5:1:3"],
        ["DS:f:COMPUTE:a,1,+,1,+,1,+,1,+,1,+,1,+,1,+,1,+,1,+,1,+",
         "RRA:AVERAGE:0.5:1:3"],
        ["--step", "7", "DS:f:COMPUTE:zz,1,+"],
        ["DS:f:COMPUTE:zz,1,+", "RRA#0:*3"],
    ]:
        # A word that fails to parse is reported before any COMPUTE
        # expression is looked at; Rondi already does this.
        cx(*args, pending=None if "RRA#0:*3" in args else "same")
    # Errors after which the reference writes a damaged file (TM-18).
    for args in [
        ["DS:f:COMPUTE:f,1,+"],
        ["DS:f:COMPUTE:zz,1,+"],
        ["DS:f:COMPUTE:A,1,+"],
        ["DEL:a", "DS:f:COMPUTE:a,1,+"],
        ["DS:f:COMPUTE:a,1,+", "DEL:a"],
        ["DS:f:COMPUTE:g,1,+", "DS:g:GAUGE:120:U:U"],
        ["DS:x=a:COMPUTE:x,1,+"],
        ["DS:f:COMPUTE:PREV(zz),1,+"],
        ["DS:f:COMPUTE:a,TIME,+"],
        ["DS:f:COMPUTE:a,40000,+"],
        ["DS:f:COMPUTE:a,1"],
        ["DS:f:COMPUTE:a,b,+,,"],
        ["DS:f:COMPUTE:a,b,+:x"],
        ["DS:f:COMPUTE:a,1,+,1,+,1,+,1,+,1,+,1,+,1,+,1,+,1,+,1,+"],
        ["DS:f:COMPUTE:"],
        ["DS:f:compute:a,1,+"],
        ["DS:g:GAUGE:120:U:U", "DS:f:COMPUTE:zz,1,+"],
        ["DS:f:COMPUTE:zz,1,+", "DS:g:COMPUTE:a,1,+"],
        ["DS:f:COMPUTE:zz,1,+", "DS:g:COMPUTE:a,1.5,+"],
        ["DS:f:COMPUTE:a,1.5,+", "DS:g:COMPUTE:zz,1,+"],
        ["DS:f:COMPUTE:a,1.5,+", "DS:g:COMPUTE:a,TIME,+", "DELRRA:0"],
        ["DS:bad", "DS:f:COMPUTE:a,1.5,+"],
    ]:
        cx(*args, pending="refuse")

    # An index past the last source names the text at its definition's
    # would-be offset (TM-66): a last_ds string, or nothing past the end.
    add("computewide", *[f"DEL:g{i}" for i in range(5)], pending="same")
    add("computewide", *[f"DEL:g{i}" for i in range(7)], pending="same")
    # TM-68 to TM-74: Holt-Winters archives. The `hw` input holds AVERAGE
    # (archive 0) and the implicit group HWPREDICT, SEASONAL, DEVSEASONAL,
    # DEVPREDICT, FAILURES (archives 1 to 5).
    for args in [
        ["DS:n:GAUGE:120:U:U"],
        ["DEL:b"],
        ["DEL:a", "DS:c:COUNTER:120:0:U"],
        ["RRA#0:+2"],
        ["RRA#1:+3"],
        ["RRA#2:+2"],
        ["RRA#3:-1"],
        ["RRA#4:+2"],
        ["RRA#5:=4"],
        ["RRA#1:-5", "RRA#2:=6"],
        ["DELRRA:0"],
        ["DELRRA:1"],
        ["DELRRA:2"],
        ["DELRRA:5"],
        ["DELRRA:1", "DELRRA:2", "DELRRA:3", "DELRRA:4", "DELRRA:5"],
        ["RRA:AVERAGE:0.5:2:4"],
        ["RRA:HWPREDICT:10:0.1:0.0035:4"],
        ["RRA:MHWPREDICT:10:0.1:0.0035:4"],
        ["RRA:HWPREDICT:10:0.1:0.0035:4:3"],
        ["RRA:MHWPREDICT:8:0.5:0.5:3:smoothing-window=0.4"],
        ["RRA:SEASONAL:4:0.2:2"],
        ["RRA:DEVSEASONAL:4:0.2:2:smoothing-window=0.3"],
        ["RRA:DEVPREDICT:12:4"],
        ["RRA:FAILURES:12:2:4:4"],
        ["DS:n:GAUGE:120:U:U", "RRA:HWPREDICT:8:0.5:0.5:4"],
        ["DELRRA:1", "RRA:HWPREDICT:12:0.3:0.2:4"],
        ["--step", "30"],
        ["--step", "20"],
        ["--step", "30", "RRA#1:+2"],
    ]:
        if args[0] == "--step" and len(args) == 2:
            # TM-50: no operation word, so nothing changes; Rondi matches.
            add("hw", *args)
        else:
            add("hw", *args, pending="same", gate="hw")
    for args in [
        ["RRA:MHWPREDICT:100:0.1:0.0035:10"],
        ["RRA:DEVPREDICT:5:1"],
        ["RRA:FAILURES:5:2:3:1"],
        ["RRA:SEASONAL:4:0.2:1", "RRA:AVERAGE:0.5:1:3"],
    ]:
        add("base", *args, pending="same", gate="hw")

    # TM-76, TM-77: a cur_row at or past the row count. `curpast` holds 13
    # in a 10-row archive, `curwrap` 2^64 - 5 (and 2^32 + 1 in archive 2),
    # `curlong` 2^40 + 997, whose low 32 bits run the fold of TM-47 over
    # many passes.
    for args in [["RRA#0:+0"], ["RRA#0:+3"], ["RRA#0:-4"], ["RRA#1:+5"],
                 ["RRA:AVERAGE:0.5:1:14"], ["RRA:MAX:0.5:5:4"], ["RRA:AVERAGE:0.5:5:4"],
                 ["RRA:AVERAGE:0.5:3:6"], ["RRA:MIN:0.5:3:6"], ["DELRRA:1"], ["DEL:h"],
                 ["DS:x:GAUGE:120:U:U"], ["--step", "30", "RRA#0:+0"],
                 ["--step", "20", "RRA:AVERAGE:0.5:6:4"]]:
        add("curpast", *args)
    for args in [["RRA#0:+0"], ["RRA#0:+3"], ["RRA#2:+3"], ["RRA:MAX:0.5:5:4"],
                 ["RRA:AVERAGE:0.5:5:4"], ["RRA:AVERAGE:0.5:3:6"], ["RRA:MAX:0.5:2:8"],
                 ["DELRRA:0"], ["--step", "30", "RRA#0:+0"]]:
        add("curwrap", *args)
    add("curlong", "RRA#0:+0")
    # TM-77: these fold about a hundred passes over the 10 rows, more rows
    # than the file holds values; Rondi refuses.
    for args in [["RRA:AVERAGE:0.5:3:6"], ["RRA:LAST:0.5:3:6"],
                 ["RRA:MAX:0.5:5:4"], ["RRA:AVERAGE:0.5:4:5"]]:
        add("curlong", *args, expect="clean-error")
    # TM-77: reads outside the file. RRDtool dies from a signal (`curout`)
    # or reads past the end of the file (`cureof`); Rondi refuses.
    add("curout", "RRA#0:+0")
    add("curout", "RRA:MIN:0.5:1:8")
    add("curout", "RRA:MAX:0.5:5:4", expect="clean-error")
    add("curout", "RRA:LAST:0.5:5:4", expect="clean-error")
    add("cureof", "RRA#0:+0")
    add("cureof", "RRA:AVERAGE:0.5:2:7", expect="clean-error")
    add("cureof", "RRA:MAX:0.5:4:3", expect="clean-error")
    add("foldall", "RRA:LAST:0.5:4:5")
    add("foldall", "RRA:MIN:0.5:4:5")
    # HW-35a then TM-76, and TM-51's count of a moved NaN.
    for args in [["-s", "0.5", "-b", "a", "RRA#0:+0"],
                 ["-s", "0.5", "-b", "a", "RRA#0:+3"],
                 ["-s", "0.5", "-b", "a", "RRA:AVERAGE:0.5:2:5"],
                 ["-s", "0.5", "-b", "a", "-b", "a", "RRA:MAX:0.5:1:9"],
                 ["-s", "0.5", "-b", "a", "DEL:b"],
                 ["-s", "0.5", "-b", "a", "--step", "30", "RRA#0:+0"],
                 ["-s", "0.5", "-b", "a", "--step", "20", "DEL:zz"],
                 ["-S", "0.5", "-b", "b", "RRA:LAST:0.5:5:4"]]:
        add("curv1", *args)
    # TM-40: a grown archive after a deletion whose new row index passes
    # the pointer of the kept archive at its input position, so the row
    # times wrap to the oldest slots.
    add("base", "DELRRA:0", "RRA#1:+7")
    add("base", "DELRRA:0", "RRA#1:+3", "RRA#2:-3")
    add("base", "DELRRA:0", "RRA#1:+7", "RRA#2:+1")
    add("types", "DELRRA:0", "RRA#6:+8")
    add("types", "DELRRA:1", "DELRRA:2", "RRA#4:+10")
    return c


# --------------------------------------------------------------------------

def run(rrdtool, args, cwd=None, pad=0):
    env = dict(ENV)
    if pad:
        env["RONDI_VECTOR_PAD"] = "x" * pad
    p = subprocess.run([rrdtool] + args, cwd=cwd, env=env, capture_output=True)
    return p.returncode, p.stdout, p.stderr


def run_checked(rrdtool, args):
    rc, out, err = run(rrdtool, args)
    if rc != 0:
        sys.exit(f"setup failed: rrdtool {' '.join(args)}: {err.decode()}")


def word(b, o):
    return struct.unpack_from("<Q", b, o)[0]


def added_names(args):
    names = []
    for a in args:
        if a.startswith("DS:") and len(a) > 3:
            names.append(a[3:].split(":")[0].split("=")[0])
    return names


def mask_offsets(b, args):
    """Offsets the specification lets differ: the parts of an added data
    source definition that RRDtool leaves uninitialised."""
    out = set()
    if len(b) < 128:
        return out
    names = [n.encode() for n in added_names(args)]
    for i in range(word(b, 24)):
        o = 128 + 120 * i
        if o + 120 > len(b):
            break
        if b[o:o + 20].split(b"\0")[0] in names:
            out.add(o + 39)
            if b[o + 20:o + 28] == b"COMPUTE\0":
                # TM-64: the program ends with an end node (code 32);
                # the bytes after it are left over.
                end = o + 40
                while end + 4 <= o + 120 and b[end] != 32:
                    end += 4
                out.update(range(end + 4, o + 120))
            else:
                out.update(range(o + 64, o + 120))
    # TM-72: SEASONAL and DEVSEASONAL archives that the words add get a
    # random seasonal_smooth_idx (parameter 4). Added archives come last.
    added = 0
    for a in args:
        if a.startswith("RRA:"):
            f = a.split(":")
            explicit = len(f) > 6
            implicit = f[1] in ("HWPREDICT", "MHWPREDICT") and not explicit
            added += 5 if implicit else 1
    nds, nrra = word(b, 24), word(b, 32)
    for k in range(max(0, nrra - added), nrra):
        o = 128 + 120 * nds + 120 * k
        if o + 120 <= len(b) and b[o:o + 20].split(b"\0")[0] in (b"SEASONAL", b"DEVSEASONAL"):
            out.update(range(o + 72, o + 80))
    return out


def run_case(rrdtool, src, args, workdir, pad):
    target = os.path.join(workdir, "case.rrd")
    shutil.copyfile(src, target)
    rc, out, err = run(rrdtool, ["tune", "case.rrd"] + args, cwd=workdir, pad=pad)
    with open(target, "rb") as handle:
        data = handle.read()
    info = dump = None
    if rc == 0:
        irc, info, _ = run(rrdtool, ["info", "case.rrd"], cwd=workdir)
        drc, dump, _ = run(rrdtool, ["dump", "case.rrd"], cwd=workdir)
        if irc != 0:
            info = None
        if drc != 0:
            dump = None
    return rc, out, err, data, info, dump


def status_text(rc):
    return "signal" if rc < 0 else str(rc)


def inspected(cid, args, inp):
    """Whether the vector keeps the info and dump text. The file bytes are
    the contract and are kept for every case; the text is kept for a
    quarter of the cases, every step change and every case on a file with
    COMPUTE sources (whose expressions info and dump show) to bound the
    data size."""
    if any(a.split(":")[1:2] in (["HWPREDICT"], ["MHWPREDICT"], ["SEASONAL"],
                                 ["DEVSEASONAL"]) for a in args if a.startswith("RRA:")):
        # TM-72: dump shows the random seasonal_smooth_idx of added archives.
        return False
    return (int(cid[:3]) % 4 == 0 or "--step" in args or "-t" in args
            or inp.startswith("compute"))


def render(cid, rc, out, err, data, info, dump, unchanged, inspect):
    """One case as `@@ <id> <section> <length>` framed sections."""
    parts = [("status", status_text(rc).encode()), ("stdout", out), ("stderr", err)]
    parts.append(("unchanged", b"") if unchanged else ("file", data))
    if inspect and info is not None:
        parts.append(("info", info))
    if inspect and dump is not None:
        parts.append(("dump", dump))
    blob = b""
    for name, body in parts:
        blob += b"@@ %s %s %d\n" % (cid.encode(), name.encode(), len(body)) + body + b"\n"
    return blob


def parse_vectors(b):
    """Parses framed vectors into {id: {section: bytes}}."""
    out = {}
    i = 0
    while i < len(b):
        nl = b.index(b"\n", i)
        _, cid, name, length = b[i:nl].decode().split(" ")
        body = b[nl + 1:nl + 1 + int(length)]
        out.setdefault(cid, {})[name] = body
        i = nl + 1 + int(length) + 1
    return out


def slug(args):
    s = "_".join(args).lower()
    keep = "".join(ch if ch.isalnum() else "-" for ch in s)
    while "--" in keep:
        keep = keep.replace("--", "-")
    return keep.strip("-")[:48] or "noargs"


def case_id(n, inp, args):
    return f"{n:03d}-{inp}-{slug(args)}"


def execute(rrdtool, case_list, input_paths, workdir, first_index=0):
    results = []
    seen = set()
    for n, (inp, args, expect, final) in enumerate(case_list, first_index):
        cid = case_id(n, inp, args)
        runs = [run_case(rrdtool, input_paths[inp], args, workdir, pad) for pad in (0, 4096, 70001)]
        first = runs[0]
        allowed = mask_offsets(first[3], args)
        for other in runs[1:]:
            if other[:3] != first[:3] or other[4:] != first[4:]:
                sys.exit(f"{cid}: output varies between identical runs")
            if len(other[3]) != len(first[3]):
                sys.exit(f"{cid}: file length varies between identical runs")
            varying = {i for i, (x, y) in enumerate(zip(first[3], other[3])) if x != y}
            if final == "same" and not varying <= allowed:
                sys.exit(f"{cid}: unmasked bytes vary: {sorted(varying - allowed)[:16]}")
            if final == "same":
                seen.update((i - 128) % 120 for i in varying)
        results.append((cid, inp, args, expect, first))
    print(f"masked definition offsets seen varying: {sorted(seen)}")
    return results


def write(rrdtool):
    with tempfile.TemporaryDirectory() as tmp:
        made = build_inputs(rrdtool, tmp)
        if os.path.isdir(DATA):
            shutil.rmtree(DATA)
        os.makedirs(os.path.join(DATA, "inputs"))
        os.makedirs(os.path.join(DATA, "expected"))
        with open(os.path.join(DATA, ".gitattributes"), "w") as fh:
            fh.write("# Vectors are compared byte for byte; never normalize them.\n"
                     "* -text -diff\ncases.tsv text eol=lf diff\n")
        stored = {}
        for name, path in made.items():
            dest = os.path.join(DATA, "inputs", f"{name}.rrd")
            shutil.copyfile(path, dest)
            stored[name] = dest
        work = os.path.join(tmp, "work")
        os.makedirs(work)
        case_list = cases()
        results = execute(rrdtool, case_list, stored, work)
        packed = pack(results, stored)
        for inp, blob in packed.items():
            with open(os.path.join(DATA, "expected", f"{inp}.vectors"), "wb") as fh:
                fh.write(blob)
        write_manifest(case_list)
        print(f"wrote {len(results)} cases")


def pack(results, stored):
    """Renders results as framed vectors grouped by input."""
    packed = {}
    for cid, inp, args, expect, (rc, out, err, data, info, dump) in results:
        with open(stored[inp], "rb") as handle:
            original = handle.read()
        packed.setdefault(inp, b"")
        packed[inp] += render(cid, rc, out, err, data, info, dump,
                              data == original, inspected(cid, args, inp))
    return packed


def write_manifest(case_list):
    lines = ["# id\tinput\texpect\targs... (tab separated)"]
    for n, (inp, args, expect, _) in enumerate(case_list):
        lines.append("\t".join([case_id(n, inp, args), inp, expect] + args))
    with open(os.path.join(DATA, "cases.tsv"), "w") as fh:
        fh.write("\n".join(lines) + "\n")


def append(rrdtool):
    """Records only the cases added to cases() since the last recording,
    keeping every committed input and vector."""
    recorded = load_cases()
    case_list = cases()
    if len(recorded) > len(case_list):
        sys.exit("cases.tsv holds more cases than cases() defines")
    for (cid, inp, _, args), (inp2, args2, _, _), n in zip(recorded, case_list, range(len(recorded))):
        if cid != case_id(n, inp2, args2) or inp != inp2 or args != args2:
            sys.exit(f"recorded case {cid} no longer matches cases(); use write")
    have = {name[:-4] for name in os.listdir(os.path.join(DATA, "inputs"))}
    new = case_list[len(recorded):]
    with tempfile.TemporaryDirectory() as tmp:
        missing = {inp for inp, *_ in new} - have
        for name, path in build_inputs(rrdtool, tmp, only=missing).items():
            shutil.copyfile(path, os.path.join(DATA, "inputs", f"{name}.rrd"))
        stored = {name: os.path.join(DATA, "inputs", f"{name}.rrd")
                  for name in have | missing}
        work = os.path.join(tmp, "work")
        os.makedirs(work)
        results = execute(rrdtool, new, stored, work, first_index=len(recorded))
        for inp, blob in pack(results, stored).items():
            with open(os.path.join(DATA, "expected", f"{inp}.vectors"), "ab") as fh:
                fh.write(blob)
    write_manifest(case_list)
    print(f"appended {len(results)} cases, {len(case_list)} in all")


def load_cases():
    out = []
    with open(os.path.join(DATA, "cases.tsv")) as fh:
        for line in fh:
            line = line.rstrip("\n")
            if not line or line.startswith("#"):
                continue
            cid, inp, expect, *args = line.split("\t")
            out.append((cid, inp, expect, args))
    return out


def overrides(rrdtool, platform):
    expected = os.path.join(DATA, "expected")
    stored = {name[:-4]: os.path.join(DATA, "inputs", name)
              for name in os.listdir(os.path.join(DATA, "inputs"))}
    for name in os.listdir(expected):
        if name.endswith(f".{platform}.vectors"):
            os.remove(os.path.join(expected, name))
    recorded = {}
    for name in stored:
        with open(os.path.join(expected, f"{name}.vectors"), "rb") as fh:
            recorded.update(parse_vectors(fh.read()))
    differing = []
    packed = {}
    final = {case_id(n, inp, args): f for n, (inp, args, _, f) in enumerate(cases())}
    with tempfile.TemporaryDirectory() as tmp:
        for cid, inp, _, args in load_cases():
            expect = final[cid]
            rc, out, err, data, info, dump = run_case(rrdtool, stored[inp], args, tmp, 0)
            with open(stored[inp], "rb") as handle:
                original = handle.read()
            unchanged = data == original
            blob = render(cid, rc, out, err, data, info, dump, unchanged,
                          inspected(cid, args, inp))
            want = recorded[cid]
            got = parse_vectors(blob)[cid]
            want_file = want.get("file", original)
            mask = mask_offsets(data, args) if expect == "same" else set(range(len(data)))
            same_file = len(data) == len(want_file) and all(
                x == y or i in mask for i, (x, y) in enumerate(zip(data, want_file)))
            same_text = all(got.get(k) == want.get(k)
                            for k in ("status", "stdout", "stderr", "unchanged", "info", "dump"))
            if same_text and same_file:
                continue
            differing.append(cid)
            packed[inp] = packed.get(inp, b"") + blob
    for inp, blob in packed.items():
        with open(os.path.join(expected, f"{inp}.{platform}.vectors"), "wb") as fh:
            fh.write(blob)
    print(f"{len(differing)} {platform} overrides: {' '.join(differing)}")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("mode", choices=["write", "append", "overrides"])
    parser.add_argument("--rrdtool", default="rrdtool")
    parser.add_argument("--platform", default="linux")
    opts = parser.parse_args()
    version = run(opts.rrdtool, ["--version"])[1].decode()
    if not version.startswith("RRDtool 1.11.0 "):
        sys.exit(f"expected RRDtool 1.11.0, found: {version.splitlines()[:1]}")
    if opts.mode == "write":
        write(opts.rrdtool)
    elif opts.mode == "append":
        append(opts.rrdtool)
    else:
        overrides(opts.rrdtool, opts.platform)


if __name__ == "__main__":
    main()
