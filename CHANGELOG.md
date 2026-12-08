# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project
follows [Semantic Versioning](VERSIONING.md).

## [Unreleased]

### Added

- `graph` and `graphv` write SVG (`--imgformat SVG`), as `docs/compatibility/graph-svg.md` specifies: the document, colors, lines, areas, gradients, ticks, rules, the automatic grid, axis, labels, title, watermark, tag and legend, from the same layout as PNG. Glyphs are drawn from the built-in bitmap face. Explicit `--x-grid` specs, named fonts and Pango markup weights are not drawn yet. PDF and EPS are still refused.
- SVG graphs draw the right axis and `--alt-y-grid` (`-Y`), as `docs/compatibility/graph-svg.md` SV-105 to SV-118 specify: right-axis labels with `--right-axis-format`, `--right-axis-formatter` and `--right-axis-range`, the third axis line and arrow, the right vertical label turned by `--right-axis-label-angle`, the steps, lines and labels of the alternative grid with `--base`, `--units-exponent` and `--left-axis-format`, and y lines up to half a pixel outside the graph. The left vertical label follows `--vertical-label-angle`; a vertical or right-axis label at a NaN or infinite angle stops the drawing there, prints `OOPS: Cairo has issues it can't even die: invalid matrix (not invertible)` and exits 0, as RRDtool does (SV-118); and the left labels follow `--units-exponent` and write `?` for powers beyond `Y`. Axis labels are cut to their first 29 characters, as RRDtool cuts them (SV-117), so a huge width or precision in `--left-axis-format` or `--right-axis-format` no longer builds a huge text. The library gains `rondi::numeric_cast::c_int` (the per-target C `(int)` cast, used for an infinite right-axis power), `rondi::format_value::printf_field` (`printf_number` as a lazy `Field`) and `rondi::layout::right_axis_width`. The host-dependent extra line of SV-113 is not drawn.
- SVG graphs draw the logarithmic y grid (`--logarithmic`, `-o`), as `docs/compatibility/graph-svg.md` SV-119 to SV-125 specify: its rows of mantissa or decade lines by pixels per decade, the lines from the lower end to half a pixel below the top in RRDtool's order, `%.0e` labels or `--units=si` labels with SI prefixes, and right-axis labels written with `--right-axis-format`, `%.0e` or, with `--units=si`, the right axis's shorter SI prefix table (`a` to `E`, `?` beyond, SV-107); `--alt-y-grid`, `--units-exponent`, `--no-minor`, `--y-grid step:factor`, `--base` and `--left-axis-format` are ignored there, as RRDtool ignores them. Data values below a logarithmic range, 0 and negative ones included, lie on the bottom edge instead of leaving a gap or falling below the graph. Gradient areas are cut from the AREA outline, so negative values, `STACK` and `--slope-mode` get RRDtool's quads, and an AREA, plain or gradient, is split at a column whose value lies on its base anywhere in a run, not only at its ends (SV-33). Grids of ranges beyond about 10^±40 and values far above a logarithmic range shorter than a decade still differ (`graph-svg.md` Known divergences).
- SVG graphs share clip groups as RRDtool does (`docs/compatibility/graph-svg.md` SV-13): consecutive clipped data elements, gradient quads included, that need the same clip rectangle are written in one `<g clip-path>` group with one `<clipPath>` definition instead of one each; a different rectangle or an element written unclipped ends the group. The clip rectangle comes from the path points after their rounding to 1/256 px, so a point just above a whole pixel no longer widens it by a pixel.
- `graph`, `graphv` and `xport` accept the Holt-Winters consolidation functions (`HWPREDICT`, `MHWPREDICT`, `SEASONAL`, `DEVSEASONAL`, `DEVPREDICT`, `FAILURES`) in a `DEF` and in `reduce=`, which they rejected with `bad CF`, and read them as RRDtool 1.11.0 does (`docs/compatibility/graph.md` GR-116 to GR-123): the archive `fetch -r` chooses, AVERAGE reduction by default except MAX for `FAILURES`, RRDtool's `debug=` codes and fetch reuse, and the daemon's finest archive through rrdcached. A file read locally with an archive function name RRDtool does not know now gives its output and then that error with exit status 1, for any CF. A `DEF` that selects an archive of 0 rows over a window holding the file's last update is refused, as `fetch` is (ID-006). Breaking: `rondi::graph::Graph::pending_error` holds bytes.
- A dependency policy (`docs/DEPENDENCIES.md`), enforced by `cargo deny`: everything Cargo builds, including tests, benchmarks and dev-dependencies, is pure Rust.
- The plan for the pure Rust graph renderer (`docs/plans/graph-rendering.md`).
- `tune` structure changes (`DEL:`, `DS:`, `DELRRA:`, `RRA:`, `RRA#`, `--step`) work on files with Holt-Winters archives and can add them, in the CLI and in rrdcached's `TUNE`, as `docs/compatibility/tune-modify.md` TM-68 to TM-74 specify (TM-60 retired). As in RRDtool, `DELRRA` does not renumber the archives' links, added sources and archives get `create`'s Holt-Winters state or the classic consolidation state as RRDtool gives them, and `--step` keeps the archives' CDP records. `update` handles the files with several groups, several PDPs per row or misdirected links that this can produce (`docs/compatibility/holt-winters.md` HW-22 to HW-26), except a group whose archives differ in PDPs per row (HW-23) and a link past the last archive, which it refuses.
- `tune` structure changes (`DEL:`, `DS:`, `DELRRA:`, `RRA:`, `RRA#`, `--step`) work on files with `COMPUTE` sources and can add them, as `docs/compatibility/tune-modify.md` TM-61 to TM-67 specify. Kept expressions are not renumbered after a deletion, as in RRDtool; `info` and `dump` name an index past the last source as RRDtool does, and `update` evaluates references to the source itself, to a later source or past the end as RRDtool does.
- `create --source` prefills a new file as RRDtool 1.11.0 does (`docs/compatibility/create.md` section 12): several sources, data source mappings with source indices, any `--start` and `--step`, `--template` with sources, an output that is one of its sources, Holt-Winters archives, and the PDP and CDP state. Before, only one source with the same definitions and last update was accepted, and its values went through a text dump that lost precision.
- rrdcached's `CREATE` accepts `-r` and `-t`, so `create --source` and `--template` work through a Rondi daemon as through RRDtool 1.11.0's (`docs/compatibility/rrdcached.md` RC-80). Under `-B` the source and template names are confined like the new file, and a source or template that is not a regular file or is larger than 256 MiB is refused, as are sources totalling more than 256 MiB in one request; at most two such requests run at once and the others wait.

