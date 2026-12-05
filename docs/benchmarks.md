# Workload benchmark

The checked-in benchmark runs `mise exec -- cargo bench -p rondi --bench workload`. It performs 300 local updates into a 120-row archive, 300 durable updates with request IDs into a second one, then fetches the first archive 50 times. Until 2026-11-11 every update rewrote the JSON file with `sync_all`, an atomic rename and a directory sync; the [version 2 log](architecture.md#first-format-decision) replaced that.

Container runs recorded 2026-11-11 in Docker on OrbStack (arm64, btrfs) with the pinned `rust:1.98.0` image, against the parent of the log commit with the same benchmark source. Medians of 9 alternating runs:

| Operation | JSON rewrite | Version 2 log | Ratio |
| --- | ---: | ---: | ---: |
| Update | 313 /s | 704 /s | 2.25× |
| Durable update | 153 /s | 440 /s | 2.9× |
| Fetch | 121,800 /s | 177,000 /s | 1.45× |

The sync-bound rows are noisy on this host: within this run the old durable rate ranged from 30 to 440 updates/s. An earlier session of 9 pairs measured 2.4× for updates and 1.8× for durable updates, so treat the durable gain as between those values. Under `strace -f -c`, the 600 updates made 1,505 `fsync` calls before and 913 `fsync` or `fdatasync` calls after. That is one sync per plain update and two per durable update (journal, then database), plus the checkpoint rewrites, instead of two and three.

Fetch is faster because the checkpoint is binary. In a release-build micro-timing on a 120-row database, decoding the version 1 JSON took 6.8 µs. Decoding a binary checkpoint, including its CRC, took 1.4 µs, and 3.3 µs with 40 update frames to replay. A JSON checkpoint, as first committed, measured 0.63× of the old fetch speed.

Earlier runs:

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

`mise exec -- cargo bench -p rondi --bench rrd_queries --locked` runs Rondi's standard-library harness (`crates/rondi/benches/harness/`) over two fixtures with four GAUGE sources and one AVERAGE archive of 120 or 7,200 rows. Each fixture holds known value blocks and has wrapped its ring. Creation and durable updates happen before timing. `rrd_fetch` times `fetch_rrd_file` over the retained rows; `graph_calc` times the graph engine's script parsing, `data_fetch`, `data_calc`, and `xport` for four DEFs, one CDEF (arithmetic `x0,x1,+,x2,+,x3,+,4,/` or sequential `x0,PREV,ADDNAN`), and a MAXIMUM VDEF. Returned data and its disposal are timed. Each workload warms up for one second and collects 50 samples over at least three seconds; the harness reports the mean with a 95% Student's t interval. Pass a name to run only matching workloads, save a baseline with `-- --save-baseline <name>`, and compare a later run on the same quiet host with `-- --baseline <name>`. Baselines land under `target/tmp/bench-baselines`. `cargo test --benches` runs each workload once as a smoke test.

Recorded with Criterion 0.8, before the harness replaced it, on 2026-10-14 on macOS 27.0.1, Mac15,10 / M3 Max (arm64, 14 logical CPUs), Rust 1.98.0, after merging `main` into the compatibility branch:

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

## Native format against `.rrd`

`scripts/perf-compare/format/run.sh` runs one workload through three file implementations in the same process model: RRDtool 1.11.0's library (`rrd_bench.c`, calling `rrd_update_r` and `rrd_fetch_r`), Rondi's `.rrd` code (`Store::update_rrd`, `Store::fetch_rrd`), and Rondi's `.rondi` store (`Store::update`, `Store::fetch`). The workload is one GAUGE source and one 120-row AVERAGE archive at a 1-second step: 3,000 updates, then 5,000 fetches of the whole archive.

Each implementation ran without and with a sync per update:

- **No sync.** `.rrd` updates do not sync in either implementation; `.rondi` ran under `eatmydata`, which `strace` confirmed removes all of its syncs.
- **Sync.** The harnesses call `fdatasync` on the `.rrd` file after each update; `.rondi` syncs by itself, about once per update.

Before timing, the run checks that RRDtool and Rondi produce identical `rrdtool fetch` output after 500 updates. Recorded 2026-11-11 in the `rondi-perf:tools` image (Docker on OrbStack, Linux 7.2 arm64, overlay on btrfs); 7 rotated repetitions; medians with 95% bootstrap intervals against RRDtool in the same sync mode. Raw data: `scripts/perf-compare/results/2026-11-11/format-compare.jsonl`.

| Case | Updates/s | vs RRDtool | Fetches/s | vs RRDtool |
| --- | ---: | --- | ---: | --- |
| RRDtool `.rrd`, no sync | 218,098 | 1 | 300,610 | 1 |
| Rondi `.rrd`, no sync | 259,182 | 1.19 [1.07, 1.28] | 192,146 | 0.64 [0.62, 0.66] |
| Rondi `.rondi`, no sync | 95,507 | 0.44 [0.31, 0.50] | 285,671 | 0.95 [0.92, 0.97] |
| RRDtool `.rrd`, sync | 1,328 | 1 | 279,789 | 1 |
| Rondi `.rrd`, sync | 833 | 0.63 [0.25, 1.01] | 183,102 | 0.65 [0.58, 0.69] |
| Rondi `.rondi`, sync | 1,484 | 1.12 [0.73, 1.25] | 278,968 | 1.00 [0.89, 1.05] |

What this shows:

- **With a sync per update, the format hardly matters.** All three run at the disk's sync rate, and run-to-run spread (250 to 1,900 updates/s) is far larger than the differences between them.
- **Without syncs, `.rondi` updates cost more CPU than `.rrd` updates:** about 10 µs against 4.6 µs for RRDtool. An `.rrd` update rewrites a few hundred bytes in place. A `.rondi` update reads the whole file, checks its CRC, decodes the checkpoint, replays the pending frames, and every 65th update rewrites the file. Keeping the decoded state in memory, which the store's exclusive ownership of its root allows, would remove most of that work.
- **In-process `.rrd` fetch is slower in Rondi (0.64×).** RRDtool maps the small file, while Rondi reads it and builds the full header description before selecting rows. The pipe-mode fetch cases above, which include parsing and formatting the output, still favour Rondi by 1.5× to 2.6×.
- **This is one small workload.** Wider files, more archives and longer retention change the balance. `.rondi` now holds several data sources and archives ([native-store.md](compatibility/native-store.md)), but these runs use one of each.

### Dedicated host, three builds

The laptop host above is noisy, so the same `run.sh` workload was rerun on a dedicated-CPU DigitalOcean droplet (c-4: 4 dedicated vCPUs, Intel Xeon Platinum 8280, Debian 13, Linux 6.12 x86_64, ext4 on the droplet's local disk) in the same `rondi-perf:tools` image. It compared three builds of the `.rondi` store: before the named-data-source engine (`6c45bdf`), with it (`4b8942b`), and with multiple archives and flat row storage (the commit that adds this section). Two rounds rotated the order of the builds, 7 repetitions each, so every value is the median of 14 runs, with a 95% bootstrap interval of the ratio to RRDtool in the same run. Raw data: `scripts/perf-compare/results/2026-11-11/format-compare-do-*`. These numbers are x86_64 and are not comparable with the arm64 table above.

| `.rondi` case | Before `6c45bdf` | `4b8942b` | Multiple archives |
| --- | ---: | ---: | ---: |
| Fetches/s, no sync | 102,066 (1.74× [1.72, 1.77]) | 55,898 (0.95× [0.94, 0.96]) | 75,563 (1.30× [1.28, 1.31]) |
| Updates/s, no sync | 49,522 (0.97× [0.95, 0.98]) | 31,684 (0.61× [0.61, 0.63]) | 36,660 (0.71× [0.70, 0.72]) |
| Updates/s, sync | 5,227 (0.46× [0.44, 0.49]) | 4,676 (0.40× [0.37, 0.42]) | 4,963 (0.42× [0.37, 0.43]) |

RRDtool ran at 51,288 to 51,623 updates/s and 57,845 to 58,824 fetches/s without syncs, and 11,362 to 11,970 synced updates/s, in every build's runs; Rondi's `.rrd` path stayed at 1.76× to 1.78× for updates and 1.13× to 1.14× for fetches. So the differences between builds are the `.rondi` store's own:

- **The named-data-source engine made native reads and updates slower.** Each read decodes the checkpoint and replays the pending update frames, and the engine first stored every row as its own vector and allocated several vectors per replayed update. Flat row storage and consolidation that computes before it commits, without allocating rows, recover about half of the loss. Fetch stays faster than RRDtool's library, but is still 26% slower than before, and updates are 26% slower.
- **On a real disk, synced `.rondi` updates run at under half of RRDtool's synced rate, in every build.** Both sync about once per update, and the checkpoint rewrite every 65th update is too rare to explain the gap. The laptop's container disk hid this gap. The next section tests the explanation that each append grew the file.

### Dedicated host, reserved log space and lighter reads

A second c-4 droplet (Intel Xeon Platinum 8358, otherwise as above) ran the same rotation for three builds: multiple archives (`faca235`), with zeros reserved after each checkpoint for the next 64 update frames (`3b4e957`), and with replay that reuses its working space, one open per update, and a vectorized check of the reserved zeros (`ab774a4`). Medians of 14 runs with the 95% bootstrap interval of the ratio to RRDtool; raw data: `scripts/perf-compare/results/2026-11-11/format-compare-do2-*`. This is a different host from the previous table, so compare within this table.

| `.rondi` case | `faca235` | Reserved zeros `3b4e957` | Lighter reads `ab774a4` |
| --- | ---: | ---: | ---: |
| Fetches/s, no sync | 71,494 (1.27× [1.27, 1.28]) | 60,417 (1.07× [1.07, 1.08]) | 81,313 (1.45× [1.44, 1.47]) |
| Updates/s, no sync | 34,431 (0.69× [0.69, 0.70]) | 34,896 (0.70× [0.69, 0.70]) | 48,220 (0.96× [0.95, 0.97]) |
| Updates/s, sync | 4,532 (0.43× [0.42, 0.46]) | 9,700 (0.99× [0.90, 1.02]) | 11,102 (1.09× [1.00, 1.15]) |

RRDtool ran at 49,775 to 50,143 updates/s and 56,145 to 56,480 fetches/s without syncs, and 9,953 to 10,252 synced updates/s; Rondi's `.rrd` path stayed at 1.62× to 1.65× for updates and 1.09× for fetches.

- **Growing the file was the synced-update gap.** With the reserved zeros an append overwrites file data in place and its `fdatasync` has no size change to commit, and synced updates go from 0.43× to parity with RRDtool.
- **The reserved zeros first cost reads 15%,** because every read checked them one byte at a time. Checking them with a branch-free fold, reusing the replay's working space instead of allocating vectors for each replayed update, and opening the file once per update leave fetch 14% faster than before the reservation and 45% faster than RRDtool's library, and unsynced updates within 4% of RRDtool's.

## RRDtool comparison over pipe mode

`scripts/perf-compare` compares Rondi's `rrdtool` personality with the pinned C RRDtool 1.11.0 on the same commands, files and machine. Kadupul drives RRDtool as a child process through `rrdtool -`, so every case feeds a command stream to one long-running pipe-mode process and times it from spawn to exit.

### Method

`gen_fixtures.sh` uses the reference `rrdtool` to create and prefill two templates and writes the command streams.

- `narrow.rrd`: step 300, two COUNTER sources, AVERAGE and MAX archives at 1, 6, 24 and 288 PDPs (94,816 bytes), prefilled with 105,120 readings.
- `wide.rrd`: step 60, 20 GAUGE sources, five archives up to 100,000 rows (23 MB), prefilled with 100,000 readings.

Readings arrive with up to a third of a step of jitter, 1% gaps of three steps, and 5% `U` values.

`rrdtool create` and `rrdtool restore` start each archive's ring at a random row, so two generations hold the same data in different layouts. `normalize_rrd.py` rotates every ring so that its newest row is the last physical row, which leaves `rrdtool dump` output unchanged. With that step, generation is byte-for-byte repeatable, and the script writes `FROZEN.sha256` for `sha256sum -c`.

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
(cd /fx/f && sha256sum -c "$REPO/scripts/perf-compare/results/2026-11-10/run2-FROZEN.sha256")
scripts/perf-compare/run.sh /fx/f results.jsonl 7 C=/usr/local/bin/rrdtool base=/opt/base/rrdtool opt=/opt/opt/rrdtool
scripts/perf-compare/analyze.py results.jsonl C base opt
```

The `rrdtool` paths for Rondi are symbolic links to the `rondi` binary. Raw JSON lines and the environment are in `scripts/perf-compare/results/2026-11-10/`:

- `run2.jsonl`: the results below, with fixtures matching `run2-FROZEN.sha256`.
- `baseline.jsonl`, `opt1.jsonl` to `opt3.jsonl`: earlier runs of intermediate builds. Their workload streams match the current ones (`run1-fixture-hash-prefixes.txt`), but their templates came from before normalization, so ring positions differ.

The run used Docker 29.8.2 on OrbStack with Linux 7.2.12 arm64 (Apple M3 Max, 14 CPUs, 16 GB) on btrfs. Rust was 1.98.0 with the repository's release profile, and the reference was RRDtool 1.11.0 built with GCC 14.2 from the verified upstream tarball. The host was not otherwise idle, and the original build's own ratio against C moved by up to 0.18 between runs, so treat differences under about 5% as noise.

### Results

"Original" is `origin/main` at 1fadbd7. "Optimized" is this branch. Ratios are time ratios, so above 1 means faster, with 95% bootstrap intervals over 7 repetitions. In every case, all three implementations returned 0 errors and byte-identical output. Every write case left byte-identical files.

| Case | Mode | C ms | Original ms | Optimized ms | Optimized vs original | Optimized vs C |
| --- | --- | ---: | ---: | ---: | --- | --- |
| w1-single-db | throughput | 102.1 | 111.2 | 94.5 | 1.17 [1.11, 1.19] | 1.13 [1.08, 1.15] |
| w1-single-db | latency | 127.2 | 128.2 | 113.7 | 1.17 [1.15, 1.25] | 1.12 [1.08, 1.20] |
| w2-many-db-narrow | throughput | 115.1 | 137.5 | 104.2 | 1.32 [1.15, 1.38] | 1.09 [1.05, 1.22] |
| w2-many-db-narrow | latency | 143.4 | 142.5 | 133.9 | 1.14 [0.96, 1.34] | 1.18 [1.06, 1.41] |
| w3-many-db-wide | throughput | 22.9 | 27.4 | 24.2 | 1.02 [0.93, 1.34] | 0.97 [0.95, 1.08] |
| w-batch-10 | throughput | 20.4 | 43.6 | 19.5 | 2.30 [2.11, 2.50] | 1.04 [1.00, 1.09] |
| w-batch-100 | throughput | 9.6 | 33.7 | 9.4 | 3.57 [3.50, 3.96] | 1.04 [0.88, 1.07] |
| w-batch-1000 | throughput | 7.7 | 33.2 | 7.4 | 4.49 [4.33, 5.13] | 1.05 [1.01, 1.15] |
| r1-fetch-short | throughput | 112.4 | 123.8 | 71.2 | 1.75 [1.60, 1.84] | 1.53 [1.47, 1.63] |
| r1-fetch-short | latency | 116.8 | 130.8 | 71.9 | 1.77 [1.73, 2.01] | 1.71 [1.61, 1.83] |
| r2-fetch-long | throughput | 246.8 | 260.9 | 127.5 | 2.09 [2.05, 2.13] | 1.96 [1.90, 2.06] |
| r3-fetch-wide | throughput | 2898.5 | 3075.5 | 1098.9 | 2.83 [2.74, 2.86] | 2.59 [2.49, 2.70] |
| x1-xport | throughput | 172.3 | 267.7 | 130.7 | 2.11 [2.01, 2.20] | 1.35 [1.31, 1.51] |
| m1-mixed | throughput | 87.3 | 103.3 | 74.7 | 1.40 [1.30, 1.47] | 1.11 [1.04, 1.19] |
| m1-mixed | latency | 102.0 | 107.2 | 81.2 | 1.32 [1.21, 1.51] | 1.19 [1.17, 1.37] |

Latency percentiles per command in microseconds (p50/p95/p99), optimized against original:

- w1: 10/17/26 against 12/18/34.
- w2: 11/24/36 against 12/25/40.
- r1: 33/49/73 against 61/86/115.
- m1: 10/35/46 against 12/62/73.

Maximum RSS was within 1% of the original in every case. C used 25.6 MB on r3, against 15.9 MB for Rondi, which streams fetch rows. Under valgrind's DHAT, the 1,000-reading batch case allocates 146,152 blocks (12.7 MB), against 290,706 blocks (17.0 MB) before the allocation changes below.

### What changed and why

**Write coalescing.** The original made 70,018 syscalls for the 1,000-reading batch case, 34,718 `lseek` and 34,696 `write`, against 692 for C. `perf` showed the time in the syscall path and btrfs extent locking. Every argument wrote its changed header span and each consolidated row range with a separate seek and write.

An update command now holds its writes until it ends, merges row ranges that continue one another in an archive's ring, and stores each archive's rows with at most two positioned writes, plus one header write. This is safe because no archive row is read back during a command and the file stays exclusively locked throughout. A later range that does not continue the pending run stores that run first, so overwrite order is unchanged. The batch case fell from 34,696 write syscalls to 156 (including replies).

A test checks that one multi-reading command leaves the same bytes as one command per reading, across ring wraps, gaps longer than an archive, three consolidation levels, and a failing reading part way through. A deliberately broken continuation check makes it fail.

**Header handling.** Each update also read the header twice and re-encoded every archive's state after each reading. It now uses the header that validation already read, encodes archive state once per command, and skips the condition-variable wake-up when no thread waits for the inode.

**Fetch formatting.** On fetch, the hot path was glibc `snprintf` for `%0.10e` (hack_digit, `__printf_fp` and `__mpn_*`), then a `String` per value, then a second open and parse of the file to look for unknown consolidation function names. Fetch now writes finite values with Rust's correctly rounded exponent formatting in the C spelling and the locale's decimal point. A test compares it with `snprintf` over 300,000 values, including exact ties, subnormals and three-digit exponents, on both glibc and Apple libc. NaN, which only a daemon can send, still goes to the C library because glibc and Apple spell its sign differently. The name check reuses the information the fetch already parsed.

**xport formatting.** xport spent 76% of its time in RRDtool's own printf emulation, which builds several strings per value. `push_data_value` writes the same digits directly. A test checks it against the general printer over 300,000 values, including rounding carries at every power of ten.

**Per-reading allocations.** After coalescing, large batches were still 0.85× of C, with about 20% of the time in malloc and free. DHAT counted 29 allocations per reading. The changes:

- Readings borrow their text from the argument.
- Per-argument working vectors are reused across a command.
- Row values move into their queued range instead of being copied, and the empty range of following rows is no longer built.
- The saved current rows are kept only when a row can fall past the end of the file.
- In pipe mode, words move into their strings instead of being copied, and the option scanner moves operands instead of cloning them.
- Ring advance and PDP placement use 64-bit arithmetic when it cannot overflow, keeping the 128-bit path otherwise.

Together these made batches 1.04–1.05× of C.

### Run 3: update cases after the allocation and header changes

Recorded 2026-11-11 on the same frozen fixtures (hashes identical to `run2-FROZEN.sha256`), 9 repetitions, update cases only; raw data in `scripts/perf-compare/results/2026-11-11/run3-updates.jsonl`. "Run 2" is the binary measured above; "run 3" adds:

- One value pool per command for queued rows.
- Reused PDP run buffers and borrowed stored counter text.
- 64-bit COUNTER and DERIVE differences up to 2^53, checked bit for bit against the decimal path.
- Pipe words sized once.
- Header parsing that reads each 80-byte CDP entry with one bounds check.

| Case | C ms | Run 2 ms | Run 3 ms | Run 2 vs C | Run 3 vs C |
| --- | ---: | ---: | ---: | --- | --- |
| w1-single-db | 122.1 | 95.3 | 91.8 | 1.29 [1.19, 1.37] | 1.30 [1.19, 1.50] |
| w2-many-db-narrow | 123.3 | 111.0 | 108.7 | 1.13 [1.03, 1.18] | 1.15 [1.04, 1.33] |
| w3-many-db-wide | 21.8 | 22.3 | 19.7 | 0.97 [0.87, 1.10] | 1.08 [0.98, 1.16] |
| w-batch-100 | 10.1 | 8.6 | 6.9 | 1.14 [1.10, 1.25] | 1.38 [0.91, 1.48] |
| w-batch-1000 | 8.0 | 7.2 | 5.3 | 1.10 [1.07, 1.15] | 1.50 [1.42, 1.62] |

All outputs and files stayed byte-identical to C. This session ran faster than run 2 for C as well, so compare ratios, not milliseconds, across runs. DHAT counts 32,344 allocations on the 1,000-reading batch, down from 146,152 in run 2. The remaining per-reading allocations are the pipe words themselves, the option scanner's copy of its word list and the per-reading pieces vector, about three per reading.

### Remaining bottlenecks

- **Single-reading updates on wide files (1.08× C, interval 0.98 to 1.16).** C memory-maps the file and issues one syscall per command. Rondi makes two header reads and one positioned write per touched archive, about 3.3 writes per command on this fixture. After the header parse was cut, profiles show those syscalls as the largest remaining cost. Fewer writes would need rows of different archives to be adjacent, which the format does not allow; a mapping is not available without `unsafe`.
- **About three allocations per reading.** These are the pipe words, the option scanner's copy and the pieces vector. Removing them needs the scanner to borrow its words from the pipe line, which changes the interface of every command.
- **Native durable updates take two syncs.** The journal and the database log are separate files. One sync would need the request ID in the database frame and the idempotency index rebuilt from database logs; group commit would also need concurrent writers, which the single write worker does not have.

### `#![forbid(unsafe_code)]`

The new and rewritten code forbids unsafe code at module level: `update`, `format_value`, `native_log` and the CLI's `fetch_format`. The `rondi` and `rondi-cli` crates cannot forbid it crate-wide without first replacing these existing calls:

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

The engineering target was 2× on the highest-priority bottleneck, per-argument positioned writes in `.rrd` updates. Against the original Rondi it was met: 2.3× to 4.5× on batched updates. Against C it was not: batched updates are 1.04–1.05×, and the batch-100 interval reaches below parity.

Fetch and xport beat C by wide margins:

- r3-fetch-wide: 2.59×.
- r2-fetch-long: 1.96×.
- r1-fetch-short: 1.53–1.71×.
- x1-xport: 1.35×.

Updates beat C by 1.09× to 1.18× on single readings to narrow files and by 1.11× to 1.19× on the mixed workload.

In run 2, wide-file single updates were the one case not ahead (0.97×). In run 3 every update case is ahead of C: batches by 1.38× to 1.50×, single readings by 1.08× to 1.30×. The w3 and batch-100 intervals still reach below 1. The 2× target against C is still unmet for updates.

The native `.rondi` log raised plain update throughput by 2.25× to 2.4× and durable updates by 1.8× to 2.9× across two sessions. Durable updates still sync the journal separately, so they gain less from the log than plain updates do. Fetch is 1.45× faster.
