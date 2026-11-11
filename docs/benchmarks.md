# Workload benchmark

The checked-in benchmark runs `mise exec -- cargo bench -p rondi --bench workload`. It performs 300 local updates into a 120-row archive, then fetches the archive 50 times. It measures the current implementation, including a complete JSON checkpoint rewrite, `sync_all`, atomic rename, and directory sync on every update.

Recorded 2026-09-25 on macOS 15.6, Apple Mac15,10 / M3 Max (arm64, 14 logical CPUs), Rust 1.98.0. One local optimized run:

| Operation | Count | Elapsed | Throughput |
| --- | ---: | ---: | ---: |
| Update | 300 | 2,615,120 µs | 114.7 updates/s |
| Fetch | 50 | 1,065 µs | 46,948.4 fetches/s |

This is a small local baseline, not a performance claim. Every update rewrites the bounded JSON archive, making its cost grow with retained rows. A log-structured or page-based `.rondi` format should be evaluated before production workloads. This measurement does not include network clients, the daemon write queue, or RRDtool.

Container run recorded 2026-09-26 UTC in Docker 29.4.0 on OrbStack, Debian 13 (trixie) arm64, Rust 1.98.0:

| Operation | Count | Elapsed | Throughput |
| --- | ---: | ---: | ---: |
| Update | 300 | 730,394 µs | 410.7 updates/s |
| Fetch | 50 | 395 µs | 126,478.2 fetches/s |

This run used the container's writable layer. It is an independent environment observation and is not directly comparable to the macOS filesystem run above.

## Native RRD query baselines

`mise exec -- cargo bench -p rondi --bench rrd_queries --locked` runs Criterion over two fixtures with four GAUGE sources and one AVERAGE archive of 120 or 7,200 rows. Each fixture holds known value blocks and has wrapped its ring. Creation and durable updates happen before timing. `rrd_fetch` times `fetch_rrd_file` over the retained rows; `graph_calc` times the graph engine's script parsing, `data_fetch`, `data_calc`, and `xport` for four DEFs, one CDEF (arithmetic `x0,x1,+,x2,+,x3,+,4,/` or sequential `x0,PREV,ADDNAN`), and a MAXIMUM VDEF. Returned data and its disposal are timed. Each workload warms up for one second and collects 50 samples over at least three seconds; intervals use Criterion's default 95% level. Save a baseline with `-- --save-baseline <name>` and compare a later run on the same quiet host with `-- --baseline <name>`. Reports land under `target/criterion`.

Recorded 2026-10-14 on macOS 27.0.1, Mac15,10 / M3 Max (arm64, 14 logical CPUs), Rust 1.98.0, after merging `main` into the compatibility branch:

| Workload | Time estimate | 95% confidence interval |
| --- | ---: | ---: |
| Fetch, 120 rows | 20.269 µs | 19.817–20.783 µs |
| Fetch, 7,200 rows | 159.95 µs | 159.19–160.79 µs |
| Arithmetic graph, 120 rows | 94.872 µs | 93.682–96.220 µs |
| PREV graph, 120 rows | 92.560 µs | 90.461–95.629 µs |
| Arithmetic graph, 7,200 rows | 968.22 µs | 959.02–978.16 µs |
| PREV graph, 7,200 rows | 839.33 µs | 833.67–844.84 µs |

This is one cached-file, single-request run on a shared development machine. It excludes PNG rendering, CLI startup, daemon traffic, and concurrent graphs, and is not a capacity claim. The `rrd_workload` benchmark separately times single and batched updates and 1,440-row fetches. On the same host, `RONDI_REQUIRE_ORACLE=1 cargo test --workspace --no-fail-fast` at commit `7fb2ea3` passed all 496 tests against Homebrew RRDtool 1.11.0.

### Historical: pre-merge engine measurements

The measurements below were recorded on the compatibility branch before `main` was merged. They measured a per-row buffered fetch loop and the shared-grid xport engine. `main` has since replaced both: fetch reads the archive's circular run in at most two reads, and graph calculation runs the RRDtool 1.11.0 port in `graph.rs`. The numbers are kept as a record and do not describe the current code.

The native `.rrd` fetch loop then sought and read each row separately. A five-second macOS `sample` profile attributed 3,445 of 3,577 samples (96%) to `read` and `lseek`. A 64 KiB read buffer that sought initially and at the ring boundary changed a four-source, 7,200-row fetch of 7,201 rows from 220.9 to 5,058.9 fetches/s over 200 fetches (905,386 µs to 39,534 µs), recorded 2026-10-13 on the macOS host above.

