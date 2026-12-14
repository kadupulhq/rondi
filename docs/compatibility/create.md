# `rrdtool create`

This specification describes what RRDtool 1.11.0 does when `rrdtool create`
sets up a new RRD file: the command line, the order of its checks, the
grammar of data source (DS) and round robin archive (RRA) definitions with
their error texts, the numbers they accept, the file it writes and its
initial state, templates, sources, the output file, resource limits and the
cache daemon. It is written so that `create` can be implemented from it and
from the vectors in `crates/rondi-cli/tests/data/create` without reading
RRDtool's source.

Every rule carries a provenance tag:

- **documentation**: stated in `rrdcreate(1)`, `librrd(3)` (for durations)
  or the command's usage text.
- **black-box**: observed by running `/opt/homebrew/bin/rrdtool` 1.11.0
  (macOS arm64) and the pinned 1.11.0 build on Linux aarch64 and x86_64
  (Debian containers) against chosen inputs, and pinned by the vectors where
  the rule names them.
- **reference-source-inspection**: none. No rule in this document needed the
  reference source.

Each rule is also classed as **must** (a replacement reproduces it exactly,
byte for byte where it concerns file content), **should** (expected for
compatibility but allowed to differ in the way the rule states, or not
pinned byte for byte), or **defect** (a reference bug or undefined behavior;
the rule says what a replacement does instead, or that the vectors pin the
reference behavior for now).

## Terms

- *S* is the step in seconds and *L* the last update time in whole seconds.
- An archive has a consolidation function (CF), *p* primary data points
  (PDPs) per row and *n* rows. Its *slot length* is *T = p·S*.
- *Classic* CFs are `AVERAGE`, `MIN`, `MAX` and `LAST`. *Holt-Winters* CFs
  are `HWPREDICT`, `MHWPREDICT`, `SEASONAL`, `DEVSEASONAL`, `DEVPREDICT` and
  `FAILURES`.
- *Unknown* is the platform's default quiet NaN: `0x7ff8000000000000` on
  arm64 and aarch64, `0xfff8000000000000` on x86_64 (CR-74).
- *Masked form* of a created file: every archive's rows rotated so the row
  after the current row comes first, and every current-row word set to 0.
  The vectors compare created files in masked form (CR-60).
- Error output is always `ERROR: <message>` and a newline on standard error,
  nothing on standard output, exit status 1 (CR-3). The rules below give
  only `<message>`.

## 1. Command shape

**CR-1** (documentation; must). The synopsis is
`rrdtool create filename [--start|-b start] [--step|-s step]
[--template|-t file] [--source|-r file] [--no-overwrite|-O]
[--daemon|-d address] [DS:...] [RRA:...]`.

**CR-2** (black-box; must). `rrdtool create` with no further argument
prints the create usage text on standard output and exits 0. The text
starts with the RRDtool banner, whose second line is `Compiled` followed by
the build's date and time (empty in the macOS build). That build time is
not part of the contract; the tests drop it before comparing (vector
`000-noargs`).

**CR-3** (black-box; must). On success nothing is written to standard output
or standard error (unless the file name is `-`, CR-63) and the exit status
is 0. On any failure the output is one `ERROR: <message>` line on standard
error and the exit status is 1.

**CR-4** (black-box; must). Options and positional words may be interleaved
in any order (`-b 1000000000 o.rrd DS:... RRA:...` and
`o.rrd DS:... RRA:... -b 1000000000` are equivalent). `--` ends option
processing; every later word is positional, so `o.rrd DS:... RRA:... -- -s 20`
fails with `can't parse argument '-s'`.

**CR-5** (black-box; must). Option syntax:

- Short options take their value attached or as the next word (`-b100`,
  `-b 100`) and may be clustered (`-Ob 1000000000`).
- Long options must be spelled in full; abbreviations are not accepted:
  `--sta` and `--st` fail with `invalid option -- 'sta'` /
  `invalid option -- 'st'`. A long option takes its value as `--start=V` or
  as the next word.
- An unknown option fails with `invalid option -- '<name>'` (the long name
  without dashes, or the single letter).
- A missing value fails with `option requires an argument -- '<letter>'`
  for a short option (`-s`, `-b`) and with
  `option requires argument -- '<name>'` for a long one (`--step`,
  `--template`, `--start`); note the different wording.
- `--no-overwrite=1` fails with `option takes no arguments -- 'no-overwrite'`.
- Repeating `-b` or `-s` keeps the last value; repeating `-O` is harmless.

**CR-6** (black-box; must). Options are processed left to right and each is
checked when it is read, so the first failing option decides the error:
`-s 0 -b end-1h` reports the step error and `-b end-1h -s 0` the start error.
The per-option checks are CR-8 to CR-10 for `-b`, CR-12 for `-s`, CR-55 for
`-r` and, for `-t`, only that it was not given before
(`template already set`).

**CR-7** (black-box; must). After the options, the first positional word is
the file name. With none, the command fails with
`need name of an rrd file to create` (`create --step 10`, `create -O`). The
remaining positional words are definitions (section 3).

## 2. Start and step

**CR-8** (documentation, black-box; must). `--start` is parsed by the
at-style time parser of `rrdfetch(1)` relative to the current time (that
parser is specified separately). A parse failure fails with
`start time: <parser message>`, for example `start time: unparsable time: garbage`,
`start time: did you really mean month 100?` and
`start time: unparsable trailing text: '....5'`.

**CR-9** (black-box; must). A start relative to `start` or `end`
(`end-1h`, `e-1h`, `start-1h`, `s+5min`) fails with
`specifying time relative to the 'start' or 'end' makes no sense here`.

**CR-10** (black-box; must). A start below 315360000 (1979-12-30 00:00 UTC)
fails with `the first entry to the RRD should be after 1980` as soon as the
option is read. 315360000 itself is accepted (`00:00 30.12.1979` with
`TZ=UTC`); `00:00 29.12.1979 +86399 seconds` is rejected.

**CR-11** (documentation, black-box; must). Without `--start` the last update
time is ten seconds before the current time (test
`create_defaults_start_and_step`), except with `--template` (CR-49) or
`--source` (CR-56). The microseconds of the last update are always 0.

**CR-12** (documentation, black-box; must). `--step` is a duration (CR-14)
with divisor 1. Errors read `step size: <duration message>`. Without
`--step` the step is 300 (or the template's, CR-49).

**CR-13** (black-box; must). The step is an unsigned 64-bit value. Values
beyond 2^64−1 saturate to 2^64−1, and a suffix multiplication wraps modulo
2^64 (`300000000000000000y` gives 2244748946633129984). There is no upper
bound and no relation to heartbeats is checked.

## 3. Durations

**CR-14** (documentation, black-box; must). A duration token is read as:

1. The first character must be a decimal digit; otherwise the token fails
   with `value must be (suffixed) positive number` (`-5`, `+5`, ` 5`, `m`,
   empty).
2. Decimal digits are read as an unsigned 64-bit count, saturating at
   2^64−1. Leading zeros are allowed (`05`).
3. If the next character is one of `s m h d w M y`, the count is multiplied
   (modulo 2^64) by 1, 60, 3600, 86400, 604800, 2678400 or 31622400 and is a
   *duration in seconds*. Everything after that suffix character is ignored
   (`5ss`, `5sx`, `5mm`, `5m5` and `5hs` are valid).
4. Otherwise, if any character other than the field terminator follows,
   the token fails with `value has trailing garbage` (`1x`, `1.5`, `0x10`,
   `5S`, `5H`, `5:3`, `5 `). The terminator is the end of the word for
   `--step` and `:` inside a definition.
5. Without a suffix the value is a plain count and is used unscaled.
6. A duration in seconds is divided by the field's divisor (1 for the step
   and heartbeat, *S* for RRA steps, *S·p* for RRA rows). A remainder fails
   with `value would truncate when scaled`.
7. A result of 0 fails with `value must be positive` (`0`, `0s`, `0m`).

## 4. Definitions: order and errors

