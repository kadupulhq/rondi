# Opening an `.rrd` file

This specification describes what RRDtool 1.11.0 checks when a command opens
an existing `.rrd` file, the order of those checks and their error texts, how
the version field selects the layout, how the file length is checked, and
how the read commands treat a current-row word outside its archive. It is
written so that the file reader can be implemented from it, from
[`create.md`](create.md) section 10 (the layout) and from the vectors in
`crates/rondi-cli/tests/data/open`, without reading RRDtool's source.

Provenance tags and classes are as in [`create.md`](create.md):
**documentation**, **black-box** (observed with `/opt/homebrew/bin/rrdtool`
1.11.0 on macOS arm64 and the pinned 1.11.0 build of
`docker/Dockerfile.test` on Linux aarch64 and x86_64, pinned by the vectors)
and **reference-source-inspection** (none in this document); **must**,
**should**, **undefined** and **defect**.

## Terms

- Layout terms (header, DS and archive definitions, live head, PDP and CDP
  state, current-row words, rows) are those of `create.md` section 10. All
  integers are 64-bit little endian.
- *ds* and *rra* are the DS and archive counts at header offsets 24 and 32,
  *n* an archive's row count, *c* its current-row word.
- Error output is `ERROR: <message>` and a newline on standard error and
  exit status 1; `first` and `last` also print `-1` on standard output
  first ([`cli.md`](cli.md) CLI-36). The rules give only `<message>`;
  `<path>` is the path as given on the command line.
- Vector ids are `<number>-<input>-<command>`, for example
  `015-v2-first`; the rules cite an input name for all of its cases, or
  `<input>-<command>` for one. Every input is read with `info`, `first`,
  `first --rraindex 1` (`first1`), `last`, `lastupdate`, `fetch` and `dump`.

## 1. Order of the checks

**OP-1** (black-box; must). A file that cannot be opened fails with
`opening '<path>': <system error>` (`missing`). An empty file fails with
`mmaping file '<path>': Invalid argument` on every covered platform
(`empty`). A directory fails with the `mmaping file` error of
[`cli.md`](cli.md) CLI-76, whose system error text depends on the file
system and is not pinned here.

**OP-2** (black-box; must). The checks then run in this order, and the
first that fails decides the error:

1. the 128-byte header is complete (OP-3);
2. the cookie (OP-4);
3. the float cookie (OP-5);
4. the version (OP-6);
5. each later header section in file order (OP-7);
6. the length of the row data (OP-8).

So a 127-byte file with a wrong cookie reports the short header
(`short127-badcookie`), a wrong cookie wins over a wrong float cookie or
version (`badcookie-float`, `badcookie-ver9`), a wrong float cookie wins over
a bad version and a short file (`float-ver9`, `float-short`), and a bad
version wins over a short file (`ver9-short`).

## 2. The header

**OP-3** (black-box; must). A non-empty file shorter than 128 bytes fails
with `reached EOF while loading header rrd->stat_head`, whatever it holds
(`text`, `cookie3`, `cookie4`, `short127`; also CLI-76).

**OP-4** (black-box; must). Bytes 0 to 3 must be `RRD` and a NUL. Otherwise
the open fails with `'<path>' is not an RRD file` (`badcookie`, and
`cookie-nonul`, whose fourth byte is `X`).

**OP-5** (black-box; must). The 8 bytes at offset 16 must hold the float
cookie of `create.md` CR-38 exactly. Any other value, including its negation,
fails with `This RRD was created on another architecture` (`float`,
`float-neg`).

**OP-6** (black-box; must). The version field is the 5 bytes at offset 4;
its *text* is those bytes up to the first NUL. Its *value* is read like C
`atoi`: optional leading white space, an optional sign, then decimal digits
up to the first other character; no digits give 0.

- A value above 5 fails with `can't handle RRD file version <text>`
  (`ver0006`, `ver0009`, `ver99999`, `ver-6` with text `6`, `ver-space6`
  with text ` 6`).