Graph calculation through the shared-grid engine split each CDEF into tokens and allocated a new stack for every row. Splitting once per CDEF and reusing the stack changed the median of three 1,000-calculation runs from 2,866,374 µs to 1,852,547 µs. The disposable Linux ARM64 `rondi-ci-core` container also completed that benchmark with Rust 1.98.0 and RRDtool 1.11.0: 300 RRD updates in 191,000 µs, 200 fetches in 45,034 µs, and 200 graph calculations in 338,417 µs.

The first Criterion baseline on that engine, recorded 2026-10-13 on the macOS host above, estimated 18.374 µs and 193.47 µs for 120-row and 7,200-row fetches, 97.435 µs and 1.7361 ms for the arithmetic graph, and 89.477 µs and 1.2985 ms for the PREV graph.

## RRDtool comparison over pipe mode

`scripts/perf-compare` compares Rondi's `rrdtool` personality with the pinned C RRDtool 1.11.0 on the same commands, files and machine. Kadupul drives RRDtool as a child process through `rrdtool -`, so every case feeds a command stream to one long-running pipe-mode process and times it from spawn to exit.

### Method

`gen_fixtures.sh` uses the reference `rrdtool` to create and prefill two templates and writes the command streams. Their hashes are in `results/2026-11-10/FROZEN.sha256`.

- `narrow.rrd`: step 300, two COUNTER sources, AVERAGE and MAX archives at 1, 6, 24 and 288 PDPs (94,816 bytes), prefilled with 105,120 readings.
- `wide.rrd`: step 60, 20 GAUGE sources, five archives up to 100,000 rows (23 MB), prefilled with 100,000 readings.

Readings arrive with up to a third of a step of jitter, 1% gaps of three steps, and 5% `U` values.

| Case | Commands |
| --- | --- |
| w1-single-db | 10,000 single-reading updates to one narrow file |
| w2-many-db-narrow | 200 narrow files × 50 rounds of single-reading updates |
| w3-many-db-wide | 10 wide files × 100 single-reading updates |
| w-batch-10/100/1000 | 10,000 readings to one file, 10, 100 or 1,000 per command |
| r1-fetch-short | 2,000 six-hour fetches over 200 files |
| r2-fetch-long | 1,000 one-year fetches |
| r3-fetch-wide | 10 fetches of 60,000 rows × 20 sources |
| x1-xport | 1,000 one-day xports with two DEFs and a CDEF |
| m1-mixed | 25 rounds of 200 updates and 20 fetches |

`run.sh` runs each case in two modes. Throughput mode streams all commands. Latency mode sends one command and waits for its `OK` or `ERROR`, which also gives p50, p95 and p99. Working copies are reset outside the timed region, and the order of implementations rotates on every repetition. `driver.py` records elapsed time, user and system CPU, maximum RSS, `/proc/<pid>/io` bytes and syscalls, errors, and a SHA-256 of the output with RRDtool's `OK u:… s:… r:…` timings removed. Write cases also record a SHA-256 of every resulting file. `analyze.py` reports each implementation's median and the median per-repetition time ratio against a reference, with a 95% bootstrap interval.

Reproduce with the image in `scripts/perf-compare/Dockerfile`:

```sh
docker build -t rondi-perf:tools scripts/perf-compare
# build both binaries with the release profile, then, inside the image:
scripts/perf-compare/gen_fixtures.sh /fx/f
scripts/perf-compare/run.sh /fx/f results.jsonl 7 C=/usr/local/bin/rrdtool base=/opt/base/rrdtool opt=/opt/opt/rrdtool
scripts/perf-compare/analyze.py results.jsonl C base opt
```

The `rrdtool` paths for Rondi are symbolic links to the `rondi` binary. The raw JSON lines, including the 5-repetition baseline and intermediate builds, and the environment are in `scripts/perf-compare/results/2026-11-10/`. That run used Docker 29.8.2 on OrbStack with Linux 7.2.12 arm64 (Apple M3 Max, 14 CPUs, 16 GB) on btrfs. Rust was 1.98.0 with the repository's release profile, and the reference was RRDtool 1.11.0 built with GCC 14.2 from the verified upstream tarball. The host was not otherwise idle, so treat differences under about 5% as noise.

