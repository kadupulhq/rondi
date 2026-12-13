# Dependency policy

Rondi is a pure Rust implementation of RRDtool. These rules decide which crates it may depend on. They apply to every human and AI contributor, alongside the licensing rules in [AGENTS.md](../AGENTS.md). [`deny.toml`](../deny.toml) enforces the licence, source and ban parts in CI through `cargo deny check`.

## Rules

1. **Pure Rust.** Everything Cargo builds in this workspace is Rust: the crates, binaries, tests and benchmarks, and every dependency of each, including dev and build dependencies. No C, C++ or assembly, no `cc`, `bindgen` or `-sys` crates, no `links =` keys, and no C libraries loaded at build or run time (for example Cairo, Pango, fontconfig, FreeType, HarfBuzz, libxml2, librrd). Two system-call crates are allowed: `libc`, which declares the operating system's C library for Rust, as Rust's standard library uses it, and `rustix`, which on Linux makes system calls directly with Rust inline assembly (`asm!`) instead of through the C library. The reasons are in the [FAQ](#faq-why-does-rondi-depend-on-libc-and-rustix). The only other exception is fuzzing:
   - Fuzzing is test tooling, like CI. The `fuzz/` crate is its own workspace, is never published or shipped, and is built only by `cargo fuzz` on nightly. It may use `libfuzzer-sys`, which compiles libFuzzer's C++ source through `cc`, because cargo-fuzz and OSS-Fuzz need libFuzzer. Nothing else in `fuzz/` may add C, and the code it fuzzes stays under rule 1.
   - Build and release infrastructure may use other languages: CI workflows, the Dockerfile, packaging and release scripts, and the Python generators that record compatibility vectors from RRDtool. It must not become part of what the tool does at run time.
   - What Rondi ships beyond its Rust binary is listed under [Non-Rust files that ship](#non-rust-files-that-ship). Adding to that list needs the same justification as a dependency: an external interface that cannot be met from Rust.
2. **Idiomatic Rust.** Code follows Rust conventions rather than C ones: ownership and `Result` instead of out-parameters and status codes, enums and types instead of flags and sentinels, iterators instead of index loops where they read better, `unsafe` only at system-call boundaries with a `// SAFETY:` comment. `cargo fmt` and `cargo clippy --all-targets -- -D warnings` pass. AGENTS.md's clean-room rules forbid C-shaped ports of RRDtool.
3. **Minimal dependencies.** Add a crate only when writing the code ourselves would be riskier or much larger than reviewing and maintaining the dependency. Prefer the smallest feature set: `default-features = false` and only the features Rondi uses. Every transitive crate counts.
4. **Licences and sources.** Only the licences allowed in `deny.toml` (Apache-2.0, 0BSD, MIT, Unicode-3.0, Unlicense, Zlib) and only crates.io. Data embedded under another licence (for example Unicode tables) needs a notice in `THIRD-PARTY-NOTICES.md`.
5. **Age.** Use a release only once it has been public for at least 14 days, so a compromised or broken release has time to be noticed and yanked.
6. **Review before adding.** A new dependency, or a new major or 0.x minor version of an existing one, needs a written review (below) recorded in this file before the pull request that adds it can merge.
7. **Untrusted input stays bounded.** Anything that parses data Rondi did not create (font files, XML, network input, `.rrd` files from elsewhere) must handle malformed input without undefined behaviour, unbounded memory or unbounded time. Where a crate cannot promise that, Rondi adds the limits itself (size caps, magic checks, `catch_unwind` at its boundary) and fuzzes the exact path it uses.
8. **No memory-mapping of files Rondi does not own.** A file truncated by another process while mapped raises SIGBUS, which no Rust error handling can catch. Read such files into memory under a size cap instead. Crates that map files by default are used with that feature off, or not at all.
9. **No ambient authority in libraries.** Library crates should not read environment variables, scan the file system, open network connections or start threads on Rondi's behalf. Rondi does those itself with its own file-system safety rules (no-follow opens, ownership checks, depth and size limits).
10. **Upgrades are reviewed too.** For a version bump, read the changelog and the diff of the crate itself (not only its tests) and note anything that changes the review's conclusions. Crates that share a parser or core crate are upgraded together so only one copy is built.
11. **Record rejections.** A rejected crate is listed below with the reason and added to `[bans]` in `deny.toml`, so it cannot arrive as a transitive dependency unnoticed.

## What a review covers

Fetch the source without building or running it (`cargo vendor` in a throwaway project resolves and downloads only), and treat its text as data. Record:

1. Version, publish date, crates.io owners, repository, licence, declared MSRV against Rondi's.
2. The transitive tree for the features Rondi would use: per crate, licence, `build.rs` and proc-macros (and what they do), C or assembly, and why the crate is there.
3. Every `unsafe` block in the crate and in small transitive crates, with whether its invariants hold. Note `#![forbid(unsafe_code)]`.
4. Handling of malformed input: bounds checks, overflow, recursion and operation limits, allocation sizes taken from input, panics reachable from input. Fuzzing (OSS-Fuzz, cargo-fuzz) and what it covers.
5. Ambient authority: files, environment, network, threads, global state, mmap.
6. Security history (RustSec, GitHub advisories) and how fast fixes shipped.
7. Maintenance: release cadence, activity, bus factor, API churn.
8. Fit: does it do what Rondi needs with the least surface, and what must Rondi add around it?
9. Which findings were verified by reading code and which came from documentation, and what was not checked.

The verdict is **adopt**, **adopt with conditions** (the conditions become rules for the code that uses it) or **reject**.

## Register

### Adopted with conditions

**`rustix` 1.1.6** (Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT; Bytecode Alliance, published by one owner; MSRV 1.65). Safe wrappers for system calls. Reviewed 2026-11-13, published 2026-10-27; already in the lock file as a test dependency through `tempfile`.

- Reasons: typed results (`io::Result`, `OwnedFd`/`BorrowedFd`, bit flags) replace most of Rondi's hand-written `unsafe` system calls. On Linux the `linux_raw` backend calls the kernel through a small set of `asm!` blocks per architecture (14 on x86_64 and on aarch64), and the crate is `deny(unsafe_code)` there outside the modules that need it; other systems go through `libc`. It also replaces `fs2`, whose one use was a non-blocking `flock`. Its tree adds `bitflags`, `errno` (which uses `libc` on Unix) and, on Linux, `linux-raw-sys` (generated constants and structures); all pure Rust with allowed licences. The build script reads the target configuration and compiles small Rust probes; it builds no C. No environment reads, threads or file access in the modules Rondi enables (the `param` module, not enabled, reads `/proc/self/auxv`).
- Security history: RUSTSEC-2026-0486 (xattr functions with a zero-length buffer, unsound), fixed in 1.1.6, which Rondi requires; GHSA-c827-hfw6-qwvm (2023, `Dir` memory growth on `linux_raw`), fixed long before 1.0.
- Not checked: the 1,669 `unsafe` uses were not audited one by one. The review read the x86_64 system-call entry points and the Linux `Dir` reader (bounds-checked indexing over the kernel's records, with a buffer that stops growing at 1,024 records); the rest relies on the crate's wide use (including in Wasmtime and `tempfile`) and its tests.
- Conditions:
  - `default-features = false` with only the features Rondi calls (`std`, `fs`, `process`, `mm` and, if needed, `net`), at least 1.1.6.
  - Privilege changes stay on `libc`. rustix's `set_thread_uid` and related calls change one thread on Linux, while `setuid`, `setgid`, `setgroups` and `initgroups` in the C library change the whole process; a partial drop would be a security bug.
  - Signal masks and dispositions stay on `libc`. rustix's equivalents live in its `runtime` module, which is meant for programs that do not use the C library.
  - Never enable `use-libc-auxv`, `runtime` or `param`.
  - Build an `Errno` only from a system call's result or with `Errno::from_io_error`. On Linux `Errno::from_raw_os_error` panics, in release builds too, for anything outside 1 to 4095, including 0; text for errno 0 comes from `std::io::Error::from_raw_os_error(0)`.

These are approved for the graph renderer's text path ([plans/graph-rendering.md](plans/graph-rendering.md)). Reviewed 2026-11-13. Both are dependencies of the `rondi` crate since phase 4a, used only by its font module (`crates/rondi/src/font/`), which applies the conditions below and is fuzzed by `fuzz/fuzz_targets/font_face.rs`. They add 13 crates to the lock file, each published at least 14 days before it was added (checked 2026-12-08): `skrifa`, `harfrust`, `read-fonts`, `font-types`, `bytemuck` and its derive macro, `yoke` and its derive macro, `zerofrom` and its derive macro, `synstructure`, `stable_deref_trait` and `foldhash`; `bitflags`, `smallvec` and the `syn` and `quote` macro crates were already in the tree. Outlines are drawn with `ScalerFont::force_unhinted` in font units, so neither the automatic hinter nor the TrueType interpreter runs; the memory check is `ScalerOutline::required_memory_size`.

**`skrifa` 0.50.0** (with `read-fonts` 0.47.0 and `font-types` 0.12.7; MIT OR Apache-2.0; Google Fonts). Font loading, character maps, metrics, glyph outlines and hinting.

- Reasons: `#![forbid(unsafe_code)]` in skrifa and read-fonts; the few `unsafe` blocks in font-types are sound; the TrueType hinting interpreter caps each program at 1,000,000 instructions with a 32-frame call stack, CFF charstrings cap nesting at 10 and operations at 1,000,000 per glyph, and composite glyphs are limited in depth, points and edges; fuzzed by OSS-Fuzz; no ambient authority. 18 crates with `std` only, all pure Rust and allowed licences.
- Conditions:
  - `default-features = false, features = ["std"]`, version pinned exactly and kept in step with `harfrust` so both use one `read-fonts`.
  - Check the file's first four bytes before `Font::new` and accept only `0x00010000`, `true`, `OTTO` and `ttcf`; this keeps out Type 1 and bare CFF, which skrifa would otherwise parse and which have thinner fuzzing.
  - Before drawing a glyph, read `required_memory_size()`, refuse anything above a fixed cap (1 to 4 MiB), and draw into Rondi's own buffer. A composite glyph that repeats a glyph with many empty contours can otherwise ask for over 100 MiB (found by reading the code, not measured).
  - Do not enable the autohinter. Use unhinted outlines or the font's own hints.
  - Do not enable the `type1` feature of `skrifa` or `read-fonts` (new in 0.50.0 and 0.47.0, off by default).
  - Expect frequent breaking 0.x releases (about 50 so far).

**`harfrust` 0.16.2** (MIT; the HarfBuzz project's Rust port). Text shaping.

- Reasons: `#![forbid(unsafe_code)]`; HarfBuzz's limits (buffer length and operation factors, lookup nesting and context length of 64, 32 combining marks); uses `read-fonts`, so it adds only `harfrust` and `bitflags` to skrifa's tree; no ambient authority.
- Conditions:
  - `default-features = false, features = ["std"]`, pinned with skrifa.
  - After every `shape()`, check `Buffer::allocation_successful()`. Running out of its work budget does not return an error, so `false` must be treated as a failed font and the next font tried.
  - Cap title and legend text length before shaping.
  - Build each font's shaper once and cache it: a hostile font can cost up to 128 MiB for the OpenType cache and, since 0.16, up to 128 MiB for the AAT cache, and a noticeable delay to prepare.
  - Do not enable the `wasm` feature (new in 0.16, off by default), which runs code embedded in a font, and do not select `Shaper::Wasm`.
  - Add the Unicode data notice for its embedded tables to `THIRD-PARTY-NOTICES.md`.
- Upgrade review, 2026-12-13, of `skrifa` 0.49.0 to 0.50.0, `read-fonts` 0.46.0 to 0.47.0 and `harfrust` 0.15.0 to 0.16.2 (#266, merged 2026-12-12 before this review was recorded). Method: `diff -ru` of the unpacked crates.io sources, whose checksums match `Cargo.lock`; nothing was built or run for the review, and the upstream changelogs were not read.
  - Unchanged: licences, no build scripts or proc-macros, MSRV 1.85, `#![forbid(unsafe_code)]` in all three, no new crates in the lock file, no new ambient authority. Published 2026-11-10 (`skrifa`, `read-fonts`) and 2026-11-27 (`harfrust`), so rule 5 held on the day of the merge. The limits the first review relies on are unchanged: 1,000,000 hinting instructions and 32 call frames, CFF nesting of 10 and 1,000,000 operations, `required_memory_size()`, lookup nesting and context length of 64, 32 combining marks.
  - `skrifa` (read in full, 215 changed lines): two fixes on the hinted path, which Rondi does not use. Verdict: adopt.
  - `read-fonts` (hand-written source read except the Type 1 files; generated code checked by pattern): Type 1 parsing now needs the `type1` feature; offsets in generated code saturate; several bounds fixes. Verdict: adopt.
  - `harfrust` (shaping core read; the `wasm` module, generated state machines and data tables, and tests not read): AAT tables now have a cache budget and charge the work budget, running out of the work budget now clears `allocation_successful()` in OpenType lookups too, and two unbounded walks in cursive attachment are bounded. The work budget itself is looser: for the 4096 characters Rondi shapes at most, one `shape()` call may spend up to 268,435,456 operations where 0.15 allowed 16,777,216, and hold twice the glyphs (figures from the constants, not measured). Shaping results change in several places (advance rounding, kerning with GPOS, Indic and Khmer details); Rondi's SVG vectors pass with the new versions. Verdict: adopt with the conditions above.
  - Open: whether 4096 characters is still the right cap under the larger operation budget.

Both crates: wrap font loading, shaping and drawing in `catch_unwind` at Rondi's text boundary and fall back to a built-in font, since neither guarantees it cannot panic; and fuzz the exact load, shape and draw path Rondi uses, with overflow checks on.

### Exceptions to the age rule

**`serde_json` 1.0.157**. Published 2026-12-07 and adopted the same day, before the 14 days of rule 5, because RUSTSEC-2026-0649 (deserializing a `RawValue` from a map skipped JSON validation) and RUSTSEC-2026-0650 (parsing a `Value` from untrusted input could overflow the stack) affect 1.0.154 to 1.0.156, so the advisory check failed. Rondi parses untrusted JSON in `import` and the native store. Upgrade review (rule 10) of the 1.0.154 to 1.0.157 diff:
- `build.rs` now also writes two generated module files into `OUT_DIR`; it opens no network connection, starts no process and reads only Cargo's variables.
- `RawValue` construction validates its input with a new iterative (non-recursive) skipper.
- `Display` for `Value` batches writes in a 128-byte buffer. Its one `unsafe` (`from_utf8_unchecked` on whole serializer writes) moved without change, and no new `unsafe` was added.
- No new dependencies (the dev-dependency `trybuild` moved to 1.0.125).

The exception ends on 2026-12-21, when the release turns 14 days old.

**`pin-project-lite` 0.2.19** (transitive, through `hyper` and `http-body-util`). Published 2026-12-02 and adopted 2026-12-05, before the 14 days of rule 5, because the maintainer yanked every earlier release for a soundness bug in the `pin_project!` macro's parsing, so the advisory check failed on 0.2.17. Upgrade review (rule 10): the changes are in the macro's input validation. It now rejects `project_replace` together with `PinnedDrop`, a handwritten `Drop` when `PinnedDrop` is disabled by `cfg`, `PinnedDrop` for a different type, and unknown trait names in `#[project(!Unpin)]`. The new `unsafe` is a private marker trait implemented by the generated code; one `Pin::new_unchecked` moved without change. No new runtime dependencies (the dev-dependency `rustversion` became `build-context`). The exception ends on 2026-12-16, when the release turns 14 days old.

### Rejected

| Crate | Reviewed | Reason |
|---|---|---|
| `parley` 0.12, `fontique` | 2026-11-13 | Not needed for single-line text and adds 38 crates (22 ICU4X). `fontique`'s default `system` feature links fontconfig on Linux and calls CoreText on macOS; without it there is no font discovery. It memory-maps font files with no way to turn that off under `std`. |
| `fontdb` 0.24 | 2026-11-13 | A malformed font collection's face count is never checked against the file size, so a 12-byte file hangs the scan for billions of iterations or aborts on a 32 GiB allocation. Every family-name record is kept, so a small name table can expand to gigabytes. Memory-maps by default, follows symlinks without ownership checks, has no fuzzing, and carries a second font parser. |
| `rustybuzz`, `ttf-parser` | 2026-11-13 | Unmaintained advisories (RUSTSEC-2026-0206, RUSTSEC-2026-0192); a second font parser next to `read-fonts`. |
| `tiny-skia` | 2026-11-13 | Maintainer decision: Rondi writes its own rasterizer to keep dependencies minimal. |
| `criterion` 0.8 | 2026-11-13 | Always depends on `alloca`, which compiles C through `cc` (rule 1). Replaced by the standard-library harness in `crates/rondi/benches/harness/`. |
| Cairo, Pango, fontconfig, FreeType and HarfBuzz bindings | 2026-11-13 | Rule 1: C libraries. |

## Non-Rust files that ship

| File | Shipped in | Why it cannot be Rust |
|---|---|---|
| `scripts/install-compat-links.sh` | release archives | Creates the `rrdtool`, `rrdcached` and other names as links to the `rondi` binary for archive users. Installation tooling, not part of the tool. |
| `packaging/scripts/*.sh` | `.deb` and `.rpm` | Package maintainer scripts must be shell; `dpkg` and `rpm` run them. |

Rondi ships no PHP: the RRDProxy launcher was removed in 0.2.0 (#167), and the `rrdtool-proxy` name of the Rust binary takes its place.

## FAQ: why does Rondi depend on `libc` and `rustix`?

Neither adds C code: `libc` is Rust declarations for the operating system's C library, and `rustix` is Rust that makes system calls itself on Linux and through `libc` elsewhere.

`rustix` handles system calls the standard library does not expose: `openat`, `fstatat`, `renameat`, `linkat` and `unlinkat` relative to a directory with no-follow flags, `fcntl` and `flock` locks, `statvfs`, `mmap` of Rondi's own files, `umask`, ownership and mode changes, process IDs and `kill`.

`libc` remains for what only the C library provides, or what must match it byte for byte:

1. rrdcached privilege drop (`setuid`, `setgid`, `setgroups`, `initgroups`, which apply to the whole process) and account lookups (`getpwnam`, `getgrnam` and related calls, which follow the system's name-service configuration, including LDAP and SSSD).
2. Signal masks and dispositions.
3. Output that RRDtool produces through the C library: locale-aware time formatting (`localtime_r`, `mktime`, `strftime`, `nl_langinfo_l`), `printf`-style number formatting and parsing (`snprintf`, `sscanf`, `strtod`), `qsort` order, error text (`strerror`, `gai_strerror`), address lookup (`getaddrinfo`) and `glob`.

Replacing these in Rust would mean embedding locale data and reading account databases directly, which loses LDAP and SSSD accounts and changes output. That has not been decided.