**CR-15** (black-box; must). After the option checks the order is:

1. `--no-overwrite` (CR-62).
2. Opening the template, when given (CR-48).
3. Each definition word in argument order: a word starting with `DS:` is a
   data source (section 5), one starting with `RRA:` an archive (sections 7
   and 8), anything else fails with `can't parse argument '<word>'`
   (`foo`, the empty word, `ds:...`, `rra:...`, `DS`, `RRA`, a second file
   name). The first failing word decides the error; later words are not
   examined (`DS:bad RRA:FOO:...` reports the DS error, `RRA:FOO:... DS:bad`
   the RRA error).
4. If no archive was defined: `you must define at least one Round Robin Archive`.
5. If no data source was defined: `you must define at least one Data Source`.
6. Opening the sources (CR-56), building and writing the file.

**CR-16** (black-box; must). A data source name equal to an earlier one
(including template names, CR-50) fails with `Duplicate DS name: <name>`
when the later definition is read. The check uses the target name before
any `=` mapping: `DS:x=z:... DS:x=y:...` is a duplicate, `DS:x DS:y=x` and
`DS:x=z DS:y=z` are not.

## 5. Data source definitions

**CR-17** (documentation, black-box; must). A DS word is
`DS:<name>[=<source-name>[[<index>]]]:<type>:<arguments>`. The part up to
the type and its colon must match: name of 1 to 19 characters from
`A-Z a-z 0-9 _ -`; optionally `=` and a source name of 1 to 19 characters
from the same set, optionally followed by `[` decimal digits `]`; then `:`;
then the type, a run of upper-case letters `A-Z`; then `:` and at least one
more character. Anything else fails with `invalid DS format`: an empty or
20-character name, `.`, space or non-ASCII in a name, `x=`, `x=y[`,
`x=y[a]`, `x=y[-1]`, `x[1]`, `x=y=z`, a lower-case type (`gauge`), an empty
type, and `DS:x`, `DS:x:GAUGE`, `DS:x:GAUGE:`. The documented character set
omits `-`, but RRDtool accepts it (`DS:a-b`, `DS:-`).

**CR-18** (black-box; must). The mapping and index are only used by
`--source` (CR-57). Without sources they are accepted and ignored:
`DS:x=y[99]:...` succeeds.

**CR-19** (documentation, black-box; must). The type must be `GAUGE`,
`COUNTER`, `DERIVE`, `ABSOLUTE`, `DCOUNTER`, `DDERIVE` or `COMPUTE`; any
other upper-case word fails with `invalid DS type specified (<type>)`
(`BOGUS`, `GAUGEX`, `COMPUTEX`).

**CR-20** (documentation, black-box; must). For every type except
`COMPUTE`, the arguments are `heartbeat:min:max`. Text after `max` and a
further `:` is ignored (`DS:x:GAUGE:20:U:U:extra:more`). Let *A* be the
argument text (everything after the type and its colon). Errors that concern
*A* read `failed to parse data source <A>: <reason>`. In order:

1. The heartbeat is a duration (CR-14) with divisor 1, terminated by `:`.
   Its failures give `<reason>` = the duration message
   (`failed to parse data source 0:U:U: value must be positive`,
   `failed to parse data source 20x:U:U: value has trailing garbage`). The
   heartbeat saturates and wraps like the step (CR-13); there is no upper
   bound and no comparison with the step.
2. If no `:` follows the heartbeat: `<reason>` = `missing separator`
   (`DS:x:GAUGE:20`). This is checked before the heartbeat is read, so
   `DS:x:GAUGE:x` also reports `missing separator`. A heartbeat field of
   32 bytes or more before its `:` fails with `<reason>` =
   `heartbeat too long`, also before it is read
   (`DS:x:GAUGE:12345678901234567890123456789012:U:U`). (black-box;
   added during implementation.)
3. The remainder must consist of a minimum field of 1 to 18 characters
   other than `:`, a `:`, and a maximum field of 1 to 18 characters other
   than `:`. If not: `<reason>` = `failed to extract min:max`
   (`20:`, `20:U`, `20::U`, `20:U:`, a minimum of 19 or more characters).
   A maximum longer than 18 characters is cut to its first 18
   (`U:1234567890123456789` stores 123456789012345678 and
   `U:123456789012345678x` is valid).
4. The minimum is read: `U` is unknown; otherwise the number grammar of
   CR-23. A failure here reads `parsing min val - <number message>`,
   without the `failed to parse data source` prefix.
5. The maximum likewise, with `parsing max val - <number message>`.
6. If both are known and minimum ≥ maximum: `<reason>` =
   `min must be less than max in DS definition` (`5:5`, `5:1`, `-0:0`,
   `1e-400:-0`, `inf:-inf`). An unknown or NaN bound is never compared
   (`nan:5`, `1:nan`, `nan:-5` are valid).

**CR-21** (documentation, black-box; should). For `COMPUTE` the argument is
an RPN expression (`DS:y:COMPUTE:x,2,*`). RRDtool compiles it with the RPN
grammar of `rpn.md` restricted to names of data sources defined earlier in
the same command and without `TIME LTIME STEPWIDTH PREV NEW* COUNT TREND
TRENDNAN PREDICT PREDICTSIGMA PREDICTPERC`. Observed errors:
`failed to parse computed data source` (unknown or later name, a
self-reference, text after another `:`) and
`operators TIME LTIME STEPWIDTH PREV NEW* COUNT TREND TRENDNAN PREDICT PREDICTSIGMA PREDICTPERC are not supported with DS COMPUTE`.
`DS:y:COMPUTE` and `DS:y:COMPUTE:` fail with `invalid DS format` (CR-17).
The compiled expression is stored in the definition's parameter area. The
grammar, the check order and the stored bytes are specified in
[`compute.md`](compute.md) (CP-1 to CP-6, CP-21), which Rondi implements.

**CR-22** (black-box; must). DS names are stored exactly as given, in
argument order. The mapped source name and index are not stored.

## 6. Numbers in min, max and xff

**CR-23** (black-box; must). A number field (DS minimum and maximum, RRA
`xff`, Holt-Winters parameters) is read as follows. This is the same
decimal conversion that `restore.md` specifies as RS-38 (including its
fused multiply-add on arm64, RS-39); it was checked against 100 random
17-digit and exponent literals in `xff` and `min`.

1. If the text starts with `nan` or `-nan` in any letter case, the value is
   NaN, whatever follows (`nanx`, `NaN`, `-NaNq`).
2. Otherwise if it starts with `inf` or `-inf` in any case, the value is
   positive or negative infinity, whatever follows (`inf5`, `INF`,
   `infinity`, `-Infinity`, `-infinityx`). `+inf` and `+nan` are not
   recognized here.
3. Otherwise leading white space is skipped and the RS-38 decimal procedure
   runs: optional sign, digits with an optional `.` part, an optional `e`
   or `E` exponent whose digits may be missing (`1e`, `1e+`, `5e` mean the
   mantissa alone), the exponent range check (written exponent minus the
   number of fraction digits must lie in −1021..1024) and binary scaling.
   An infinite result is accepted (`1e400`). `0e400` gives 0 and `0e1024`
   gives NaN, as the scaling procedure implies.
4. If no digit was read, or the exponent is out of range, the field fails
   with `Cannot convert '<text>' to float` (`u`, `UNKN`, `banana`, `+nan`,
   `+inf`, `e5`, `.`, `-`, `+`, `1e-1022`, `1e1025`).
5. If characters remain, the field fails with
   `Converted '<text>' to <value printed as %f>, but cannot convert '<rest>'`
   (`0x10` → `Converted '0x10' to 0.000000, but cannot convert 'x10'`,
   `1,5`, `5 `, `1x`).

The result is not always the correctly rounded value:
`0.123456789012345678` reads as 0.1234567890123457 and
`0.77921045355292324` as 0.7792104535529232 (vectors pin both).

