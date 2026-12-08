# `rrdtool tune`: data source and archive changes

This specification describes what RRDtool 1.11.0 does when `rrdtool tune`
adds or deletes data sources, adds or deletes round-robin archives, changes
an archive's row count, or changes the step with `--step`. It covers the
argument syntax, validation and error text, the resulting file, and how new
rows and consolidation state are filled. It does not cover the header-only
options (`--heartbeat`, `--minimum`, `--maximum`, `--data-source-type`,
`--data-source-rename` and the Holt-Winters parameters) except where they
interact with a structure change; those are in [tune-header.md](tune-header.md)
and [holt-winters.md](holt-winters.md).

Every rule carries a provenance tag:

- **documentation**: stated in `rrdtune(1)` or `rrdcreate(1)`.
- **black-box**: observed by running `/opt/homebrew/bin/rrdtool` 1.11.0
  (macOS, arm64) and the pinned 1.11.0 build on Linux aarch64 against frozen
  inputs, and pinned by the vectors in
  `crates/rondi-cli/tests/data/tune_modify`.
- **reference-source-inspection**: the black-box result was known, but the
  rule that produces it could not reasonably be recovered from outputs alone,
  so the reference source was read to state the rule. The rule is written
  here in neutral terms and every such rule is pinned by vectors.

Each rule is also classed as **must** (a replacement reproduces it exactly,
byte for byte where it concerns file content), **should** (expected for
compatibility but not pinned byte for byte, or pinned only on some
platforms), or **defect** (a reference bug or undefined behavior that a
replacement must not copy; the rule says what to do instead).

## Terms

- *S* is the file's step in seconds and *L* its last update time in whole
  seconds.
- An archive has a consolidation function (CF), *p* PDPs per row, *n* rows
  and a `cur_row` pointer. Its *slot length* is *T = p·S*.
- The newest row of an archive covers the slot that ends at
  *E = L − (L mod T)*. The row *a* places older covers
  *(E − (a+1)·T, E − a·T]*. A row "covers" time *t* when *t* lies in that
  interval.
- *Rotated order* lists an archive's rows oldest first: the row after
  `cur_row` first, `cur_row` last.
- The file layout is the 64-bit little-endian version 3 layout that
  `rrdtool create` writes: a 128-byte header, 120 bytes per data source
  definition, 120 bytes per archive definition, 16 bytes of last-update
  time, 112 bytes of PDP state per data source, 80 bytes of consolidation
  (CDP) state per archive and data source, 8 bytes of `cur_row` per
  archive, then the rows of each archive in turn, one 8-byte double per
  data source.
- Within a CDP state record, `value` is at byte 0, `unknown_datapoints` at
  byte 8, `primary_value` at byte 64 and `secondary_value` at byte 72, as
  `rrdtool info` names them. Within PDP state, `last_ds` is the first 30
  bytes, `unknown_sec` is at byte 32 and `value` at byte 40.

## 1. Command shape

**TM-1** (documentation; must). The synopsis is
`rrdtool tune filename [options] [DEL:ds-name] [DS:ds-spec] [DELRRA:index]
[RRA:rra-spec] [RRA#index:[+-=]number]`. Any number of operation words may
be given.

**TM-2** (black-box; must). Options and operation words may be interleaved.
`DEL:r --step 900` and `--step 900 DEL:r` are equivalent.

**TM-3** (black-box; must). The file is opened for writing and locked before
any argument is examined. A missing file fails with
`opening '<name>': No such file or directory`; a file without write
permission fails with `opening '<name>': Permission denied`; a file locked
by another process fails with `could not lock RRD`. These checks come before
any argument error, so `tune missing.rrd FOO` reports the open error.

**TM-4** (black-box; must). Header options are applied first and written into
the existing file in place. They stay written even if the structure change
that follows fails: `tune f -h g:900 DS:g:GAUGE:600:U:U` fails with a
duplicate-name error and leaves the heartbeat at 900 in the original inode.
The structure change then works on the file as modified by those options, so
`-r g:gg DEL:gg` deletes the renamed source.

**TM-5** (black-box; must). An option error is reported before any operation
word is examined: `-h zz:5 FOO` reports `unknown data source name 'zz'`
whichever order the words are in.

**TM-6** (black-box; must). When no operation word is given, the file is not
rewritten and its inode is kept. This holds even with `--step`, whose value
is then not checked.

**TM-7** (black-box; must). Errors are written to standard error as
`ERROR: <message>` followed by a newline, nothing is written to standard
output, and the exit status is 1. On success nothing is printed and the exit
status is 0.

## 2. Operation words

**TM-8** (black-box; must). Each word is classified by its prefix, matched
case-sensitively in this order: `DEL:`, `DS:`, `RRA#`, `RRA:`, `DELRRA:`.
A word matches only if at least one character follows the prefix. Any other
word, including `DEL:`, `DS:`, `RRA#`, `RRA:` and `DELRRA:` with nothing
after them and lower-case spellings, fails with
`unparsable argument: <word>`.

**TM-9** (black-box; must). All words are classified and parsed, in argument
order, before the file changes. The first word that fails decides the error
and the file is left as it was.

**TM-10** (black-box; must). `DEL:name` names a data source by its exact,
case-sensitive name. A name that does not exist is ignored without error.
Naming the same source twice deletes it once.

**TM-11** (black-box; must). `DELRRA:index` reads the index the way C `atoi`
does on a 64-bit platform: optional leading blanks, an optional sign, then
decimal digits up to the first non-digit; no digits means 0; the value is
then reduced to a signed 32-bit integer. So `DELRRA:x` and `DELRRA:-0`
delete archive 0, `DELRRA:2junk` deletes archive 2, `DELRRA: 1` and
`DELRRA:+1` delete archive 1, `DELRRA:4294967296` deletes archive 0 and
`DELRRA:99999999999` names archive 1215752191. A negative result fails with
`DELRRA requires a non-negative, integer argument`.

**TM-12** (black-box; must). `RRA#index:<op><number>` reads an unsigned
decimal index, a colon, one operator character and an unsigned decimal
number. Each number may have leading white space (space, tab, line feed,
vertical tab, form feed or carriage return) and an optional sign, then one
or more decimal digits; reading stops at the first other character, so
`0x10` reads as 0. A magnitude below 2^64 is negated modulo 2^64 when the
sign is a minus; a magnitude of 2^64 or more gives 2^64 − 1 whatever the
sign. The result is reduced modulo 2^32. Text after the number is ignored.
`RRA#00:+1`, `RRA# 1:+1`, `RRA#+0:+1`, `RRA#-0:+1` and `RRA#1:+2junk` are
valid; `RRA#1:-+1` removes one row; `RRA#4294967296:+1` and
`RRA#4294967297:+1` grow archives 0 and 1; `RRA#18446744073709551616:+1`
names archive 4294967295, which matches nothing (TM-14);
`RRA#0:=4294967303` sets 7 rows; `RRA#0:=-1`, `RRA#0:=18446744073709551621`
and `RRA#0:=-18446744073709551621` all set 4294967295, which deletes the
archive (TM-31). The vectors use vertical tab and form feed for the white
space, since `cases.tsv` cannot hold a tab, line feed or carriage return.