### Results

"Original" is `origin/main` at 1fadbd7. "Optimized" is this branch. Ratios are time ratios, so above 1 means faster, with 95% bootstrap intervals over 7 repetitions. In every case, all three implementations returned 0 errors and byte-identical output. Every write case left byte-identical files.

| Case | Mode | C ms | Original ms | Optimized ms | Optimized vs original | Optimized vs C |
| --- | --- | ---: | ---: | ---: | --- | --- |
| w1-single-db | throughput | 106.3 | 107.9 | 92.9 | 1.19 [1.15, 1.25] | 1.16 [1.12, 1.21] |
| w1-single-db | latency | 131.1 | 127.9 | 111.3 | 1.13 [1.11, 1.17] | 1.13 [1.04, 1.18] |
| w2-many-db-narrow | throughput | 122.3 | 122.8 | 106.8 | 1.14 [1.10, 1.15] | 1.08 [1.07, 1.16] |
| w2-many-db-narrow | latency | 147.4 | 145.3 | 128.4 | 1.10 [1.07, 1.15] | 1.06 [1.03, 1.17] |
| w3-many-db-wide | throughput | 21.3 | 26.2 | 23.4 | 1.11 [1.09, 1.18] | 0.91 [0.88, 0.99] |
| w-batch-10 | throughput | 21.1 | 44.6 | 21.7 | 2.06 [2.00, 2.12] | 0.99 [0.95, 1.00] |
| w-batch-100 | throughput | 9.1 | 35.8 | 10.5 | 3.39 [3.20, 3.43] | 0.86 [0.84, 0.94] |
| w-batch-1000 | throughput | 7.9 | 33.4 | 9.2 | 3.65 [3.14, 4.07] | 0.85 [0.75, 1.02] |
| r1-fetch-short | throughput | 108.0 | 125.1 | 67.1 | 1.84 [1.76, 1.88] | 1.58 [1.54, 1.64] |
| r1-fetch-short | latency | 114.6 | 131.7 | 73.9 | 1.79 [1.74, 1.86] | 1.59 [1.54, 1.66] |
| r2-fetch-long | throughput | 241.0 | 261.9 | 126.3 | 2.09 [2.06, 2.12] | 1.92 [1.91, 1.96] |
| r3-fetch-wide | throughput | 2830.0 | 3106.7 | 1151.0 | 2.70 [2.69, 2.76] | 2.47 [2.44, 2.53] |
| x1-xport | throughput | 167.0 | 268.1 | 126.7 | 2.15 [2.08, 2.17] | 1.31 [1.28, 1.36] |
| m1-mixed | throughput | 89.6 | 96.4 | 72.8 | 1.31 [1.28, 1.34] | 1.20 [1.17, 1.29] |
| m1-mixed | latency | 106.9 | 108.2 | 85.9 | 1.25 [1.22, 1.32] | 1.24 [1.18, 1.26] |

Latency percentiles per command in microseconds (p50/p95/p99), optimized against original:

- w1: 10/15/22 against 12/18/25.
- r1: 34/45/66 against 62/80/106.
- m1: 11/34/45 against 13/61/72.

Maximum RSS was within 1% of the original in every case. C used 25.6 MB on r3, against 15.9 MB for Rondi, which streams fetch rows. Allocation counts were not measured separately; allocator time comes from the profiles below.

### What changed and why

The original made 70,018 syscalls for the 1,000-reading batch case, 34,718 `lseek` and 34,696 `write`, against 692 for C. `perf` showed the time in the syscall path and btrfs extent locking. Every argument wrote its changed header span and each consolidated row range with a separate seek and write. An update command now holds its writes until it ends, merges row ranges that continue one another in an archive's ring, and stores each archive's rows with at most two positioned writes, plus one header write. This is safe because no archive row is read back during a command and the file stays exclusively locked throughout. A later range that does not continue the pending run stores that run first, so overwrite order is unchanged. The batch case fell from 34,696 write syscalls to 160 (including replies). A test checks that one multi-reading command leaves the same bytes as one command per reading, across ring wraps, gaps longer than an archive, three consolidation levels, and a failing reading part way through. A deliberately broken continuation check makes it fail.