**CR-24** (black-box; must). An `xff` field uses CR-23 with these
differences: there is no `U`; any CR-23 failure, and any value that is not
in [0, 1) (that is, below 0 or 1 or above, including infinities), fails with
`Invalid xff: must be between 0 and 1` (`1`, `1.0`, `-0.1`, `U`, `inf`,
`0.5x`, `0x0.8`, `abc`, and `0.99999999999999999`, which reads as 1). NaN
is accepted and stored (`nan`, `nanx`) (CR-77). `-0` is accepted and stored
as negative zero.

**CR-25** (black-box; must). Bounds are stored as the double values read:
`U` and NaN texts as the platform's unknown, infinities as infinities.

## 7. Classic archive definitions

**CR-26** (documentation, black-box; must). An RRA word is split at `:`
into fields, and empty fields are dropped before anything is counted
(`RRA::AVERAGE:0.5:1:5`, `RRA:AVERAGE::0.5:1:5`, `RRA:AVERAGE:0.5:1:5:` and
`RRA:AVERAGE:0.5:1:5::` are all valid). The first remaining field after
`RRA` is the CF field.

**CR-27** (black-box; must). The CF is the leading run of upper-case letters
`A-Z` of the CF field, at most 19 of them; the rest of the field is ignored.
It must name one of the ten CFs, or the word fails with
`Unrecognized consolidation function <run>` (`AVG`, `AVERAGEX`, `FOO`;
`Average` reports `A`; `average` and `1AVERAGE` report an empty run, that
is `Unrecognized consolidation function ` with a trailing space; a
26-letter word reports its first 19 letters). `AVERAGE1` is valid
`AVERAGE`.

**CR-28** (black-box; must). Field count: a classic CF needs 4 fields
(CF, xff, steps, rows). With fewer, the word fails with
`Expected at least 4 arguments for RRA but got <k>`, where *k* counts the
remaining fields including the CF (`RRA:` and `RRA::::` give 0,
`RRA:AVERAGE` 1, `RRA:LAST:0.5` 2, `RRA:AVERAGE:0.5:1` 3). A fifth field
fails with `Unexpected extra argument for consolidation function <CF>`.
The count is checked before the xff.

**CR-29** (black-box; must). The fields are checked in order xff (CR-24),
steps, rows:

- steps: a duration (CR-14) with divisor *S*. Errors read
  `Invalid step <field>: <duration message>`
  (`Invalid step 7s: value would truncate when scaled` with step 10,
  `Invalid step 0: value must be positive`).
- rows: a duration with divisor *S·p*. Errors read
  `Invalid row count <field>: <duration message>`
  (`1m:65s` → `Invalid row count 65s: value would truncate when scaled`).
  With step 10, `RRA:AVERAGE:0.5:1m:1h` has 6 PDPs per row and 60 rows.

**CR-30** (black-box; must). PDPs per row and rows are unsigned 64-bit
values that saturate like the step (CR-13): `99999999999999999999` steps
store 2^64−1. Large values are stored without further checks; a file too
large to build fails per CR-70.

**CR-31** (black-box; must). Archives are stored in argument order, after
any template archives. Duplicate archives are allowed.

## 8. Holt-Winters archives

These rules record what RRDtool does, and Rondi implements them, including
the unchecked definitions of CR-35. Later commands on the files CR-35
allows follow `holt-winters.md` HW-27 and HW-28.

**CR-32** (documentation, black-box; should). Argument shapes and minimum
field counts (CF included):

| CF | Fields | Minimum |
| --- | --- | --- |
| `HWPREDICT`, `MHWPREDICT` | rows, alpha, beta, seasonal period[, rra-num] | 5 |
| `SEASONAL`, `DEVSEASONAL` | seasonal period, gamma, rra-num[, smoothing-window=f] | 4 |
| `DEVPREDICT` | rows, rra-num | 3 |
| `FAILURES` | rows, threshold, window length, rra-num | 5 |

Too few fields fail with `Expected at least <m> arguments for RRA but got <k>`.
Empty fields are dropped first, as for classic archives (CR-26). Each
field is read as follows:

- rows (all types) and the `SEASONAL`/`DEVSEASONAL` seasonal period: a row
  count, by CR-29 with one PDP per row (`5m` with step 10 is 30).
- alpha, beta, gamma: CR-24's number reader (the reader of `xff`). Text
  that does not convert completely fails with the parameter's range error
  (CR-33). `nan` and `-nan` pass the range checks, since NaN compares
  false, and are stored with the sign NM-3 gives the spelling: `nan` as
  the platform's NaN with the sign bit flipped (`0xfff8000000000000` on
  arm64 and aarch64, `0x7ff8000000000000` on x86_64), `-nan` as the
  platform's NaN (CR-74). The flip is the same as `tune`'s (HW-31).
- the `HWPREDICT`/`MHWPREDICT` seasonal period: the leading integer, as C
  `atoi` reads it (`2m` is 2, `6.7` is 6, `0x10` is 0, `x` is 0). A
  negative value, or one above the archive's rows, fails with
  `Length of seasonal cycle exceeds length of HW prediction array`
  (`30s` with 20 rows fails, as does `-3`).
- rra-num: the leading integer, as C `atoi` reads it (`2x` is 2), naming
  an archive by its 1-based position in the file (template archives
  first, CR-49). It is stored 0-based (CR-36).
- threshold and window length: the leading integer, as C `atoi` reads
  it (`7x` is 7, `9.9` is 9).
- the optional fourth field of `SEASONAL` and `DEVSEASONAL`: either
  `smoothing-window`, or `smoothing-window=` followed by a value read as
  the longest leading decimal number, as C `strtod` reads it (`0.3x` is
  0.3, `1e-400` is 0, `nan` is the positive quiet NaN
  `0x7ff8000000000000` on every platform). No number at all (`=` alone,
  or no `=`) leaves the default of CR-36. Any other text, including a
  different letter case, fails with `Invalid option <text>`.

**CR-33** (black-box; should). Parameter checks and texts:
`Invalid alpha: must be between 0 and 1`, `Invalid beta: must be between 0 and 1`,
`Invalid gamma: must be between 0 and 1` (alpha and gamma must lie strictly
between 0 and 1; beta may be 0 or 1); rows use CR-29's
`Invalid row count <f>: <message>`;
`Invalid smoothing-window <value printed as %f>: must be between 0 and 1`
(0 and 1 are accepted);
an unknown option fails with `Invalid option <text>`;
`Failure threshold is out of range 1, 28`,
`Window length is out of range 1, 28`,
`Window length is shorter than the failure threshold`.
Within one word the checks run in field order: the field count, rows,
then alpha and beta (or gamma, or threshold), then the period against the
rows (CR-32), then the option. For `FAILURES` the threshold range comes
first, then window length against the threshold, then the window range,
so `FAILURES:20:9:0:1` reports the window as shorter than the threshold.

**CR-34** (documentation, black-box; should). `HWPREDICT` or `MHWPREDICT`
without rra-num creates four more archives after it: `SEASONAL` and
`DEVSEASONAL` with the seasonal period as rows and gamma equal to alpha,
`DEVPREDICT` with the prediction archive's rows, and `FAILURES` with the
seasonal period as rows, threshold 7, window length 9 and deviation
multipliers 2.0. Their links are given in CR-36.

**CR-35** (black-box; must). RRDtool does not validate Holt-Winters
links or the prediction period, and Rondi stores the same file:

- The rra-num field is read as a C `int` (leading digits, wrapping past
  2^31; text without digits reads 0), one is subtracted in 32-bit
  arithmetic and the result is stored sign-extended into the 64-bit
  slot. A link of 0 is stored as 2^64 − 1, `-3` as 2^64 − 4,
  `2147483648` as 2147483647 and `99999999999` as 1215752190. A link
  outside the archive list is written as given (vectors `317`, `318`).