**TM-13** (black-box; must). If the index, the colon, the operator or the
number cannot be read, the word fails with `Failed to parse RRA# command`
(for example `RRA#x`, `RRA#0`, `RRA#:+1`, `RRA#0:+`, `RRA#0:=`, `RRA#0:x`,
`RRA#0:+-`). If the operator is not `=`, `+`
or `-`, it fails with `Failed to parse RRA# command: invalid operation: <c>`
where `<c>` is the operator character, including a blank (`RRA#0: +1`).

**TM-14** (black-box; must). An `RRA#` index is compared with archive
positions as a signed 32-bit value, so an index of 2^31 or more (such as
`RRA#-1`) matches nothing.

**TM-15** (black-box; must). `DS:spec` and `RRA:spec` use the `rrdcreate(1)`
syntax and produce the same validation errors as `create`, for example
`invalid DS format`, `invalid DS type specified (FOO)`,
`Unrecognized consolidation function FOO`,
`Invalid xff: must be between 0 and 1`,
`Expected at least 4 arguments for RRA but got 3`,
`Invalid step 0: value must be positive` and
`Invalid row count 0: value must be positive`. Durations such as
`RRA:AVERAGE:0.5:1h:1d` are converted with the file's step (the new step
when `--step` is given). The texts come from the shared `create` parser and
are specified with it.

**TM-16** (black-box; must). `RRA#` and `DELRRA:` indices refer to the
archive positions of the file before the change, whatever other words are
given. Several words may name the same index; only the first of them in
argument order has any effect. `RRA#0:+5 RRA#0:+7` grows by 5;
`RRA#0:+5 DELRRA:0` grows by 5 and keeps the archive; `DELRRA:0 RRA#0:+5`
deletes it. An index with no archive is ignored without error.

## 3. Order of checks and errors

**TM-17** (black-box; must). After the words are parsed, the change is
checked in this order, and the first failure is reported with the file left
unchanged:

1. `--step` (section 8).
2. Data source deletions, then additions in argument order. An added name
   that equals a remaining source, or an earlier added one, fails with
   `Duplicate DS name: <name>`. A name freed by `DEL:` in the same command
   may be added again (`DEL:g DS:g:GAUGE:900:0:10` gives a new, empty `g`).
   The mapping syntax `DS:g=newg:...` reports `Duplicate DS name: g`.
3. Archive resizes and deletions.
4. Added archive definitions in argument order (`RRA:` parse errors).

So `DS:c:GAUGE:600:U:U RRA:FOO:0.5:1:1` and the reverse both report
`Duplicate DS name: c`, and `--step 7 DS:c:...` reports the step error.

**TM-18** (black-box; defect). When a `DS:` definition fails to parse and no
`RRA:` word is present, the reference still writes a new file containing the
partly parsed definition (uninitialised bytes) and then reports the parse
error with exit status 1. A replacement must report the same error text and
status and must leave the file unchanged. When an `RRA:` word is present the
reference reports the parse error without writing, which a replacement
reproduces.

**TM-19** (black-box; defect). When a valid `DS:` word is followed by one that
fails to parse (`DS:x:GAUGE:600:U:U DS:bad`), the reference reports
`Duplicate DS name: x`, because the failed definition still carries the
previous name. A replacement should report the parse error of the bad word
(`invalid DS format`) instead; either way the exit status is 1 and the file
is unchanged.

## 4. The rewritten file

A successful structure change writes a complete new file. These rules give
each part of it.

**TM-20** (black-box; must). Header: the cookie `RRD`, the version string
copied from the input, the standard float cookie, the data source count,
the archive count and the step. All other header bytes, including the bytes
after the version string and the 80 unused bytes at offset 48, are zero.

**TM-21** (black-box; must). The version string is never changed. Adding a
`DCOUNTER` or `DDERIVE` source to a version `0003` file leaves it `0003`.

**TM-22** (black-box; must). The last update time, seconds and microseconds,
is copied unchanged.

**TM-23** (black-box; must). Data source definitions: the kept sources, in
their original order, byte for byte, followed by the added sources in
argument order.

**TM-24** (black-box; must, with a mask). An added definition holds the name,
type, heartbeat, minimum and maximum that `create` would store for the same
specification, with zero bytes after the name and after the type string.
Byte 39 (the last byte of the type field) and bytes 64 to 119 (parameters
the basic types do not use) are not defined by the reference: they hold
leftover memory that varies from run to run (observed varying at offsets
64-67, 72-75, 88-91, 96-99 and 113-115). Comparisons mask these bytes. A
replacement should write zeros there.

**TM-25** (black-box; must). PDP state: kept sources keep their 112 bytes
unchanged. An added source gets `last_ds` = `U`, `unknown_sec` = *L mod S*
(using the step after any `--step` change), `value` = 0.0, and zero bytes
everywhere else.

**TM-26** (black-box; must). Archive definitions: the kept archives in their
original order, byte for byte except for the row count (and PDPs per row
under `--step`), followed by the added archives in argument order.

**TM-27** (black-box; must). Every archive in the result, kept or added, has
`cur_row` = *n − 1*, and its rows are stored in rotated order: the oldest
row first.

**TM-28** (black-box; must). CDP state of a kept archive: for a kept source
the 80 bytes are copied unchanged. For an added source, `value` is NaN,
`unknown_datapoints` is the number of whole steps already elapsed in the
current consolidation interval, `((L − (L mod S)) mod T) / S`, and all
other bytes are zero.

**TM-29** (black-box; must). Unknown values written by the change (added
source columns, unfilled rows, `value` fields set to NaN) use the platform's
default quiet NaN: `0x7ff8000000000000` on arm64 and aarch64, and
`0xfff8000000000000` on x86_64 (observed by the project's x86_64 oracle
runs). NaN values copied from the input keep their bits.

**TM-30** (black-box; must). The result has no bytes after the last row,
whatever the input had there.

## 5. Rows of kept archives

**TM-31** (black-box; must). The new row count of an archive is computed with
32-bit two's-complement arithmetic: `=N` gives *N*, `+N` gives *n + N* and
`-N` gives *n − N*, each taken modulo 2^32 and read as a signed 32-bit
value. A result of zero or less deletes the archive. So `RRA#0:-10` on a
10-row archive, `RRA#0:=0`, `RRA#0:=4294967295` and `RRA#0:=-1` all delete
it.

**TM-32** (black-box; must). Kept rows are written in rotated order. A source
deleted by `DEL:` loses its column; an added source gets an unknown column.

**TM-33** (black-box; must). Shrinking removes the oldest rows and keeps the
newest *n'* rows.

**TM-34** (black-box; must). Growing inserts the new rows before the oldest
kept row. They are filled from the input file by the back-fill rules of
section 6 (row times from TM-40) and are unknown where no value is found.

