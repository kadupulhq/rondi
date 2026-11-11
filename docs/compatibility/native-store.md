# Native `.rondi` store behavior

This specification covers the database model of Rondi's own `.rondi` store:
what a definition may contain, how an update changes the stored state, and
which rows a fetch returns. The aim is that a `.rondi` database and an
RRDtool 1.11.0 file with the same definition, given the same updates, hold
the same rows. Byte layout is in `crates/rondi/src/native_log.rs`; the
durability rules are in [architecture.md](../architecture.md#first-format-decision).

Provenance: `rrdcreate(1)` and `rrdupdate(1)`, the black-box rules of
[update.md](update.md) and [create.md](create.md), and black-box runs of
RRDtool 1.11.0 recorded below. No RRDtool source was consulted.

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

**NS-4** (phase limit). The only DS kind is `GAUGE`. There is exactly one
archive; its consolidation function is `AVERAGE`, it has 1 PDP per row,
1 or more rows up to the store's row limit, and an xff with
0 ≤ xff < 1. With 1 PDP per row, every xff in that range gives the same
rows (NS-12).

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
*i* is greater than that DS's heartbeat (update.md UP-10), or when the
reading is below its minimum or above its maximum (UP-18: for `GAUGE` the
reading itself is compared, not *a* / *i*). Otherwise *a* = *x* × *i*,
where *x* is the reading (UP-15).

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

## 3. Rows and fetch

**NS-11** (black-box; must). Each completed step is one row, stamped with
the end of its step, holding one value per DS. A database keeps its newest
*rows* rows; a long gap materializes only those.

**NS-12** (black-box; must). With 1 PDP per row, an `AVERAGE` row is the
step's value, and an unknown step is an unknown row for any xff below 1
(update.md UP-26 to UP-28 with one PDP).

**NS-13** (compatibility; must). A fetch returns the DS names and the
retained rows, oldest first. The single-value fetch (`Store::fetch`)
returns the same rows as points for a database with one DS, and rejects a
database with more.

## 4. Snapshots and existing databases

**NS-14** (compatibility; must). Snapshot version 2 holds the definition,
*s0*, each DS's *u* and *v*, and the rows. Version 1 snapshots and version 1
`.rondi` files, which held one DS's known seconds *k* and value sum *w*
for the current step, are read as *u* = (*s0* − *T0*) − *k* and *v* = *w*
when *k* > 0 (unknown otherwise), with the rows unchanged. A database with
the NS-6 shape is exported as a version 1 snapshot, so earlier releases can
import it; others are exported as version 2.

**NS-15** (compatibility note). Before this specification, the native
engine discarded a whole closing step whenever the interval exceeded the
heartbeat, and judged a step by its known seconds rather than by *u*.
Rows written then keep their values; later updates follow NS-9. In a
differential run of 300 random single-DS sequences against RRDtool 1.11.0,
99 differed under the old rules and none differ under NS-9.
`crates/rondi/tests/native_differential.rs` compares 250 random
definitions of 1 to 4 bounded data sources the same way.