- A `HWPREDICT` or `MHWPREDICT` seasonal period of 0 is accepted; the
  implicit `SEASONAL`, `DEVSEASONAL` and `FAILURES` archives then have
  0 rows and the prediction archive's seasonal-period slot holds 0
  (vector `332`). An explicit `SEASONAL`, `DEVSEASONAL` or `FAILURES`
  word with 0 rows still fails CR-33. RRDtool's current row for an
  archive of 0 rows and its `seasonal_smooth_idx` vary between runs
  (`undefined`; vector `314` stays `undefined` for that reason); Rondi
  writes 0 for both. RRDtool built for x86_64 dies from SIGFPE (status
  136) and leaves no file; the masked tests skip those cases there.
- Field positions count the CF as field 0, after empty fields are
  dropped. Field 5 is an rra-num for `HWPREDICT` and `MHWPREDICT`, and
  also for `SEASONAL`, `DEVSEASONAL` and `FAILURES`, where it replaces
  the link given in field 3 (field 4 for `FAILURES`) whatever that field
  holds. A word with a field 6 or later fails with `Unknown error`, after
  the CR-33 checks of the earlier fields; a `DEVPREDICT` word with a
  field 3 or later fails with `Unexpected extra argument for
  consolidation function DEVPREDICT`, after its rows check.

`--template` copies such definitions as stored, and `--source` fills only
archives that have rows (CR-55). The same words are accepted by `tune`
(`tune-modify.md` TM-71). Provenance: black-box runs of RRDtool 1.11.0 on
macOS arm64 and Linux arm64 and amd64.

A link that names an archive of the wrong type is accepted, as RRDtool
accepts it (`holt-winters.md` "Open questions").

**CR-36** (black-box; should). A Holt-Winters archive's definition record
holds the CF name, rows and one PDP per row (CR-40) and then these
parameter slots (`restore.md` RS-53 numbering; slot 0, `xff`, and every
slot not listed are zero):

| CF | 1 | 2 | 3 | 4 | 5 |
| --- | --- | --- | --- | --- | --- |
| `HWPREDICT`, `MHWPREDICT` | alpha | beta | link | seasonal period, as a double | |
| `SEASONAL`, `DEVSEASONAL` | gamma | `smoothing_window` | link | `seasonal_smooth_idx` (HW-2) | |
| `DEVPREDICT` | | | link | | |
| `FAILURES` | delta+ 2.0 | delta− 2.0 | link | window length | threshold |

`smoothing_window` is 0 in an implicit group (CR-34) and 0.05 in an
explicit `SEASONAL` or `DEVSEASONAL` without a number in its option
(CR-32). The prediction archive's slot 4 is not printed by `info` or
`dump` (`holt-winters.md` HW-3, HW-4). An explicit link is the rra-num
field minus one. The links of an implicit group whose prediction archive
is at 0-based index *i* are: prediction *i* + 1 (the `SEASONAL`);
`SEASONAL` and `DEVSEASONAL` *i*; `DEVPREDICT` and `FAILURES` *i* + 2 (the
`DEVSEASONAL`).

The CDP state of every Holt-Winters archive, for every data source, is
`holt-winters.md` HW-1, whatever the last update: unlike CR-45, slot 1 is
always 0.

Vectors: `310` to `326` (files), `327` to `341` and `462` (errors), `363`
and `364` (templates, CR-52).

## 9. File versions

**CR-37** (black-box; must). The version string is `0003`, raised to `0004`
when any archive is `MHWPREDICT` or any archive has a `smoothing-window`
option, and to `0005` when any data source given on the command line is
`DCOUNTER` or `DDERIVE` (the highest applies: `DCOUNTER` with
`MHWPREDICT` gives `0005`). Data sources copied from a
template never raise it: a template holding `DCOUNTER` gives `0003`
(vector `-t v5.rrd`).

## 10. File layout and initial state

All integers are 64-bit little endian, all reals IEEE binary64 little
endian, on every platform the vectors cover (arm64, aarch64 and x86_64).
Unused bytes are zero.

**CR-38** (documentation, black-box; must). Header, 128 bytes: `RRD` and a
NUL at 0; the version string and a NUL at 4; zeros to 16; the float cookie
8.642135e130 (bytes `2f 25 c0 c7 43 2b 1f 5b`) at 16; the DS count at 24;
the archive count at 32; the step at 40; 80 zero bytes at 48.

**CR-39** (black-box; must). Then one 120-byte DS definition per data
source: the name NUL-padded to 20 bytes at 0; the type NUL-padded to 20
bytes at 20; the heartbeat at 40; minimum at 48; maximum at 56; zeros to
120. (`COMPUTE` definitions differ, CR-21.)

**CR-40** (black-box; must). Then one 120-byte archive definition per
archive: the CF name NUL-padded to 20 bytes at 0; 4 zero bytes; rows at 24;
PDPs per row at 32; xff at 40; zeros to 120. (Holt-Winters archives store
other parameters there, CR-36.)

**CR-41** (black-box; must). Then 16 bytes: the last update *L* and its
microseconds (0).

**CR-42** (black-box; must). Then 112 bytes of PDP state per data source:
`U` and NUL padding to 30 bytes; 2 zero bytes; the unknown seconds
*L mod S* at 32; the PDP value, unknown, at 40; zeros to 112.

**CR-43** (black-box; must). Then 80 bytes of CDP state for each archive
and, within it, each data source (archive-major order).

**CR-44** (black-box; must). Then the current-row word of each archive
(CR-46), then each archive's rows in turn, *n* rows of one value per data
source, all unknown. Nothing follows the last row.

**CR-45** (black-box; must). Classic CDP state: the value, unknown, at 0;
the unknown-PDP count at 8, equal to
*((L − (L mod S)) mod (S·p)) / S*; zeros to 80. For example with
*L* = 1000000123, *S* = 7: 4 for *p* = 13 and 0 for *p* = 5.

**CR-46** (black-box; should). Every archive's current row is chosen at
random, independently, in 0..*n*−1 (each row of a 3-row archive is seen
across 60 files; test `create_picks_initial_rows_at_random`). Because the
row contents are all unknown, the choice is not observable through `fetch`,
`dump` or `update` results. A replacement may choose any row in range;
comparisons use the masked form.

**CR-47** (black-box; must). Apart from the current rows, two runs of the
same command produce identical bytes: no uninitialised memory is written.
Every vector was recorded twice with different environment sizes.

## 11. Templates

**CR-48** (documentation, black-box; must). `--template` names an existing
RRD. It is opened after the `--no-overwrite` check (CR-62) and before any
definition is read. If it cannot be opened or is not an RRD, the command
fails with `Cannot open template RRD <name>` (missing file, directory, text
file; [`open.md`](open.md) lists what makes a file not an RRD),
regardless of the later words.

**CR-49** (documentation, black-box; must). The template supplies the step
(unless `--step` is given) and the last update time (unless `--start` is
given). Its DS and archive definitions are copied byte for byte, in its
order, before the command's own; its rows, PDP state and CDP state are not
used: the new file is initialised by CR-41 to CR-46 as if every definition
had been given on the command line. Command-line RRA durations use the
final step (`-t tpl.rrd -s 7 RRA:AVERAGE:0.5:1m:1h` fails with
`Invalid step 1m: value would truncate when scaled`).

**CR-50** (black-box; must). Template DS names take part in the duplicate
check (`-t tpl.rrd DS:a:...` fails with `Duplicate DS name: a`).

**CR-51** (black-box; must). The template and the output may be the same
file (`create tpl.rrd -t tpl.rrd`): the template is read before the output
is replaced.

**CR-52** (black-box; must). Holt-Winters archives copied from a template
get the Holt-Winters CDP state of CR-36, not the classic one. Their
definition records, parameter slots included (`seasonal_smooth_idx` and
`smoothing_window` too), are copied as stored, and a template's
`smoothing_window` does not raise the version (CR-37).

## 12. Sources (prefill)

The rules below specify RRDtool's results completely enough to reproduce its
files byte for byte, apart from the open questions of CR-96. Rondi
implements them (`crates/rondi/src/create_prefill.rs`); the vectors that pin
them (`371` to `395`, `590` to `617` and `619` to `622`) are `same`;
`618` pins an open pattern of CR-96 and is `divergent`.