### Changed

- `-Z` with a `DEF` whose data source is not in the data it reads is now specified as undefined (`docs/compatibility/graph.md` GR-124): RRDtool's values there come from memory outside the fetched data and change between runs, so `def-073` is no longer a known divergence. Rondi keeps reading unknown values.
- `create` and `tune` accept the Holt-Winters definitions RRDtool 1.11.0 accepts without checking, which Rondi rejected: links outside the archive list (stored as RRDtool stores them), a seasonal period of 0 (archives of 0 rows) and a sixth field on `SEASONAL`, `DEVSEASONAL` and `FAILURES`; a seventh field fails with `Unknown error` (`create.md` CR-35). `dump` prints archives of 0 rows with an empty `<database>`. On such files `update` matches RRDtool until an argument completes a PDP, which it refuses with the earlier arguments kept, and `fetch` of an empty archive, `tune` structure words and `resize GROW` of an empty archive fail cleanly with the file unchanged, where RRDtool reads outside the file, crashes or hangs (`holt-winters.md` HW-27, HW-28).
- `tune --daemon` sends its whole command line, including `DS:`, `DEL:`, `DELRRA:`, `RRA#` and `RRA:` words, as RRDtool 1.11.0 does, and rrdcached's `TUNE` applies those words and `--step` to the file instead of refusing them (RD-019; `docs/compatibility/rrdcached.md` RC-92, RC-93). Holt-Winters archives were refused there, as in `tune` (TM-60), until TM-68 to TM-74 were implemented.
- The `rrd_queries` benchmark uses a small standard-library harness instead of Criterion, which compiled C through `alloca`. Baselines and filters still work; HTML reports are gone.
- System calls go through `rustix` instead of hand-written `libc` calls: descriptor-relative file operations, locks, `statvfs`, the `mmap` probe, directory reading, the rrdcached pid file, journal and Unix socket staging. On Linux these reach the kernel directly. Locale and time formatting, C number formatting and parsing, account lookups, privilege changes, signal masks and `getaddrinfo` stay on the C library (see `docs/DEPENDENCIES.md`). `fs2` is no longer a dependency.
- Breaking: `rondi::safe_fs::open_at` and `open_file` take `rustix::fs::OFlags` and `Mode` instead of C integers, and `safe_fs::custom_flags` converts flags for `OpenOptionsExt::custom_flags`.
- Of several `DS:` words of one `tune` that fail to parse, the last one's error is reported, as RRDtool does, instead of the first.
- `tune -h`, `-i`, `-a`, `-d` and `-r` are reimplemented from `docs/compatibility/tune-header.md`, shared by the CLI and rrdcached `TUNE`. They now work on files with `COMPUTE` sources, refusing only the four changes that would overwrite a `COMPUTE` formula; a type changed twice in one command stores what RRDtool stores; and rrdcached `TUNE` reads heartbeats as RRDtool does (signed, saturating). Breaking: `rondi::tune_rrd_data_sources`, `tune_rrd_data_sources_file`, `RrdTuneBound` and `RrdDataSourceTune` are replaced by `rondi::tune_header`, `tune_header_file` and `HeaderOption`.
- `graph`, `graphv` and `xport` read fetches of any length, as RRDtool does, instead of refusing more than 10 million rows (RD-017). Each DEF keeps only its data source's values, and exports and images read the shared grid from the series as they are written, so a year at a 1 s step takes half of RRDtool's memory. A fetch too long to allocate fails with RRDtool's `malloc fetch data area`.
- PNG `graph` and `graphv` render any image up to 32767 pixels per side, as RRDtool does, instead of refusing more than 16777216 pixels (RD-016); larger sides give RRDtool's Cairo error.
- The `xport` writer, the data formats of `graph --imgformat` and `--add-jsontime`, and the `graphv` keys are reimplemented from `docs/compatibility/graph.md` GR-102 to GR-112. Output now matches RRDtool where it did not before: leading white space is dropped from column names and line entries, long `--x-grid` time labels are cut per platform and byte for byte, the XML and JSON `start` and `end` lines are limited to 255 bytes, `--add-jsontime` repeats the print output, and a named data export file is created empty when the export fails after the data stage starts.

