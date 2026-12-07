# Fetch: archive choice and the returned rows

This specification describes which archive `rrdtool fetch` reads for a
consolidation function, a window and a resolution, and which rows it
returns. It was written from the `rrdfetch(1)` manual of RRDtool 1.11.0
and black-box runs of `rrdtool fetch` and `rrdtool dump`; no RRDtool source
was read. The `.rondi` store follows it in `Store::fetch_range`
(`crates/rondi/src/queries.rs`), and the `.rrd` fetch in
`crates/rondi/src/rrd_fetch.rs` is written from it.

The manual says only that fetch "will try to match your request, but it
will return data even if no absolute match is possible". The rules below
were found by modeling candidate rules and comparing each with
`rrdtool fetch` on random databases: step 1, 5, 10 or 60 seconds, one to
four `AVERAGE` or `MAX` archives in random order with 1, 2, 3, 6, 12 or
30 PDPs per row and 5 to 100 rows, up to 3000 updates, and windows before,
across and after the last update with random resolutions. The model below
chooses the same archive and stamps as all 5,750 of those fetches, and the
same values in all 2,000 whose values were compared with `rrdtool dump`;
the alternatives listed under FE-3 do not.

## Terms

*S* is the database step and *lu* its last update time. An archive has
*p* PDPs per row, *D* = *p*·*S* seconds per row, and *rows* rows. Its
*last row end* is *L* = ⌊*lu* / *D*⌋·*D*, the end of the newest row
written. A fetch asks for a consolidation function, a start *s*, an end
*e* and a resolution *r* in seconds.

## Rules

**FE-1** (black-box; must). The resolution is positive; `rrdtool fetch -r 0`
fails with `ERROR: resolution: value must be positive`. The start may not
be after the end: *s* > *e* fails with
`ERROR: start (<s>) should be less than end (<e>)`, and *s* = *e* is
accepted and returns one row.

**FE-2** (black-box; must). The *candidates* are the archives whose
consolidation function is the requested one, together with every archive
with *p* = 1 whatever its function, since a one-PDP row is the PDP under
every function. This fallback holds only between `AVERAGE`, `MIN`, `MAX`
and `LAST`: a `MAX` fetch does not read a one-PDP `HWPREDICT` archive, and
a `HWPREDICT` fetch does not read a one-PDP `AVERAGE` archive (black-box
probes of RRDtool 1.11.0 and `csrc_header.rs`). A `MAX` fetch of a
database whose only archives are `AVERAGE` with *p* = 3 and `AVERAGE`
with *p* = 1 reads the second. With no
candidate the fetch fails with
`ERROR: the RRD does not contain an RRA matching the chosen CF`.

**FE-3** (black-box; must). A candidate *covers* the times from
*L* − *rows*·*D* to *lu*: it *fully covers* the window when
*L* − *rows*·*D* ≤ *s* and *lu* ≥ *e*, and its *overlap* is
min(*e*, *lu*) − max(*s*, *L* − *rows*·*D*), which is zero or negative
when the window lies outside it. Ending the coverage at *L*, at *L* + *D*,
or starting it at *lu* − *rows*·*D* each disagrees with `rrdtool fetch`
on some of the random cases.

**FE-4** (black-box; must). If some candidates fully cover the window,
the fetch reads the one whose *D* is nearest *r*. Otherwise it reads the
candidate with the largest overlap, and among equal overlaps the one whose
*D* is nearest *r*. These are one rule: a candidate fully covers the
window exactly when its overlap is *e* − *s*, the largest possible, so
the fetch reads the candidate with the largest overlap and then the
nearest *D*. Remaining ties go to the archive defined first: with
archives of 60 s and then 30 s rows, `-r 45` reads the 60 s archive, and
with the opposite order the 30 s one.

**FE-5** (black-box; must). The result has step *D* of the archive read.
Its rows are stamped at the ends of their intervals, from
⌊*s* / *D*⌋·*D* + *D* to ⌊*e* / *D*⌋·*D* + *D* every *D* seconds, so a
window that starts or ends inside a row covers that whole row (graph.md
GR-48 states the same stamps). A row's values are the archive's row
ending at its stamp when the archive still holds that row, and unknown
otherwise: before the archive's oldest row, after *L*, and for rows never
written.