The rules were derived by black-box differential testing only. In the
final run, an independent model of CR-81 to CR-95 was compared with
RRDtool on 1,200 randomly generated commands (one to three sources, mixed
steps, mappings, types, `--start`, Holt-Winters archives) on macOS arm64,
Linux aarch64 and Linux x86_64: 1,192 masked files were byte-identical, 7
commands were refused by RRDtool as invalid definitions, and 1 differed
through an open ordering of CR-96. The model also reproduces every source
vector (`371` to `395` and `590` to `615`) on arm64 and x86_64. The model
and its random harness are not part of the repository; the committed
evidence is the vectors and the differential test
`crates/rondi-cli/tests/create_source_differential.rs`. A later run of
Rondi against RRDtool on macOS arm64 found that a source row which fills
several gaps contributes once (CR-86); 3,600 resampled rows of sources
with full-precision values confirmed that order of terms. A final run of
2,500 commands, whose sources often held several archives of one CF, gave
2,475 identical outcomes; the 16 masked files that differed all had
candidates tied in the sense of CR-96, and 9 commands were not generated.
An independent review then found two mismatches with 1-second sources and
targets. Black-box runs established the one-second rule of CR-86 and the
1-second step rule of CR-91. With them, the model was compared with
RRDtool on macOS arm64 on 1,050 random commands: sources and targets with
steps of 1 to 15 seconds (800), 60-second steps with Holt-Winters archives
(150) and several sources (100). 1,035 masked files were identical, 3
commands were refused by RRDtool as invalid definitions, and 12 differed.
The 7 differing rows that were inspected all hold the one-second patterns
that CR-96 leaves open; the other 5 differ only in computed CDP state.
Rondi with both rules then matched RRDtool on all 3,000 commands of the
differential test, about a third of them with 1- and 10-second sources and
targets of 1 to 11 seconds. A 1-second source named twice is a second
candidate in the sense of CR-96 and gave values that CR-86 does not
predict.

Terms for this section: the target has step *S* and last update *Lt*; a
source has step *Ss* and last update *Ls* (whole seconds). A target
archive has slot length *T = p·S*; a source archive has slot length
*Tc = p_s·Ss*. Times are integers and *x mod y* is non-negative.

**CR-55** (black-box; must). Each `--source` value is checked when the
option is read: if it cannot be examined, the command fails with
`error checking for source RRD <name>: <system error text>` (a missing
file, a dangling symbolic link and an empty name give
`No such file or directory`); if it is not a regular file, with
`Not a regular file: <name>`. A symbolic link to a regular file is
accepted. Several sources may be given, the same file more than once, and
`--source=<name>` is the same as `-r <name>`.

**CR-56** (black-box; must). After the definitions are read, each source
is opened; a failure gives `Cannot open source RRD <name>` (a text file, an
empty file, a truncated file, a version string RRDtool does not know such
as `0006`). The target's last update *Lt* is, in order of precedence, the
`--start` value, the latest *Ls* among the sources, the template's
(CR-49). `--template` and `--source` may be combined: the template gives
definitions, the sources give data.

**CR-57** (documentation, black-box; must). Which source data sources feed
a target data source is given by CR-81; a target data source with no
match is left as a fresh data source (CR-92) without error. The source
data source's type does not matter for rows (CR-81) and matters only for
the PDP copy (CR-88).

**CR-58** (black-box; must). The target file is first built as without
sources, with last update *Lt* (sections 9 and 10); prefill then changes
only the rows (CR-84 to CR-87), the PDP state (CR-88) and the CDP state
(CR-89 to CR-91, CR-93). Everything else, including the version (CR-37)
and the microseconds (0), is that of the plain file.

**CR-59** (documentation, black-box; must). The output may be one of the
sources (`create src.rrd -r src.rrd ...`, vector `615`); the source is read
before it is replaced. With `--no-overwrite` this fails as for any existing
file: `creating 'src.rrd': File exists`.

**CR-81** (documentation, black-box; must). Data source matching. A
target `DS:name:...` looks for `name`; `DS:name=mapped:...` looks for
`mapped`; `DS:name=mapped[i]:...` looks for `mapped` in the *i*-th
`--source` only, counted from 1 in command-line order (a repeated file
counts each time). Index 0 or an index beyond the number of sources
matches nothing. In each eligible source, in command-line order, the first
data source with that name is a match. The types of the target and
source data sources are not compared for rows: a `COUNTER` source fills a
`GAUGE` target and the reverse, with the stored archive values unchanged
(vector `597`); `COMPUTE` targets match by name like any other (vector `613`). The
target's minimum and maximum are not applied and heartbeats play no part.
Mappings and indices across two sources are pinned by vector `598`.
Matching the same file twice (vector `599`) gives the same rows as
matching it once.

**CR-82** (black-box; must). What is read from a source: its step, last
update in whole seconds, data source names and types, archive CFs, PDPs
per row and row counts, the rows in time order (oldest after the current
row, CR-46), the 112-byte PDP records and the 80-byte CDP records. The
microseconds, the version (`0001` with its shorter live header, `0003`,
`0004`, `0005`) and every xff and Holt-Winters parameter of the source are
ignored (vectors `611`, `612`, `614`).

**CR-83** (black-box; must). Candidate archives. For a target archive with
CF *f* and slot length *T*, each matched source contributes, in
command-line order, its archives whose CF is *f* or `AVERAGE` (for a
Holt-Winters target, its own CF or `AVERAGE`). Within one source:

1. first the *exact* archives, CF *f* and *Tc = T* (CR-96 for their order
   when there are several);
2. then the others, sorted by: `AVERAGE` before CF *f*; *Tc* ascending;
   rows descending; later archive in the file first.

A coarser archive is not placed last; for example an `AVERAGE` archive
with *Tc* = 180 comes before a `MIN` archive with *Tc* = 60 for a `MIN`
target with *T* = 90. With no candidates (no match, or no archive of a
suitable CF), every row of the target archive is unknown.

**CR-84** (black-box; must). Target row grid. The newest row of a target
archive with *n* rows ends at *E = Lt − (Lt mod T)*; row *i* (0 oldest)
covers the interval *(E − (n−i)·T, E − (n−1−i)·T]*. The current row is
random as in CR-46; rows are stored in time order after it. With
`--start` later than the sources (vector `596`), rows past the sources'
data are unknown.

**CR-85** (black-box; must). Source row grid and usability. A candidate's
newest row ends at *Es = Ls − (Ls mod Tc)* and its oldest starts at
*Es − rows·Tc*; row *j* covers *(Es − (rows−j)·Tc, Es − (rows−1−j)·Tc]*.
A candidate is *usable* for a target interval *(a, b]* when *a* and *b*
lie inside it (*Es − rows·Tc ≤ a* and *b ≤ Es*) and the number of its
rows that overlap *(a, b]* is smaller than its row count. A candidate
that would contribute all of its rows is therefore skipped, and a 1-row
archive is never used (vectors `591`, `592`, `606`, `607`).

**CR-86** (black-box; must). Row values of a classic target archive. For
each target row *(a, b]* of length *T*, walk the candidates in CR-83 order,
skipping those not usable for *(a, b]* (CR-85), keeping a set of *gaps*, initially
*(a, b]*. For each usable candidate, for each of its rows that overlaps a gap, in
time order: let *ov* be the total length of the row's overlaps with all the
gaps. A known value *v* contributes *ov* known seconds, as one term; an
unknown value leaves its overlaps as gaps. The gaps that remain after a
candidate are those unknown overlaps (adjacent pieces merged); later
candidates fill only them. Stop when no gap remains. (A row that spans two
gaps adds one term, not two; the rounding differs.) With *K* the total
known seconds:

- the row is unknown if *K* = 0 or *K/T > xff* is false, where xff is the
  target archive's (so a half-known row with xff 0.5 is unknown);
- `AVERAGE`: the sum *acc* of *(v/T)·ov* over the contributions in the
  order above; the first term is a plain product and later terms are added
  as CR-94 says; the value is *(acc/K)·T*;
