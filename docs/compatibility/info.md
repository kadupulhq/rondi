# Info: the items of a `.rondi` database

This specification describes the text `Store::info`
(`crates/rondi/src/native_info.rs`) prints for a `.rondi` database: the
text `rrdtool info` prints for an `.rrd` file with the same definition and
updates. It was written from the `rrdinfo(1)` manual of RRDtool 1.11.0,
[cli.md](cli.md) CLI-68 and black-box runs of `rrdtool info`; no RRDtool
source was read. The `.rrd` info in `rrd_binary.rs` and the CLI is not
derived from it.

## Rules

**IN-1** (cli.md CLI-68; must). One `key = value` line per item, in this
order: `filename`, `rrd_version`, `step`, `last_update`, `header_size`;
for each DS in definition order `ds[<name>].index`, `.type`,
`.minimal_heartbeat`, `.min`, `.max`, `.last_ds`, `.value` and
`.unknown_sec`; for each archive `rra[<i>].cf`, `.rows`, `.cur_row`,
`.pdp_per_row` and `.xff`, then for each DS `rra[<i>].cdp_prep[<j>].value`
and `.unknown_datapoints`. Each line ends with a newline and nothing
follows the last one. `filename` is the text the caller passes, quoted,
as `rrdtool info` quotes the path it was given; `rrd_version` is `"0003"`.

**IN-2** (black-box; must). Strings are quoted (`"GAUGE"`, `"AVERAGE"`)
and counts are plain decimal. Other numbers are `NaN` when unknown, `inf`
and `-inf` for infinities, and otherwise C `%0.10e` as the C library
prints it, correctly rounded, unlike dump (dump.md DU-2): a minimum of
`-0` prints `-0.0000000000e+00` and `1e-310` prints `1.0000000000e-310`,
where dump prints `0.0000000000e+00` and `0.0100000000e-308`.

**IN-3** (black-box; must). The items have the values dump shows
(dump.md DU-4, DU-5): `.last_ds` is the kept reading's text, quoted, or
`"U"`; `.value` and `.unknown_sec` the DS's step state; the `cdp_prep`
items an archive's accumulators.

**IN-4** (black-box; must). `header_size` is the size of the `.rrd` file
`rrdtool create` would write for the definition, up to its rows
(restore.md RS-50): 128 + 232 per DS + 128 per archive + 16 + 80 per DS
per archive. Two DS and two archives give 1184.

**IN-5** (black-box; rondi policy). `rrdtool create` puts each archive's
newest row at a random position of its ring (five creates of one
definition gave positions 21, 43, 59, 2 and 72 of 100), and the position
advances by one per row written. `.rondi` has no ring, so `.cur_row` is
the number of whole rows of *D* seconds from the epoch to the last update,
modulo the archive's rows: it also advances by one per row, but agrees
with RRDtool only by chance.

## Tests

`crates/rondi/tests/native_differential.rs` compares `Store::info` of each
random `.rondi` database with `rrdtool info` of the equivalent `.rrd` file
line for line, apart from the IN-5 lines. Unit tests in
`crates/rondi/src/native_info.rs` cover a new database's first and last
lines, the number forms and IN-5.
