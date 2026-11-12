# Architecture and storage format decision

The workspace has three packages: `rondi` owns data-source semantics and storage, `rondi-cli` produces the single `rondi` executable for local and daemon commands, and `rondi-server` hosts the HTTP API and the partial `rrdcached` adapter. GraphQL, graph rendering, and FFI are outside the core dependency graph. The library exposes RRDtool 1.11.0 VDEF aggregate calculations, and graph/graphv can print VDEF numeric results. The CLI handles XML/JSON export for XPORT and basic LINE/AREA series, plus numeric PRINT/GPRINT reductions for AVERAGE/MIN/MAX/LAST. It includes a native PNG renderer for basic LINE/AREA/TICK/HRULE/VRULE elements, cumulative STACK values and AREA baselines, explicit colors and alpha, approximate AREA gradients, plot dimensions, axes, tick labels, title, vertical label, a simple legend, and basic lower/upper bounds. RRDtool PNG canvas dimensions match for tested graph layouts. Text metrics match RRDtool for the default font (graph.md GR-60); other font families, CJK fallback glyphs and legend coordinates under `--zoom` still differ. Grid scaling, pixel output, and broad graph-definition behavior are not yet compatible. Complex stacked sequences, pixel parity, and full format-string support remain incomplete. Symlink invocation selects `rrdtool` and `rrdcached` modes from `argv[0]`; both currently implement only documented subsets. The `rrdtool-proxy.php` alias matches the pinned help/version responses when executed directly or through the packaged `php rrdtool-proxy.php` launcher; the daemon protocol is unsupported.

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

A database has one or more named `GAUGE` data sources, each with its own heartbeat and optional bounds, and 1 to 64 `AVERAGE` archives, each with its own steps per row, rows and xff. Updates follow the RRDtool 1.11.0 step model specified in [native-store.md](compatibility/native-store.md), which a differential test compares against `rrdtool` on random multi-source, multi-archive sequences. The incomplete step is kept as per-source state (unknown seconds and value), and each archive keeps the row in progress as per-source accumulators; neither is returned by fetch until its boundary passes. Out-of-order and duplicate timestamps are rejected by local update calls.

The daemon uses a bounded write channel. Full queues fail immediately with HTTP 429; clients should retry. Server updates append a journal record and sync it before checkpointing storage. The HTTP success response is sent only after both the journal and storage checkpoint have been synced. Startup replays journal records that are newer than each database checkpoint.

## Store limits and journal compaction

These limits apply only to the `.rondi` store and its HTTP API. They do not touch `.rrd` files, the `rrdtool` alias, or the `rrdcached` adapter.

Each `.rondi` update appends one frame, but every 65th rewrites the whole checkpoint, and every read decodes the checkpoint and replays up to 64 frames, so these costs still grow with retained rows. [benchmarks.md](benchmarks.md#workload-benchmark) has measurements. `--max-rows` (default 100000, must be positive) caps the total `rows` of a database's archives for `create` and snapshot import to bound that cost and the work a long gap can cause.

The journal records each server update with its request ID and acceptance time. After startup recovery, and whenever the journal reaches twice the records kept by the last compaction (at least 1024), the store rewrites it without records that are both applied to their database and older than `--idempotency-window` (default 86400 seconds, must be positive). The rewrite goes to `rondi.journal.compact.tmp`, which is synced, renamed over `rondi.journal`, and followed by a directory sync; a crash leaves the old or the new journal, and a leftover temporary file is ignored and later overwritten. Records not yet applied are always kept for replay.

The trade-off: a retry with the same request ID is deduplicated for at least the window. After the window its record may be gone, and the retry is handled as a new update: the same timestamp is rejected as out of order, and different contents are accepted instead of being reported as a request ID conflict. Journal size and the in-memory request ID index are bounded by the window times the update rate, plus at most one doubling before the next compaction. Records written before this change carry no acceptance time and are dropped by the first compaction once applied.

## Format migration roadmap

1. Continue expanding differential tests for `.rrd` creation, update, fetch, and every exposed command; the common v3-v5 64-bit little-endian codec and basic DS/CF subset already work.
2. Add unsupported RRDtool data-source and archive semantics, specialized v4/v5 layouts, additional ABIs, remaining tune options, and resize/modify behavior.
3. Expand dump/restore beyond the basic tested subset, then implement remaining import/export commands and specialized XML fields.
4. Preserve complete RRDtool CLI parsing, stdin, output, error, environment, and exit behavior; compare commands against the pinned executable.
5. Add graph expression calculations and output formats needed by existing Cacti definitions.
6. Implement the pinned rrdcached and Cacti RRDProxy protocols, connection behavior, security, config, and service lifecycle in isolated adapters.
7. Build and verify the `librrd`-compatible C ABI for discovered native consumers; the standalone executable cannot replace dynamically linked libraries.

The `rrdtool` compatibility alias updates existing `.rrd` files in place under RRDtool-compatible file locking. Its supported subset is not yet a drop-in replacement; use disposable copies until the compatibility matrix and the workflows you depend on have passed.