- `MIN`, `MAX`: the smallest or largest contributed *v*, the earlier one
  on ties;
- `LAST`: the last contributed *v* in the order above, so a value filled
  in from a later candidate wins over an earlier candidate's.

Vectors `590` and `593` pin mixed CFs and xff values.

One-second pieces. A candidate's *pieces* are its rows' overlaps with the
whole target row *(a, b]*, in time order, before any gap is considered.
The rule looks at the candidate's first piece within the target row (not
at its first row in the file, nor at the first piece within a gap). If
that piece is known, each of the candidate's later pieces that is
exactly one second long is not used: that row counts as unknown for this
target row, so its overlap stays a gap that a later candidate may fill.
A first piece that is unknown, or one-second pieces in a candidate whose
first piece is unknown, are not affected (but see CR-96). For a source
with a 1-second step, every piece is one second long, so a candidate
whose first second is known contributes only that second. For example,
with a 1-second source and `-s 2 ... RRA:AVERAGE:0.75:1:100`, a target row
whose first second is known has *K* = 1 and is unknown (vector `616`);
with xff 0.1 it takes that second's value (vector `617`). With a
10-second source and `-s 11` or `-s 9`, the one-second piece at the start
or end of some target rows is affected in the same way (vectors `621`,
`622`).

**CR-87** (black-box; must). Row values of a Holt-Winters target archive
(any of the six CFs): as CR-86 with the candidates of CR-83, but the value
is *acc* itself (unknown seconds count as zero, no division by *K*), the
row is known whenever *K* > 0, and xff is not used (vectors `603`, `605`).

**CR-88** (black-box; must). PDP state. For each target data source, the
112-byte PDP record (CR-42) is copied unchanged from the first match, in
command-line order, that meets every condition below; otherwise the fresh
record of CR-42 stays (`last_ds` `U`, unknown seconds *Lt mod S*, value
unknown):

- the source has an archive whose CF is `AVERAGE` or the CF of some target
  archive;
- the source data source's type is the target's (`COMPUTE` only matches
  `COMPUTE`);
- the source's `last_ds` is not `U`;
- *Pt < Ps + Ss ≤ Pt + S*, where *Pt = Lt − (Lt mod S)* and
  *Ps = Ls − (Ls mod Ss)*: the source's current PDP ends inside the
  target's current PDP.

The copy happens with `--start` too, and when the steps differ (vector
`595`).

**CR-89** (black-box; must). CDP copy. For each target archive and data
source, the 80-byte CDP record is copied unchanged from the first match,
in command-line order, that satisfies CR-88's last condition and whose
source has the same step and an archive with the same CF and the same
PDPs per row (rows may differ). Of several such archives, the one with the
most rows is used, the first in the file on ties (vector `594`; observed
with up to five such archives whose records were patched to distinct
values). A copied record may hold a fresh state if the
source's did.

**CR-90** (black-box; must). PDP series for CDP state. Where no CDP is
copied, the state is computed from a series of target PDPs. *P(t)*, the
PDP that ends at *t*, is the CR-86 `AVERAGE` value of *(t − S, t]* with
slot length *S* and the candidates of CR-83 for an `AVERAGE` archive with
*T = S* (only `AVERAGE` source archives), but with the threshold *pxff*
instead of an archive's xff. *pxff* is the xff of the target's `AVERAGE`
archive with one PDP per row and the most rows (the first on ties), if
its row count is at least twice the largest PDPs per row of any target
archive; otherwise *pxff* = 0.5 (vectors `600`, `601`). With no
candidates every *P(t)* is unknown.

**CR-91** (black-box; must). Computed CDP state of a classic archive, with
*Lp = Lt − (Lt mod S)*. Words not named keep their fresh values (CR-45).

- *p* = 1: the primary value (offset 64) is *P(Lp)*.
- *p* > 1: let *R = Lp − (Lp mod T)*. The value (offset 0) and
  unknown-PDP count (offset 8) are the fold of *P(R + S)*, *P(R + 2S)*,
  ..., *P(Lp)* (none when *Lp = R*). The primary value is the finished
  fold of the *p* PDPs *P(R − T + S)*, ..., *P(R)*, and the secondary
  value (offset 72) is *P(R)*.
- Fold: start from `AVERAGE` 0.0, `MIN` +∞, `MAX` −∞, `LAST` unknown;
  an unknown PDP adds 1 to the count; a known *z* is added (`AVERAGE`,
  a plain sum), kept if smaller (`MIN`) or larger (`MAX`), or replaces the
  value (`LAST`).
- Finish, with count *u*: unknown if *u > xff·p*; `AVERAGE` gives
  *sum/(p − u)*; `LAST` is unknown when *P(R)* is unknown; `MIN` and
  `MAX` give the folded value.
