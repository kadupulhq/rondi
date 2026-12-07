#!/usr/bin/env python3
"""Record the RRD open-check vectors from RRDtool 1.11.0.

    scripts/gen-open-vectors.py write [--rrdtool PATH]
        build the inputs, record every case on this host and write
        crates/rondi-cli/tests/data/open/{inputs,expected,cases.tsv}.
    scripts/gen-open-vectors.py overrides [--rrdtool PATH]
        on Linux, replay the stored inputs and write
        expected/open.linux-<arch>.vectors holding the cases whose result
        differs from the stored recording.

The inputs are one valid file, the same file in the version-1 and -2
layout and copies of the
valid file with one header field, the length or the version changed. Each
case runs one read command (`info`, `first`, `last`, `lastupdate`, `fetch`
or `dump`) on one input. The rules are in docs/compatibility/open.md.
"""

import argparse
import os
import platform
import shutil
import struct
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DATA = os.path.join(ROOT, "crates", "rondi-cli", "tests", "data", "open")
ENV = dict(os.environ, TZ="UTC", LC_ALL="C")
ENV.pop("RRDCACHED_ADDRESS", None)

# Offsets in the base file (2 data sources, 2 archives; create.md CR-38 to
# CR-44).
DS_DEFS = 128
RRA_DEFS = DS_DEFS + 2 * 120
LIVE_HEAD = RRA_DEFS + 2 * 120
PDP_PREP = LIVE_HEAD + 16
RRA_PTRS = PDP_PREP + 2 * 112 + 4 * 80

COMMANDS = {
    "info": ["info"],
    "first": ["first"],
    "first1": ["first", "--rraindex", "1"],
    "last": ["last"],
    "lastupdate": ["lastupdate"],
    "fetch": ["fetch", None, "AVERAGE", "-s", "999999990", "-e", "1000000100"],
    "dump": ["dump"],
}


def build_base(rrdtool, tmp):
    path = os.path.join(tmp, "base.rrd")
    subprocess.run([rrdtool, "create", path, "-b", "999999990", "-s", "10",
                    "DS:a:GAUGE:20:U:U", "DS:b:COUNTER:20:0:U",
                    "RRA:AVERAGE:0.5:1:5", "RRA:MAX:0.5:2:4"],
                   check=True, env=ENV)
    # create picks each archive's current row at random (CR-46); fix them
    # before the updates so that the inputs are the same on every run.
    with open(path, "r+b") as fh:
        fh.seek(RRA_PTRS)
        fh.write(struct.pack("<QQ", 4, 3))
    for t in range(1000000000, 1000000100, 10):
        subprocess.run([rrdtool, "update", path, f"{t}:{t % 7}:{t}"],
                       check=True, env=ENV)
    with open(path, "rb") as fh:
        return fh.read()