### Fixed

- `graph` and `graphv` treat range ends within four single-precision steps of each other as equal and widen them as RRDtool 1.11.0 does, also under `--logarithmic` (1e100..1e106 is drawn as 1e100..1.01e106, 1e-60..1e-50 as 1e-60..1; `docs/compatibility/graph.md` GR-70, GR-72). SVG graphs limit data values to nine range spans beyond either end, so far values lie nine graph heights outside a linear graph and at one height above a logarithmic one, and end the logarithmic grid where its major lines repeat in single precision (`docs/compatibility/graph-svg.md` SV-120, SV-126). 211 of the 218 SVG vectors match on macOS and 208 on Linux.
- `tune` growth of an archive after an earlier archive is deleted gives its new rows the times RRDtool 1.11.0 does when a new row's index passes the pointer of the kept archive at the grown archive's position: the slot count wraps within the archive (`(c − r) mod n'` taken in 0 to n' − 1) instead of being reduced modulo 2^64, which put rows in other slots (`docs/compatibility/tune-modify.md` TM-40). Where an added archive or none sits at that position RRDtool's result varies between runs (usually as if the pointer were 0); Rondi uses the grown archive's own last row for both, as it already did with no archive there; with an added archive it used that archive's last row before.
- The automatic y grid of SVG graphs follows `docs/compatibility/graph-svg.md` SV-102 and SV-81: lines whose value is not a whole number of tenths of its SI unit are left out, and when only one labelled line lies inside the graph the highest line inside it is labelled too. Whether a line at the top edge is inside follows the rounding of the host Rondi is built for (fused on aarch64, separate on x86_64), as RRDtool's does, also for `--alt-y-grid` (SV-113). On aarch64 builds, autoscaled graphs such as `x` over 1.2..20 now get RRDtool's extra label; spans much shorter than their value and the label spacing when lines are left out still differ (Known divergences).
- `tune` structure words rewrite a file whose `cur_row` is at or past its row count as RRDtool 1.11.0 does, instead of failing with `invalid RRD file: archive row pointer out of range`: the rewrite reads the pointer modulo 2^64, back-fill and the consolidation state of added archives read its low 32 bits, and a row that lies outside the archive is read from the file's bytes there (`docs/compatibility/tune-modify.md` TM-76, TM-77). This also covers archive 0 of a version 0001 or 0002 file after `--aberrant-reset` moved the CDP state over it (`docs/compatibility/holt-winters.md` HW-35a). Where that row lies outside the file, RRDtool reads unrelated memory or dies from a signal, and where ranges longer than their archive would together read more rows than the file holds values, RRDtool loops up to 2^31 times per range; Rondi fails without writing in both cases (ID-009). The same tests found three differences on valid files, now fixed: a consolidation fold whose start row is the oldest row folds every row (TM-47), the AVERAGE back-fill divisor keeps 32 bits (TM-42), and `--step` multiplies unknown PDP counts as doubles, so a NaN that `--aberrant-reset` moved there stays NaN (TM-51).
- `graphv --add-jsontime` prints no `datapoints` key when no element draws a graph (for example only `XPORT`, `PRINT` or `COMMENT`), as RRDtool 1.11.0 does, with a file name or with `-` (`docs/compatibility/graph.md` GR-87).
- `tune` of a version 0001 or 0002 file follows RRDtool 1.11.0 after `--smoothing-window` or `--smoothing-window-deviation` raised its version to 0004: later options and structure words read the file in the layout it was opened with, where they failed with `'<file>' is too small` or `archive row pointer out of range` (`docs/compatibility/holt-winters.md` HW-34b). On such files `--aberrant-reset` writes the reset row values and then the CDP state 8 bytes past where they are stored, as RRDtool does (HW-35a); where that would end past the file, Rondi fails with RRDtool's error without writing (ID-007). `--aberrant-reset` now sets both NaN counts of the prediction archive to 1 (HW-35). Structure words accept a stored version that reads as 3, 4 or 5 (` 3`, `3x`) and fail with RRDtool's `direct modification is only supported for version 3, 4 or 5 of RRD files` text for the others (`docs/compatibility/tune-modify.md` TM-75). Breaking: `rondi::tune_header`, `tune_header_file`, `tune_holt_winters`, `tune_holt_winters_file`, `modify_rrd_file` and `modify_rrd_file_at` take a `rondi::TuneLayout`.
- `info` prints its floating point values with the numeric locale's decimal separator (`LC_ALL`, `LC_NUMERIC`, `LANG`), as RRDtool 1.11.0 does, so `de_DE.UTF-8` gives `1,1000000000e+03` (`docs/compatibility/cli.md` CLI-49).
- `graph` and `graphv` with nothing to draw or print (no elements, or only `DEF`, `CDEF`, `VDEF`, `COMMENT`, `SHIFT` or `TEXTALIGN`) print nothing, as RRDtool 1.11.0 does, instead of a `0x0` size line (`docs/compatibility/graph.md` GR-3).
- `dump` of a file whose current-row word lies far past the archive starts at the row RRDtool 1.11.0 starts at: the row after the word counted in 32 bits, when the wrapped byte offset lands on it (`docs/compatibility/open.md` OP-10, RD-023). Before, it started at row 0.
- `update` of a file with a DS type or consolidation function RRDtool does not know fails where and as RRDtool 1.11.0 does (`docs/compatibility/update.md` UP-39 to UP-41, RD-021): the error names the file and depends on the first source the argument reads, skipped readings keep their stored texts, an argument skipped by `--skip-past-updates` lets the next one read on past its first source, arguments that complete no PDP still apply, and a failing first run writes the stored texts, PDP state and partial CDP state RRDtool writes. Before, any such file failed before its first argument. In a file with Holt-Winters archives the CDP state is left unchanged.
- `graph`, `graphv` and `xport` read DEFs through rrdcached as RRDtool 1.11.0 does: one `FETCH` per DEF, in element order, with the values taken from the reply, instead of a `FLUSH` per file followed by a local read, so updates the daemon still holds are no longer forced to disk by a flush (RD-025; `docs/compatibility/graph.md` GR-37, GR-115). A DEF that reuses an earlier fetch sends no request, DEFs share one connection while their address stays the same, daemon refusals, unresolvable names and malformed replies give RRDtool's errors (unknown values with `-Z`), and a later DEF its daemon answers clears an unreachable daemon's error. Reply text is read and printed as the bytes the daemon sent, a reply whose step leaves no rows is refused with `No data returned or headers invalid.`, and a reply Start that is not a multiple of its step gives RRDtool's `PRINT` and `VDEF` values.
- rrdcached answers requests that hold bytes that are not UTF-8, as RRDtool 1.11.0 does, instead of closing the connection: file names, values, options and other request text are used as bytes and echoed unchanged in replies, so such a file name round-trips where the file system accepts it, and a `CREATE` DS definition holding such bytes fails with `invalid DS format` while RRA errors quote them as sent (`docs/compatibility/rrdcached.md` RC-16).
- rrdcached reads the `TUNE` argument count and the `FIRST` index as RRDtool 1.11.0 does: the whole field must be a decimal number up to 2147483647, so `TUNE a.rrd 2x ...` gives `Invalid argument count specified: 2x` instead of running, and `FIRST a.rrd +1` and `FIRST a.rrd -0` are accepted (`docs/compatibility/rrdcached.md` RC-94).
- rrdcached's `LIST` lists FIFOs, sockets and devices whatever their name, with and without `RECURSIVE`, as RRDtool 1.11.0 does, and a listed path that is one, or a symbolic link to one, to a directory or to nothing, gets RRDtool's error instead of `0 RRDs` (`docs/compatibility/rrdcached.md` RC-101). Under `-B` a listed link is still followed only to a directory below the base directory.
- rrdcached's `FETCH` and `FETCHBIN` print times as RRDtool 1.11.0 does: row times right-aligned in ten characters (` 900000300:`), and `Start`, `End` and row times before 1970 as unsigned 64-bit numbers (`docs/compatibility/rrdcached.md` RC-75).
- `update` takes a file's Holt-Winters archives in file order, as RRDtool 1.11.0 does, so a FAILURES, DEVPREDICT, DEVSEASONAL or SEASONAL archive stored before the archives it reads gets RRDtool's failure history, deviation and coefficient (`docs/compatibility/holt-winters.md` HW-25).
- `update` handles files with several Holt-Winters groups, and groups with more than one DEVPREDICT or FAILURES archive, instead of refusing them: each group learns through its own links and the smoothing pass covers every season archive of the file (HW-24).
- `update` handles Holt-Winters groups whose archives all take more than one PDP per row, as `tune --step` makes them, instead of refusing them: the archives consolidate as `LAST` (HW-22). A group whose archives differ in PDPs per row is still refused (HW-23, open).
- `update` handles Holt-Winters archives whose links name an archive of the wrong type, as `tune DELRRA` leaves them, instead of refusing them: a season archive linked to no prediction archive stores its values, the prediction reads the archive its link names, and the smoothing pass fails with RRDtool's `apply smoother: SEASONAL rra doesn't have valid dependency` error after the update is written (HW-26). Links Rondi does not model, including links past the last archive, are still refused.
- `update` lets a DEVPREDICT archive linked to a FAILURES archive earlier in the file read the failure history that PDP left, as RRDtool does (HW-25).

### Security

- `serde_json` moves to 1.0.157 for RUSTSEC-2026-0649 and RUSTSEC-2026-0650 (an unvalidated `RawValue` and a stack overflow on deep untrusted input); see the age-rule exception in `docs/DEPENDENCIES.md`.
- Output paths (graph, export, dump, restore, resize) refuse a character device owned by another user, other than `/dev/null`, so a symbolic link planted at an output path can no longer send RRD data to another user's terminal.
- The fuzz targets' lock file moves to `rustix` 1.1.6 (RUSTSEC-2026-0486) and `tokio` 1.54.1 (RUSTSEC-2026-0386), the versions the workspace already uses.

## [0.2.0] - 2026-11-13

Rondi is a pure Rust implementation of RRDtool 1.11.0: no C code, no C
library dependencies, no librrd. This release completes Holt-Winters support
and is the first with a container image, Linux packages and prebuilt
binaries.

### Added

- `create` builds Holt-Winters archives (`HWPREDICT`, `MHWPREDICT`, `SEASONAL`, `DEVSEASONAL`, `DEVPREDICT`, `FAILURES`), as the implicit group and as explicit definitions, from the CLI, from templates and through rrdcached `CREATE` (#160).
- `tune` implements the Holt-Winters options `-x -y -z -v -s -S -p -n -w -f -b` in the CLI and in rrdcached `TUNE` (#160).
- Container image `ghcr.io/kadupulhq/rondi` for linux/amd64 and linux/arm64, built from a root `Dockerfile` on a distroless base and published with provenance, an SBOM and a cosign signature by the Release workflow (#161).
- Release archives of the `rondi` executable for x86_64 and aarch64 Linux (glibc 2.34 or later) and macOS, with SHA-256 files and build provenance attestations (#161).
- Debian and Ubuntu packages (`rondi_0.2.0-1_amd64.deb`, `_arm64.deb`, #162) and one RPM for RHEL-compatible systems, Fedora, SLES and openSUSE (`rondi-0.2.0-1.x86_64.rpm`, `.aarch64.rpm`, #163, #164). They install `/usr/bin/rondi`, the compatibility names in `/usr/lib/rondi/bin`, a disabled `rondi-rrdcached.service` and a `rondi` sysusers.d account, and coexist with the distribution `rrdtool` package.

### Changed

- `tune -s` and `-S` raise the file version to `0004` before checking their value, as RRDtool and upstream rrdcached do (#160).
- rrdcached `INFO` prints the Holt-Winters failure history without quotes, as upstream does; `rrdtool info` keeps them (#160).
- `create` rejects four malformed Holt-Winters definitions that RRDtool accepts and writes as unusable files: a zero period, links to missing archives, and extra fields (CR-35, #160).
- The release workflow grants every permission the organisation release workflow declares, which the v0.1.0 tag run lacked (#159).

### Removed

- The `compat/rrdtool-proxy.php` launcher and the `rrdtool-proxy.php` program name, so Rondi ships no PHP. A service definition that ran `php rrdtool-proxy.php [options]` runs `rrdtool-proxy [options]` instead, with the same help, version and invalid-option output.

### Fixed

- `update` leaves no prediction after an unknown intercept and an unknown seasonal coefficient, matching RRDtool's NaN sign on x86_64 (#160).
- `tune --aberrant-reset` checks every SEASONAL and DEVSEASONAL row range against the header and the file length before its first write (#160).

### Known limitations

- `tune` structure changes on files with Holt-Winters archives are still refused (TM-60).
- The `tune` header options, the `xport` and `graphv` writers in `rondi-cli` and parts of `rrd_binary.rs` predate the clean-room process and are still scheduled for respecification and rewrite.
- RPM packages are unsigned; verify them with `gh attestation verify`.

## [0.1.0] - 2026-11-10

First release. Rondi is a behavior-compatible implementation of RRDtool
1.11.0, written from documentation, the behavioral specifications in
`docs/compatibility/` and black-box tests against the pinned RRDtool. The
provenance of each part is recorded in `docs/provenance-audit.md`.

### Known limitations

- `create` and `tune` refuse Holt-Winters archives, and `update` refuses Holt-Winters layouts it does not model, leaving the file unchanged. Holt-Winters `create` and `tune` are planned for 0.2.
- The `tune` header options, the `xport` and `graphv` writers in `rondi-cli` and parts of `rrd_binary.rs` predate the clean-room process and are scheduled for respecification and rewrite in 0.2 (see the 2026-11-10 re-audit in `docs/provenance-audit.md`).

### Added

- `COMPUTE` data sources, specified in `docs/compatibility/compute.md` (#144).
- `info`, `dump` and `update` handle Holt-Winters archives (`HWPREDICT`, `MHWPREDICT`, `SEASONAL`, `DEVSEASONAL`, `DEVPREDICT`, `FAILURES`) as RRDtool 1.11.0 does, from `docs/compatibility/holt-winters.md`. `update` refuses Holt-Winters groups it does not model and leaves the file unchanged. `rondi::holt_winters` exposes `Role` and `info_fields`.
- `tune` performs the structure operations `DEL:`, `DS:`, `DELRRA:`, `RRA#n:[+-=]rows`, `RRA:` and `--step` (#91).
- Criterion fetch and graph calculation benchmarks for 120-row and 7,200-row archives (#79).
- Independent-implementation rules for contributors and coding agents in `AGENTS.md` and `docs/PROVENANCE.md`, with a provenance checklist in the pull request template.

### Changed

- Reimplemented clean-room from behavioral specifications, replacing the earlier code: RPN (#109), `create` and `resize` (#114), `restore` (#115), at-style time parsing (#116), option scanning, dispatch and pipe mode (#120), PRINT/GPRINT, duration and dump number formatting (#121), the rrdcached daemon, protocol, cache and journal (#122, #124), graph options, layout and engine (#125, #128, #141), `list` (#143), `update` and `updatev` (#151), and the COUNTER and DERIVE difference (#157).
- The rrdcached client path and address handling and the decimal number conversion derive from permissively licensed RRDtool files and carry their notices in `THIRD-PARTY-NOTICES.md` (#152).
- `RrdCdpPrepInfo` gains a crate-private field holding the raw CDP words, so code outside the crate can no longer build it with a struct literal (breaking API change).
- `tune` structure changes are reimplemented in `tune_modify.rs` from `docs/compatibility/tune-modify.md`, replacing the earlier `rrd_modify.rs`. `modify_rrd_file` now takes a list of `RrdStructureOp` values (breaking API change).
- Rondi is licensed `MIT OR Apache-2.0`. `COPYRIGHT` carries RRDtool's unmodified notice as third-party attribution, and the license text that notice refers to is in `LICENSE-GPL-2.0` (#100).
- Replace the library entry point `run(config)` with `prepare_server(config)`, called before threads start, and `run(prepared)`. Library callers must update (breaking API change) (#80).

### Fixed

- Scale PRINT/GPRINT `%S` and rewrite it in place as RRDtool does, format VDEF times in UTC under `--utc`, paint HRULE and VRULE after the data elements, and fill all-unknown VDEF results with the target's DNAN bits (#79).
- Check Unix socket directory ownership for every daemon, publish the JSON socket from private staging, and keep daemon RRD reads on checked `O_NOFOLLOW` descriptors (#80).
- Refuse root rrdcached without `-B -b` confinement, default Unix sockets to `0600`, restrict command outputs to owned, singly linked regular files created `0600`, and bound XML restore allocations (#81).
- Match rrdtool for `fetch -a -r`, output file errors and non-UTF-8 argv (#82).
- Stop panics on malformed RRD headers and DS bounds (#83).
- Handle RPN count, xport constant and overflow edge cases in graph (#84).
- Refuse device files in rrdcached before mapping an RRD (#85).
- Reject replaceable socket ancestors, walk daemon RRD parents without following symlinks, cap rrdcached CREATE at 64 MiB, and check native journal files before modifying them (#86).
- Allow command output to character devices such as `/dev/null` (#87).
- Print data graphs to stdout when the output file cannot be opened, as RRDtool does (#88).
- Match RRDtool 1.11.0 fetch, data reduction and CDEF/VDEF arithmetic, including aarch64 FMA contraction and the local fallback for an unreachable rrdcached in graph (#92).
- Match rrdtool for `--zoom`, infinite limits, negative `--units-length` and malformed `PREV(`; cap PNG canvases at 2^24 pixels (#93).
- Match RRDtool for dump values, update times past 2^63 and damaged headers (#94).
- Match rrdcached request handler replies for CREATE, FETCH/FETCHBIN, HELP, SUSPEND/RESUME, LIST and TUNE (#95).
- Parse `--daemon` addresses as RRDtool 1.11.0 does, re-parse `tune` argv as RRDtool 1.11.0 does, and stream `rrdtool fetch` past 10 million rows (#96).
- Match rrdcached startup flags and SIGUSR1, SIGUSR2 and SIGHUP handling to RRDtool 1.11.0 (#97).
- Match restore integer field errors, a UTF-8 byte order mark, content after `</rrd>`, and libxml2 error text (#98).
