#!/usr/bin/env python3
"""Rotate every archive of an RRD file so its newest row is the last one.

RRDtool create and restore start each archive's ring at a random row, so
two generations of the same fixture differ in layout while holding the
same data. Rotating each ring so that the current row is row_cnt - 1 gives
one canonical layout; `rrdtool dump` output is unchanged.

Only version 0003 files from a little-endian 64-bit host are handled,
which is what the fixture generator creates.

usage: normalize_rrd.py FILE...
"""
import struct
import sys

STAT_HEAD, DS_DEF, RRA_DEF, LIVE_HEAD, PDP_PREP, CDP_PREP, RRA_PTR = 128, 120, 120, 16, 112, 80, 8


def normalize(path):
    with open(path, "rb") as handle:
        data = bytearray(handle.read())
    if data[0:4] != b"RRD\0" or data[4:9] != b"0003\0":
        sys.exit(f"{path}: not a version 0003 RRD file")
    ds_count, rra_count = struct.unpack_from("<QQ", data, 24)
    rra_defs = STAT_HEAD + ds_count * DS_DEF
    pointers = (rra_defs + rra_count * RRA_DEF + LIVE_HEAD + ds_count * PDP_PREP
                + rra_count * ds_count * CDP_PREP)
    offset = pointers + rra_count * RRA_PTR
    row_len = 8 * ds_count
    for index in range(rra_count):
        (rows,) = struct.unpack_from("<Q", data, rra_defs + index * RRA_DEF + 24)
        (current,) = struct.unpack_from("<Q", data, pointers + index * RRA_PTR)
        size = rows * row_len
        ring = data[offset:offset + size]
        oldest = (current + 1) % rows * row_len
        data[offset:offset + size] = ring[oldest:] + ring[:oldest]
        struct.pack_into("<Q", data, pointers + index * RRA_PTR, rows - 1)
        offset += size
    if offset != len(data):
        sys.exit(f"{path}: expected {offset} bytes, found {len(data)}")
    with open(path, "wb") as handle:
        handle.write(data)


for name in sys.argv[1:]:
    normalize(name)
