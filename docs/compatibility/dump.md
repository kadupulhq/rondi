# Dump and restore: the XML of a `.rondi` database

This specification describes the XML that `Store::dump`
(`crates/rondi/src/native_dump.rs`) writes for a `.rondi` database, the
document `rrdtool dump` writes for an `.rrd` file with the same
definition and updates, and how `Store::restore`
(`crates/rondi/src/native_restore.rs`) makes a `.rondi` database from such
a document. It was written from the `rrddump(1)` manual of
RRDtool 1.11.0 and black-box runs of `rrdtool dump`, `rrdtool restore` and
`rrdtool update`; no RRDtool source was read. The `.rrd` dump in
`crates/rondi/src/rrd_dump.rs` is written from the section below. The document's grammar as a reader
sees it is in [restore.md](restore.md).

## Terms

*S* is the database step and *lu* its last update time. An archive has
*p* PDPs per row, *D* = *p*·*S* seconds per row and *rows* rows, and its
newest row ends at *L* = ⌊*lu* / *D*⌋·*D* (fetch.md). A *value* is a
data value as dump prints it (DU-2).

## Rules

**DU-1** (documentation, black-box; must). The document starts with one of
three headers, chosen as `rrddump(1)` describes `--header`: `dtd` (the
default), `xsd`, or `none` (also `--no-header`). Each ends with the open
`<rrd>` tag, and the body after it is the same. Byte for byte:

- `dtd`: `<?xml version="1.0" encoding="utf-8"?>`, then
  `<!DOCTYPE rrd SYSTEM "https://oss.oetiker.ch/rrdtool/rrdtool.dtd">`, then
  `<!-- Round Robin Database Dump -->`, then `<rrd>`, one line each;
- `xsd`: the XML declaration, the comment, then `<rrd` with the attributes
  `xmlns="https://oss.oetiker.ch/rrdtool/rrdtool-dump.xml"` and
  `xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"` on its line and,
  on the next line after a tab,
  `xsi:schemaLocation="https://oss.oetiker.ch/rrdtool/rrdtool-dump.xml https://oss.oetiker.ch/rrdtool/rrdtool-dump.xsd">`;
- `none`: the comment, then `<rrd>`.

Parsing the option is the caller's; `Store::dump` takes the choice.

**DU-2** (black-box; must). A value is `NaN` when unknown and otherwise
`%0.10e` in RRDtool's own number formatter (format-strings.md FS-52):
`5.0000000000e+00`, `1.0000000000e+300`. Infinities print `inf` and
`-inf`. Bounds, the DS step value, the archive's `xff`, accumulator values
and row values are values.

**DU-3** (black-box; must). Times in comments are the local time in the
process's zone (`TZ`) as `YYYY-MM-DD HH:MM:SS ±hhmm`, the zone's offset
east of UTC: `2001-09-08 18:47:11 -0700`, `2001-09-09 07:17:11 +0530`.

**DU-4** (black-box; must). After the header the document has, with a tab
before each line at this level: `<version>0003</version>`,
`<step>S</step> <!-- Seconds -->`, `<lastupdate>lu</lastupdate> <!-- t -->`
with *lu*'s local time *t*, and an empty line. Then for each DS, in
definition order, a `<ds>` block indented by tabs as RRDtool writes it:
`<name> n </name>` and `<type> T </type>` with a space inside each tag,
`<minimal_heartbeat>`, `<min>` and `<max>` (values, `NaN` when unbounded),
an empty line, `<!-- PDP Status -->`, `<last_ds>`, `<value>` (the step's
known amount, NS-8) and `<unknown_sec> u </unknown_sec>` with spaces, then
`</ds>` and an empty line. `<last_ds>` is the DS's last reading (NS-19)
as its shortest decimal text cut to 29 bytes, or `U` when unknown. RRDtool
keeps the text whatever the bounds and the heartbeat: an `ABSOLUTE` DS with
maximum 1 updated with `500` shows `500`.