**TM-35** (reference-source-inspection, confirmed black-box; must, flagged as a
reference defect). When an archive is deleted, the rows of every later kept
archive are read from the wrong place in the input. The input's row data is
treated as one sequence of values, archive after archive. The rows of the
*k*-th kept archive are read starting at the position equal to the total
size (rows × input data sources) of the kept archives before it, not of all
the archives before it, and are then rotated using that archive's own row
count and `cur_row`. With `DELRRA:0` on a file whose archive 0 has 10 rows,
archive 1's rows therefore come from the first rows of the deleted archive's
data. The vectors pin this (`DELRRA:0`, `RRA#0:-10`, `DELRRA:1 DELRRA:0`).
The reads stay inside the input. A replacement reproduces it while byte
compatibility is the goal; fixing it is a deliberate divergence that must
update the vectors and this section.

**TM-36** (black-box; defect). `RRA#i:+N` with an *N* so large that *n + N*
reaches 2^31 or wraps (for example `+4294967291` or `+4294967295`) makes the
reference write past its buffers and die from a signal (SIGBUS on macOS,
SIGSEGV on Linux) with the file untouched. A replacement must fail with an
`ERROR:` message and exit status 1 and leave the file unchanged.

**TM-37** (reference-source-inspection; defect). `RRA#i:-N` whose
subtraction wraps to a positive count (for example `-4294967295` on a
10-row archive gives 11 rows) makes the reference write an archive whose
rows were never filled. Their content is undefined. A replacement should
reject such a count with a clean error; tests do not pin this case.

## 6. Back-fill of new rows

These rules fill the rows added by `RRA#i:+N` (or `=N` above the current
count) and every row of an archive added by `RRA:`. They read only the input
file (after the `--step` pass of section 8, when given).

**TM-38** (black-box; must). Only AVERAGE, MIN, MAX and LAST targets are
filled. A target with another CF keeps all new rows unknown. If the input has
no archives, nothing is filled.

**TM-39** (reference-source-inspection, confirmed black-box; must).
Candidates are the input archives whose CF equals the target's CF or is
AVERAGE. The archive being grown is itself a candidate (its input rows). The
candidates are tried in order of fewer PDPs per row first and, for equal
PDPs per row, more rows first.

**TM-40** (reference-source-inspection, confirmed black-box; must). New row
*r* (counting from 0 at the oldest new row) of a target with *n'* rows and
slot length *T* ends at *E − ((c − r) mod n')·T*, where *E* is the end of
the target's newest slot, *c* is a row pointer and the remainder is taken
in 0 to *n'* − 1 (so *c* − *r* = −1 gives *n'* − 1). For an added archive and
for a grown archive with no deleted archive before it, *c = n' − 1*, so the
new rows are the oldest slots of the target. For a grown archive at input
position *j* when archives before it were deleted, *c* is the `cur_row` of
the kept archive at output position *j*, which is a different archive:
its new row count minus 1, after its own resize. When that *c* is smaller
than *r*, the row wraps to an older slot: with *c* = 4 and *n'* = 15, new
rows 0 to 6 end 4, 3, 2, 1, 0, 14 and 13 slots before *E*. The vectors pin
this (`DELRRA:0 RRA#1:+4`, `DELRRA:1 RRA#4:+5`, and with the wrap
`DELRRA:0 RRA#1:+7`, `DELRRA:0 RRA#1:+3 RRA#2:-3`,
`DELRRA:0 RRA#1:+7 RRA#2:+1`, `DELRRA:0 RRA#6:+8`,
`DELRRA:1 DELRRA:2 RRA#4:+10`).

If output position *j* holds an added archive (kept archives come first,
so *j* is at or past their count) or no archive at all, the reference
reads a value it has not set, and the result varies between runs and with
the size of the environment: usually as if *c* were 0, sometimes as if it
were 1 to 13. A replacement may use *n' − 1* there; Rondi does, and tests
do not pin it.

**TM-41** (reference-source-inspection, confirmed black-box; must). The row
interval is *(start − 1, end]* with *start = end − T + 1*. For one candidate
with slot length *Tc*, *n_c* rows and pointer *c_c*, a time *t* is looked up
by rounding it up to a multiple of *Tc*; the result is the row that covers
it, or none if the rounded time is later than *L* or lies before the
candidate's oldest row. Then:

- If neither *start* nor *end* has a row, the candidate is skipped.
- If only *end* has a row, the range starts at the candidate's newest row
  (*c_c*) and runs forward, wrapping, to the end row. The newest row is
  therefore included even though it lies after the interval.
- If only *start* has a row, the range ends at the row before the newest,
  *c_c − 1*. When *c_c* is 0 that index is computed as
  *(2^64 − 1) mod n_c*: the last row when *n_c* is a power of two, but row
  0 for *n_c* = 5 and row 3 for *n_c* = 6. The `wrap3` and `wrap3b` vectors
  pin these.
- Otherwise the range runs from the start row to the end row.

The number of rows is *end_row − start_row + 1*, plus *n_c* if that is
negative; rows are read forward from the start row, wrapping at *n_c*.

**TM-42** (reference-source-inspection, confirmed black-box; must). For each
data source of the target and each new row, candidates are tried in order
until one yields a known value; later candidates are not consulted for that
source and row. A source added by `DS:` stays unknown. Within the chosen
range, unknown values are skipped and the rest are combined by the target's
CF:

- AVERAGE: an accumulator starts at the first known value times *Tc*; each
  later known value adds *value·Tc*; the result is the accumulator divided
  by *Tc* times the number of known values. Rows are weighted by the whole
  candidate slot even when only part of it overlaps the target row. The
  divisor is that product as an integer kept to its low 32 bits, read as a
  signed number: 1073741833 known values in 60-second slots divide by
  540, not 64424509980. RRDtool reaches this with the long ranges of
  TM-76 (which Rondi refuses past its read budget, TM-77) and with slots
  of 2^31 seconds or more.
- MIN and MAX: the smallest or largest known value.
- LAST: the last known value in the range's reading order, which with the
  wrap of TM-41 is not always the newest.

If every value in the range is unknown, the next candidate is tried. The
`xff` of target and candidate is not used.

**TM-43** (black-box; should, platform specific). The AVERAGE accumulation
of TM-42 is computed with a fused multiply-add (`value·Tc + accumulator`
rounded once) by the macOS arm64 build and with a separate multiply and add
by the Linux aarch64 and x86_64 builds. The x86_64 result was confirmed by
the CI oracle run against the Linux overrides. The two results differ in the last bit for some inputs
(vectors `base-rra-average-0-5-3-9`, `types-rra-average-0-5-2-20`,
`types-rra-average-0-5-5-6` and others carry Linux overrides for this). A
replacement matches the platform it runs on.

**TM-44** (black-box; should, platform specific). Candidates with the same
PDPs per row and the same row count have no defined order in the reference:
it is whatever the C library sort leaves. On Linux the input order is kept.
On macOS it is not always kept: in `ties.rrd`, whose 8 AVERAGE candidates
include two tied 2-PDP archives at input positions 2 and 3, position 3 was
tried first for `RRA#5:+10`. A replacement keeps input order on Linux; the
`ties` vectors carry Linux overrides where the platforms differ.

## 7. Consolidation state of added archives

**TM-45** (reference-source-inspection, confirmed black-box; must). For an
added archive, the *chosen candidate* is the first candidate of TM-39 that
either has one PDP per row or uses AVERAGE. For each data source:

