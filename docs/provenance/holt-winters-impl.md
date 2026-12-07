# Holt-Winters info, dump and update (implementation)

- Branch: `feat/holt-winters-impl`, based on `origin/main` at `47cca1f`.
- Pull request: not yet opened.
- Replaces: new feature. Completes the implementation context of
  [`holt-winters-clean-room.md`](holt-winters-clean-room.md), which covers
  the specification phase.

## Method

Behavior-first, as in `AGENTS.md`. The specification
(`docs/compatibility/holt-winters.md`) and the `hw` vectors
(`crates/rondi-cli/tests/data/hw`) came first; each implementation task
received them and the task plan, and nothing else about RRDtool.
Gaps found during implementation went back to a black-box investigation,
then into the specification, then into a vector, and only then into code.

## Sources

- The specification sections HW-1 to HW-21 and HW-30 to HW-36, and
  `update.md`, `create.md`, `restore.md`.
- The published method (Brutlag, USENIX LISA 2000) and the man pages.
- Black-box runs of RRDtool 1.11.0 on macOS arm64 (and the Linux aarch64
  oracle container): output, exit status and file bytes.
- Independently constructed inputs: byte-patched copies of the committed
  `hw` inputs (versions, NaN parameters, window lengths, dependency
  links) and random series.

No RRDtool C source was opened by any context. No other session's model
or the old update path was read.

## Investigation and implementation separation

- Investigation (specification author, a separate session): HW-3 and
  HW-4 `info` and `dump` output, the HW-18 version rule, HW-5 window
  limit, HW-12a (non-positive divisors) and the unknown intercept and
  slope rules (HW-12), all black-box.
- Implementation (one fresh AI agent session per task, dispatched by the
  controller): tasks 2 to 6b, from the specification and vectors.
  Task 6 also probed the dependency links black-box, patching the link
  of one or two archives in the committed inputs: 262 runs (68
  single-link variants, 194 DEVPREDICT by FAILURES pairs) matched
  RRDtool in output, exit status and bytes. The Task 6 review ran 264
  random series on all 22 `hw` inputs: 253 matched, and the 11 that did
  not (all `hwnan`) were specified and fixed in Task 6b, whose reruns on
  `hwnan` and `mhwsm10` matched 288 of 288.
- Review: separate sessions, black-box only.

## Commits (`git log 47cca1f..HEAD`)

`124f620`, `6a91879`, `8c90ecb` (specification and vectors);
`ce9f929` (raw words), `29228af` (info), `59d5a8c` (dump);
`03d0865`, `a3b3a0b`, `2c17daa` (runs of one PDP, refusal reporting,
HW-17 wording); `20d830b`, `ef7ed2a` (runs and smoothing pass);
`ebc1ed1`, `93c8be7`, `cd870be` (unknown intercept and slope,
non-positive divisors, window below the period).

## Vectors

`cases.tsv` holds 217 cases: 111 `same`, 100 `unsupported` (all `tune`;
promoted to `same` by the create and tune work below),
6 `clean-error` (window lengths above 28, HW-5) and 0 `divergent`.
The Linux x86_64 overrides for cases 205 to 216 are pending: docker was
unavailable. The x86_64 CI job will arbitrate.

## Exposure

None known. No context saw RRDtool C source.

## Documented divergences

- Smoothing window f of 2 or more (crafted files only): RRDtool smooths
  with a result Rondi does not reproduce; Rondi leaves the archive
  unsmoothed.
- Damaged files: SEASONAL rows past the end of the file are read as
  unknown and the update fails with the `writing rrd` error of UP-38.
  Season moves in runs are not checked against the row count; unpinned.

## Create and tune (0.2)

- Branch: `feat/holt-winters-create-tune`, based on `origin/main` at
  `1fadbd7`; plan `docs/superpowers/plans/2026-11-10-holt-winters-create-tune.md`.
- Method: one inline session, from `create.md` section 8 (CR-32 to
  CR-36, CR-52), `holt-winters.md` HW-1, HW-2 and HW-30 to HW-35,
  `tune-modify.md` TM-4 and the `create`, `hw` and `rrdcached` vectors.
  The gaps (field readers, check order, implicit group links, template
  state, history byte counts, which archives each option tunes, the
  version raise) were settled by black-box runs of RRDtool 1.11.0 on
  macOS arm64 and the `rondi-oracle` Linux x86_64 and aarch64 images,
  written into the specification, then into vectors, then into code.
- Code: `crates/rondi/src/rrd_definitions.rs` (Holt-Winters archive
  definitions), `rrd_create.rs` (layout, HW-1 state, templates),
  `hw_tune.rs` (new; HW-30 to HW-35), the CLI `tune` arms and rrdcached's
  `TUNE` (`crates/rondi-server/src/rrdcached/tune.rs`), which share the
  library code.
- HW-2 choice: Rondi stores `seasonal_smooth_idx` 0, where RRDtool stores
  a value that depends on the creation time; the `create` vectors mask
  that slot.