- Any value up to 5 is accepted (`ver0004`, `ver0005`, `ver-plus3`,
  `ver-5abc`, `ver-0003x` with text `0003x`). `info` prints the text as
  `rrd_version`.
- A value below 3, including 0, a negative value and text without digits,
  selects the old layout: the live head is 8 bytes, the last update only,
  and the microseconds read as 0 (`v1` and `v2`: the base file in the old
  layout, built by changing the version and removing the microseconds
  field). Otherwise the live head is the 16 bytes of CR-41. A version-3 file
  whose field is changed to such a value is read with the old layout, so
  every later section comes from 8 bytes earlier (`relabel0001`,
  `relabel-empty`, `relabel-neg`, `relabel-abcd`).

## 3. Sections and length

**OP-7** (black-box; must). After the header come, in this order, the DS
definitions (120 × *ds* bytes), the archive definitions (120 × *rra*), the
live head (OP-6), the PDP state (112 × *ds*), the CDP state
(80 × *ds* × *rra*) and the current-row words (8 × *rra*). The *header size*
is the sum of the header and these sections. The first section that extends
past the end of the file fails with
`reached EOF while loading header rrd-><section>`, where `<section>` is
`ds_def`, `rra_def`, `live_head`, `pdp_prep`, `cdp_prep` or `rra_ptr`
(`short-dsdef`, `short-rradef`, `short-livehead`, `short-pdp`, `short-cdp`,
`short-rraptr`). Counts are unsigned; a count larger than the file allows
fails at the first section it overruns (`ds3` and `rra3` at `cdp_prep`,
`ds-huge` at `ds_def`, `rra-huge` at `rra_def`).

**OP-8** (black-box; must). The rows start at the header size. Their length
is 8 × *ds* × the sum of all row counts. A file shorter than the header size
plus that length fails with
`'<path>' is too small (should be <length> bytes)`, where `<length>` is the
header size plus the row length (`short-data1`, `short-data8`,
`header-only`: all `1328`), printed as a signed 64-bit number: a length of
2^63 or more shows as negative (2^60 − 1 rows of one value give
`-9223372036854775232`). Bytes after the rows are ignored by every
command (`extra1`, and `extra8`, which appends eight `0xff` bytes). A file
with no archives opens (`rra0`; its live head is then read from where the
archive definitions were, so `last` prints a meaningless time); what each
command then does is pinned by its vectors (`first` fails with `invalid rraindex number`, `fetch` with
`the RRD does not contain an RRA matching the chosen CF`, and `info`,
`last`, `lastupdate` and `dump` succeed).

**OP-9** (black-box; undefined). The reference's result is not a rule for
these inputs, and the vectors check only that Rondi exits with status 0 or
1:

- a section or row length that does not fit in 64 bits (`ds-wrap` and
  `rra-wrap`, a count of 2^61; `ds-max`, a count of 2^64 − 1;
  `rows-huge` and `rows-max`, a row count of 2^60 or 2^64 − 1);
- a DS count, step, PDPs per row or row count of zero (`ds0`, `step0`,
  `pdp0`, `rows0`).

The reference crashes, loops or computes with wrapped sizes for these. A
replacement must not read outside the file, must not loop, and must
finish with exit status 0 or 1. Rondi fails with an `ERROR:` line where a
command needs a size that does not fit or a zero step, PDP count or row
count (for example `dump`, `fetch` and `first`); `info`, `last` and
`lastupdate` succeed on the inputs that still parse, and `dump` of an
archive of 0 rows prints an empty `<database>` element as RRDtool does on
every build (`holt-winters.md` HW-28).

**OP-11** (rondi policy; must). Rondi reads the header into memory, so it
caps the header size at 64 MiB (67108864 bytes), enough for about 215000
data sources with one archive. A file whose header sections all fit in the file (OP-7) but
whose header size is larger fails with
`RRD header of <size> bytes exceeds Rondi's 64 MiB limit` before the header
is read. RRDtool has no such limit and maps the file instead; such a header
needs a file of at least 64 MiB, which no vector stores. Unit tests in
`crates/rondi/src/rrd_open.rs` pin the text.