- If there is no chosen candidate, or the source was added by `DS:`, the CDP
  state is as in TM-28: `value` NaN, `unknown_datapoints` =
  `((L − u) mod T) / S` where *u* is that source's `unknown_sec` after the
  change, and zero elsewhere.
- Otherwise all 80 bytes start at zero and are set as follows.

**TM-46** (reference-source-inspection, confirmed black-box; must). The
`primary_value` is read from the new file's row data treated as one
sequence of values: at position *R + D·(n' − 1) + i*, where *R* is the total
number of rows (not values) of the archives written before this one, *D* is
the output data source count and *i* the source index. With one data source
this is the archive's newest row; otherwise it is usually a value from an
earlier archive or a different source. The position always lies inside the
data already written.

**TM-47** (reference-source-inspection, confirmed black-box; must). Let
*end* be *L* when *L* is a multiple of *T*, else the next multiple of *T*
after *L*, and *start = end − T + 1*. Look up *start* in the chosen candidate
by the rule of TM-41; the end row is always the candidate's newest row.

- If *start* has no row, `secondary_value` is the chosen candidate's own
  `primary_value` for that source, and `value` and `unknown_datapoints`
  stay 0.
- Otherwise `secondary_value` is the candidate's value in the row before the
  start row (wrapping to the last row). Then each candidate row from the
  start row to the newest row, in order, is folded in as one PDP (when the
  start row is the oldest row, the one after the newest, that is every row,
  where the ranges of TM-41 read none; vectors `444` and `445`): an unknown
  value adds 1 to `unknown_datapoints`; a known value updates `value`, which
  starts at 0.0 rather than unknown: AVERAGE adds it, MIN and MAX keep the
  smaller or larger of `value` and it, LAST replaces `value`. Starting from
  0.0 means MIN of positive values stays 0.0 and MAX of negative values
  stays 0.0, as the `neg` vectors show.

**TM-48** (black-box; must). Rows of an added archive come only from TM-38 to
TM-44; its `cur_row` is *n' − 1* (TM-27).

## 8. `--step`

**TM-49** (black-box; must). The value of `--step` (or `-t`) is read like C
`atoi`. Zero, negative and non-numeric values disable the step change
without error.

**TM-50** (black-box; must). With a positive value *S'* and at least one
operation word, the old step must be a multiple of *S'* with *S / S' > 1*;
otherwise the command fails with
`invalid 'newstep' parameter. The newsize must divide the old step parameter without a remainder.`
An equal step is therefore an error.

**TM-51** (black-box and reference-source-inspection; must). The change runs
in two passes. First the whole file is rewritten with no operations (rows in
rotated order, `cur_row` = *n − 1*) and then stretched with *k = S / S'*:
the step becomes *S'*, every archive's PDPs per row is multiplied by *k*,
and for AVERAGE, MIN, MAX and LAST archives every `unknown_datapoints` is
multiplied by *k* as the double its 8 bytes spell: for counts below
2^52 / *k*, which is every count `update` writes, that is the integer
product, while a NaN, such as one `--aberrant-reset` moved there
([`holt-winters.md`](holt-winters.md) HW-35a), stays the same NaN
(vector `452`). PDP state, including `unknown_sec` and `value`, is not
changed. Slot lengths, and so row times, stay the same. The second pass
applies the operation words to that stretched file using the rules above,
with archive indices still meaning the original positions. Back-fill and CDP
preparation in the second pass read the stretched file, whose `cur_row`
pointers are all *n − 1*.

## 9. Replacing the file

**TM-52** (black-box; must). The new file is written under a temporary name
in the same directory and renamed over the original. The original's inode is
replaced, so a hard link keeps the old content and a symbolic link given as
the file name is replaced by a regular file while its target is left alone.
The permission bits of the original are applied to the new file; the owner
is the user running the command.

**TM-53** (black-box; must). If the temporary file cannot be created (for
example in a read-only directory), the command fails with
`Cannot create temporary file` and the original is unchanged.

**TM-54** (black-box; must). On success or failure no temporary file is left
in the directory.

**TM-55** (documentation, black-box; should). With `--daemon`, the cache
daemon is asked to flush the file, then makes the change itself from the
command line sent in its `TUNE` request, and is then asked to forget the
file. Concurrent updates through the daemon may be lost. The daemon answers
`0 Success` also when the words fail, and leaves the file unchanged then.
The request, the daemon's handling and Rondi's policies there are
`rrdcached.md` RC-92 and RC-93; they are not covered by these vectors.

**TM-56** (black-box; should). The original is held under an exclusive lock
from open until the replacement. A replacement uses a lock that conflicts
with both `flock` and POSIX record locks held by other processes, as
RRDtool's does on macOS. Linux lock semantics were not measured.

## 10. Edge cases

**TM-57** (black-box; should, platform specific). Deleting every data source
works on macOS and writes a file with no data sources. On Linux the
reference build fails in some of these cases, because it asks the C library
to resize a non-empty buffer to zero bytes and glibc returns no buffer. The
observed Linux results are:

| Result after the change | Linux outcome |
| --- | --- |
| no data sources, 2 or more kept archives | `Cannot allocate memory`, file unchanged |
| no data sources, 1 kept archive, no added archive | success, as on macOS |
| no data sources, 0 kept archives, no added archive | success, as on macOS |
| no data sources, 1 or more kept archives and an added archive | `out of memory` from the archive step when only one is kept; `Cannot allocate memory` when two or more are kept |
| no data sources, 0 kept archives and an added archive | `out of memory`, file unchanged |

A replacement states this table as an explicit rule per platform rather than
emulating an allocator. The Linux vectors carry overrides for these cases.

**TM-58** (black-box; must). Deleting every archive writes a valid file with
no archives. RRDtool's own `info` and `dump` abort on such a file; that is
their behavior, not tune's.

**TM-59** (black-box; must). Growing or shrinking an archive that does not
exist, deleting a data source that does not exist and `RRA#i:+0` or `=n`
with the current count all still rewrite the file (TM-27 rotation and the
other rules apply), with exit status 0.

**TM-60** (historical). Rondi refused Holt-Winters archives (`HWPREDICT`,
`MHWPREDICT`, `SEASONAL`, `DEVSEASONAL`, `DEVPREDICT`, `FAILURES`) in
structure changes, both when a word added one and when the file already
held one, with its own `... not supported by Rondi` error, and left the
file unchanged. The reference accepts them; section 12 (TM-68 to TM-74)
specifies the result, which Rondi now implements. The Holt-Winters header
options are implemented as [`holt-winters.md`](holt-winters.md) section 4
describes. `COMPUTE` data sources are specified in section 11 and are not
refused.

## 11. `COMPUTE` data sources

These rules describe structure changes on files that hold `COMPUTE`
(*computed*) sources and words that add one. Terms, node layout and
operator codes are those of [`compute.md`](compute.md) (CP-5, CP-6); *D*
is the number of data sources in the resulting file. All rules are
black-box: observed with RRDtool 1.11.0 on macOS arm64 and, unless stated
otherwise, identically on Linux aarch64 and x86_64. The examples use the
`compute` input of the vectors, whose sources are `a` (GAUGE), `b`
(COUNTER), `c = a,b,+`, `d` (GAUGE) and `e = c,d,*,2,/`.

**TM-61** (black-box; must). Apart from its definition, a computed source
takes part in every structure change exactly as an input source does:
`DEL:` removes it and its columns, a kept one keeps its PDP state, CDP
state and row values (TM-23, TM-25, TM-28, TM-32), its columns are filled
by back-fill (TM-38 to TM-44) and prepared for added archives (TM-45 to
TM-47) like any other source, and `--step` treats it like any other
(TM-51). A computed source added by `DS:` gets the state of TM-25 and
TM-28 (`last_ds` = `U`, `unknown_sec` = *L mod S*, PDP `value` = 0.0,
unknown CDP value), not the unknown PDP value `create` writes (CP-7), and
its column stays unknown. Changing each computed source of a file into a
`GAUGE` source and running the same words gives the same result outside
the definitions, for every word the vectors use.

**TM-62** (black-box; must, reference defect reproduced). Kept computed
definitions are copied byte for byte (TM-23), so their references are not
renumbered: a variable or `PREV(<name>)` node keeps the index it had, and
after deletions that index names whatever source now sits at that position
in the result. It can name the computed source itself, a source defined
after it, or no source at all (index ≥ *D*). Deleting a referenced source
is not an error, and deleting a computed source removes only it. On the
`compute` input, `DEL:b` gives `c = a,c,+`; `DEL:a` gives `c = b,c,+` and
`e = d,e,*,2,/`; `DEL:d` gives `e = c,e,*,2,/`; `DEL:a DEL:b` gives
`c = c,d,+` and leaves `e`'s second index past the end (TM-66).
[`compute.md`](compute.md) CP-12 assumes references to earlier sources;
TM-67 states what `update` does with the others.

**TM-63** (black-box; must). A `DS:<name>:COMPUTE:<expression>` word follows
the grammar and checks of CP-1 to CP-4 and CP-21, with names resolved
against the result instead of the earlier words of a `create` command:

- A variable or `PREV(<name>)` may name a kept source or a source added by
  an earlier `DS:` word of the same command. It is stored as that source's
  position in the result (kept sources in their order, then added sources
  in argument order, TM-23). `DEL:a DS:f:COMPUTE:b,2,*` stores `b` as 0.
- The source being defined, a source added by a later word, a source
  deleted by any `DEL:` word (deletions are applied first, TM-17, so the
  position of the `DEL:` word does not matter) and an unknown or
  differently cased name fail with `failed to parse computed data source`.
- In `DS:<name>=<other>:COMPUTE:...` the `=<other>` part is ignored, even
  when `<other>` names no source; the name is `<name>`
  (`DS:x=zz:COMPUTE:a,1,+` adds `x = a,1,+`). `<name>` does not resolve in
  its own expression (`DS:x=a:COMPUTE:x,1,+` fails).
- A lower-case type (`DS:f:compute:a,1,+`) and an empty expression fail with
  `invalid DS format`.

**TM-64** (black-box; must, with a mask). An added computed definition holds
the name at 0, `COMPUTE` at 20 with zero bytes after both, and from byte 40
the nodes of CP-5 ending with the end node (code 32). Byte 39 and every
byte after the end node are not defined by the reference: they hold
leftover memory, which in the observed runs was the same between runs at
some offsets and varied at others. Comparisons mask them (bytes
40 + 4·(n + 1) to 119 for *n* nodes before the end node); a 19-node
expression leaves nothing to mask. A replacement writes zeros there, as
`create` does.

**TM-65** (black-box; must). Errors of `COMPUTE` words:

1. The duplicate-name check of TM-17 step 2 comes first, over all `DS:`
   words, whatever their expressions: `DS:a:COMPUTE:zz,1,+` reports
   `Duplicate DS name: a`, and `DS:f:COMPUTE:zz,1,+ DS:a:GAUGE:120:U:U`
   reports `Duplicate DS name: a`.
2. Expression errors (the messages of CP-1 to CP-4) are reported only after
   the `--step` check and the `RRA:` words are parsed:
   `DS:f:COMPUTE:zz,1,+ RRA:FOO:0.5:1:3` reports
   `Unrecognized consolidation function FOO`, and `--step 7` reports the
   step error. Word syntax errors of TM-8 and TM-13 come before both.
3. Every added computed definition is checked, even after one has failed,
   and the message reported is that of the last failing one in argument
   order: `DS:f:COMPUTE:zz,1,+ DS:g:COMPUTE:a,1.5,+` reports
   `constants must be integers in the interval (-32768, 32767)` and the
   reverse order reports `failed to parse computed data source`. A
   definition that fails with `invalid DS format` before a failing
   expression is overridden the same way (`DS:bad DS:f:COMPUTE:a,1.5,+`
   reports the constant error). A failing expression after a valid `DS:`
   word reports its own message, not TM-19's duplicate name
   (`DS:g:GAUGE:120:U:U DS:f:COMPUTE:zz,1,+`).
4. When no `RRA:` word is given, the reference writes a new file holding
   the failed definition, then reports the error with exit status 1. This
   is TM-18's defect: a replacement reports the same text and status and
   leaves the file unchanged (expectation `refuse`). With an `RRA:` word,
   the reference reports the error without writing.

**TM-66** (black-box; must). `info`, `dump` and `restore` show a computed
expression as CP-8 describes, with each variable named by the source at
its stored index (TM-62). For an index *k* ≥ *D* the name shown is the text
found in the file at byte 128 + 120·*k* (where the *k*-th definition would
start), up to the first zero byte, without the 19-character limit of a
name: when that offset falls in the archive definitions it is the CF name
of archive *k* − *D* (`DEL:a DEL:b DEL:d` on the `compute` input shows
`e = AVERAGE,MAX,*,2,/`), and in the PDP state it can be a `last_ds` string
(`computewide` vectors, 28 digits). At or past the end of the file the name
is empty (`,1,+`); this was observed with the offset inside the file's last
memory page and is a should for offsets farther out.
An expression whose first node is `PREV(<name>)` makes RRDtool's `info`
and `dump` die from a signal, as CP-22 describes; the vectors avoid it.

**TM-67** (black-box; must, not pinned by vectors). `update` on a file
where a computed source refers to itself, to a later source or past the
end (TM-62) evaluates as follows; for references to earlier sources it
gives the results of CP-12.

- One `update` command keeps one value per data source for all its
  arguments, starting at 0.0.
- Each argument that completes at least one step runs one evaluation pass
  when the update is *whole* and two when it is *split*
  ([`update.md`](update.md) UP-20): one for the first completed step and
  one for the remaining steps. In whole seconds an update is split when
  the last update time before it is not a multiple of *S* and it completes
  more than one step; a last update less than one second before a step
  boundary (`T+59.5` with *S* = 60) leaves the update whole, so it runs
  one pass. The computed source's PDP from a pass is used for every step
  that pass covers. Arguments that complete no step change nothing here.
- A pass takes the sources in definition order. An input source's value
  becomes its PDP for the pass's steps (unknown included). A computed
  source's value becomes unknown, its expression is evaluated reading the
  current values, and the result becomes its value and its PDP.
- So a reference to the source itself reads unknown; a reference to a later
  source reads that source's value from the previous pass of the same
  command, or 0.0 if there was none; and an index ≥ *D* read 0.0 on all
  three platforms (a should).

Observed with `c = d,10,*` placed before `d`, step 60, GAUGE inputs and a
last update at a step boundary *T* (only `d`'s value is shown):

- One command `update f T+60:…:2 T+120:…:4` stores `c` = 0, then 20.
  Two separate commands store 0 both times.
- Heartbeat 300, one command `update f T+30:…:2 T+250:…:4`: the second
  argument starts after an unaligned update and completes four steps, with
  `d` = 3 for the first and 4 for the rest. `c` is 0 for the first and 30
  for the other three.
- Heartbeat 300, one command `update f T+60:…:2 T+250:…:4`: the second
  argument starts after an aligned update, so `c` is 20 for all three
  steps it completes.
- Heartbeat 120, one command `update f T+60:…:2 T+240:…:4`: `d` is unknown
  for the three steps of the second argument and `c` is 20 for all of
  them; a third argument then reads `d`'s unknown and stores unknown.
- With `c = c,1,ADDNAN` (a self reference) every step stores 1, and with
  `c = a,c,+` every step stores unknown.

## 12. Holt-Winters archives

These rules describe structure changes on files that hold Holt-Winters
archives and words that add one. All are black-box, observed with RRDtool
1.11.0 on macOS arm64 and, after the masks and NaN folding of the vectors,
identically on Linux aarch64 and x86_64. The examples use the `hw` input,
whose archives are `AVERAGE` (0) and the implicit group `HWPREDICT`,
`SEASONAL`, `DEVSEASONAL`, `DEVPREDICT`, `FAILURES` (1 to 5). Rondi
implements them; the vectors record them as `same` now that `HW_PENDING`
is off in the generator.

**TM-68** (black-box; must). Holt-Winters
archives take part in every rule above as classic archives do, except
where this section says otherwise. In particular a kept definition is
copied byte for byte (TM-26): no parameter is adjusted, and the
dependency index (parameter 3, [`create.md`](create.md) CR-35) is not
renumbered when `DELRRA` removes an earlier archive. `DELRRA:0` on the
`hw` input therefore leaves every link one past its partner, so links
name the wrong type or lie past the end; `DELRRA` of the prediction
archive leaves the other four linking to whatever follows. `update` then
behaves as [`holt-winters.md`](holt-winters.md) HW-26 and the Open
questions there describe.

**TM-69** (black-box; must). Rows. `RRA#i`
resizes a Holt-Winters archive by TM-31 to TM-35 and stores it rotated
with `cur_row` = *n − 1* (TM-27), whatever its type; the group's other
archives keep their row counts, so a SEASONAL archive may then hold a
different number of rows from its partner. New rows of a grown
Holt-Winters archive, and every row of an added one, are unknown, the
FAILURES rows included (TM-38: only AVERAGE, MIN, MAX and LAST targets
are filled).

**TM-70** (black-box; must). Sources. A deleted
source's CDP records and row column go from every archive (TM-28). For a
source added by `DS:`, each Holt-Winters archive gets the state
`create` writes ([`holt-winters.md`](holt-winters.md) HW-1) rather than
TM-28's: `HWPREDICT` and `MHWPREDICT` slots 2 to 5 unknown and slots 6
and 7 the integer 1; SEASONAL and DEVSEASONAL slots 2 and 3 unknown and
slot 6 the integer 1; DEVPREDICT slot 0 unknown; FAILURES all zero; the
other slots zero. Unknown is the platform's NaN (TM-29). The added
column of every row is unknown, the FAILURES rows included. The kept
sources' slots, the season counters (HW-17, kept in the first source's
slot) and the rows are unchanged.

**TM-71** (black-box; must). Added definitions.
A Holt-Winters `RRA:` word is read with the grammar of `create`
([`create.md`](create.md) CR-32 to CR-36) and appended after the kept
archives in word order:

- A `HWPREDICT` or `MHWPREDICT` word with no sixth field creates the
  implicit group of CR-36 right after it: SEASONAL, DEVSEASONAL,
  DEVPREDICT and FAILURES with the default parameters of CR-36, and
  links computed from the prediction archive's position in the result,
  as `create` computes them from its position in the new file.
- A sixth field makes the word explicit and is stored as its value
  minus one, as CR-35 says, whatever it holds: `smoothing-window=0.4`
  reads as 0 and is stored as 2^64 − 1, and no other archive is added.
  Every other CR-35 rule applies too: a seventh field fails with
  `Unknown error`, and the file is unchanged.
- A seasonal period of 0 adds SEASONAL, DEVSEASONAL and FAILURES
  archives of 0 rows. Their `cur_row` is 2^64 − 1, the *n − 1* of TM-27
  for *n* = 0, and their consolidation state is that of TM-73 with no
  row to fold (slot 0 unknown). RRDtool on x86_64 dies from SIGFPE
  instead; the differential tests skip it there
  ([`holt-winters.md`](holt-winters.md) HW-28). Structure changes to a
  file that already holds an archive of 0 rows are refused by Rondi
  (HW-28).
- `SEASONAL`, `DEVSEASONAL`, `DEVPREDICT` and `FAILURES` words add one
  archive each, with the link stored as the field minus one. A SEASONAL
  or DEVSEASONAL word without `smoothing-window` stores 0.05 (as
  `create` does for explicit definitions); the archives of an implicit
  group store 0.
- Structure words never raise the version string (TM-21), even when the
  result holds an `MHWPREDICT` archive or a stored smoothing window. A
  header option given in the same command still raises it as
  [`holt-winters.md`](holt-winters.md) HW-34 says (`--smoothing-window`
  makes it `0004`).

**TM-72** (black-box; must, with a mask). The `seasonal_smooth_idx`
(parameter 4) of each SEASONAL and DEVSEASONAL archive a word adds is a
value below its row count that varies between runs; within one command
the observed values were the same for every added archive. Kept archives
keep theirs. The vectors mask these 8 bytes, and do not record `info`
and `dump` (`dump` shows the value) for cases that add such archives.

**TM-73** (black-box; must). Consolidation state
of an added Holt-Winters archive: TM-45 to TM-47 apply as to a classic
archive, not HW-1. With one PDP per row the chosen candidate's newest
row is folded once, so `value` is that row's value (or
`unknown_datapoints` is 1), `primary_value` follows TM-46 and
`secondary_value` TM-47; every other slot is zero, including the
prediction state (slots 2 to 7) and the season counter. A later `update`
therefore starts from a known intercept, slope and count of zero
(HW-12), not from HW-12 case 1. Where TM-45 gives TM-28's state instead
(no chosen candidate, or a source added by `DS:` in the same command),
an added Holt-Winters archive gets the state `create` writes (HW-1), as a
kept one does for an added source (TM-70): observed for an implicit group,
`DEVPREDICT` and `FAILURES` added to a file whose only archive is a
two-PDP `MAX`, and in vector `400`.