- With *S* = 1 and *p* > 1 the series is shifted by one PDP and the
  primary value folds one PDP fewer. The value and count fold *P(R)*,
  ..., *P(Lp − 1)*; the primary value is the finish of the fold of the
  *p − 1* PDPs *P(R − T + 1)*, ..., *P(R − 1)*, still finished with *p*
  (unknown if *u > xff·p*, `AVERAGE` *sum/(p − u)*); the secondary value
  and `LAST`'s test use *P(R − 1)*. So when every PDP is unknown, *u* is
  *p − 1* and, for xff ≥ (*p* − 1)/*p*, the primary value is the empty
  fold: −∞ for `MAX`, +∞ for `MIN`, 0.0 for `AVERAGE` (vectors `619`,
  `620`). Observed: unknown at xff 0.6 and the empty fold at 0.7 for
  *p* = 3, unknown at 0.74 and empty at 0.76 for *p* = 4, unknown at 0.8
  and empty at 0.9 for *p* = 10. *p* = 1 and steps above 1
  second are not affected (150 random 1-second targets with *p* from 2
  to 6 and all four CFs matched this rule).

**CR-92** (black-box; must). A target data source with no match (vector
`602`) gets unknown rows, the fresh PDP record and, as CR-90 and CR-91
say, computed CDP state in which every PDP is unknown: for *p* > 1 the
unknown-PDP count is the number of folded PDPs and the primary and
secondary values are unknown, except that with *S* = 1 the primary value
can be the empty fold (CR-91, vector `620`).

**CR-93** (black-box; must). Computed CDP state of a Holt-Winters archive:
the primary value (offset 64) is *P(Lp)*; every other word keeps what
`create` writes without sources (section 8, vector `604`).

**CR-94** (black-box; must, platform specific). Arithmetic. In the
`AVERAGE` and Holt-Winters sums of CR-86 and CR-87, each term after the
first is a fused multiply-add *fma(v/T, ov, acc)* on arm64 and aarch64,
and *acc + (v/T)·ov* with two roundings on x86_64; this is why
`expected/create.linux-x86_64.vectors` holds prefill cases. Unknown values
written by prefill use the platform NaN of CR-74; copied PDP and CDP
records keep the source's bytes.

**CR-95** (black-box; must). Template precedence (vector `614`): with
`--template` and `--source` but no `--start`, *Lt* is the sources' latest
last update, not the template's; definitions come from the template and
the command line as in section 11.

**CR-96** (black-box; should). Open questions. These behaviors are
deterministic, but were not reduced to a rule (the orders were the same on
every platform tested; the one-second patterns were observed on macOS
arm64 only):

- several exact candidates (CR-83 step 1) in one source. Observed orders,
  as indices into the exact candidates sorted by rows ascending, for *k*
  exact candidates and *m* other candidates of that source:

  | *k* | *m* = 0 | *m* = 1 | *m* = 2 | *m* = 3 |
  | --- | --- | --- | --- | --- |
  | 2 | 0, 1 | 1, 0 | | |
  | 3 | 1, 0, 2 | 2, 1, 0 | 0, 1, 2 | 0, 2, 1 |
  | 4 | 2, 1, 0, 3 | 3, 2, 1, 0 | 0, 3, 1, 2 | 0, 1, 2, 3 |

  The order also depends on which other candidates exist (one case with
  three exact candidates and an unusable 4-row `AVERAGE` gave 1, 2, 0),
  and exact candidates with equal row counts were not resolved. Vectors
  `608` to `610` pin the table's common cases.
- two non-exact candidates of one source with the same CF class, *Tc* and
  row count: the order observed was not always later-first.
- one-second pieces beyond CR-86's rule. With a single candidate whose
  first piece is an unknown one-second part of a row that starts before
  *a*, and whose second piece is known, the next known piece after the
  second that is a whole row is credited one extra second (*K* grows by
  1): pieces of 1, 2 and 2 seconds with the first unknown give weights 0,
  2 and 3 (*K* = 5), and 1, 3 and 3 seconds give 0, 3 and 4. A final
  one-second piece was then sometimes left out. With a 1-second source
  and a second candidate, a later candidate's piece was observed to count
  for more than its overlap with the gaps (2 seconds for a 1-second gap),
  and a gap left by CR-86's rule was not filled by a later candidate whose
  own piece there is one second long. These cases were not reduced to a
  rule; vector `618` pins one of them.

The order only matters when the tied candidates hold different values for
the same interval. Rondi uses the table (equal row counts in file
order), its *m* = 3 column for more other candidates, and outside the table
(*k* ≥ 5) more rows first, the later archive first on equal rows. The random current row (CR-46) and the Holt-Winters
`seasonal_smooth_idx` (HW-2) remain masked as for any created file.

Rondi's choices where RRDtool's result was not observed: a source whose
step is 0 is refused with `Cannot open source RRD <name>`, and an archive
whose slot length does not fit in 64 bits (source or target) takes no part
in prefill as a candidate; a target archive with such a slot keeps unknown
rows and gets only a copied CDP record (CR-89), never a computed one. Memory for a
source is bounded by its file; rows of the new file are computed while it
is written.

Worked example. Source: `-b 1000000080 -s 60
DS:a:GAUGE:120:U:U RRA:AVERAGE:0.5:1:10 RRA:AVERAGE:0.5:3:4
RRA:MAX:0.5:3:4`, updated every 60 s with 1, 2, 3, 4, U, 6, 7, 8, 9, 10,
so *Ls* = *t0* + 600 with *t0* = 1000000080. Target: `-r s.rrd -s 90
DS:a:GAUGE:200:U:U RRA:AVERAGE:0.5:1:4 RRA:MAX:0.5:2:3
RRA:AVERAGE:0.5:2:3`. Times below are relative to *t0*.

- *Lt* = 600 (CR-56). `AVERAGE:1:4`, *T* = 90: rows end at 270, 360, 450,
  540 (CR-84). Candidates: the 60 s `AVERAGE`, then the 180 s one. Row
  (180, 270]: 4 for 60 s, then the unknown (240, 300] row leaves the gap
  (240, 270], filled by the 180 s row (180, 360] = 5: *acc* = 4/90·60 +
  5/90·30, *K* = 90, value 4.3333. Row (270, 360]: 6 for 60 s, gap
  (270, 300] from 5, value 5.6667. Then 7.3333 and 8.6667.
- `MAX:2:3`, *T* = 180: the 180 s `MAX` is exact and first; rows 3, 6, 9.
- `AVERAGE:2:3`: the 180 s `AVERAGE` is exact; rows 2, 5, 8.
- PDP: *Ps + Ss* = 660 > *Pt + S* = 630, so the fresh record stays,
  unknown seconds 60 (CR-88).
- CDP (CR-90, *pxff* = 0.5 because 4 ≥ 2·2; CR-91, *Lp* = 540): `AVERAGE:1`
  primary *P(540)* = 8.6667; `MAX:2`, *R* = 540: value −∞, count 0, primary
  max(*P(450)*, *P(540)*) = 8.6667, secondary 8.6667; `AVERAGE:2`: value
  0.0, primary (7.3333 + 8.6667)/2 = 8, secondary 8.6667.

## 13. The output file

**CR-60** (black-box; must). The vectors compare created files in masked
form, so a replacement's choice of current rows (CR-46) does not matter.
Every other byte must match.

**CR-61** (documentation, black-box; must). The file is first written in
full to a new temporary file in the same directory as the target and then
renamed over the target name, so a reader never sees a partial file. If the
temporary file cannot be created (missing directory `sub/o.rrd`, a name
ending in `/`, a name too long for the file system, an unwritable
directory) the command fails with `Cannot create temporary file`. If the
rename fails (the target is a directory, the name is empty or `.`), it fails
with `Cannot rename temporary file to final file!`. In every case no
temporary file is left behind.

**CR-62** (documentation, black-box; must). With `--no-overwrite`, if the
target name resolves to an existing file system object (following symbolic
links: a regular file, a directory, or a symbolic link to an existing
file), the command fails with `creating '<name>': File exists` before the
template is opened or any definition is read (`-O DS:bad ...` with an
existing target reports `File exists`). Option errors still come first
(CR-6).

**CR-63** (black-box; must). The file name `-` writes the file to standard
output instead of creating a file. With `--no-overwrite`, a file named `-`
in the working directory still triggers CR-62.

**CR-64** (documentation, black-box; must). A new file gets mode 0644
whatever the umask. When the target exists, its permission bits (including
set-user-ID and mode 000) are copied to the new file. The owner is the user
running the command. Test `create_file_mode_and_replacement`.

**CR-65** (black-box; must). Replacing an existing target replaces its
directory entry: the new file has a new inode, a hard link to the old file
keeps the old content, and a symbolic link given as the target name is
replaced by a regular file while its target is left alone. Without
`--no-overwrite` a dangling symbolic link is replaced the same way.

**CR-66** (black-box; should). With `--no-overwrite`, a dangling symbolic
link counts as absent (CR-62), so RRDtool replaces the link with the new
file. The existence check and the rename are separate steps, so an object
created in between is replaced too. A replacement should make the
no-overwrite creation atomic; refusing a dangling link is then acceptable
(divergence CR-div-noclobber-dangling).

## 14. Sizes and resources

**CR-70** (black-box; must, platform specific). RRDtool builds the whole
file in memory before writing it. If the total size cannot be allocated, or
its computation overflows 64 bits, the command fails with
`cannot allocate memory` and writes nothing. The vectors pin row counts of
2^61, 2^61+1, 2^62 and 2^64−1 with one data source and 2^60 with two, which
fail on every platform. Smaller impossible sizes behave differently per
platform: macOS fails cleanly from about 2^45 rows; a Linux kernel that
overcommits memory can let the allocation succeed and then kill the
process while it fills the rows; under x86_64 emulation the process traps.
A replacement should fail cleanly with `cannot allocate memory` (or another
`ERROR:` line) without writing, and should check the size before
allocating rather than rely on the allocator.

**CR-71** (black-box; should). There is no other limit on data source or
archive counts, rows or PDPs per row. Large valid files are written in full
(a request for 2^32 rows with one data source succeeded on macOS).

## 15. The cache daemon

**CR-72** (documentation, black-box; should). With `--daemon <address>`,
or the `RRDCACHED_ADDRESS` environment variable when `--daemon` is absent,
the create request is sent to rrdcached, with the file name made absolute
against the client's working directory. Only the options are checked
before sending, and each `--source` name must be an existing regular file
seen from the client's working directory (`error checking for source RRD
<name>: <system error>`, `Not a regular file: <name>`); the definitions,
`--template` and the `--source` contents are left to the daemon, and the request carries `-b` only for a given
start, `-s 0` when no step was given, and `-r`/`-t` with the names as
written (`cli.md` CLI-86). The create request is the only one sent: the
client asks for no flush of a source or of the template, over a Unix
socket or TCP, with `--daemon` or the environment variable. Values the
daemon still holds for such a file reach the new file only when the
daemon writes them on reading the option, which it does for a name that
is the file's cache entry: the absolute path, not a relative name
(`rrdcached.md` RC-83). Errors reported by the daemon are
printed as `rrdcached@<address>: <daemon message>`, for example
`rrdcached@unix:/run/s.sock: RRD Error: invalid DS format` or
`rrdcached@<address>: Too many DS/RRA definitions (max 128)`. The daemon
accepts at most 128 DS and RRA words in one request; 127 data sources and
one archive are accepted. Not pinned by the vectors (they never set the
variable); observed with a local rrdcached and checked by
`crates/rondi-cli/tests/rrdcached_fallback.rs`.

**CR-73** (black-box; must). If the daemon cannot be reached (no such
socket, unresolvable host), RRDtool silently creates the file locally as if
no daemon had been named, and reports local errors without the
`rrdcached@` prefix (vectors `--daemon unix:/nonexistent/rondi.sock`,
`cli.md` CLI-81).

## 16. Platform differences

**CR-74** (black-box; must). Unknowns written by `create` (DS bounds given
as `U`, PDP and CDP values, rows) use the platform's default quiet NaN:
`0x7ff8000000000000` on arm64 and aarch64, `0xfff8000000000000` on x86_64.
The tests fold the x86_64 pattern into the arm64 one before comparing.

**CR-75** (black-box; must, platform specific). The prefill AVERAGE and
Holt-Winters sums (CR-94) differ between arm64 and x86_64;
`expected/create.linux-x86_64.vectors` holds those cases.
Huge allocations differ as CR-70 states. No other platform difference was
observed in the 616 cases on macOS arm64, Linux aarch64 and Linux x86_64
(under emulation; CI confirms native x86_64).

## 17. Defects and undefined behavior

**CR-76** (black-box; defect). CR-17's acceptance of `-` in names and of an
unused mapping index, CR-27's silent truncation of a CF word (`AVERAGE1`),
CR-20's silent cut of an over-long maximum and the ignored text after a
duration suffix (CR-14) are accepted quirks that a replacement reproduces
(must), because existing scripts may rely on them.

**CR-77** (black-box; defect). An `xff` of NaN is stored. Consolidation
with such an archive is not specified here. A replacement reproduces the
stored value.

**CR-78** (black-box; undefined). The current rows of archives of 0 rows
and the smoothing index of CR-35 (vector `314`), and RRDtool's SIGFPE on
x86_64 for a period of 0.

## 18. Refused features

**CR-80** (historical). Rondi 0.1 refused every Holt-Winters archive in
`create` with `Holt-Winters consolidation function <CF> is not supported
by Rondi`, including templates holding them. Rondi now implements
section 8 and CR-52, CR-35 included. `tune` structure
changes that add a Holt-Winters archive, refused until then
(`tune-modify.md` TM-60), are implemented as TM-68 to TM-74 specify. `COMPUTE` data sources are implemented
(compute.md).

## 19. Behavior other commands depend on

The DS and RRA parsers are shared with other commands. A replacement must
keep these entry points consistent with this specification:

- `tune` structure changes (`crates/rondi/src/tune_modify.rs`) parse
  `DS:` words with the DS parser of section 5 (CR-17 to CR-20, the error
  texts, the version rule of CR-37 for the definition only) and `RRA:` words
  with the archive parser of sections 7 and 8, with the file's step (or the
  new step) as *S* for durations. `tune-modify.md` TM-15, TM-17 and TM-24
  rely on these texts and on the stored definition bytes of CR-39 and CR-40.
- The library entry `create_rrd_file` (`crates/rondi/src/rrd_binary.rs`)
  and the daemon's `CREATE` (`create_rrd_at`, used by
  `crates/rondi-server/src/lib.rs`) build files with sections 4 to 10 and
  CR-61 to CR-64. The daemon passes its own start and step after its own
  argument handling (CR-72), applies the 128-definition cap, and does not
  support templates or sources. As a Rondi hardening limit with no RRDtool
  counterpart, the daemon refuses a file larger than 64 MiB
  (`file would exceed the 64 MiB CREATE limit`) before allocating or
  creating anything; local `create` has no such limit (CR-71).
- The CLI (`crates/rondi-cli/src/main.rs`) implements sections 1 to 3 and
  dispatches templates, sources and the daemon.

## Summary by class

Must reproduce exactly: CR-1 to CR-20, CR-22 to CR-31, CR-37 to CR-45,
CR-47 to CR-51, CR-55 to CR-59, CR-60 to CR-65, CR-70 (pinned sizes),
CR-73, CR-74 to CR-77 and CR-81 to
CR-95.

Should reproduce: CR-21, CR-32 to CR-34, CR-36, CR-46, CR-52, CR-66,
CR-71, CR-72 and CR-96 (orders pinned by vectors but not reduced to a
rule).

Reference defects not to copy: CR-78 (random rows and x86_64 SIGFPE for
a period of 0), CR-66 (non-atomic no-overwrite),
CR-70 (allocation behavior below the pinned sizes).

## Known divergences

Current Rondi against RRDtool 1.11.0, as of this specification:

- CR-div-initial-row (CR-46): Rondi always sets every current row to 0.
  Allowed; the test pins Rondi's choice.
- CR-div-noclobber-dangling (CR-66): with `-O`, Rondi refuses a dangling
  symbolic link (`Cannot rename temporary file to final file!`) where
  RRDtool replaces it. Intentional (safer).
- CR-div-zero-rows (CR-35, CR-78): for archives of 0 rows Rondi writes
  current row 0 where RRDtool's value varies, and creates the file where
  RRDtool on x86_64 dies from SIGFPE. Allowed (`undefined`; vector `314`).
- CR-div-smooth-idx (HW-2): Rondi stores `seasonal_smooth_idx` 0 where
  RRDtool derives it from the file name; the masked form hides the slot.
- CR-div-source (CR-96): Rondi applies only CR-86's one-second rule and
  differs where RRDtool shows the open one-second patterns of CR-96
  (vector `618`, expectation `divergent`).

## Tests

- `crates/rondi-cli/tests/create_spec_vectors.rs` replays every vector
  against Rondi under the `rrdtool` name, runs them live against the pinned
  RRDtool when it is on `PATH` (always under `RONDI_REQUIRE_ORACLE=1`) and
  compares Rondi with it directly, and checks the rules that vectors cannot
  pin: file modes and replacement (CR-64, CR-65), the default start and step
  (CR-11, CR-12) and the random current row (CR-46).
- `crates/rondi-cli/tests/create_source_differential.rs` builds random
  sources with RRDtool and compares masked `create --source` files with it
  (section 12); `RONDI_CREATE_SOURCE_CASES` sets the number of commands.
- `crates/rondi-cli/tests/hw_unchecked_links.rs` compares the CR-35 words
  in `create` (also with `--template` and `--source`) and `tune` with
  RRDtool, and runs every later command on the files they make
  (`holt-winters.md` HW-27, HW-28).
- `crates/rondi-cli/tests/data/create/cases.tsv` lists each case: id,
  Rondi expectation (`same`, `unsupported`, `divergent`, `clean-error`,
  `undefined`), divergence note, inputs and the command words. A `divergent`
  case fails once Rondi starts to match, so the expectation and this list
  are updated together.
- `inputs/*.rrd` are templates and sources created and updated by RRDtool
  1.11.0 on macOS, frozen because `create` picks random current rows.
- `expected/create.vectors` holds, per case, the exit status, standard
  output, standard error and every directory entry afterwards: `same:` for
  an untouched input, `file:` with the masked bytes of a new or changed
  file, `link:` and `dir:`. Sections are framed as
  `@@ <id> <section> <length>`, the bytes and a newline.
  `expected/create.linux-<arch>.vectors`, when present, replaces the cases
  that differ on that Linux architecture (only x86_64 has any). The usage
  banner's build time is dropped before comparing (CR-2), and x86_64 NaNs
  are folded (CR-74).
- `scripts/gen-create-resize-vectors.py write` rebuilds the vectors from a
  local RRDtool 1.11.0, running each case twice and marking cases whose
  output varies as `undefined`; with `--rondi` it also checks every
  expectation against a Rondi binary. `overrides --platform linux-<arch>`,
  run in a Linux container with the pinned build, records the overrides.