**DU-5** (black-box; must). Then `<!-- Round Robin Archives -->` and, for
each archive in definition order, an `<rra>` block: `<cf>`,
`<pdp_per_row>p</pdp_per_row> <!-- D seconds -->`, an empty line,
`<params>`, `<xff>` (a value) and `</params>` at the same indent, then
`<cdp_prep>` with one `<ds>` per DS holding `<primary_value>`,
`<secondary_value>`, `<value>` (the accumulator's *cv*, NS-13) and
`<unknown_datapoints>` (its *cu*), then the rows (DU-7) and `</rra>`. The
document ends with `</rrd>` and a newline.

**DU-6** (black-box; rondi policy). `.rondi` does not keep the primary and
secondary values, and writes both as `NaN`. For the archives `.rondi`
holds (`AVERAGE`, `MIN`, `MAX`, `LAST`), RRDtool writes them during an
update before reading them: in 450 random databases (one to three DS of
every kind, one to three archives of every function), restoring a dump with
those fields replaced by `NaN`, `0` or `-123.5` and applying the same
further updates gave the same dump, apart from those fields, as restoring
the dump unchanged. Holt-Winters archives read them, so this rule does not
cover them.

**DU-7** (black-box; must). `<database>` lists every row position of the
archive, oldest first: *rows* rows stamped *L* − (*rows* − 1)·*D* to *L*
every *D* seconds, each line a tab-indented
`<!-- t / stamp --> <row><v>…</v>…</row>` with the stamp's local time *t*
and one value per DS. A position the archive holds a row for (NS-11) shows
its values; any other position shows `NaN`, as RRDtool shows a row never
written.

## Restoring into `.rondi`

**DU-8** (restore.md; must). The document is read by the restore walk of
restore.md, with `range_check` as `rrdtool restore -r` (RS-23), so it is
accepted or refused, and its numbers are converted, as `rrdtool restore`
reads a named file. A refusal fails with RRDtool's message text
(`ling 19: get_xml_ulong from 'x' Invalid argument` for `<step>x</step>`
in a dump whose step is on line 6). Rondi policy: a message after which
RRDtool still writes the file (RS-6) also fails the restore.

**DU-9** (rondi policy). A `COMPUTE` DS (RS-70) or a Holt-Winters archive
(RS-71) fails with `RrdUnsupported`, as `.rondi` holds neither. The
database has the dump's step, last update, DS names, kinds, heartbeats and
bounds (`NaN` is unbounded), and archives' functions, PDPs per row, rows
and `xff`. A dump has no creation time, so the database's start is its
last update.

**DU-10** (rondi policy). A DS's step state is its `<unknown_sec>` and
`<value>` (`NaN` is unknown); an archive's accumulator for a DS is its
`<cdp_prep>` entry's `<value>` (`NaN` is unknown) and
`<unknown_datapoints>`, all zero when the entry is missing, as RRDtool
stores it (RS-24). The primary and secondary values are ignored (DU-6).

**DU-11** (rondi policy). The kept reading (NS-19) is the `<last_ds>` text
read as a decimal number, and unknown for `U` or a text that is not a
finite number. RRDtool keeps the text itself, so the two agree whenever
the text is the reading's shortest decimal form, as in any dump of updates
given in that form; for another text, such as `1.25e3`, a later `COUNTER`
or `DERIVE` amount may differ.

**DU-12** (rondi policy). The rows are stamped as DU-7 states, and the
archive holds them from the oldest row with a known value on; the
positions before it are not held, which fetch and dump show as unknown
either way. The restored state must hold the `.rondi` invariants checked
on import (NS-17), for example no more unknown seconds than the current
step has had, and the store's row limit; otherwise the restore fails with
`InvalidConfig`. Values are as the dump shows them, rounded to 11
significant digits, as they are for `rrdtool restore`.

## `rrdtool dump` of an `.rrd` file

DU-1 to DU-5 and DU-7 also describe `rrdtool dump` of an `.rrd` file. The
rules below say where each item comes from in the file, whose layout is in
`create.md` section 10 and whose state words are named in `update.md`
(Terms). They were found by black-box runs of `rrdtool dump` 1.11.0 and are
checked by `crates/rondi-cli/tests/rrd_read_differential.rs` and the vector
suites listed under Tests.

**DU-13** (black-box; must). The file is opened by `open.md`. The command
line, the `--header` choices and the optional output file are those of
`cli.md` CLI-32. DU-14 replaces DU-4's fixed `<version>0003</version>`,
and DU-16 replaces DU-7's stamps and its NS-11 positions.

The output file is opened as `cli.md` CLI-80 describes, before the input
is read. When it cannot be opened (a directory, a read-only file), `dump`
prints nothing and exits 0, even when the input is missing. Otherwise it
is emptied, and when the input then cannot be read (missing, a directory,
a bad cookie, a short file), the input error is printed, the command exits
1 and the output path is removed: a new or existing file and a FIFO are
deleted, and a symbolic link is removed while its target stays empty. When
the removal fails (an unwritable directory), the empty file stays and only
the input error is printed. Rondi does the same, except that an output that
is the input file itself, under any name, is refused before it is emptied,
and a device is never removed (`COMPATIBILITY_DEFECTS.md` ID-004). A file that
opens but holds an unknown DS type or CF still produces the whole
document, on standard output or in the output file, and then fails with
`unknown data acquisition function '<type>'` or
`unknown consolidation function '<cf>'`; Rondi does the same. When
several names are unknown, the error names the last unknown function, or
the last unknown DS type when every function is known; the name is the
text of DU-15, so a type with no NUL carries the bytes after its field
(probes on macOS arm64: unknown types in both DS and an unknown function
in archive 0 report the function; unknown types only report the second
DS; a 20-byte type `TTTTTTTTTTTTTTTTTTTT` followed by a heartbeat of 20
reports `'TTTTTTTTTTTTTTTTTTTT\x14'`). With
`--daemon` naming a daemon that cannot be reached, RRDtool writes the
whole document and then exits 1; Rondi reports the connection error and
writes nothing (Rondi policy: a dump the caller asked to flush first is
not written unflushed). Rondi sends the flush before it opens the output
file, so then the output file is left as it was; RRDtool opens it first,
and with a missing input reports only the input error and removes it.
Rondi streams the document, so an input that fails after the output file
was opened (a read error, or a file truncated while it is dumped) leaves
the part already written in the output file, and the command exits 1.

**DU-14** (black-box; must). `<version>` prints `0003` when the version
value of `open.md` OP-6 is 3 or less, and otherwise the version text as
stored: `0004`, `0005`, and also ` 4`, `+4`, `4zz` or `+005` (the open
vectors `v1`, `v2`, `ver-plus3`, `ver-0003x`, `ver0004`, `ver0005`,
`ver-5abc`, and probes).

**DU-15** (black-box; must). The items come from the file:

- `<step>`: the database step; `<lastupdate>`: the last update's whole
  seconds as a signed decimal (the microseconds are not shown).
- Per DS: `<name>` and `<type>` as the text of the definition's fields;
  `<minimal_heartbeat>`, `<min>` and `<max>` from the definition;
  `<last_ds>` the stored text (UP-13); `<value>` the PDP value *v* and
  `<unknown_sec>` the unknown seconds *u* of the PDP state.
- Per archive: `<cf>`, `<pdp_per_row>` and `<xff>` from the definition;
  per archive and DS, `<primary_value>`, `<secondary_value>`, `<value>`
  and `<unknown_datapoints>` are the CDP state's words 8, 9, 0 and 1.

How items print:

- **Integers** (`<step>`, `<minimal_heartbeat>`, `<unknown_sec>`,
  `<pdp_per_row>`, `<unknown_datapoints>`, the `D seconds` comment) print
  as unsigned 64-bit decimals: a stored heartbeat of −5 prints
  `18446744073709551611`. Only `<lastupdate>` and the row stamps are
  signed.
- **Doubles** print as DU-2 says, whatever the NaN's bits (`NaN`), except
  `<xff>`, whose NaN prints `nan` (`holt-winters.md` HW-4 value forms).
  −0, infinities and subnormals (`0.0000000000e-308`) print as DU-2 and
  `format-strings.md` FS-52 give them.
- **Text** (`<name>`, `<type>`, `<cf>`, `<last_ds>`, the version) is
  copied as raw bytes, without XML escaping: `<`, `&`, `"`, control bytes
  and bytes above 0x7F appear as stored. Each text runs from the start of
  its field to the first NUL byte, and bytes after that NUL are ignored.
  A field with no NUL is read on past its end until a NUL: a 20-byte name
  with no NUL continues into the type field, and a 30-byte `last_ds` with
  no NUL continues into the two padding bytes after it, the unknown-seconds
  word and on into the PDP value. Rondi policy: a text with no NUL
  before the end of the file ends there (the reference reads on into the
  zero-filled rest of its mapping, so the two agree unless the file
  length is a multiple of the page size; vector `dump-eof-nonul`), and a
  text kept for the error message of DU-13 or as a name in a `COMPUTE`
  expression is cut after 1 MiB; once the names copied into the file's
  expressions reach 16 MiB in all, every further copy shows the name only
  as the text of its field.
- **Long lines**: the `<name>`, `<type>` and `<last_ds>` lines are cut after their first 255 bytes, counting the
  leading tabs, the tags and the newline; a longer line loses its end and
  runs straight into the next line (black-box, macOS arm64, Linux aarch64
  and x86_64: a `last_ds` of 240 bytes prints as
  `\t\t<last_ds>`, the 240 bytes and `</la`; one of 300 bytes as 244 of
  them; a name or type run through the next definition also stops at 255
  bytes; vector `dump-line-cap`). The `<version>` and `<cf>` texts
  cannot grow that long in a file that opens; Rondi cuts their lines the
  same way. The `<cdef>` line of
  CP-9 is not cut (a 392-byte line was printed whole), and neither are
  row lines.

Holt-Winters archives print the items of `holt-winters.md` HW-4 and
`COMPUTE` sources those of `compute.md` CP-8 and CP-9.

**DU-16** (black-box; must). `<database>` prints every row of the archive,
starting at the row `open.md` OP-10 gives for `dump` (the row after the
current-row word counted in 32 bits, or row 0 when that is past the
archive or its wrapped offset misses it) and wrapping at
the end of the archive. Each value is the stored double: rows never
written are `NaN` because `create` filled them with unknowns (CR-44), not
because `dump` tracks them. The stamps use unsigned 64-bit arithmetic:
the archive step is *D* = *p*·*S* mod 2^64; the newest stamp is
*L* = *lu* − ((*lu* mod 2^64) mod *D*), with *lu* the last update's whole
seconds taken as an unsigned word; row *k* from the newest is stamped
*L* − *k*·*D* mod 2^64, printed signed. A last update of −15 with
*D* = 10 gives a newest stamp of −16, and a step of
6148914691236517206 with *p* = 3 gives *D* = 2. When *D* is 0 the result
is **undefined**; Rondi fails before writing anything, as it does for an
archive of no rows or rows past the end of the file (open.md OP-9). A
file with no data sources (left by `tune`) prints an empty `<row></row>`
per row; Rondi refuses one whose row count exceeds the file length,
since such rows take no space (Rondi policy).

**DU-17** (black-box; must). The local-time comments (DU-3) are printed
when the local year (in the process's zone) lies between −2147481748 and 2147485547, the years a
32-bit year count from 1900 can hold: a last update of
−67768040609740800 prints a year of −2147481748 in UTC, while in a zone
west of UTC the same time falls before that year. Outside that range the
comment is **undefined** (RRDtool prints unrelated digits). On Linux
(aarch64 and x86_64) the year above 2147483647 wraps: 21 December
2147485547 prints as year `-2147481749`, so only years up to 2147483647
print the same on every covered platform (vector `dump-lu-max`, 1 June
2147483647). The comment is the C library's local time and `%Y-%m-%d
%H:%M:%S %z` text; on macOS `%z` shows the zone's standard offset plus
an hour in daylight time rather than its local mean time offset
(`1800-05-31 16:07:02 -0800` in `America/Los_Angeles`). Rondi formats
the comments with the same C library calls, and a time the C library
cannot convert prints in UTC (Rondi policy).

## Tests

The `.rrd` dump is implemented in `crates/rondi/src/rrd_dump.rs`, whose
unit tests cover DU-15 and DU-16; the `dump-*` inputs of the open vectors
(`crates/rondi-cli/tests/data/open`, `scripts/gen-open-vectors.py`)
replay DU-13 to DU-17 against the reference.

`crates/rondi/tests/native_differential.rs` dumps each random `.rondi`
database and compares the text line for line with `rrdtool dump` of the
equivalent `.rrd` file, apart from the DU-6 lines. It also dumps a copy
part way through the updates, restores the text into `.rondi` and with
`rrdtool restore`, checks that the restored database dumps the same text,
applies the remaining updates to both and compares their dumps. Unit tests
in `crates/rondi/src/native_dump.rs` cover a new database, the headers,
the kept reading text and the time format, and those in
`crates/rondi/src/native_restore.rs` cover DU-8 to DU-12.