**OP-12** (black-box; must). The text fields of the header (a DS's name
and type, an archive's CF and a DS's `last_ds`) are read from the field's
start to the first NUL byte. A field with no NUL is read on into the bytes
after it: a 20-byte name continues into the type field
(`abcdefghijklmnopqrstGAUGE`), a 20-byte type into the heartbeat and a
30-byte `last_ds` into the PDP state. `info`, `lastupdate`, `dump`,
`update --template` and errors that quote the text use the whole text;
`fetch` cuts names further (`fetch.md` FE-12). Rondi policy: a text runs at
most 1 MiB past its field and stops at the end of the header, and once a
file's texts have together run 16 MiB past their fields, later texts end
at their fields; RRDtool reads on into the rows. Likewise a `COMPUTE`
expression (`compute.md` CP-8) names its sources by their whole texts
until the file's expressions have together copied 16 MiB of names, and by
their 20-byte fields after that. Vectors: the `text-*`
inputs of the open suite.

## 4. Current-row words

**OP-10** (black-box; must). `info` prints each archive's current-row word
*c* as stored. When *c* is not below the archive's row count *n*, the read
commands still open the file (`curptr5`, `curptr99`, `curptr-max`):

- `fetch` treats row ((*c* + 1) mod 2^64) mod *n* as the oldest for *c*
  below 2^63 − 1 and for *c* = 2^64 − 1 (with *n* = 5: *c* = 5 starts at
  row 1, *c* = 99 and *c* = 2^64 − 1 at row 0, and the relabelled files'
  *c* = 0x3FF0000000000000 at row 4). For *c* from 2^63 − 1 to 2^64 − 2
  the result is **undefined**: the reference prints values from outside
  the archive.
- `dump` counts the row after *c* in 32 bits: *j* = ((*c* + 1) mod
  2^64) mod 2^32. Its byte offset into the rows is
  *o* = ((*c* + 1) × 8 × *ds*) mod 2^64. When *j* is not below *n*,
  `dump` starts at row 0 (`curptr5`, `curptr99`, `curptr-max`, and
  *c* + 1 = 2^32 + 9 with *n* = 7). When *j* is below *n* and *o* equals
  *j* × 8 × *ds*, it starts at row *j* (`curptr-wrap`: *c* + 1 = 2^60 + 3
  with *ds* = 2 starts at row 3; with *n* = 7 and *ds* = 1,
  *c* + 1 = 2^61 + 6 starts at row 6). The three platforms agree.
- `first`, `last` and `lastupdate` do not depend on *c*.

When *j* is below *n* but *o* is not *j* × 8 × *ds*, `dump`'s result is
**undefined**: the reference reads rows from outside the file and prints
stale values in their place until the listing wraps (`curptr-stale`,
*c* + 1 = 2^32 + 2, and the relabelled files of OP-6, whose current-row
words are read from the CDP state; these `dump` cases are tagged
`undefined`). Rondi then starts at row 0 and reads only the archive.

## 5. Platform differences

On Linux x86_64 an unknown value that `fetch` prints is `-nan`, as for
every other `fetch` vector; `open.linux-x86_64.vectors` records the 25
`fetch` cases that print one. Linux aarch64 needs no override.

## Known divergences

- **OP-11**: a header larger than 64 MiB is refused (a Rondi resource
  limit, not an RRDtool behavior).

## Tests

`crates/rondi-cli/tests/open_spec_vectors.rs` replays the vectors in
`crates/rondi-cli/tests/data/open`, recorded by
`scripts/gen-open-vectors.py write`, against Rondi, and with an RRDtool
1.11.0 oracle on PATH checks that the oracle still reproduces them and that
Rondi matches it. `scripts/gen-open-vectors.py overrides` records the Linux
overrides. The inputs fix every archive's current row so that the recorded
rows are reproducible.
