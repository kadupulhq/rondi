# Behavioral specifications

This directory holds implementation-neutral specifications of RRDtool
behavior that Rondi reproduces, one file per area (for example `rpn.md`).
Each is written before the code that implements it.

| Area | Specification | Tests |
|---|---|---|
| RPN expressions in CDEF, VDEF and xport | [rpn.md](rpn.md) | `crates/rondi-cli/tests/rpn_spec_vectors.rs` |
| `rrdtool tune` data source and archive changes | [tune-modify.md](tune-modify.md) | `crates/rondi-cli/tests/tune_modify_spec.rs` |
| `rrdtool tune` data source header options | [tune-header.md](tune-header.md) | `crates/rondi-cli/tests/tune_header_spec.rs` |
| `rrdtool restore` from an XML dump | [restore.md](restore.md) | `crates/rondi-cli/tests/restore_spec_vectors.rs` |
| Decimal number conversion and its readers | [numbers.md](numbers.md) | `crates/rondi-cli/tests/numbers_spec_vectors.rs` |
| `rrdtool create` definitions, layout and output file | [create.md](create.md) | `crates/rondi-cli/tests/create_spec_vectors.rs` |
| Opening an `.rrd` file: header checks, versions, section and data sizes, current-row words | [open.md](open.md) | `crates/rondi-cli/tests/open_spec_vectors.rs` |
| `rrdtool resize` row changes and `resize.rrd` | [resize.md](resize.md) | `crates/rondi-cli/tests/resize_spec_vectors.rs` |
| `COMPUTE` data sources: grammar, storage, update, info/dump and restore | [compute.md](compute.md) | `crates/rondi-cli/tests/compute_spec_vectors.rs`, `create_spec_vectors.rs`, `restore_spec_vectors.rs` |
| `rrdtool update` and `updatev` readings, rates, PDP and CDP state, rows and output | [update.md](update.md) | `crates/rondi-cli/tests/update_spec_vectors.rs` |
| Holt-Winters archives: create-time state, `update` and `tune` | [holt-winters.md](holt-winters.md) | `crates/rondi-cli/tests/hw_spec_vectors.rs` |
| At-style time specifications, `update` timestamps, `dump` date comments | [time-spec.md](time-spec.md) | `crates/rondi-cli/tests/time_spec_vectors.rs` |
| Command dispatch, option parsing, help, exit status, environment, alias executables, `info`/`fetch`/`list` output | [cli.md](cli.md) | `crates/rondi-cli/tests/cli_spec_vectors.rs` |
| Pipe mode (`rrdtool -`): line reading, quoting, built-in commands, replies | [pipe-mode.md](pipe-mode.md) | `crates/rondi-cli/tests/cli_spec_vectors.rs` |
| `PRINT`/`GPRINT` formats, SI scaling, `strftime` and duration suffixes, `--imginfo` | [format-strings.md](format-strings.md) | `crates/rondi-cli/tests/cli_spec_vectors.rs` |
| `graph`, `graphv` and `xport` options, elements, value range, image size, legend layout, output and limits | [graph.md](graph.md) | `crates/rondi-cli/tests/graph_spec_vectors.rs` |
| `graph --imgformat SVG` document structure, drawing, text, identifiers and normalization; PDF and EPS samples | [graph-svg.md](graph-svg.md) | `crates/rondi-cli/tests/graph_svg_vectors.rs` |
| `graph` PNG: colour type, chunks, grid fitting and the pixel tolerance against RRDtool | [graph-png.md](graph-png.md) | `crates/rondi-cli/tests/graph_png_differential.rs` |
| `graph --imgformat PDF` and `EPS`: command behavior, page box, metadata, the drawing as the SVG scene, text, EPS images and the size failure, the compatibility bar and the decisions (specification and vectors; not implemented) | [graph-pdf.md](graph-pdf.md) | `crates/rondi-cli/tests/data/graph_pdf_vectors.json`, replayed by `scripts/graph-pdf-vectors.py check`; `scripts/graph-pdf-pixels.py` for pixels |
| `rrdcached` request protocol and commands | [rrdcached.md](rrdcached.md) | `crates/rondi-cli/tests/rrdcached_spec_vectors.rs` |
| `rrdcached` options, listeners, pid file, signals, journal and timers | [rrdcached-daemon.md](rrdcached-daemon.md) | `crates/rondi-cli/tests/rrdcached_spec_vectors.rs` |
| Native `.rondi` store: definitions, updates, rows, snapshots | [native-store.md](native-store.md) | `crates/rondi/tests/native_differential.rs`, `crates/rondi/src/data_source.rs` |
| `rrdtool fetch` archive choice and returned rows, as the `.rondi` store follows them | [fetch.md](fetch.md) | `crates/rondi/tests/native_differential.rs`, `crates/rondi/src/queries.rs` |
| `rrdtool info` text of a `.rondi` database | [info.md](info.md) | `crates/rondi/tests/native_differential.rs`, `crates/rondi/src/native_info.rs` |
| `rrdtool dump` XML of a `.rondi` database, and restoring such XML into `.rondi` | [dump.md](dump.md) | `crates/rondi/tests/native_differential.rs`, `crates/rondi/src/native_dump.rs`, `crates/rondi/src/native_restore.rs` |

Each specification states the observable behavior, how it was established
(documentation, black-box test, or reference-source inspection), and the
tests that cover it. It must not contain RRDtool source excerpts, C line
numbers, or translated pseudocode. See [`../PROVENANCE.md`](../PROVENANCE.md).

The compatibility matrix lives in [`../compatibility.md`](../compatibility.md).
