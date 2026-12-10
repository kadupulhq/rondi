# Rondi

[![Rust](https://github.com/kadupulhq/rondi/actions/workflows/rust.yml/badge.svg?branch=main)](https://github.com/kadupulhq/rondi/actions/workflows/rust.yml)
[![Security](https://github.com/kadupulhq/rondi/actions/workflows/security.yml/badge.svg?branch=main)](https://github.com/kadupulhq/rondi/actions/workflows/security.yml)
[![CodeQL](https://github.com/kadupulhq/rondi/actions/workflows/codeql.yml/badge.svg?branch=main)](https://github.com/kadupulhq/rondi/actions/workflows/codeql.yml)
[![Quality Gate Status](https://sonarcloud.io/api/project_badges/measure?project=kadupulhq_rondi&metric=alert_status)](https://sonarcloud.io/summary/new_code?id=kadupulhq_rondi)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

Rondi is a **pure Rust implementation of RRDtool**: the `.rrd` round-robin database format, the `rrdtool` command line and `rrdcached`, matching RRDtool 1.11.0 byte for byte where it can and differentially tested against the real C programs. It contains no C code and links no C libraries; like any Rust program, it uses only the operating system's C library for system calls. It is built for Kadupul and usable anywhere RRDtool is: Cacti, Munin, Smokeping, collectd and scripts that call `rrdtool`.

Kadupul, like Cacti, drives RRDtool as a child process: its `lib/rrd.php` pipes commands to `rrdtool -`. Rondi exists to replace that dependency with a Rust implementation without changing what Kadupul sees: on every surface it shares with RRDtool (the `.rrd` format, the `rrdtool` and `rrdcached` command lines and protocol) the target is the exact behavior of RRDtool 1.11.0, including file bytes, output, error text and exit status. It reimplements that behavior in Rust rather than wrapping librrd. One Cargo workspace and coordinated release contain the storage library, CLI, and daemon.

The native `.rondi` store implements GAUGE values, fixed sampling steps, AVERAGE consolidation, bounded retention, durable server update journaling, and a versioned local HTTP/JSON API over a Unix socket. Separately, the `rrdtool` compatibility alias can create, inspect, fetch, and update a tested subset of existing `.rrd` binary files in place. `.rondi` files are not binary-compatible `.rrd` files.

## Current support

Rondi is pre-alpha and not a drop-in replacement. No release has been published; everything below describes `main`. Compatibility is checked against pinned RRDtool 1.11.0 C behavior, including file bytes, command output, errors, and daemon replies on disposable fixtures. Passing those cases does not establish complete drop-in compatibility.

On `main` at `204f58a`, `RONDI_REQUIRE_ORACLE=1 cargo test --workspace` passes 560 tests on macOS arm64 against Homebrew RRDtool 1.11.0, and CI passes 566 on both Linux x86_64 and Linux aarch64 against RRDtool 1.11.0 built from the release tarball, with none failed or ignored. Most of those tests run the same input through both implementations and compare the results. The [compatibility matrix](docs/compatibility.md#test-evidence) records the runs and the per-platform differences Rondi reproduces.

| Surface | Implemented scope | Remaining limits |
| --- | --- | --- |
| Native `.rondi` storage | GAUGE, fixed steps, heartbeat, AVERAGE, bounded retention, journal recovery, local JSON API | Separate format from `.rrd`; no general RRDtool interchange |
| `.rrd` storage and CLI | Tested v3-v5 layouts with GAUGE, COUNTER, DERIVE, ABSOLUTE, DCOUNTER and DDERIVE sources and AVERAGE/MIN/MAX/LAST archives, plus `create`, `info`, `dump`, `update` and `tune` options of Holt-Winters archives; create, update/updatev, fetch, info, first/last/lastupdate, dump/restore, list, tune (including `rrd_modify` DS and RRA changes), v3/v4 resize, flushcached, stdin command mode | `tune` structure changes refuse Holt-Winters archives, and `update` refuses Holt-Winters groups it does not model; no local fallback after a failed `--daemon` connection; `tune --daemon` drops DS/RRA changes; complete option and error parity remain incomplete |
| Graph calculations and exports | DEF/CDEF/VDEF/SHIFT, fetch and mixed-step data preparation, RPN with RRDtool 1.11.0 operator semantics, XML/JSON xport, CSV/TSV/SSV/XML/JSON graph export, numeric PRINT/GPRINT and SI scaling | `--daemon` sends FLUSH where RRDtool sends FETCH; the last row of a PREDICT-family CDEF with shift 0 differs |
| Graph rendering | Native PNG with LINE/AREA/STACK/TICK and rules; image size, layout keys, legends, colors, `--zoom` and options match for the default font | PNG bytes and fonts differ from RRDtool; SVG, PDF and EPS are refused; complete Cacti graph coverage is unverified |
| `rrdcached` | Unix and TCP listeners, `-U`/`-G` privilege drop, upstream-format journals, upstream signal handling, tested request handlers including CREATE, UPDATE, FETCH/FETCHBIN, FLUSH, LIST, STATS, TUNE and SUSPEND/RESUME | Rondi never forks; `-o` log format differs; TCP has no authentication; full configuration and lifecycle parity remain incomplete |
| RRDProxy | `rrdtool-proxy` and `rrdproxy` names with tested help/version/error behavior | Proxy daemon and wire protocol are unimplemented; no librrd C ABI is provided |

The [compatibility matrix](docs/compatibility.md) and [defect register](docs/COMPATIBILITY_DEFECTS.md) record the detailed boundaries. The [roadmap](docs/ROADMAP.md) tracks the work needed for a drop-in replacement.

## Install

Each release after 0.1.0 publishes the same `rondi` executable in three forms:

- **Container image** `ghcr.io/kadupulhq/rondi` for `linux/amd64` and `linux/arm64`, signed with cosign and carrying build provenance and an SBOM. The entrypoint is `rrdtool`; the image runs as the distroless `nonroot` user in `/data`.

  ```sh
  docker run --rm -v rrd:/data ghcr.io/kadupulhq/rondi create t.rrd --step 10 DS:x:GAUGE:20:U:U RRA:AVERAGE:0.5:1:10
  docker run --rm -v rrd:/data ghcr.io/kadupulhq/rondi lastupdate t.rrd
  docker run -d -v rrd:/data -p 42217:42217 --entrypoint rrdcached ghcr.io/kadupulhq/rondi -g -B -b /data -l 0.0.0.0:42217
  ```

  The image also contains `rrdcached`, `rrdupdate`, `rrdcreate`, `rrdinfo`, `rrdtool-proxy` and `rrdproxy` in `/usr/local/bin`. TCP `rrdcached` has no authentication, so publish its port only on a trusted network. Verify a pulled image with `gh attestation verify oci://ghcr.io/kadupulhq/rondi:<version> --owner kadupulhq`.
- **Archives** on the GitHub release for `x86_64` and `aarch64` Linux (glibc 2.34 or later) and macOS, each with a `.sha256` file and a build provenance attestation. Unpack one and run `scripts/install-compat-links.sh "$PWD/bin/rondi" "$HOME/.local/bin"` to create the compatibility names.
- **Linux packages** on the GitHub release: `rondi_X.Y.Z-1_amd64.deb` and `_arm64.deb`, tested on Debian 12 and 13 and Ubuntu 22.04 and 24.04, and `rondi-X.Y.Z-1.x86_64.rpm` and `.aarch64.rpm`, tested on AlmaLinux 9 and 10 (RHEL-compatible), Fedora 43, openSUSE Leap 15.6 and 16.0 (SLES-compatible) and Tumbleweed. One RPM serves all of them. The RPMs are unsigned; check them with `gh attestation verify <file> --owner kadupulhq`. Each package installs `/usr/bin/rondi` and keeps the compatibility names in `/usr/lib/rondi/bin`, so it coexists with the distribution's `rrdtool` package; point an application's RRDtool path at `/usr/lib/rondi/bin/rrdtool`. It also installs `rondi-rrdcached.service` (not enabled, starting `/usr/lib/rondi/bin/rrdcached`) and a `rondi` system account.

  ```sh
  sudo apt install ./rondi_X.Y.Z-1_amd64.deb        # Debian, Ubuntu
  sudo dnf install ./rondi-X.Y.Z-1.x86_64.rpm       # RHEL 9+, Fedora
  sudo zypper install --allow-unsigned-rpm ./rondi-X.Y.Z-1.x86_64.rpm   # SLES 15 SP6+, openSUSE
  sudo systemctl enable --now rondi-rrdcached
  ```
- **Crates** on crates.io: `cargo install rondi-cli --locked` installs `rondi`.

## Quick start

```sh
mise exec -- cargo run -p rondi-cli -- create temperature --step 10 --heartbeat 25 --rows 6 --start 1700000000
mise exec -- cargo run -p rondi-cli -- update temperature 1700000010 21.5
mise exec -- cargo run -p rondi-cli -- update temperature 1700000020 22
mise exec -- cargo run -p rondi-cli -- fetch temperature
```

Run the daemon and use server mode:

```sh
mise exec -- cargo run -p rondi-cli -- --root ./data server --listen ./run/rondi.sock
mise exec -- cargo run -p rondi-cli -- --socket ./run/rondi.sock update temperature 1700000030 22.5
mise exec -- cargo run -p rondi-cli -- --socket ./run/rondi.sock fetch temperature
```

The daemon and local commands above use the same `./data` store. Run the server in a separate terminal. It publishes its socket with mode `0600`. Both daemons require the socket's parent directory to belong to the account that binds it; group or other write permission requires the sticky bit. An unprivileged process should use its own `./run` directory rather than root-owned `/tmp`. Existing symlinks, non-socket entries, and live sockets are rejected, while stale sockets can be replaced safely.

JSON startup binds and sets permissions inside a private staging directory before publishing the socket with `renameat`. Every socket ancestor must be owned by root or the binding account; shared writable ancestors require the sticky bit to protect directory entries. Daemon RRD reads and writes walk parent directories through descriptors without following symlinks, and CREATE publishes from a private staging directory through its opened parent. Native journals must be regular files owned by the daemon, have exactly one link, and have no group or other write permission before recovery, append, or compaction can modify them. rrdcached CREATE accepts at most 64 MiB of encoded archive data and headers per operation. These safeguards deliberately differ from upstream. Library callers prepare the JSON server with `prepare_server(config)` before starting threads, then pass the result to async `run`; see [API and durability](docs/api.md).

See [architecture](docs/architecture.md), [API and durability](docs/api.md), and [compatibility](docs/compatibility.md). Rondi is not currently a drop-in replacement. Its known compatibility defects are tracked in [docs/COMPATIBILITY_DEFECTS.md](docs/COMPATIBILITY_DEFECTS.md). The plan for closing them is in [docs/ROADMAP.md](docs/ROADMAP.md).

Build the single executable and create the requested compatibility symlink names with:

```sh
mise exec -- cargo build --release -p rondi-cli --locked
scripts/install-compat-links.sh "$PWD/target/release/rondi" "$HOME/.local/bin"
```

The names are installed for packaging and mode selection; legacy-compatible behavior remains incomplete as listed in the defect register.

Rondi ships no PHP. A service definition that starts Cacti's proxy as `php rrdtool-proxy.php [options]` runs Rondi as `rrdtool-proxy [options]` instead (under the packages, `/usr/lib/rondi/bin/rrdtool-proxy`). Only the help, version and invalid-option responses are implemented; the proxy daemon and its wire protocol are not.

For systemd deployments, `packaging/systemd/rondi-rrdcached.service` is the packaged security profile; the Linux packages install it with `ExecStart` pointing at `/usr/lib/rondi/bin/rrdcached` and create the account. For a manual install, provision a dedicated unprivileged `rondi` user and group first, install the compatibility symlink as `/usr/bin/rrdcached`, and enable the unit. It explicitly sets `-m 0660 -s rondi` and keeping the journal outside the base directory with `-j /var/lib/rondi-journal`; the service data and socket directories are group-owned and unavailable to other users. Do not use this profile with a shared `/tmp` base directory.

The unauthenticated `rrdcached` adapter refuses to serve as root unless `-B` with `-b` confines its paths. A Unix socket defaults to `0600`; use `-m` or `-s` to explicitly configure broader access.

Graph, export, dump, and restore outputs are opened as RRDtool opens them: new files get mode `0666` less the umask, and symbolic links, hard links, FIFOs and devices are written through. `resize` opens `resize.rrd` the same way, except that a FIFO or device there fails as in RRDtool. `dump` and `resize` refuse an output that is their own input. A failed forced restore preserves a pre-existing destination, although an I/O failure can leave partially written contents. XML restore is limited to 4096 data sources, 4096 archives, and one million rows and values; oversized dumps fail before destination creation. These are deliberate safety differences from RRDtool.

The current `rrdtool` alias supports tested fetch and update paths against version 0003-0005 `.rrd` layouts on 64-bit little-endian targets. Time parsing includes tested RRDtool absolute, relative, and calendar forms. It also accepts RRDtool's stdin command mode (`rrdtool -`), used by Kadupul's poller, with tested `update --template` handling. For example:

```sh
rrdtool fetch /tmp/sample.rrd AVERAGE --start 1700000000 --end 1700003600 --resolution 300
rrdtool update /tmp/sample.rrd 1700003610:42.5
rrdtool update /tmp/sample.rrd --daemon unix:/run/rrdcached.sock 1700003620:43
rrdtool updatev /tmp/sample.rrd 1700003630:43.5
rrdtool xport --start 1700000000 --end 1700003600 --step 300 DEF:load=/tmp/sample.rrd:traffic_in:AVERAGE XPORT:load:Traffic
rrdtool graph /tmp/sample.png --imgformat=PNG --width 400 --height 100 --start 1700000000 --end 1700003600 DEF:load=/tmp/sample.rrd:traffic_in:AVERAGE LINE1:load#00aa44:Traffic
rrdtool tune /tmp/sample.rrd --heartbeat traffic_in:600 --minimum traffic_in:0
printf 'update /tmp/sample.rrd --template traffic_in:traffic_out 1700003640:100:200\nquit\n' | rrdtool -
```

For supported basic data sources, `tune` also accepts `--maximum`, `--data-source-type`, and `--data-source-rename`, and the operations that add, delete or resize data sources and archives:

```sh
rrdtool tune /tmp/sample.rrd DS:errors:COUNTER:600:0:U RRA#0:+100
```

`resize` supports tested v3/v4 archives and follows RRDtool's fixed output filename. Run it from the directory where `resize.rrd` should be written; an existing `resize.rrd` is rewritten in place and a symbolic link there is followed:

```sh
cd /tmp
rrdtool resize sample.rrd 0 GROW 10
```

The v5 resize path and uncommon archive layouts remain unsupported or unverified.

The tested `dump`/`restore` subset can also round-trip basic v3/v5 files through RRDtool XML:

```sh
rrdtool dump /tmp/sample.rrd /tmp/sample.xml
rrdtool restore /tmp/sample.xml /tmp/sample-restored.rrd
```

Restore stages a new output file and refuses to replace an existing path unless `--force-overwrite` is specified. XML from specialized data-source or archive types remains unsupported.

Fetch and `xport` use shared RRDtool-compatible locking. Updates use exclusive locking and support one value per basic data source with AVERAGE, MIN, MAX, or LAST archives. The raw-decimal update path preserves COUNTER/DERIVE input precision above 2^53; float-only library callers remain limited to exactly representable integers.

Graph data preparation supports per-DEF windows and steps, consolidation, dependent CDEFs, VDEF substitutions, and ordered SHIFT operations. Differential tests exercise RPN numeric parsing, stack operations, unknown handling, trend/prediction calculations, numeric PRINT/GPRINT formatting, and SI scaling. Native PNG rendering supports the primitives and limits listed above, but exact RRDtool images remain a compatibility gap. See the [compatibility matrix](docs/compatibility.md) for the tested subsets.

## Localization

Rondi includes pure-Rust localization with no external i18n dependencies or OS locale requirements:

- **65 CLI message locales (`rondi::Locale`):** the 20 Tier 1 locales (`en`, `de`, `es`, `fr`, `it`, `pt-BR`, `nl`, `ru`, `uk`, `ja`, `ko`, `zh-CN`, `zh-TW`, `ar`, `hi`, `pl`, `tr`, `sv`, `vi`, `id`) plus 45 further message locales (`af`, `am`, `ha`, `ig`, `mg`, `rw`, `so`, `sw`, `xh`, `yo`, `zu`, `fa`, `he`, `bn`, `mr`, `ta`, `te`, `th`, `ur`, `bg`, `el`, `lv`, `pt-PT`, `cs`, `da`, `fi`, `hu`, `ro`, `sk`, `nb`, `ca`, `hr`, `sr`, `sl`, `lt`, `et`, `ka`, `ms`, `fil`, `ne`, `pa`, `gu`, `kn`, `ml`, `bs`). All 65 catalogs are translated. Regional variants such as `en-GB`, `es-MX`, `fr-CA`/`fr-MA`/`fr-SN`, `sw-TZ`, and `ar-EG`/`ar-MA`/`ar-SA` fall back to their language's catalog; `pt-PT` has its own.
- **73 pure-Rust `LC_TIME` locales (`rondi::TimeLocale`):** all 20 Tier 1 locales plus 53 additional regional and Kadupul locales (`af-ZA`, `am-ET`, `ar-EG`, `ar-MA`, `ar-SA`, `bg-BG`, `bn-BD`, `el-GR`, `en-GB`, `es-MX`, `fa-IR`, `fr-CA`, `fr-MA`, `fr-SN`, `ha-NG`, `he-IL`, `ig-NG`, `lv-LV`, `mg-MG`, `mr-IN`, `pt-PT`, `rw-RW`, `so-SO`, `sw-KE`, `ta-IN`, `te-IN`, `th-TH`, `ur-PK`, `xh-ZA`, `yo-NG`, `zu-ZA`, `cs-CZ`, `da-DK`, `fi-FI`, `hu-HU`, `ro-RO`, `sk-SK`, `nb-NO`, `ca-ES`, `hr-HR`, `sr-RS`, `sl-SI`, `lt-LT`, `et-EE`, `ka-GE`, `ms-MY`, `fil-PH`, `ne-NP`, `pa-IN`, `gu-IN`, `kn-IN`, `ml-IN`, `bs-BA`). Serbian uses the Cyrillic `sr-RS` table, including for `sr_RS@latin`.
- **Native `rondi` CLI:** Pass `--lang <locale>` (for example `rondi --lang ja --help`) or set POSIX `LC_ALL`, `LC_MESSAGES`, or `LANG`.
- **Compatibility front ends (`rrdtool`, `rrdupdate`, `rrdcreate`, `rrdinfo`, `rrdcached`):** Honor POSIX `LC_ALL`, `LC_MESSAGES`, and `LANG` without adding non-RRDtool flags. Under `C`, `POSIX`, `en`, or an unset locale, output remains byte-for-byte identical to RRDtool 1.11.0.
- **Time formatting (`LC_TIME`):** `PRINT`/`GPRINT` `:strftime` and `:valstrftime` honor `LC_ALL`, `LC_TIME`, and `LANG`. When the requested locale is not installed in the host C library (such as in minimal containers), Rondi falls back to its built-in pure-Rust `rondi::locale` tables for `%a`, `%A`, `%b`, `%B`, `%h`, `%p`, `%P`, `%c`, `%x`, `%X`, and `%r`. Library callers pass `rondi::Locale` or `rondi::TimeLocale` explicitly without reading environment variables.

## Performance measurements

Run the checked-in workloads with the pinned toolchain:

```sh
mise exec -- cargo bench -p rondi --bench workload
mise exec -- cargo bench -p rondi --bench rrd_workload
```

`workload` measures durable native-store updates and fetches. `rrd_workload` compares individual and batched `.rrd` updates, checks identical file bytes, and measures 1,440-row fetches. These are local elapsed-time measurements rather than statistical performance guarantees. Recorded environments and native-store baseline results are in [benchmarks](docs/benchmarks.md).

## Continuous integration and Docker validation

GitHub Actions runs the Rust checks on Linux x86_64 and ARM64. It builds the pinned RRDtool 1.11.0 oracle from its upstream release tarball, verifies the tarball SHA-256, and runs formatting, Clippy, the full workspace test suite, documentation generation, and release builds in the same container. This ensures the RRDtool differential tests execute instead of being skipped because the oracle is missing. A separate fuzz job builds every target and replays committed seeds; its RPN differential target needs a local RRDtool oracle and is not replayed in that job. The security workflow runs Semgrep and RustSec `cargo-audit` against `Cargo.lock` and `cargo-deny` against dependency advisories, licenses, duplicate versions, and registry sources. CodeQL is configured for Rust and GitHub Actions; GitHub only runs its code scanning upload where repository visibility and plan settings enable it. The SonarQube Cloud workflow builds the same pinned oracle, collects coverage with `cargo llvm-cov` and a Clippy report, and uploads both for the quality gate shown above.

The Container image workflow builds the release `Dockerfile` for `linux/amd64` and `linux/arm64` on pull requests that touch it or the crates, and smoke-tests the amd64 image. The Binaries workflow builds and smoke-tests the release archives on pull requests that touch their build, and installs, exercises and removes each Linux package in each tested release (`packaging/smoke-test.sh`).

Run the same checks locally in a disposable Linux container with:

```sh
docker build --progress=plain -f docker/Dockerfile.test -t rondi-test .
```

The test image builds RRDtool 1.11.0 from the upstream release tarball and verifies its SHA-256 before compiling it as the differential oracle.

To run the checked-in Kadupul poller stream smoke against disposable files (with the Kadupul checkout next to this repository by default):

```sh
mise exec -- bash scripts/smoke-kadupul-poller.sh
```

Set `KADUPUL_ROOT`, `RRDTOOL_BIN`, or `RONDI_BIN` to override the checkout or executable paths. This exercises Kadupul's real `rrd_init()` process/session helper and update-template command stream; it does not run the database-backed poller loop.

To run Kadupul's Docker behaviour suite, which includes the database-backed poller, once with the RRDtool of Kadupul's test image and once with Rondi in its place, and compare what the two runs observed:

```sh
RONDI_LINUX_BIN=/path/to/linux/rondi bash scripts/smoke-kadupul-behavior.sh
```

`RONDI_LINUX_BIN` is a `rondi` executable built for the Docker host's Linux platform. Set `KADUPUL_ROOT` and `KADUPUL_REF` to choose the Kadupul repository and commit, and `PYTHON` for the interpreter that runs Kadupul's harness. The script works in a scratch clone, where it makes the harness's `docker compose exec` sessions use umask 022 and points the test image's `rrdtool` shim at Rondi for the second run. It needs Docker with Compose, takes two full runs of the suite, and exits 0 when every scenario is the same in both.

## Releases

Version tags (`vMAJOR.MINOR.PATCH`, with optional SemVer prerelease or build metadata) use GitHub-generated release notes, grouped by the pull request labels in [.github/release.yml](.github/release.yml). Label pull requests with `enhancement`, `bug`, or `documentation` so they appear under the matching section; unlabeled changes appear under “Other Changes.” The maintainer checklist, including publishing to crates.io, is in [docs/RELEASING.md](docs/RELEASING.md).

## Contributing

Changes are reviewed through pull requests using the repository's [pull request template](.github/PULL_REQUEST_TEMPLATE.md). New dependencies follow the [dependency policy](docs/DEPENDENCIES.md): pure Rust, minimal, and reviewed before they are added. Report compatibility differences with the exact RRDtool version, command, output, exit status, and a disposable `.rrd` fixture where possible.

## License

Rondi is licensed under either the MIT License or the Apache License, Version 2.0, at your option (SPDX `MIT OR Apache-2.0`). See [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE). This covers the code, documentation, scripts, container and workflow files, fuzz targets, and test inputs that Rondi authors.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in Rondi by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

Rondi is an independent, behavior-compatible implementation of RRDtool 1.11.0, copyright Tobias Oetiker and contributors, which is licensed under GPL-2.0-or-later with the RRDtool FLOSS License Exception. Rondi is implemented from documentation, behavioral specifications and black-box tests against RRDtool 1.11.0 ([PROVENANCE](https://github.com/kadupulhq/rondi/blob/main/docs/PROVENANCE.md)). Two parts derive from RRDtool files that carry their own permissive licenses: the rrdcached client path and address handling, from the MIT-licensed client library, and the decimal number conversion, from a BSD-licensed file. They are kept with their upstream notices in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md). The help text Rondi prints is RRDtool's, reproduced byte for byte, and keeps its upstream notice. RRDtool's own notice and exception text are reproduced unchanged in [COPYRIGHT](COPYRIGHT), and the GPL version 2 text in [LICENSE-GPL-2.0](LICENSE-GPL-2.0).