**TM-74** (black-box; must). `--step`. TM-51
multiplies the PDPs per row of Holt-Winters archives by *k* as of any
other archive, but leaves their CDP records unchanged: their
`unknown_datapoints` is not multiplied, so the FAILURES history bytes are
kept. The definitions are otherwise kept, `seasonal_smooth_idx`
included. `update` then follows HW-22 for the stretched group. An equal
or non-dividing step fails as TM-50 says, and `--step` without an
operation word changes nothing, as for any file (vectors `402` and `403`,
which Rondi already matches).

## 13. File versions

**TM-75** (black-box; must). Structure words need a stored version, read
as `open.md` OP-6 reads it (the text up to the first NUL, as C `atoi`),
of 3, 4 or 5 at the time they run; `3`, ` 3`, `+3`, `3x` and `0005`
pass. Any other value, `0001`, `0002`, `-3` and `xy` among them, fails
with `direct modification is only supported for version 3, 4 or 5 of RRD
files. Consider to dump/restore before retrying a modification` and the
file unchanged, after the options of the same command have been applied.
The version that counts is the one the options left: `-s` and `-S` raise a
version 0001 or 0002 file to `0004` first (`holt-winters.md` HW-34a), and
the words then read the file in the layout it was opened with (HW-34b),
writing a version 0003 layout file whose live head holds the stored last
update and 0 microseconds. The written version is the stored text up to
its first NUL, padded with NULs (TM-21): `3`, ` 3` and `3x` stay as they
are, and `3` NUL `XYZ` is written as `3` (vectors `293` to `298`, `300`).

