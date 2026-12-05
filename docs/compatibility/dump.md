# Dump and restore: the XML of a `.rondi` database

This specification describes the XML that `Store::dump`
(`crates/rondi/src/native_dump.rs`) writes for a `.rondi` database, the
document `rrdtool dump` writes for an `.rrd` file with the same
definition and updates, and how `Store::restore`
(`crates/rondi/src/native_restore.rs`) makes a `.rondi` database from such
a document. It was written from the `rrddump(1)` manual of
RRDtool 1.11.0 and black-box runs of `rrdtool dump`, `rrdtool restore` and
`rrdtool update`; no RRDtool source was read. The `.rrd` dump in
`rrd_binary.rs` is not derived from it. The document's grammar as a reader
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

## Tests

`crates/rondi/tests/native_differential.rs` dumps each random `.rondi`
database and compares the text line for line with `rrdtool dump` of the
equivalent `.rrd` file, apart from the DU-6 lines. It also dumps a copy
part way through the updates, restores the text into `.rondi` and with
`rrdtool restore`, checks that the restored database dumps the same text,
applies the remaining updates to both and compares their dumps. Unit tests
in `crates/rondi/src/native_dump.rs` cover a new database, the headers,
the kept reading text and the time format, and those in
`crates/rondi/src/native_restore.rs` cover DU-8 to DU-12.