- CR-35 rejections: RRDtool accepts four malformed archive definitions
  and writes files it cannot use (a zero period, links to missing
  archives, extra fields). Rondi rejects them with its own errors
  (`create.md` CR-div-hw-defects); cases 317, 318 and 332 are
  `clean-error`, and case 314, whose RRDtool result is not
  deterministic, stays `undefined` with a unit test of the rejection.
  Superseded: Rondi now stores them as RRDtool does (see "Unchecked
  definitions" below).
- Vectors after the change: `create` cases with Holt-Winters archives are
  `same` except the CR-35 ones; the 100 `hw` `tune` cases are `same`
  (211 `same`, 6 `clean-error`, 0 `unsupported`, 0 `divergent`);
  rrdcached `create-046` expects RRDtool's success, and
  `tune_holt_winters_options_like_rrdcached` compares 14 `TUNE` sessions
  with upstream rrdcached.
- Commits: `847c74c` (specification and vectors), `40ed51c` (create),
  `7f23f5a` (tune options and rrdcached `TUNE`).
- Divergent cases: none beyond the CR-35 rejections and HW-2.
- Exposure: none. No context opened RRDtool C source.

## Tune structure changes

- Branch: `fix/hw-tune`, based on the specification branch
  `docs/holt-winters` (#210).
- Method: one implementation session given `tune-modify.md` section 12
  (TM-68 to TM-74), `holt-winters.md`, `create.md` section 8 and the
  `hw` tune vectors; no RRDtool C source was opened. One gap the
  specification left (the state of an added Holt-Winters archive when
  TM-45 gives TM-28's state) was settled by black-box runs of RRDtool
  1.11.0 on macOS arm64 and written into TM-73.
- Code: `crates/rondi/src/tune_modify.rs` (Holt-Winters CFs in the
  model, HW-1 state for added sources, unfilled rows, unstretched CDP
  records, `create`'s parser for added words), `holt_winters.rs` (HW-1
  state shared with `create`), `rrd_definitions.rs` (refusal removed).
- Vectors after the change: the 32 Holt-Winters `tune` cases that were `unsupported` are `same` (34 in all);
  the Rust tests mask TM-72's `seasonal_smooth_idx`.
- Divergent cases: the CR-35 rejections apply to `tune` words too; Rondi
  stores `seasonal_smooth_idx` 0 in added season archives (TM-72).
- Exposure: none.

## Section 5 in `update` (HW-22, HW-24 to HW-26)

- Method: implemented from `holt-winters.md` section 5 and black-box runs
  of RRDtool 1.11.0 (macOS arm64, and the Linux x86_64 oracle image). New
  rules found by probing were written into the specification first, in
  implementation-neutral language: the views of the prediction state each
  reader takes in file order (HW-25), DEVPREDICT reading a later archive's
  word 2 before the PDP, detached season archives, the prediction reading
  the archive its link names, and the smoothing-pass failure (HW-26).
- Probes: `updatev` and `dump` of patched and `tune DELRRA` files, one
  update per argument; seeded random files of each shape updated by both
  programs with exit status, error text and file bytes compared. The
  committed differential test `hw_update_differential` keeps a seeded
  sample of each shape.
- Commits: one per rule, in the order HW-25, HW-24, HW-22, HW-26.
- Exposure: none. No context opened RRDtool C source.

## Unchecked definitions (CR-35, HW-27, HW-28)

- Branch: `fix/hw-create-links`, based on `origin/main`.
- Method: black-box runs of RRDtool 1.11.0 with `TZ=UTC LC_ALL=C` on
  macOS arm64 and in throwaway Linux arm64 and amd64 oracle containers.
  The earlier CR-35 rejections were replaced by RRDtool's results, and
  the spec's claim that extra fields are ignored was corrected: field 5
  is a link for every type but `DEVPREDICT`, and field 6 gives
  `Unknown error`. Every later command was run by both programs on files
  with each kind of link and with archives of 0 rows; HW-27 and HW-28
  record the results and the refusals Rondi keeps where RRDtool reads
  outside the file, crashes or does not finish.
- Code: `rrd_definitions.rs` (link storage, field positions),
  `rrd_create.rs` (link check removed), `rrd_dump.rs` (empty archives),
  `tune_modify.rs` (empty added archives, refusal for empty kept ones),
  `rrd_resize.rs` (refusal to grow an empty archive).
- Vectors: `create` cases 317, 318 and 332 are `same`; 314 stays
  `undefined`. Tests: `hw_unchecked_links.rs` and
  `unchecked_holt_winters_words_like_rrdcached`.
- Exposure: none. No context opened RRDtool C source.

## Remaining refusals

- `update` of groups whose archives differ in PDPs per row (HW-23, open).
- On files with the links HW-26 lists as unmodelled (links past the last
  archive among them, HW-27) or with archives of 0 rows (HW-28): the
  `update` argument that completes a PDP; earlier arguments are kept.
- On files with archives of 0 rows: `fetch` of an empty archive, `tune`
  structure words and `resize GROW` of an empty archive (HW-28).

## Verification

`python3 -I scripts/check-provenance.py` and
`cargo test -p rondi-cli --test hw_spec_vectors` with
`RONDI_REQUIRE_ORACLE=1`; results in the task 7 report.