A version field whose 5 bytes hold no NUL (`0003X`) overflows RRDtool's
copy of it: on macOS the process is stopped, on Linux the file is
rewritten with the text `0003X`. Rondi refuses it with `unsupported RRD
operation: tune cannot change the structure of RRD version 0003X` and the
file unchanged (`COMPATIBILITY_DEFECTS.md` ID-008; vector `299`,
expectation `clean-error`).

## 14. Row pointers at or past the row count

**TM-76** (black-box; must). A kept archive whose `cur_row` *c* is at or
past its row count *n* is accepted, not reported as an error. Such a value
comes from a damaged file, or from `--aberrant-reset` on a version 0001 or
0002 file, which moves the CDP state over archive 0's `cur_row`
([`holt-winters.md`](holt-winters.md) HW-35a; with a classic archive last
it receives a double, such as `0x4042000000000000`). The steps that read
`cur_row` use it in two forms.

The rewrite of TM-27, and the first pass of `--step` (TM-51), use *c*
modulo 2^64: row *i* of the result, oldest first, is stored row
((*c* + 1 + *i*) mod 2^64) mod *n*. So *c* = 13 with *n* = 10 starts at row
4, and *c* = 2^64 − 5 reads rows 2, 3, 4, 5, 0, 1, 2, 3, 4, 5: rows 2 to 5
twice and rows 6 to 9 not at all. Shrinking and growing (TM-33, TM-34)
keep the newest rows of that sequence.

