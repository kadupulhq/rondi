#!/usr/bin/env python3
"""Rebuild the frozen `rrdtool tune` header-option vectors.

The vectors live in crates/rondi-cli/tests/data/tune_header and are replayed
by crates/rondi-cli/tests/tune_header_spec.rs. The behavior they pin is
described in docs/compatibility/tune-header.md.

    scripts/gen-tune-header-vectors.py write [--rrdtool PATH]
        Create the input files with the reference rrdtool, run every case
        and replace the vectors.

    scripts/gen-tune-header-vectors.py overrides --platform linux-x86_64 [--rrdtool PATH]
        Replay the committed inputs on another platform and write
        expected/<input>.<platform>.vectors for the cases whose outcome
        differs there. The platform is `linux-` and the architecture name
        Rust uses (`x86_64`, `aarch64`). The x86_64 NaN sign is folded as
        tune_header_spec.rs folds it, so it alone makes no override.

The vector format, the reference runs and the input handling are those of
scripts/gen-tune-modify-vectors.py, which this script imports. Only the
standard library is used.
"""

import argparse
import importlib.util
import os
import shutil
import sys
import tempfile

# Importing the tune-modify generator must not leave a __pycache__ behind.
sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location(
    "tune_modify_vectors", os.path.join(HERE, "gen-tune-modify-vectors.py"))
assert _spec is not None and _spec.loader is not None
tm = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(tm)

ROOT = os.path.dirname(HERE)
DATA = os.path.join(ROOT, "crates", "rondi-cli", "tests", "data", "tune_header")


def inputs():
    out = {}
    out["base"] = (
        ["--start", "1000000000", "--step", "10",
         "DS:in:GAUGE:600:0:100", "DS:out:COUNTER:600:U:U", "DS:d:DERIVE:600:U:U",
         "RRA:AVERAGE:0.5:1:10", "RRA:MAX:0.5:2:5"],
        [[f"{1000000000 + 10 * i}:{i * 3}:{i * 100}:{i * 7}" for i in range(1, 8)]],
    )
    # A 19-character name, a version 5 type and a long last_ds text.
    out["long"] = (
        ["--start", "1000000000", "--step", "10",
         "DS:abcdefghijklmnopqrs:DDERIVE:600:U:U", "DS:abs:ABSOLUTE:600:U:U",
         "RRA:AVERAGE:0.5:1:5"],
        [["1000000010:123456789:5"]],
    )
    out["fresh"] = (
        ["--start", "1000000000", "--step", "10", "DS:x:GAUGE:20:U:U",
         "DS:y:COUNTER:20:0:U", "RRA:LAST:0.5:1:4"],
        [],
    )
    # The long formula reaches byte 56 of the definition, so -a lands in it.
    out["compute"] = (
        ["--start", "1000000000", "--step", "10", "DS:a:GAUGE:600:U:U",
         "DS:c:COMPUTE:a,2,*,a,+,3,/,a,-,4,*,1,+",
         "DS:s:COMPUTE:a,2,*", "RRA:AVERAGE:0.5:1:5"],
        [["1000000010:5", "1000000020:7"]],
    )
    out["hw"] = (
        ["--start", "1000000000", "--step", "10", "DS:a:GAUGE:600:U:U",
         "RRA:AVERAGE:0.5:1:5", "RRA:HWPREDICT:20:0.1:0.01:5"],
        [[f"{1000000000 + 10 * i}:{i % 4}" for i in range(1, 13)]],
    )
    return out