Each update also read the header twice and re-encoded every archive's state after each reading. It now uses the header that validation already read, encodes archive state once per command, and skips the condition-variable wake-up when no thread waits for the inode.

On fetch, the hot path was glibc `snprintf` for `%0.10e` (hack_digit, `__printf_fp` and `__mpn_*`), then a `String` per value, then a second open and parse of the file to look for unknown consolidation function names. Fetch now writes finite values with Rust's correctly rounded exponent formatting in the C spelling and the locale's decimal point. A test compares it with `snprintf` over 300,000 values, including exact ties, subnormals and three-digit exponents, on both glibc and Apple libc. NaN, which only a daemon can send, still goes to the C library because glibc and Apple spell its sign differently. The name check reuses the information the fetch already parsed.

xport spent 76% of its time in RRDtool's own printf emulation, which builds several strings per value. `push_data_value` writes the same digits directly. A test checks it against the general printer over 300,000 values, including rounding carries at every power of ten.

### Remaining bottlenecks

- **Large update batches (0.85× C at 100 and 1,000 readings per command).** Most of the remaining time is user CPU in `apply_arguments`. malloc and free take about 20%, spread over 15 small per-reading allocations (readings, amounts, PDP states, row ranges, stored texts) at about 0.5% each, with i128 time arithmetic and the decimal COUNTER subtraction after that. Reusing per-command buffers across readings is the next step. Process startup is not the cause: an empty pipe session takes 0.77 ms for Rondi and 1.7 ms for C.
- **Single-reading updates on wide files (0.91× C).** C memory-maps the file and issues one syscall per command. Rondi still uses about four, for the header read and one write per archive. A further reduction would need either fewer positioned writes or a mapping, and the mapping is not available without `unsafe`.
- **Native `.rondi` durable updates.** The `workload` bench ran at 142 updates/s in the same container. `strace -c -w` attributes 96.8% of the time to `fsync`, two per update: the rewritten JSON checkpoint and its directory after the rename. CPU work is not the limit. Halving the syncs needs an append-only log committed with one `fdatasync`, and group commit across concurrent writers would go beyond that. Either change alters the on-disk format, so it needs versioning, migration and crash-recovery tests before it can land. This branch measures the cost but does not change the native format.

### `#![forbid(unsafe_code)]`

The new and rewritten code forbids unsafe code at module level: `update`, `format_value` and the CLI's `fetch_format`. The `rondi` and `rondi-cli` crates cannot forbid it crate-wide without first replacing these existing calls:

- `rondi`, 46 unsafe sites:
  - `safe_fs.rs` (12): `openat` and `fstatat` path confinement.
  - `rrd_binary.rs` (11): `localtime_r`/`strftime`, the mmap probe, `fcntl` locks, `geteuid`, `F_GETFL`/`F_SETFL`.
  - `rrd_create.rs` (7): `statvfs`.
  - `time/local.rs` (4) and `rpn/calendar.rs` (4): `localtime_r` and `gmtime_r`.
  - `vdef.rs` (3).
  - `tune_modify.rs` (2).
  - `rpn/ordering.rs` (2): `qsort` for compatible ordering.
  - `storage.rs` (1).
- `rondi-cli`, 27 unsafe sites:
  - `main.rs` (10): `setlocale`, `snprintf`.
  - `print_format.rs` (6): `localeconv`, `strftime`.
  - `frontend/list.rs` (5).
  - `cparse.rs` (3).
  - `frontend/pipe.rs` (2).
  - `frontend/mod.rs` (1).

`rondi-server` also has unsafe code: 36 sites in the rrdcached listener, plus its account, listing, file and signal code.

Most of these sites match C library behavior that the compatibility tests observe, such as locale, time zone and qsort order, so replacing them is compatibility work rather than performance work.

### Verdict

The engineering target was 2× on the highest-priority bottleneck, per-argument positioned writes in `.rrd` updates. Against the original Rondi it was met: 2.1× to 3.7× on batched updates. Against C it was not: batched updates reached 0.85 to 0.99×.

Fetch and xport now beat C:

- r3-fetch-wide: 2.47×.
- r2-fetch-long: 1.92×.
- r1-fetch-short: 1.58×.
- x1-xport: 1.31×.

Rondi beats C by 1.06× to 1.24× on single-reading updates to narrow files and on the mixed workload. It still loses on wide-file updates and large batches, for the reasons above. The native `.rondi` path was measured but not changed.