Back-fill (TM-41) and the consolidation state of added archives (TM-47)
use the *pointer* *p*: the low 32 bits of *c* read as a signed number, so
2^32 + 3 reads as 3, 2^64 − 5 as −5 and 2^40 + 997 as 997. Where those
rules name the candidate's row pointer:

1. The row that covers a time *a* slots before the newest is
   (*p* − *a*) mod *n*, with *p* − *a* computed in 32-bit signed
   arithmetic, wrapping, and the remainder taken in 0 to *n* − 1.
2. With only the end covered, the range starts at row *p* itself, not
   reduced modulo *n*, and holds *last* − *p* + 1 rows, computed in 32-bit
   signed arithmetic, wrapping, plus *n* if that is negative, and no row if
   it is still not positive. Row *p* is read first; it lies outside the
   archive when *p* < 0 or *p* ≥ *n* (TM-77). Reading goes on at
   (*p* + 1) mod *n*, with *p* + 1 taken as an unsigned 64-bit number (so
   2^64 + *p* + 1 when *p* is negative), and forward from there, wrapping
   at *n*.
3. With only the start covered, the range ends at row *p* − 1, computed in
   32 bits, wrapping, widened with its sign to 64 bits and taken modulo *n*
   as an unsigned number; for *p* = 0 that is TM-41's (2^64 − 1) mod *n*.
4. The fold of TM-47 runs from the start row to row *p*:
   *p* − *start* + 1 rows in 64-bit arithmetic, plus *n* if that is zero or
   negative, and no row if it is still not positive. A *p* past the row
   count therefore folds more than one pass over the rows (997 with
   *n* = 10 folds about a hundred passes), and a negative *p* below the
   start row usually folds none.

For a `cur_row` below both *n* and 2^31 these are the rules of TM-27,
TM-41 and TM-47. Every other rule applies unchanged, and the result holds
`cur_row` = *n'* − 1 (TM-27). A range of item 2 or a fold of item 4 can
hold close to 2^31 rows, which RRDtool reads one by one; Rondi refuses
such long reads (TM-77). Vectors `409` to `432`, `437`, `438`, `441` and
`446` to `453` pin these rules, `curpast`, `curwrap` and `curlong` with
*c* = 13, 2^64 − 5 (and 2^32 + 1 in archive 2) and 2^40 + 997, and
`curv1` through HW-35a.

**TM-77** (black-box; must, with a Rondi refusal). A row of item 2 outside
the archive is read from the file: from the 8 bytes stored at value
position *p*·*D* + *i* counted from the archive's first row, where *D* is
the input data source count and *i* the source, the position computed in
32-bit signed arithmetic, wrapping. A position before the archive lands on
an earlier archive's rows, the row pointers, the CDP or PDP state, the
definitions or the header (for the first archive of a one-source file
*p* = −1 reads the last archive's `cur_row` as a double, and a position
at offset 16 reads the float cookie); one after it lands on a later
archive's rows or on bytes after the last row. Those bytes are taken as a row value, known
or unknown, by the rules of TM-42. The 32-bit wrap can bring a far
position back: with 4 sources, *p* = −2^30 + 2 reads position 8.

Only a candidate that back-fill consults (TM-42) is read. When the bytes
lie before the start of the file or reach past its end, RRDtool reads
memory outside the file (zeros past the end in its last page, unrelated
memory before the start) or dies from a signal; a file whose read lands
before its start can give a result on macOS and SIGSEGV on Linux. Rondi
then fails with
`unsupported RRD operation: tune cannot change the structure of a file
whose archive row pointer leads outside it` and leaves the file unchanged
(`COMPATIBILITY_DEFECTS.md` ID-009; vectors `439`, `440`, `442` and `443`,
expectation `clean-error`).

Ranges and folds longer than their archive also have a read budget:
together, over the whole command, they may read at most as many rows as
the file holds 8-byte values. Ranges of a valid file are never longer than
the archive, so they do not count. A range or fold that would exceed the
budget is refused before any of its rows is read, with `tune cannot change
the structure of a file whose archive row pointers would read more rows
than the file holds` and the file unchanged. RRDtool reads every row: a
fold of 2^31 − 7 rows took 14 seconds for one added archive on a 1.7 KB
two-source file on macOS arm64, every further source and added archive
adds as much, and a file with many sources makes even short folds add up,
so a small file can hold the command for minutes. The refusal is part of
ID-009 (vectors `433` to `436`, whose folds run about a hundred passes
over a 10-row archive in a file of about 200 values, expectation
`clean-error`). Pointers a little past the row count or a little below
zero stay within the budget (vectors `409` to `431`); in 250 further
random files two were refused by it.

