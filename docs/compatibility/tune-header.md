# `rrdtool tune`: data source header options

This specification describes what RRDtool 1.11.0 does with the `tune`
options that change one field of a data source definition in place:
`--heartbeat` (`-h`), `--minimum` (`-i`), `--maximum` (`-a`),
`--data-source-type` (`-d`) and `--data-source-rename` (`-r`). It covers
how each option's value is read, which bytes of the file change, the error
text, and how the options combine. Structure changes (`DS:`, `DEL:`,
`RRA:`, `DELRRA:`, `RRA#`, `--step`) are in [tune-modify.md](tune-modify.md)
and the Holt-Winters options in [holt-winters.md](holt-winters.md)
section 4. How the command line is split into options is CLI-31 of
[cli.md](cli.md). The rrdcached `TUNE` command runs the same options
(rrdcached.md RC-90).

Provenance: `rrdtune(1)` and black-box runs of `/opt/homebrew/bin/rrdtool`
1.11.0 (macOS, arm64) against frozen inputs, pinned by the vectors in
`crates/rondi-cli/tests/data/tune_header`. No RRDtool source was read.
Every rule is **black-box** unless it says otherwise.

Each rule is classed as **must** (a replacement reproduces it exactly, byte
for byte where it concerns file content) or **defect** (RRDtool writes a
file that it or a later command cannot use; the rule says what a
replacement does instead).

## Terms

- The file layout is that of [tune-modify.md](tune-modify.md) "Terms". A
  data source definition is 120 bytes: the name in bytes 0 to 19, the type
  in bytes 20 to 39, and a parameter area in bytes 40 to 119. For every
  type but `COMPUTE` the heartbeat is the 64-bit unsigned integer at byte
  40, the minimum the double at byte 48 and the maximum the double at
  byte 56. A `COMPUTE` source keeps its formula in the parameter area,
  starting at byte 40.
- `last_ds` is the first 30 bytes of the source's PDP state.
- A *name character* is one of `A`–`Z`, `a`–`z`, `0`–`9`, `_` and `-`.
- *Writing a text into a field* stores its bytes followed by zero bytes up
  to the end of the field.

## 1. Order and errors

**TH-1** (must). The options are applied one at a time, in command-line
order, each to the file as the earlier ones left it, before any structure
change (tune-modify.md TM-4). A later option sees an earlier rename: after
`-r in:x`, `-h x:5` changes the renamed source and `-h in:5` fails.
Repeating an option for the same source keeps the last value.

**TH-2** (must). An option that fails prints `ERROR: <message>` on standard
error and the command exits with status 1. The changes made by the options
before it stay in the file; the failing option and everything after it
change nothing. `-h in:300 -i in:abc` leaves the heartbeat at 300. An
argument word that is neither an option nor a structure change still fails
after the options were written (`-h in:5 nonsense` fails with
`unparsable argument: nonsense` and keeps the heartbeat, as TM-4 states).

**TH-3** (must). Each option's value starts with a source name: the longest
prefix of name characters, at most 19 of them. The value is invalid when
that prefix is empty, when a 20th name character follows it, or when the
character after it is not `:`. An invalid value fails with the option's
text:

| Option | Message |
|---|---|
| `-h` | `invalid arguments for heartbeat` |
| `-i` | `invalid arguments for minimum ds value` |
| `-a` | `invalid arguments for maximum ds value` |
| `-d` | `invalid arguments for data source type` |
| `-r` | `invalid arguments for data source type` |

`-h in.x:5`, `-h :5`, `-h in`, `-h in:` and a 20-character name fail
this way. A name may contain `-` (`-h in-x:5` looks up `in-x`).

**TH-4** (must). The name is compared byte for byte, case-sensitively,
with the names of the file's data sources in order, and the first that is
equal is used. When none is equal the option fails with
`unknown data source name '<name>'`. The lookup comes after the value's
syntax has been checked (TH-5, TH-6, an empty `-d` token in TH-7 and an
empty `-r` name in TH-9) and before the `-d` token is checked against the
list of types. So `-h IN:5` fails as unknown, `-h nope:abc` and
`-d nope:gauge` fail with the TH-3 text, and `-d nope:FOO` fails as
unknown.

## 2. Heartbeat

**TH-5** (must). After the `:`, `-h` reads an integer: optional white
space, an optional `+` or `-`, then one or more decimal digits; anything
after the digits is ignored. With no digits the option fails (TH-3 text).
The value saturates to the range −2⁶³ to 2⁶³ − 1 and its 64-bit two's
complement is written at byte 40 of the definition. So `5.9` and `1e3`
store 5 and 1, `010` stores 10, `0x10` stores 0, ` -5` stores
2⁶⁴ − 5, `99999999999999999999` stores 2⁶³ − 1 and
`-9223372036854775809` stores 2⁶³. `-0` stores 0; `+`, `-` and a blank
fail.