def inputs(base):
    """Name -> bytes, with the rule each input exercises."""

    def edit(*changes, cut=None, extra=b""):
        b = bytearray(base)
        for offset, raw in changes:
            b[offset:offset + len(raw)] = raw
        if cut is not None:
            del b[cut:]
        return bytes(b) + extra

    def q(value):
        return struct.pack("<Q", value % 2**64)

    v1 = bytearray(base)
    v1[4:9] = b"0001\0"
    del v1[LIVE_HEAD + 8:LIVE_HEAD + 16]
    v2 = bytearray(v1)
    v2[4:9] = b"0002\0"
    rows_end = len(base)
    return {
        "base": base,
        "v1": bytes(v1),
        "v2": bytes(v2),
        # OP-2, OP-3: too short for the 128-byte header.
        "empty": b"",
        "text": b"hello rrd\n",
        "cookie3": b"RRD",
        "cookie4": b"RRD\0",
        "short127": base[:127],
        "short127-badcookie": edit((0, b"XRD\0"), cut=127),
        # OP-4: cookie.
        "badcookie": edit((0, b"XRD\0")),
        "cookie-nonul": edit((0, b"RRDX")),
        "badcookie-float": edit((0, b"XRD\0"), (16, struct.pack("<d", 1.5))),
        "badcookie-ver9": edit((0, b"XRD\0"), (4, b"0009\0")),
        # OP-5: float cookie.
        "float": edit((16, struct.pack("<d", 1.5))),
        "float-neg": edit((16, struct.pack("<d", -8.642135e130))),
        "float-ver9": edit((16, struct.pack("<d", 1.5)), (4, b"0009\0")),
        "float-short": edit((16, struct.pack("<d", 1.5)), cut=200),
        # OP-6: version.
        "ver0004": edit((4, b"0004\0")),
        "ver0005": edit((4, b"0005\0")),
        "ver0006": edit((4, b"0006\0")),
        "ver0009": edit((4, b"0009\0")),
        "ver99999": edit((4, b"99999")),
        "ver-6": edit((4, b"6\0\0\0\0")),
        "ver-space6": edit((4, b" 6\0\0\0")),
        "ver-plus3": edit((4, b"+003\0")),
        "ver-5abc": edit((4, b"5abc\0")),
        "ver-0003x": edit((4, b"0003x")),
        "ver9-short": edit((4, b"0009\0"), cut=200),
        # OP-6: a version of 2 or less selects the shorter live head even
        # when the rest of the file was written as version 3.
        "relabel0001": edit((4, b"0001\0")),
        "relabel-empty": edit((4, b"\0\0\0\0\0")),
        "relabel-neg": edit((4, b"-1\0\0\0")),
        "relabel-abcd": edit((4, b"abcd\0")),
        # OP-7: sections in order.
        "short-dsdef": base[:DS_DEFS],
        "short-rradef": base[:RRA_DEFS + 10],
        "short-livehead": base[:LIVE_HEAD + 8],
        "short-pdp": base[:LIVE_HEAD + 16 + 100],
        "short-cdp": base[:LIVE_HEAD + 16 + 224 + 79],
        "short-rraptr": base[:RRA_PTRS + 15],
        "ds3": edit((24, q(3))),
        "rra3": edit((32, q(3))),
        "ds-huge": edit((24, q(1 << 40))),
        "rra-huge": edit((32, q(1 << 40))),
        # OP-8: data size and trailing bytes.
        "short-data1": base[:rows_end - 1],
        "short-data8": base[:rows_end - 8],
        "header-only": base[:RRA_PTRS + 16],
        "extra1": edit(extra=b"\0"),
        "extra8": edit(extra=b"\xff" * 8),
        "rra0": edit((32, q(0))),
        # OP-10: a current-row word outside the archive.
        "curptr5": edit((RRA_PTRS, q(5))),
        "curptr99": edit((RRA_PTRS, q(99))),
        "curptr-max": edit((RRA_PTRS, q(-1))),
        # OP-9: undefined in the reference.
        "ds0": edit((24, q(0))),
        "ds-wrap": edit((24, q(2**61))),
        "ds-max": edit((24, q(-1))),
        "rra-wrap": edit((32, q(2**61))),
        "step0": edit((40, q(0))),
        "rows0": edit((RRA_DEFS + 24, q(0))),
        "pdp0": edit((RRA_DEFS + 32, q(0))),
        "rows-huge": edit((RRA_DEFS + 24, q(2**60))),
        "rows-max": edit((RRA_DEFS + 24, q(-1))),
        # dump.md DU-14 to DU-17, read with `dump` only (DUMP_ONLY).
        "dump-neg-heartbeat": edit((DS_DEFS + 40, q(-5))),
        "dump-xff-nan": edit((RRA_DEFS + 40, struct.pack("<d", float("nan"))),
                             (RRA_DEFS + 120 + 40, q(0xfff8000000000001))),
        "dump-lastds-nonul": edit((PDP_PREP, b"x" * 30 + b"yy" + q(0x4142434445464748))),
        "dump-name-nonul": edit((DS_DEFS, b"n" * 20)),
        "dump-raw-name": edit((DS_DEFS, b"<&\xe9\"'>\x01\0")),
        "dump-ver-past": edit((4, b"0005xABCDEFG")),
        "dump-lu-neg15": edit((LIVE_HEAD, q(-15))),
        # 1844674407370955162 PDPs of 10 seconds wrap to rows of 4 seconds.
        "dump-pdp-wrap": edit((RRA_DEFS + 120 + 32, q((2**64 + 4) // 10))),
        # 11 January of year -2147481748 and 1 June of year 2147483647.
        "dump-lu-min": edit((LIVE_HEAD, q(-67768040608876800))),
        "dump-lu-max": edit((LIVE_HEAD, q(67767976215043200))),
        "dump-bad-types": edit((DS_DEFS + 20, b"BOGUS1\0"), (DS_DEFS + 140, b"BOGUS2\0")),
        "dump-bad-names": edit((DS_DEFS + 20, b"BOGUS1\0"), (DS_DEFS + 140, b"BOGUS2\0"),
                               (RRA_DEFS, b"BADCF\0\0\0")),
        "dump-type-nonul": edit((DS_DEFS + 20, b"T" * 20)),
        "dump-cf-nonul": edit((RRA_DEFS, b"C" * 20 + b"DDDD")),
        "dump-line-cap": edit((PDP_PREP + 112, b"A" * 300 + b"\0")),
        "dump-eof-nonul": edit((PDP_PREP + 112, b"A" * (rows_end - PDP_PREP - 112))),
        # OP-12, FE-12, CLI-66: text fields with no NUL, read by every command.
        "text-name-nonul": edit((DS_DEFS, b"abcdefghijklmnopqrst")),
        "text-name19": edit((DS_DEFS, b"abcdefghijklmnopqrs\0")),
        "text-name-utf8": edit((DS_DEFS, "\u00e9".encode() * 9 + b"\0")),
        "text-type-nonul": edit((DS_DEFS + 20, b"GAUGE" * 4)),
        "text-lastds-nonul": edit((PDP_PREP, b"1" * 30 + b"yy")),
        "text-cf-nonul": edit((RRA_DEFS + 120, b"MAX" + b"X" * 17 + b"DDDD")),
        # OP-8: a required size of 2^63 or more prints as a negative number.
        "rows-signed": edit((RRA_DEFS + 24, q(2**59 + 2**58))),
        # OP-10: `dump` counts the row after the current-row word in 32 bits
        # while its byte offset wraps at 2^64: rows 3 and 2 come first here.
        "curptr-wrap": edit((RRA_PTRS, q(2**60 + 2)), (RRA_PTRS + 8, q(2**62 + 1))),
        # The offset misses the counted row, so `dump` reads outside the file.
        "curptr-stale": edit((RRA_PTRS, q(2**32 + 1))),
    }


# Inputs whose reference results are not a rule: wrapped sizes, zero
# divisors and row counts past the file. Rondi must exit 0 or 1 (OP-9).
UNDEFINED = {"ds0", "ds-wrap", "ds-max", "rra-wrap", "step0", "rows0",
             "pdp0", "rows-huge", "rows-max"}
# A relabelled file's current-row word is read from the wrong place, and
# `curptr-stale`'s is chosen, so that `dump`'s row offset misses the row it
# counts and lies outside the file (OP-10).
UNDEFINED_CASES = {(name, "dump") for name in
                   ("relabel0001", "relabel-empty", "relabel-neg", "relabel-abcd",
                    "curptr-stale")}
# Inputs for dump's own rules, read only with `dump`.
DUMP_ONLY_PREFIX = "dump-"
# Documented divergences Rondi still has: (input, command) -> note.
DIVERGENT: dict[tuple[str, str], str] = {}


def cases(names):
    out = []
    for name in names:
        for key, template in COMMANDS.items():
            if name.startswith(DUMP_ONLY_PREFIX) and key != "dump":
                continue
            args = [name + ".rrd" if a is None else a for a in template]
            if template[1:2] != [None]:
                args = args + [name + ".rrd"]
            note = DIVERGENT.get((name, key), "-")
            if name in UNDEFINED or (name, key) in UNDEFINED_CASES:
                expect = "undefined"
            elif note != "-":
                expect = "divergent"
            else:
                expect = "same"
            out.append((f"{len(out):03d}-{name}-{key}", expect, note, name, args))
    # OP-1: a missing file. A directory's error text depends on the file
    # system, not only the platform (cli.md CLI-76), so it is not pinned here.
    for key in ("info", "fetch", "dump"):
        template = COMMANDS[key]
        for target, item in (("missing.rrd", "-"),):
            args = [target if a is None else a for a in template]
            if template[1:2] != [None]:
                args = args + [target]
            out.append((f"{len(out):03d}-{target[:-4]}-{key}", "same", "-", item, args))
    return out


def run(rrdtool, args, cwd):
    try:
        r = subprocess.run([rrdtool] + args, cwd=cwd, env=ENV,
                           capture_output=True, timeout=30)
    except subprocess.TimeoutExpired:
        return "timeout", b"", b""
    status = str(r.returncode) if r.returncode >= 0 else "signal"
    return status, r.stdout, r.stderr


def snapshot(d):
    out = {}
    for root, dirs, files in os.walk(d):
        for name in dirs:
            out[os.path.relpath(os.path.join(root, name), d)] = ("dir", b"")
        for name in files:
            p = os.path.join(root, name)
            with open(p, "rb") as fh:
                out[os.path.relpath(p, d)] = ("file", fh.read())
    return out


def observe(rrdtool, case, stored, tmp):
    _, _, _, item, args = case
    work = tempfile.mkdtemp(dir=tmp)
    if item != "-":
        shutil.copyfile(stored[item], os.path.join(work, item + ".rrd"))
    before = snapshot(work)
    status, out, err = run(rrdtool, args, work)
    after = snapshot(work)
    shutil.rmtree(work)
    sections = [("status", status.encode()), ("stdout", out), ("stderr", err)]
    for rel in sorted(after):
        kind, body = after[rel]
        if kind == "file" and before.get(rel) == after[rel]:
            sections.append((f"same:{rel}", b""))
        else:
            sections.append((f"{kind}:{rel}", body))
    return sections


def render(cid, sections):
    blob = b""
    for name, body in sections:
        blob += b"@@ %s %s %d\n" % (cid.encode(), name.encode(), len(body)) + body + b"\n"
    return blob


def load_cases():
    out = []
    with open(os.path.join(DATA, "cases.tsv")) as fh:
        for line in fh:
            line = line.rstrip("\n")
            if line and not line.startswith("#"):
                cid, expect, note, item, *args = line.split("\t")
                out.append((cid, expect, note, item, args))
    return out


def parse_vectors(blob):
    out = {}
    while blob:
        nl = blob.index(b"\n")
        _, cid, name, length = blob[:nl].decode().split(" ")
        body = blob[nl + 1:nl + 1 + int(length)]
        out.setdefault(cid, []).append((name, body))
        blob = blob[nl + 1 + int(length) + 1:]
    return out


def write(rrdtool):
    with tempfile.TemporaryDirectory() as tmp:
        base = build_base(rrdtool, tmp)
        made = inputs(base)
        if os.path.isdir(DATA):
            shutil.rmtree(DATA)
        os.makedirs(os.path.join(DATA, "inputs"))
        os.makedirs(os.path.join(DATA, "expected"))
        with open(os.path.join(DATA, ".gitattributes"), "w") as fh:
            fh.write("* -text -diff\ncases.tsv text eol=lf diff\n")
        stored = {}
        for name, data in made.items():
            stored[name] = os.path.join(DATA, "inputs", name + ".rrd")
            with open(stored[name], "wb") as fh:
                fh.write(data)
        all_cases = cases(made)
        blob = b""
        lines = ["# id\texpect\tnote\tinputs\targs... (tab separated)"]
        for case in all_cases:
            cid, expect, note, item, args = case
            sections = observe(rrdtool, case, stored, tmp)
            if expect == "undefined":
                # Only the case's presence is checked (Rondi exits 0 or 1);
                # the reference's output can be megabytes of misread rows.
                sections = [("status", sections[0][1]), ("stdout", b""), ("stderr", b"")]
            elif sections != observe(rrdtool, case, stored, tmp):
                sys.exit(f"{cid}: not reproducible")
            status = sections[0][1]
            if expect == "same" and status in (b"signal", b"timeout"):
                sys.exit(f"{cid}: the reference {status.decode()}s; classify the input")
            blob += render(cid, sections)
            lines.append("\t".join([cid, expect, note, item] + args))
        with open(os.path.join(DATA, "expected", "open.vectors"), "wb") as fh:
            fh.write(blob)
        with open(os.path.join(DATA, "cases.tsv"), "w") as fh:
            fh.write("\n".join(lines) + "\n")
    print(f"wrote {len(all_cases)} cases from {len(made)} inputs")


def overrides(rrdtool):
    arch = {"arm64": "aarch64"}.get(platform.machine(), platform.machine())
    path = os.path.join(DATA, "expected", f"open.linux-{arch}.vectors")
    if os.path.exists(path):
        os.remove(path)
    with open(os.path.join(DATA, "expected", "open.vectors"), "rb") as fh:
        recorded = parse_vectors(fh.read())
    stored = {n[:-4]: os.path.join(DATA, "inputs", n)
              for n in os.listdir(os.path.join(DATA, "inputs"))}
    differing, blob = [], b""
    with tempfile.TemporaryDirectory() as tmp:
        for case in load_cases():
            if case[1] == "undefined":
                continue
            got = observe(rrdtool, case, stored, tmp)
            if got != recorded[case[0]]:
                differing.append(case[0])
                blob += render(case[0], got)
    if blob:
        with open(path, "wb") as fh:
            fh.write(blob)
    print(f"{len(differing)} linux-{arch} overrides: {' '.join(differing)}")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("mode", choices=["write", "overrides"])
    parser.add_argument("--rrdtool", default="rrdtool")
    opts = parser.parse_args()
    if opts.mode == "write":
        write(opts.rrdtool)
    else:
        overrides(opts.rrdtool)


if __name__ == "__main__":
    main()