## Summary by class

Must reproduce exactly: TM-1 to TM-17, TM-20 to TM-35, TM-38 to TM-42,
TM-45 to TM-54, TM-58, TM-59, TM-61 to TM-67, TM-68 to TM-74, TM-75, TM-76
and TM-77 inside the file. Where
these touch file bytes the vectors compare whole files, masking only
TM-24's, TM-64's and TM-72's bytes and folding x86_64 NaN signs (TM-29).

Should reproduce: TM-43, TM-44 and TM-57 (per platform), TM-55 and TM-56.

Reference defects not to copy: TM-18 (write garbage then fail, also for
the `COMPUTE` errors of TM-65), TM-19 (misleading duplicate-name text),
TM-36 (crash on huge growth), TM-37 (unfilled rows after a wrapped shrink),
the unset value TM-40 reads when an added archive or no archive sits at
the grown archive's position, and the uninitialised bytes of TM-24 and TM-64. TM-35, TM-62,
TM-66 and TM-67 are deterministic reference defects that are reproduced.

## Known divergences

Current Rondi against RRDtool 1.11.0, as of this specification:

- TM-18: Rondi reports the parse error without writing the file
  (intentional; vectors `base-ds-bad`, `base-ds-9bad-gauge-x-u-u`,
  `base-ds-z-gauge-600-5-1`, expectation `refuse`).
- TM-19: Rondi reports `invalid DS format` where RRDtool reports
  `Duplicate DS name: x` (intentional; expectation `clean-error`).
- TM-36: Rondi fails with `ERROR: out of memory` where RRDtool crashes
  (intentional; expectation `clean-error`).
- TM-37: both write 11 rows for `RRA#0:-4294967295`, with different row
  content (undefined in the reference; not pinned).
- TM-40, an added archive or no archive at the grown position: RRDtool's
  result varies between runs; Rondi's is stable (not pinned).
- TM-71, files with an archive of 0 rows: RRDtool on macOS drops the
  empty archives a structure change keeps (TM-31) and on Linux aborts
  with heap corruption; Rondi refuses such changes with the file
  unchanged ([`holt-winters.md`](holt-winters.md) HW-28; safety
  divergence, test `crafted_files_stay_safe`).
- TM-72: Rondi stores `seasonal_smooth_idx` 0 in added season archives,
  inside the range RRDtool picks from at random (masked).
- TM-65 item 4: as for TM-18, Rondi reports a failing `COMPUTE` expression
  without writing the file (intentional; 22 vectors, expectation
  `refuse`).
- TM-75, a version field without a NUL: Rondi refuses where RRDtool
  overflows a buffer (safety divergence, ID-008; `holt-winters.md`
  vector `299`).
- TM-77, a row outside the file, or a range or fold longer than the
  archive and the file: Rondi refuses where RRDtool reads memory outside
  the file, dies from a signal or loops up to 2^31 times (safety
  divergence, ID-009; vectors `433` to `436`, `439`, `440`, `442`,
  `443`).

No other difference was found: Rondi matches the other vectors on macOS
arm64 and, with the Linux overrides, on Linux x86_64 and aarch64, where CI
also runs every case live against the pinned RRDtool build.

## Tests

- `crates/rondi-cli/tests/tune_modify_spec.rs` replays every vector against
  Rondi, runs them live against the pinned RRDtool when it is on `PATH`
  (always under `RONDI_REQUIRE_ORACLE=1`) and compares Rondi with it
  directly, and checks the file replacement rules of section 9.
- `crates/rondi-cli/tests/data/tune_modify/inputs/*.rrd` are input files
  created and updated by RRDtool 1.11.0 on macOS. They are frozen because
  `create` picks random initial rows. `compute.rrd` and `computewide.rrd`
  hold computed sources (section 11); `hw.rrd` holds an implicit
  Holt-Winters group (section 12).
- `cases.tsv` lists each case: id, input, Rondi expectation (`same`,
  `refuse`, `clean-error`, `unsupported`) and the tune arguments.
- `expected/<input>.vectors` holds, for every case on that input, the exit
  status, standard output, standard error, the resulting file (or an
  `unchanged` marker) and, for about a quarter of the cases and every
  `--step` case and every case on a file with computed sources, the `info`
  and `dump` text of the result. Sections are
  framed as `@@ <id> <section> <length>` followed by the bytes and a
  newline. `expected/<input>.linux.vectors` replace individual cases on
  Linux.
- `scripts/gen-tune-modify-vectors.py write` rebuilds everything from a
  local RRDtool 1.11.0. It runs each case three times with different
  environment sizes and fails if any byte outside the TM-24, TM-64 and TM-72 masks
  varies. `append` keeps the committed inputs and vectors and records only
  cases added since; it also rewrites the expectations in `cases.tsv`, which
  is how the `COMPUTE` cases and the Holt-Winters cases of section 12
  were switched on (`COMPUTE_PENDING`, `HW_PENDING`). The Rust tests mask
  the bytes of TM-24, TM-64 and TM-72.
- `crates/rondi-cli/tests/tune_compute_update_differential.rs` runs
  `update` on files whose computed sources `tune` left referring to
  themselves, to later sources and past the end, against RRDtool, and
  compares the files, `fetch` and `info` (TM-67, which the vectors do not
  pin).
- The inputs of section 14 are made by RRDtool and then changed by the
  generator: `patch-cur` stores a `cur_row`, and `v1` rewrites the file in
  the version 0001 layout (`curv1`). Before they were frozen, Rondi was
  compared with RRDtool on macOS arm64 on random files (one to three
  sources, one to four archives, pointers patched in each of the forms
  above, random structure words and `--step`, leaving out archives grown after a
  deletion (TM-40), and before the read budget of TM-77 was added): 2,000 files,
  no difference; Rondi refused 26 of them by TM-77,
  where RRDtool read past the end of the file (seven, which Rondi matches
  when the file is padded with zeros) or before its start (on Linux
  aarch64 the four of those tried die from SIGSEGV). On
  the vectors the Linux aarch64 image differs from macOS only in the
  AVERAGE rounding of TM-43 (overrides for `415` and `427`, and for `436`,
  which only the live RRDtool replay uses now that Rondi refuses it) and the
  x86_64 image also in its NaN sign (TM-29) and TM-24's masked bytes.
  `scripts/gen-tune-modify-vectors.py overrides --platform linux`, run in a
  Linux container with the pinned build, records the Linux overrides.
- TM-40 was settled on macOS arm64 by growing archives after deletions in
  random files (one to three sources, two to seven archives, other
  archives resized, archives added), each RRDtool run repeated with three
  environment sizes. In the 121 files where every grown archive had a kept
  archive at its position, RRDtool's result was stable and Rondi's file
  matched it byte for byte (42 of them differed before the change). Where
  an added archive or none sat there, RRDtool's result changed with the
  environment size in 97 of 239 files (and in 25 of 50 targeted probes).
