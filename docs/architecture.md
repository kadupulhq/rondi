# Architecture and storage format decision

The workspace has three packages: `rondi` owns data-source semantics and storage, `rondi-cli` produces the single `rondi` executable for local and daemon commands, and `rondi-server` hosts the HTTP API and the partial `rrdcached` adapter. GraphQL, graph rendering, and FFI are outside the core dependency graph. The library exposes RRDtool 1.11.0 VDEF aggregate calculations, and graph/graphv can print VDEF numeric results. The CLI handles the XML, JSON, CSV, TSV and SSV exports and PRINT/GPRINT, and draws PNG and SVG graphs. Both image formats come from one scene: the layout module places the canvas, axes, grid, labels and legend, the SVG writer serializes the scene, and a pure Rust rasteriser paints the same scene for PNG (`compatibility/graph-svg.md`, `compatibility/graph-png.md`, `plans/graph-rendering.md`). Text is shaped and measured with the host's fonts through `skrifa` and `harfrust`, with a built-in bitmap face when none is found. Image size, `graphv` keys and SVG output are compared with RRDtool; PNG pixels are compared within a tolerance, and PDF and EPS are refused. Symlink invocation selects `rrdtool` and `rrdcached` modes from `argv[0]`; the gaps of each are in `COMPATIBILITY_DEFECTS.md`. The `rrdtool-proxy` and `rrdproxy` aliases match the pinned help/version responses; Rondi ships no PHP launcher, and the daemon protocol is unsupported.

## First format decision

The first format was versioned JSON with the distinct `.rondi` extension. It records the format version, step, heartbeat, retention bound, last update, pending PDP accumulator, and retained AVERAGE points, and it remains the snapshot format for export and import. It is not an `.rrd` file and must never be named `.rrd`.

