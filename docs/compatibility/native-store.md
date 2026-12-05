# Native `.rondi` store behavior

This specification covers the database model of Rondi's own `.rondi` store:
what a definition may contain, how an update changes the stored state, and
which rows a fetch returns. The aim is that a `.rondi` database and an
RRDtool 1.11.0 file with the same definition, given the same updates, hold
the same rows. Byte layout is in `crates/rondi/src/native_log.rs`; the
durability rules are in [architecture.md](../architecture.md#first-format-decision).

Provenance: `rrdcreate(1)`, `rrdupdate(1)` and `rrddump(1)`, the
black-box rules of [update.md](update.md) and [create.md](create.md), and
black-box runs of RRDtool 1.11.0 recorded below. No RRDtool source was
consulted.

The store grows toward the RRDtool model in phases. Each rule below states
what the current phase accepts; definitions outside it are rejected with
`InvalidConfig` rather than stored with different behavior.

## 1. Definitions

**NS-1** (black-box; must). A definition has a step *S* > 0 seconds, a
start time, one or more data sources (DS), and archives.

**NS-2** (documented; must). A DS name is 1 to 19 characters from
`[A-Za-z0-9_]`, as `rrdcreate(1)` documents. Names are unique within a
database: RRDtool rejects a repeated name with `Duplicate DS name`.
RRDtool 1.11.0 also accepts `-` in a name, against its documentation;
`.rondi` follows the documented rule.

**NS-3** (black-box; must). A DS has a heartbeat greater than 0 seconds
(RRDtool rejects 0 with `value must be positive`), and an optional minimum
and maximum. When both are given, the minimum must be less than the
maximum; RRDtool rejects equal and reversed bounds with `min must be less
than max in DS definition`. RRDtool accepts infinite and NaN bounds;
`.rondi` requires finite bounds and expresses "no bound" by omitting it, so
every definition survives a JSON snapshot unchanged.

**NS-4** (phase limit). A DS is `GAUGE`, `COUNTER`, `DERIVE` or
`ABSOLUTE`; `DCOUNTER`, `DDERIVE` and `COMPUTE` are not supported. A
database has 1 to
64 archives, each with consolidation function `AVERAGE`, `MIN`, `MAX` or
`LAST`, *p* ≥ 1 PDPs per
row, 1 or more rows up to the store's row limit, and an xff *x* with
0 ≤ *x* < 1. RRDtool reads the same xff range (create.md CR-24) but also
stores NaN (CR-77); `.rondi` rejects NaN. An archive's row length
*D* = *p*·*S* seconds must be representable, as must the start of the row
holding the start time.

**NS-5** (black-box; must). A new database's last update time *s0* is the
start time. Each DS starts its step with an unknown value and *u* =
*start* mod *S* unknown seconds (create.md CR-42; `rrdtool info` shows
`unknown_sec = 7` for a start of `1700000007` and a 10-second step).

**NS-6** (compatibility; must). A database created through the
single-value interface (`DatabaseConfig`) has one `GAUGE` DS named
`value` with the given heartbeat and no bounds, and one `AVERAGE` archive
with 1 PDP per row, the given rows and xff 0.5.

## 2. Updates

**NS-7** (black-box; must). An update has a time *s1* later than *s0*
(RRDtool rejects an equal or earlier time) and exactly one reading per DS,
in definition order. A reading is a number or unknown. `.rondi` rejects
infinite and NaN readings with `InvalidValue`. It also rejects a finite
reading whose amount (NS-8), sum with the step's value, or completed value
(NS-9) would not be finite, which can happen only near the f64 limit. A
rejected update leaves the database unchanged.

**NS-8** (black-box; must). The interval is *i* = *s1* − *s0* seconds.
For each DS the *amount* *a* is unknown when the reading is unknown, when
*i* is greater than that DS's heartbeat (update.md UP-10), or when its
rate is below the DS's minimum or above its maximum (UP-18). For `GAUGE`,
*a* = *x* × *i*, where *x* is the reading, and the rate is *x* itself, not
*a* / *i*; for `ABSOLUTE`, *a* = *x* and the rate is *x* / *i* (UP-15), so
the same reading can pass or fail with the interval. `COUNTER` and
`DERIVE` amounts follow NS-19. `.rondi` uses a `GAUGE` or `ABSOLUTE`
reading as the given f64; RRDtool converts the reading's text
(UP-11), which gives the same value for every reading whose shortest text
it converts exactly.

**NS-19** (black-box; must). Every DS keeps its last reading, which
RRDtool keeps as text (update.md UP-13) and `rrdtool dump` prints as
`<last_ds>`: unknown in a new database and after an unknown reading, and
otherwise the reading, kept also when it is outside the DS bounds or an
exceeded heartbeat leaves the amount unknown (UP-10). A `COUNTER` or
`DERIVE` DS's amount is the reading's difference from the last one, computed by UP-12,
UP-16 and UP-18 on texts: the reading's text is the shortest decimal
text that reads back as the same f64 (`5`, `-0`, `18000002085647417000`),
and the last reading's text is that text cut to 29 bytes. So the first
reading's amount is unknown, a `COUNTER` decrease wraps by the UP-16
constants (`150` then `140` over 10 seconds is a rate of 429496728.5), a
change between a negative and a non-negative `DERIVE` text is unknown,
and a reading the UP-12 syntax rejects (`1.5`, `-3` or `-0` for
`COUNTER`; a fraction for `DERIVE`) fails the update with `InvalidValue`
when the heartbeat is not exceeded. A rejected update changes nothing,
including the kept readings; RRDtool keeps the texts of the sources
before the failing one (UP-13). The kept reading is `null` in a JSON
snapshot written before these kinds existed, and a `GAUGE` or `ABSOLUTE`
DS's is unknown in a file written before dump existed until its next
update.

**NS-9** (black-box; must). The update's step arithmetic follows update.md
UP-19 to UP-25 per DS with whole seconds (microseconds 0). In summary,
with *T0* and *T1* the starts of the steps holding *s0* and *s1*, and
*n* = (*T1* − *T0*) / *S*:

- *n* = 0: an unknown amount adds *i* to *u*; a known amount is added to
  the step's value *v* (or becomes it, when *v* is unknown).
- Otherwise the update is *split* when *n* ≥ 2 and *s0* is not on a step
  boundary, and *whole* otherwise. A whole update gives one value for all
  *n* completed steps; a split update gives a first value for the step
  that holds *s0* and one value for the other *n* − 1.
- A completed value is unknown when 2·*u* > *S*, using the *u* stored
  before the update, or when the heartbeat test fails: for a whole update
  *i* against the heartbeat, for a split update only the lead-in from
  *s0* to the first boundary. So an interval longer than the heartbeat
  still gives a known first value from the earlier known part of its step
  (UP-24).
- The arithmetic of each value, including the fused multiply-add and the
  order of subtractions, is as UP-21 and UP-22 state.
- After the update the step starting at *T1* holds the carry of UP-25.

**NS-10** (deviation). update.md UP-37 describes a defect in which the
step count wraps after 2³¹ steps. `.rondi` counts steps exactly; the two
differ only for gaps of more than 2³¹ steps (68 years at 1 second).

## 3. Archives, rows and fetch

Each archive is consolidated independently from the same PDPs; the
archives of a database differ only in their definitions.

**NS-11** (black-box; must). An archive keeps, for each DS, an
*accumulator* for the row in progress: a value *cv*, possibly unknown, and
a count *cu* of unknown PDPs. A new archive's accumulators have *cv*
unknown and *cu* = ((*L* − (*L* mod *S*)) mod *D*) / *S*, where *L* is the
start time: the PDPs of its first row that precede the start count as
unknown (create.md CR-45; for *L* = 1000000123, *S* = 7, `rrdtool dump`
of a new database shows `unknown_datapoints` 4 for *p* = 13 and 0 for
*p* = 5).

**NS-12** (black-box; must). The PDPs an update completes are
consolidated as runs of equal values, in time order (update.md UP-23): a
split update gives a run of one first value starting at *T0* and a run of
*n* − 1 later values starting at *T0* + *S*; a whole update gives one run
of *n* values starting at *T0*. Each run is consolidated into each
archive, and within it into each DS's accumulator.

**NS-13** (black-box; must). For a run of *m* PDPs of value *z* starting at
time *B*, with *c* = (*B* / *S*) mod *p* its position in its row and
*N* = (*c* + *m*) div *p* the rows it completes (UP-28, UP-29):

- *Folding* *k* copies of *z*: if *z* is unknown, *cu* grows by *k* and
  *cv* is unchanged. Otherwise, for `AVERAGE`, *cv* becomes *z*·*k* when
  unknown and fma(*z*, *k*, *cv*) otherwise, one operation for all *k*;
  for `MIN` and `MAX`, *cv* becomes *z* when unknown or when *z* is
  strictly smaller (`MIN`) or larger (`MAX`), so of −0 and +0 the first
  stays; for `LAST`, *cv* becomes *z* (UP-26).
- *Finishing*: unknown if *cu* > *x*·*p*. Otherwise, for `AVERAGE`,
  *cv* / (*p* − *cu*); for `MIN` and `MAX`, *cv*; for `LAST`, unknown when
  *z*, the PDP folded last, is unknown, and *cv* otherwise (UP-27). A row
  is only finished right after folding the run that completes it, so the
  PDP folded last is always that run's *z*.
- *N* = 0: fold *m* copies; nothing else changes.
- *N* ≥ 1: *K* = min(*N*, *rows*) rows are written. The first is the
  accumulator with *p* − *c* copies of *z* folded and finished; each of the
  other *K* − 1 is *z*. The accumulator is then reset, with *cu* = 0 and
  *cv* = 0 for `AVERAGE`, +∞ for `MIN`, −∞ for `MAX` and unknown for
  `LAST`, and (*c* + *m*) mod *p* copies of *z* are folded. A reset `MIN`
  or `MAX` accumulator therefore holds a known infinity until a known PDP
  is folded; JSON snapshots spell it `"inf"` or `"-inf"`, since JSON has
  no infinities, and validation accepts no other non-finite value.
- With *p* = 1 every run completes *m* rows, each *z*, and the accumulator
  keeps its created state.

**NS-14** (black-box; must). The rows a run writes take the last *K* of
the *N* slots it completes, oldest first, each stamped with its slot's
end. When *N* > *rows*, RRDtool still writes the finished first row into
the oldest of those positions, so that slot shows the first row's value
rather than *z* (UP-29, vectors `rows-capped*`); `.rondi` stores the same.
An archive keeps its newest *rows* rows; a long gap materializes only
those.

**NS-15** (black-box; must). An update whose accumulators or rows would
not be finite is rejected as NS-7 describes.

**NS-16** (compatibility; must). A fetch of one archive returns the DS
names, the archive's row length *D*, and its retained rows, oldest first.
The single-value fetch (`Store::fetch`) returns the first archive's rows
as points for a database with one DS, and rejects a database with more.
A range fetch (`Store::fetch_range`) reads the archive `rrdtool fetch`
would read for a consolidation function, window and resolution, and
returns every row of the window as [fetch.md](fetch.md) specifies.

## 4. Snapshots and existing databases

**NS-17** (compatibility; must). Snapshot version 2 holds the definition,
*s0*, each DS's *u* and *v*, and for each archive its accumulators and
rows. Version 1 snapshots and version 1
`.rondi` files, which held one DS's known seconds *k* and value sum *w*
for the current step, are read as *u* = (*s0* − *T0*) − *k* and *v* = *w*
when *k* > 0 (unknown otherwise), with the rows unchanged and the
accumulators in their created state (NS-11 with *p* = 1). A database with
the NS-6 shape is exported as a version 1 snapshot, so earlier releases can
import it; others are exported as version 2. Version 1 holds no kept
reading (NS-19), so such an export drops the `GAUGE` DS's, which only
dump's `<last_ds>` shows (dump.md DU-4).

**NS-18** (compatibility note). Before this specification, the native
engine discarded a whole closing step whenever the interval exceeded the
heartbeat, and judged a step by its known seconds rather than by *u*.
Rows written then keep their values; later updates follow NS-9. In a
differential run of 300 random single-DS sequences against RRDtool 1.11.0,
99 differed under the old rules and none differ under NS-9.
`crates/rondi/tests/native_differential.rs` compares random definitions
of 1 to 4 bounded data sources of any supported kind and 1 to 4 archives
of any consolidation function the same way, and each `COUNTER` and
`DERIVE` source's kept reading with `<last_ds>`, reading
every archive's rows and accumulators with `rrdtool dump`.