**FE-6** (rondi policy). `Store::fetch_range` takes the window and
resolution as numbers; parsing at-style times and resolution suffixes is
the caller's. A fetch whose result would have more than 10,000,000 rows,
or whose stamps would not be representable, is refused. This bounds the
native store only; `.rrd` fetches for graphs are not limited (graph.md
GR-92).

## The `rrdtool fetch` command on an `.rrd` file

FE-1 to FE-5 also describe `rrdtool fetch` on an `.rrd` file. These rules
add what the command does around them. They were found by black-box runs
of `rrdtool fetch` 1.11.0 and are checked by
`crates/rondi-cli/tests/rrd_read_differential.rs` and the `cli-commands`
vectors.

**FE-7** (documentation, black-box; must). The synopsis is
`rrdtool fetch <file> <CF> [options]`, with the options of `cli.md`
(`--resolution|-r`, `--start|-s`, `--end|-e`, `--align-start|-a`,
`--daemon|-d`). Fewer than two words after the options fail with
`Usage: rrdtool fetch <file> <CF> [options]`. The CF must be the exact
name of a consolidation function: `AVERAGE`, `MIN`, `MAX`, `LAST` or one
of the Holt-Winters names `HWPREDICT`, `MHWPREDICT`, `SEASONAL`,
`DEVSEASONAL`, `DEVPREDICT` and `FAILURES` (which FE-2 then matches only
against archives of that function). Anything else, lower case included,
fails with `unknown consolidation function '<CF>'`. The file is opened by
the rules of `open.md`.

**FE-8** (documentation, black-box; must). `--start` and `--end` are
at-style times (`time-spec.md`). The end defaults to now and the start to
`end-1d`, 86400 seconds earlier. Each may be given relative to the other;
both relative fails with
`the start and end times cannot be specified relative to each other`.
`--resolution` is a duration in seconds with the suffixes of `cli.md`;
without it *r* is the database step *S*.

**FE-9** (documentation, black-box; must). `--align-start` matters only
together with `--resolution`. With both, the start and the end are each
moved down by *s* mod *r* before the archive is chosen, and the fetch then
behaves as FE-2 to FE-5 with the moved window: 878 random windows over
steps of 10, 60 and 300 seconds and resolutions from 1 to 3600 seconds,
with and without `--align-start`, all agree with this. Without
`--resolution`, `--align-start` changes nothing (300 of 300 windows).

**FE-10** (black-box; must). The rows of the archive read are taken in age
order starting after its current-row word, as `open.md` OP-10 states for a
word outside the archive. The output is printed by `cli.md` CLI-66; the
command prints every row of the result, with no limit on their number.

**FE-11** (rondi policy). The library calls that collect the result of an
`.rrd` fetch in memory (`fetch_rrd_file` and `fetch_rrd_open_file`)
refuse a result of more than 10,000,000 rows, before reading any row, with
`RRD fetch range exceeds the 10 million row safety limit`, because they
hold every row with a value per data source. The streaming calls
(`fetch_rrd_rows` and `fetch_rrd_open_rows`) are not limited: the command
of FE-10 prints every row, and rrdcached `FETCH` applies its own limit
(RD-017). `graph`, `graphv` and `xport` use neither: each DEF keeps the
values of its one data source, eight bytes per row, read from the file
in blocks, with no limit on the rows (graph.md GR-92).

**FE-12** (black-box; must). A fetch names each data source by the
first 19 bytes of its name (`open.md` OP-12), cut even inside a UTF-8
character. The `fetch` header (`cli.md` CLI-66), DEF lookups
(`graph.md` GR-113) and the rrdcached `FETCH` reply's `DSName:` line use
these names; a 19-byte name and its 25-byte overrun both appear as their
first 19 bytes.

## Tests

`crates/rondi-cli/tests/rrd_read_differential.rs` compares random
`.rrd` fetches, with and without `-r` and `-a`, between RRDtool and Rondi.
`crates/rondi/tests/native_differential.rs` fetches random windows,
consolidation functions and resolutions from the random `.rondi`
databases it builds and compares the step, stamps and values with
`rrdtool fetch` on the equivalent `.rrd` file. Unit tests in
`crates/rondi/src/queries.rs` cover FE-1 to FE-6, and those in
`crates/rondi/src/rrd_fetch.rs` the `.rrd` fetch and `first`.