## 3. Minimum and maximum

**TH-6** (must). After the `:`, `-i` and `-a` read the bound as
[numbers.md](numbers.md) NM-6 states, and write it as a double at byte 48
(`-i`) or 56 (`-a`) of the definition; `U` writes a NaN. The bounds are
not checked against each other or against the source type: a minimum
above the maximum is stored.

## 4. Data source type

**TH-7** (must). After the `:`, `-d` reads the type token: the longest
prefix of the characters `A` to `Z`, cut to its first 19 characters; the
rest of the value is ignored. An empty token fails with the TH-3 text. A
token that is not `GAUGE`, `COUNTER`, `DERIVE`, `ABSOLUTE`, `DCOUNTER`,
`DDERIVE` or `COMPUTE` fails with
`unknown data acquisition function '<token>'`. So `COUNTER2`,
`COUNTER_` and `COUNTER:x` select `COUNTER`, `Counter` fails with
`unknown data acquisition function 'C'`, `gauge` fails with the TH-3 text,
and a 32-letter token is reported with its first 19 letters.

**TH-8** (must). When the token names the source's current type, nothing
changes. Otherwise the type is written into bytes 20 to 39 of the
definition, and the five bytes `UNKN` and a zero byte are written at the
start of `last_ds`. The rest of `last_ds` keeps its old bytes, and no
other PDP or CDP state changes. The file's version is not changed: `-d` to
`DCOUNTER` or `DDERIVE` leaves a version `0003` file at `0003`.

## 5. Rename

**TH-9** (must). After the `:`, `-r` reads the new name: the longest
prefix of name characters, cut to its first 19 characters; the rest of
the value is ignored. An empty new name fails with the TH-3 text. The new
name is written into bytes 0 to 19 of the definition. It is not checked
against the other names, so `-r in:out` on a file with a source `out`
leaves two sources named `out`, and TH-4 then finds the first. So
`-r in:a b` and `-r in:a:b` rename to `a`, `-r in:new.x` to `new`, and a
23-character new name is cut to 19.

## 6. `COMPUTE` sources and Holt-Winters files

**TH-10** (must). The options apply unchanged to the other data sources of
a file that holds `COMPUTE` sources, and to files with Holt-Winters
archives. `-r` renames a `COMPUTE` source as it renames any other, and
`-d <compute>:COMPUTE` changes nothing (TH-8).

**TH-11** (defect). RRDtool writes `-h`, `-i` and `-a` into bytes 40, 48
and 56 of a `COMPUTE` source's definition, which hold its formula: after
`-h c:5` the formula `a,2,*` reads `UNKN,0,*`, and after `-i c:1`
`rrdtool info` crashes. `-d` from `COMPUTE` to another type reads the
formula's bytes as a heartbeat and bounds, and `-d` from another type to
`COMPUTE` reads the heartbeat and bounds as a formula, which `rrdtool info`
crashes on. A replacement refuses these four cases with an error of its
own:

- `-h`, `-i` or `-a` naming a `COMPUTE` source:
  `cannot change the heartbeat, minimum or maximum of COMPUTE data source '<name>'`
- `-d` naming a `COMPUTE` source with another type, or another source with
  `COMPUTE`: `cannot change data source '<name>' to or from COMPUTE`

The refusal is an option error under TH-2: the earlier options stay
written.

## Vectors

`scripts/gen-tune-header-vectors.py` records the vectors from RRDtool
1.11.0. They use the format and the replay rules of the `tune_modify`
vectors (tune-modify.md), and every vector keeps the file's bytes.
`crates/rondi-cli/tests/tune_header_spec.rs` replays them against Rondi
and, when the pinned RRDtool is installed, against RRDtool. The TH-11 cases
are marked `refuse-own`: Rondi must fail, leave the bytes the earlier
options wrote, and print the TH-11 message.

`expected/<input>.linux-<arch>.vectors` replace cases on Linux for one
architecture; `scripts/gen-tune-header-vectors.py overrides --platform
linux-x86_64`, run in the CI image on that architecture, records them. On
x86_64 an unknown bound is that platform's default NaN, which is
negative (tune-modify.md TM-29); the replay reads it as the positive one,
so the NaN sign makes no override. Linux x86_64 has two overrides,
cases 089 and 090: their 41-digit bound (read by numbers.md NM-6)
rounds differently in the last bit, because NM-1's multiply-add is
separate on x86_64 and fused on aarch64. Linux aarch64 has none.