def cases():
    c = []

    def add(inp, *args, expect="same"):
        c.append((inp, list(args), expect))

    # TH-3, TH-4: names.
    for value in ["in:300", "aaaaaaaaaaaaaaaaaaa:5", "aaaaaaaaaaaaaaaaaaaa:5",
                  "in-x:5", "in.x:5", "in x:5", ":5", "in", "in:", "IN:5",
                  "nope:5", "nope:abc", "in:5:6"]:
        add("base", "-h", value)
    add("long", "-h", "abcdefghijklmnopqrs:5")
    # TH-5: heartbeat numbers.
    for value in ["0", "-1", " 5", " -5", "+5", "-0", "5.9", "1e3", "0x10",
                  "010", "300x", "4294967296", "99999999999999999999",
                  "9223372036854775807", "9223372036854775808",
                  "-9223372036854775808", "-9223372036854775809",
                  "+", "-", " ", "abc"]:
        add("base", "-h", f"in:{value}")
    add("base", "--heartbeat", "out:5")
    add("base", "--heartbeat=out:5")
    add("base", "-hin:5")
    add("base", "-h")
    # TH-6: bounds (numbers.md NM-6 pins the number grammar itself).
    for value in ["5", "-5.5", "U", "UNKN", "Ux", "u", "U5", "5U", "inf",
                  "NaN", "0x1p4", " 5", "5x", "5E3", "1e", "1e400", "1e-400",
                  "-0", ".5", "+", ".", "1.5.5", "--5", "0.1", "500",
                  "12345678901234567890123456789012345678901"]:
        add("base", "-i", f"in:{value}")
        add("base", "-a", f"in:{value}")
    add("base", "-i", "d:5")
    add("base", "-a", "out:U")
    add("base", "--minimum", "in:1", "--maximum=in:2")
    add("fresh", "-i", "y:-3", "-a", "x:9")
    # TH-7, TH-8: types.
    for dst in ["GAUGE", "COUNTER", "DERIVE", "ABSOLUTE", "DCOUNTER",
                "DDERIVE", "gauge", "GAUGEX", "COUNTER2", "COUNTER_",
                "COUNTER:x", "Counter", "GAU GE", "",
                "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"]:
        add("base", "-d", f"in:{dst}")
    add("base", "-d", "out:GAUGE")
    add("base", "-d", "out:COUNTER")
    add("base", "-d", "d:ABSOLUTE")
    add("base", "-d", "in:COUNTER", "-d", "in:GAUGE")
    add("base", "-d", "in:DCOUNTER", "-d", "out:DDERIVE")
    add("base", "-d", "nope:FOO")
    add("base", "-d", "nope:gauge")
    add("base", "--data-source-type", "d:GAUGE")
    add("long", "-d", "abcdefghijklmnopqrs:GAUGE")
    add("long", "-d", "abs:COUNTER")
    add("fresh", "-d", "x:DERIVE")
    # TH-9: rename.
    for new in ["new", "in", "out", "new-x", "new.x", "aaaaaaaaaaaaaaaaaaa",
                "aaaaaaaaaaaaaaaaaaaaaaa", "a b", "a:b", ""]:
        add("base", "-r", f"in:{new}")
    add("base", "-r", ":x")
    add("base", "-r", "in")
    add("base", "-r", "nope:x")
    add("base", "-r", "nope:")
    add("long", "-r", "abcdefghijklmnopqrs:x")
    add("base", "--data-source-rename", "d:dd")
    # TH-1, TH-2: order and partial failure.
    add("base", "-r", "in:x", "-h", "x:5")
    add("base", "-r", "in:x", "-h", "in:5")
    add("base", "-h", "in:5", "-r", "in:x")
    add("base", "-r", "in:out", "-h", "out:5")
    add("base", "-r", "in:out", "-r", "out:zz")
    add("base", "-h", "in:300", "-h", "in:400")
    add("base", "-h", "in:300", "-h", "out:400")
    add("base", "-h", "in:300", "-h", "nope:5")
    add("base", "-h", "in:300", "-i", "in:abc")
    add("base", "-i", "in:300", "-h", "in:abc")
    add("base", "-i", "in:5", "-i", "in:abc")
    add("base", "-h", "in:5", "nonsense")
    add("base", "-i", "in:1", "-a", "in:2", "-d", "in:COUNTER", "-h", "in:9",
        "-r", "in:all")
    # TH-10, TH-11: COMPUTE sources and Holt-Winters files.
    add("compute", "-h", "a:5")
    add("compute", "-i", "a:1", "-a", "a:2")
    add("compute", "-d", "a:COUNTER")
    add("compute", "-r", "c:z")
    add("compute", "-r", "s:t", "-h", "a:7")
    add("compute", "-d", "c:COMPUTE")
    add("compute", "-h", "c:5", expect="refuse-own")
    add("compute", "-h", "s:1000000", expect="refuse-own")
    add("compute", "-i", "c:1", expect="refuse-own")
    add("compute", "-a", "c:1", expect="refuse-own")
    add("compute", "-d", "c:GAUGE", expect="refuse-own")
    add("compute", "-d", "a:COMPUTE", expect="refuse-own")
    add("compute", "-h", "a:5", "-i", "s:1", expect="refuse-own")
    add("compute", "-r", "c:z", "-d", "z:DERIVE", expect="refuse-own")
    add("hw", "-h", "a:5")
    add("hw", "-d", "a:COUNTER")
    add("hw", "-r", "a:b")
    add("hw", "-i", "a:1", "-a", "a:U")
    return c


# Options whose argument is the next word when not attached.
OPTIONS = {"-h", "-i", "-a", "-d", "-r", "--heartbeat", "--minimum",
           "--maximum", "--data-source-type", "--data-source-rename"}