Version 2 of the `.rondi` file is an append-only log of CRC-32C-framed records after an 8-byte `RONDILOG` magic and a version word; `crates/rondi/src/native_log.rs` documents the byte layout. The first frame is a binary checkpoint of the database state (definition, last update time, each data source's step state, and the retained rows), with the same fields and invariants as the version 2 JSON snapshot. Each later frame is one accepted update, a timestamp and one value per data source (8 + 9 bytes per data source), applied to the checkpoint on read:

- An update writes one frame at the end of the last complete frame and calls `fdatasync`. There is no temporary file, rename, or directory sync.
- Every checkpoint is followed by enough zeros for 64 update frames, so appends overwrite reserved bytes and do not change the file's length.
- After 64 appended updates, the next update rewrites the file as a single checkpoint: it writes a temporary file, syncs it, atomically renames it, and syncs the storage directory. Creating and importing a database also write a checkpoint this way.
- A crash can leave at most one unacknowledged update frame at the end. A failing update frame followed only by zeros, or by nothing, reads as the state before it, and the next append overwrites it; so does a remainder shorter than one frame or a tail of zeros. Every valid frame has a nonzero kind byte, so no acknowledged frame can hide in those zeros. A failing frame followed by any nonzero byte is damage. Every other frame that fails to parse, including a damaged checkpoint or a damaged length that would run past the end of the file, is damage to acknowledged data: reads and updates report it and leave the file unchanged.
- Appends happen in place, so they first check that the file is a regular file owned by the store's account, unshared, and not group or world writable. A file that fails the check, such as a planted hard link, is replaced by a checkpoint rewrite instead of written through.
- A version 1 JSON file is still read and converted as [native-store.md](compatibility/native-store.md) NS-17 describes; its next update rewrites it in the current form. Older builds cannot read these files. `export_snapshot` produces the version 1 JSON they can import for a database created through `DatabaseConfig`, and version 2 JSON for any other definition. Unknown versions are rejected.

The `.rondi` store is an additional native format. It is not a conversion of RRDtool's binary format. Rondi can create, inspect, fetch, and update the common version 0003-0005 RRDtool layout on 64-bit little-endian targets for GAUGE, COUNTER, DERIVE, ABSOLUTE, DCOUNTER, and DDERIVE sources with AVERAGE/MIN/MAX/LAST archives, including multi-PDP consolidation. The `rrdtool` alias and rrdcached pass COUNTER and DERIVE readings as decimal text so integers above 2^53 update exactly; the `f64` library API is limited to exactly representable integers. These operations use POSIX `fcntl` locks; tests verify byte equality for the supported update subset and upstream continuation. Specialized v4/v5 features and other ABIs remain unverified. Never label a `.rondi` file `.rrd`.

## Ownership and processing

Opening a storage root takes an OS advisory exclusive lock on `.rondi.lock`. The daemon holds it for its lifetime. Local CLI invocations acquire the same lock, so they fail while the daemon owns the root. A crash releases the OS lock.

A database has one or more named `GAUGE`, `COUNTER`, `DERIVE` or `ABSOLUTE` data sources, each with its own heartbeat and optional bounds, and 1 to 64 `AVERAGE`, `MIN`, `MAX` or `LAST` archives, each with its own steps per row, rows and xff. Updates follow the RRDtool 1.11.0 step model specified in [native-store.md](compatibility/native-store.md), which a differential test compares against `rrdtool` on random multi-source, multi-archive sequences. The incomplete step is kept as per-source state (unknown seconds and value), and each archive keeps the row in progress as per-source accumulators; neither is returned by fetch until its boundary passes. `Store::fetch_range` reads a window from the archive `rrdtool fetch` would choose ([fetch.md](compatibility/fetch.md)), `Store::dump` writes the XML `rrdtool dump` would, `Store::restore` reads such XML as `rrdtool restore` does ([dump.md](compatibility/dump.md)), and `Store::info` prints the items `rrdtool info` would ([info.md](compatibility/info.md)). Out-of-order and duplicate timestamps are rejected by local update calls.

The daemon uses a bounded write channel. Full queues fail immediately with HTTP 429; clients should retry. Server updates append a journal record and sync it before checkpointing storage. The HTTP success response is sent only after both the journal and storage checkpoint have been synced. Startup replays journal records that are newer than each database checkpoint.

## Store limits and journal compaction

These limits apply only to the `.rondi` store and its HTTP API. They do not touch `.rrd` files, the `rrdtool` alias, or the `rrdcached` adapter.

Each `.rondi` update appends one frame, but every 65th rewrites the whole checkpoint, and every read decodes the checkpoint and replays up to 64 frames, so these costs still grow with retained rows. [benchmarks.md](benchmarks.md#workload-benchmark) has measurements. `--max-rows` (default 100000, must be positive) caps the total `rows` of a database's archives for `create` and snapshot import to bound that cost and the work a long gap can cause.

The journal records each server update with its request ID and acceptance time. After startup recovery, and whenever the journal reaches twice the records kept by the last compaction (at least 1024), the store rewrites it without records that are both applied to their database and older than `--idempotency-window` (default 86400 seconds, must be positive). The rewrite goes to `rondi.journal.compact.tmp`, which is synced, renamed over `rondi.journal`, and followed by a directory sync; a crash leaves the old or the new journal, and a leftover temporary file is ignored and later overwritten. Records not yet applied are always kept for replay.

The trade-off: a retry with the same request ID is deduplicated for at least the window. After the window its record may be gone, and the retry is handled as a new update: the same timestamp is rejected as out of order, and different contents are accepted instead of being reported as a request ID conflict. Journal size and the in-memory request ID index are bounded by the window times the update rate, plus at most one doubling before the next compaction. Records written before this change carry no acceptance time and are dropped by the first compaction once applied.

## Format migration roadmap

The steps below are the order the `.rrd` work follows; [ROADMAP.md](ROADMAP.md) has the status of each surface.

1. Done for the tested cases: `.rrd` creation, update, fetch and the other commands for version 0001 to 0005 files on 64-bit little-endian targets, with every RRDtool data source type and archive type, compared against the pinned executable.
2. Open: 32-bit and big-endian layouts, and the Holt-Winters files `update` refuses.
3. Done for the tested cases: dump and restore, including `COMPUTE` sources and Holt-Winters archives.
4. Mostly done: RRDtool CLI parsing, pipe mode, output, errors, environment and exit status. Error text outside the tested cases is open.
5. Done except PDF and EPS: graph expressions and the output formats existing Cacti definitions use.
6. rrdcached is mostly done (daemonizing and socket activation are open). The Cacti RRDProxy protocol is not started.
7. Not started: a `librrd`-compatible C ABI for native consumers; the standalone executable cannot replace dynamically linked libraries.

The `rrdtool` compatibility alias updates existing `.rrd` files in place under RRDtool-compatible file locking. Its supported subset is not yet a drop-in replacement; use disposable copies until the compatibility matrix and the workflows you depend on have passed.