COMPUTE_REFUSED = {"-h", "-i", "-a", "-d", "--heartbeat", "--minimum",
                   "--maximum", "--data-source-type"}


def before_refusal(args):
    """The words before the last option of a refuse-own case: the cases put
    the option Rondi refuses last."""
    for i in range(len(args) - 1, -1, -1):
        if args[i] in COMPUTE_REFUSED:
            return args[:i]
    sys.exit(f"no refused option in {args}")


def run_cases(rrdtool, stored, work):
    results = tm.execute(rrdtool, [(inp, args, "same") for inp, args, _ in cases()],
                         stored, work)
    out = []
    for (cid, inp, args, _, result), (_, _, expect) in zip(results, cases()):
        prefix = None
        if expect == "refuse-own":
            earlier = before_refusal(args)
            prefix = tm.run_case(rrdtool, stored[inp], earlier, work, 0)[3]
        out.append((cid, inp, args, expect, result, prefix))
    return out


def render(cid, inp_bytes, result, prefix):
    rc, stdout, stderr, data, info, dump = result
    blob = tm.render(cid, rc, stdout, stderr, data, info, dump,
                     data == inp_bytes, True)
    if prefix is not None:
        blob += b"@@ %s prefix %d\n" % (cid.encode(), len(prefix)) + prefix + b"\n"
    return blob


def write(rrdtool):
    with tempfile.TemporaryDirectory() as tmp:
        made = tm.build_inputs(rrdtool, tmp)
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
        lines = ["# id\tinput\texpect\targs... (tab separated)"]
        packed = {}
        for cid, inp, args, expect, result, prefix in run_cases(rrdtool, stored, work):
            with open(stored[inp], "rb") as handle:
                original = handle.read()
            packed[inp] = packed.get(inp, b"") + render(cid, original, result, prefix)
            lines.append("\t".join([cid, inp, expect] + args))
        for inp, blob in packed.items():
            with open(os.path.join(DATA, "expected", f"{inp}.vectors"), "wb") as fh:
                fh.write(blob)
        with open(os.path.join(DATA, "cases.tsv"), "w") as fh:
            fh.write("\n".join(lines) + "\n")
        print(f"wrote {len(lines) - 1} cases")


NEGATIVE_NAN = (0xFFF8 << 48).to_bytes(8, "little")
POSITIVE_NAN = (0x7FF8 << 48).to_bytes(8, "little")


def folded(sections, original):
    """The vector as tune_header_spec.rs compares it on x86_64: an
    `unchanged` file stands for the input bytes, and every negative quiet
    NaN word of the file bytes is made positive."""
    out = dict(sections)
    if "unchanged" in out:
        del out["unchanged"]
        out["file"] = original
    for name in ("file", "prefix"):
        data = out.get(name)
        if data is None:
            continue
        words = [data[i:i + 8] for i in range(0, len(data) - len(data) % 8, 8)]
        tail = data[len(words) * 8:]
        out[name] = b"".join(POSITIVE_NAN if w == NEGATIVE_NAN else w
                             for w in words) + tail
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
            recorded.update(tm.parse_vectors(fh.read()))
    differing = []
    packed = {}
    with tempfile.TemporaryDirectory() as tmp:
        for cid, inp, args, expect, result, prefix in run_cases(rrdtool, stored, tmp):
            with open(stored[inp], "rb") as handle:
                original = handle.read()
            blob = render(cid, original, result, prefix)
            seen = folded(tm.parse_vectors(blob)[cid], original)
            if seen == folded(recorded[cid], original):
                continue
            differing.append(cid)
            packed[inp] = packed.get(inp, b"") + blob
    for inp, blob in packed.items():
        with open(os.path.join(expected, f"{inp}.{platform}.vectors"), "wb") as fh:
            fh.write(blob)
    print(f"{len(differing)} {platform} overrides: {' '.join(differing)}")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("mode", choices=["write", "overrides"])
    parser.add_argument("--rrdtool", default="rrdtool")
    parser.add_argument("--platform", default="linux-x86_64")
    opts = parser.parse_args()
    version = tm.run(opts.rrdtool, ["--version"])[1].decode()
    if not version.startswith("RRDtool 1.11.0 "):
        sys.exit(f"expected RRDtool 1.11.0, found: {version.splitlines()[:1]}")
    tm.inputs = inputs
    if opts.mode == "write":
        write(opts.rrdtool)
    else:
        overrides(opts.rrdtool, opts.platform)


if __name__ == "__main__":
    main()
