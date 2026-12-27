# rrdcached protocol and commands

This specification describes the request protocol of `rrdcached` 1.11.0 as
a client observes it over a Unix or TCP socket: how request lines are framed
and split into fields, the reply format, every command with its arguments,
replies and error texts, `BATCH` mode, the `-P` permission filter, and how
file names are resolved and confined. It is written so that the daemon's
request handling can be implemented from it and from the vectors in
`crates/rondi-cli/tests/data/rrdcached/vectors.json` without reading
RRDtool's source.

Daemon startup, command-line options, listeners, signals, the pid file, the
journal and the write timers are in
[rrdcached-daemon.md](rrdcached-daemon.md).

Each rule carries a provenance tag:

- **documentation**: stated in `rrdcached(1)` (sections PROTOCOL, Valid
  Commands, OPTIONS, SECURITY CONSIDERATIONS) or in the daemon's `HELP`
  text.
- **black-box**: observed by running `/opt/homebrew/bin/rrdcached` 1.11.0
  (macOS arm64) and the pinned 1.11.0 build in the Linux CI images, driven
  over a Unix socket by `scripts/rrdcached-spec-vectors.py`, and pinned by
  the vectors named in the rule.
- **reference-source-inspection**: none. Every rule below was settled by
  documentation or black-box runs.

Each rule also has a class:

- **must**: a replacement reproduces it exactly, byte for byte for reply
  text.
- **should**: expected for compatibility, but it depends on the platform or
  on timing, or it is pinned only on some platforms.
- **defect-or-undefined**: the reference behaves inconsistently, contradicts
  its manual, hangs or depends on memory. The rule states what a
  replacement does instead (a clean reply or error, never a panic or hang).
- **rondi-policy**: Rondi intentionally differs from the reference for
  safety. The rule gives the upstream behavior and, separately, the Rondi
  policy that a reimplementation must keep. These rules are listed again
  under [Rondi divergences](#rondi-divergences).

Where black-box results contradict the manual, the black-box result is the
contract and the conflict is noted.

## Compatibility tests

- `crates/rondi-cli/tests/data/rrdcached/vectors.json` holds the frozen
  cases (counts in [Vector table](#vector-table)). A case is a list of
  steps on one fresh fixture tree: start a daemon, open one connection per
  `conn` step and send its bytes, signal the daemon, write a file, list
  files. Each step's expected result is recorded beside it.
- `crates/rondi-cli/tests/rrdcached_spec_vectors.rs` replays every case
  against the Rondi binary under the name `rrdcached`. With rrdcached 1.11.0
  on `PATH` it also replays each case against it and requires the frozen
  result; `RONDI_REQUIRE_ORACLE=1` makes a missing oracle a failure. Run as
  root, every daemon runs as `nobody` (uid 65534) on a tree owned by it.
- `scripts/rrdcached-spec-vectors.py` regenerates the table (default
  `--rrdcached /opt/homebrew/bin/rrdcached`), runs every case twice and
  tags a case `unstable` when the runs differ, `--check PATH` diffs another
  daemon against the table (`--rondi` expects the recorded Rondi result
  where a divergence is listed), `--probe` sends ad hoc requests,
  `--record-platform`/`--merge-platform` record Linux results (run inside
  the `rondi-restore-oracle` images, which hold the pinned 1.11.0 build), and
  `--record-rondi PATH` records Rondi's result wherever it differs from the
  reference, classified by the script's `DIVERGENCE_RULES` (with
  `--platform KEY`, per-platform variants of those results). With
  `--only ID,...` each recording mode runs only those cases (and, when
  recording the reference, any new ones) and keeps the stored results of
  the others.
- `--make-fixtures` rebuilds the two fixture files with `rrdtool create`.

### Fixture tree

Every case starts from this tree in a fresh directory called the *root* and
written `{ROOT}`. The root is a directory of `r` characters inside a new
temporary directory, named so that the root's real path is exactly 80
bytes long: journal lines, and so the `JournalBytes` counter, contain
absolute paths, and their length must not depend on the host.

| Path | Content |
|---|---|
| `b/` | the base directory given to `-b` |
| `b/a.rrd`, `b/sub/d.rrd`, `b/sub/deep/f.rrd`, `b/s p.rrd`, `b/back\slash.rrd` | copies of fixture `a.rrd`: step 300, last update 1000000000, `DS:x:GAUGE:600:U:U`, `DS:y:COUNTER:600:0:U`, `RRA:AVERAGE:0.5:1:10`, `RRA:MAX:0.5:2:10` |
| `b/s7.rrd` | fixture `s7.rrd`: step 7, last update 1000000003, `DS:v:GAUGE:20:U:U`, `RRA:LAST:0.5:1:5` |
| `b/text.rrd` | the six bytes `hello\n` |
| `b/empty.rrd` | empty file |
| `b/notes.txt` | `x\n` |
| `b/dir.rrd/`, `b/empty.d/x/` | directories |
| `b/link.rrd` | symbolic link to `a.rrd` |
| `b/lnk` | symbolic link to `sub` |
| `b/escape.rrd` | symbolic link to `../outside.rrd` |
| `outside.rrd` | copy of `a.rrd` outside the base directory |
| `outside.txt` | 3200 bytes of text outside the base directory (an absolute name that is not an RRD file) |
| `j/` | empty directory, mode 0700, for `-j` |

A protocol session starts the daemon as
`rrdcached -g -p {ROOT}/pid -b {ROOT}/b -w 3600 -f 7200 <options> -l
unix:{ROOT}/s.sock` with `TZ=UTC`, `LC_ALL=C` and umask 022, sends each
connection's bytes followed by `QUIT\n` (unless the case says otherwise),
reads until the daemon closes the connection, and finally sends SIGTERM,
recording only the exit status. A connection marked `linger` sends no
`QUIT` and stops reading after 0.4 s of silence; one marked `none` sends
its bytes as they are.

### Normalization

Reply bytes are stored one character per byte (U+0000 to U+00FF). Before
comparison the root path is replaced by `{ROOT}`, a TCP port by `{PORT}`
(after a colon), the daemon's pid (read from the pid file) by `{PID}` where
it is a whole word, and the time stamps in journal file names by `{T}`
(`rrd.journal.{T}`). A reply of a case tagged `unordered`, which holds a
`LIST` result, is compared with its lines sorted, because `LIST` prints
entries in directory read order, which differs between file systems. The
error text after `mmaping file '<path>': ` is compared as `{ERRNO}`:
mapping a directory fails with EINVAL or ENODEV depending on the file
system (the vectors store the recorded text). A read that times out (10 s) records `<timeout>`. A connection reset ends the
reply like a normal close: a daemon that closes a connection with unread
input resets it on Linux and closes it normally on macOS.

### Vector table

1028 cases: 922 protocol sessions and 106 daemon cases.

| Group | Cases | Covers | Rules |
|---|---|---|---|
| `frame` | 36 | framing, field splitting, escapes, limits, bytes that are not UTF-8 | RC-1 to RC-18 |
| `help` | 28 | `HELP` for every command | RC-20 to RC-22 |
| `p-*` | 250 | every file command against up to 19 path forms | RC-30 |
| `pB-*` | 250 | the same with `-B` | RC-31 |
| `nobase` | 8 | no `-b` | RC-32 |
| `update`, `cache`, `info`, `fetch` | 27, 16, 7, 10 | `UPDATE`, cache commands, `INFO`/`LAST`/`FIRST`, `FETCH`/`FETCHBIN` | RC-40 to RC-75 |
| `create`, `createsrc`, `tune`, `dump`, `list` | 57, 54, 40, 8, 61 | per command | RC-80 to RC-101 |
| `suspend`, `batch`, `perm` | 14, 27, 20 | `SUSPEND`/`RESUME`, `BATCH`, `-P` | RC-110 to RC-130 |
| `journal-001` to `journal-003`, `tcp`, `multi` | 3, 4, 2 | `STATS` with `-j`, TCP, shared state | RC-2, RC-3, RC-55 |
| `opt`, `pid`, `signal`, `journal-004` on, `timer` | 52, 5, 19, 27, 3 | daemon behavior | rrdcached-daemon.md |

Case tags:

| Tag | Meaning | Replay rule |
|---|---|---|
| `unordered` | The case lists a directory. | Reply lines compared sorted. |
| `timing` | The case waits for a timer or a write. | Retried once. |
| `undefined` | The reference result hangs, crashes or depends on memory. | Not compared with the reference; Rondi must answer cleanly and match its `rondi.expect`. |
| `unstable` | Two recordings differed. | Not compared frozen. |

`scripts/rrdcached-spec-vectors.py --list` prints every case with its rules
and first request; the replay test requires at least 400 protocol sessions.

## 1. Transport and connections

**RC-1** (documentation, black-box; must). The protocol is line based. A
client sends a request line terminated by LF (0x0A); the daemon answers
each request before reading the next one on the same connection. Requests
from one connection are answered in order. (`frame-001`, `frame-011`.)

**RC-2** (documentation, black-box; must). Unix-socket and TCP listeners
carry the same protocol with the same replies. Paths in requests are
resolved by the daemon in the same way for both; the client-side path
rewriting that `rrdtool --daemon` applies for remote daemons is not part of
the daemon. (`tcp-*`.)

**RC-3** (black-box; must). Cache state is shared by all connections: an
update sent on one connection is visible to `PENDING`, `QUEUE` and `STATS`
on later connections. A connection that ends inside `BATCH` without the
terminating `.` loses nothing that was already executed. (`multi-*`.)

**RC-4** (documentation; must). Each reply begins with a status line
`<code> <message>`: one decimal integer, one space and a message. A
negative code is an error. Zero or a positive code is success, and a
positive code is the number of further lines that follow the status line.
Every line ends with LF. The status line of a normal error is
`-1 <message>`.

## 2. Line framing

**RC-5** (black-box; must). The command word is compared without regard to
ASCII case (`ping`, `PiNg`). Argument keywords that the rules below name in
upper case (`RECURSIVE`) are case sensitive.

**RC-6** (black-box; must). An empty line is a request with an empty
command word and is answered `-1 Unknown command: ` (with the trailing
space). It does not close the connection.

**RC-7** (black-box; must). Fields are separated by exactly one space
(0x20). A tab is an ordinary character. Two consecutive spaces produce an
empty field; a leading space gives an empty command word
(`-1 Unknown command: `). A single trailing space after the last field is
ignored for commands that read a fixed number of fields; where a command
reads every remaining field (`UPDATE` values, `FETCH` columns) a trailing
space produces a final empty field (RC-49, RC-72).

**RC-8** (black-box; must). One carriage return immediately before the LF
is removed, so `PING\r\n` is `PING`. Only one is removed: `PING\r\r\n`
leaves `PING\r` (unknown command). A CR elsewhere is ordinary.
(`frame-005`, `frame-031`.)

**RC-9** (black-box; must). Fields after those a command uses are ignored
(`PING extra`, `FLUSH a.rrd extra`, `LIST /sub extra`), except where a rule
says otherwise (`CREATE` RC-80, `TUNE` RC-90, `FETCH` columns RC-72).

**RC-10** (black-box; must). An unrecognized command word gives
`-1 Unknown command: <word>`, echoing the word as sent (any length, any
byte). `WROTE` and `.` are recognized words that are not valid on a client
connection: they give `-1 Can't use '<word>' here.` with the word as sent
(`wrote` stays lower case). (`frame-007`.)

**RC-11** (black-box; must). A NUL byte ends a field like a space: `PING\0junk`
is `PING`, `HELP\0PING` is `HELP PING`, `\0PING` has an empty command word,
and `LAST\0a.rrd` is `LAST a.rrd`. A NUL directly after a backslash ends the
field too (`PI\\\0NG` is the command `PI`). (`frame-008`.)

**RC-12** (black-box; must). A backslash escapes the next byte: the pair is
replaced by that byte, which is then never a separator. `PI\NG` is `PING`,
`s\ p.rrd` is the field `s p.rrd`, `back\\slash.rrd` is `back\slash.rrd`,
and `s\<TAB>p.rrd` keeps the tab. A backslash before an ordinary character
simply disappears (`back\slash.rrd` names `backslash.rrd`). Quotes have no
meaning: `"s p.rrd"` is the two fields `"s` and `p.rrd"`.
(`frame-009`, `frame-010`.)

**RC-12a** (black-box; defect-or-undefined). A backslash that is the last
byte of a line escapes the line's terminator, and the reference then reads
past the end of the line. Observed results vary between runs and
connections: `HELP PING\` gives the command overview, `PING x\` a plain
`PONG`, while `LAST a.rrd\` gave the `LAST` usage reply in one run and
closed the connection without a reply in another, and `PING\` closes the
connection without a reply. A replacement must answer deterministically and
must not wait for further input; Rondi's replies are pinned as a `policy`
divergence (`frame-030`, tagged `undefined`).

**RC-13** (black-box; must). A request is processed only once its LF has
arrived. Bytes after the last LF wait for more input; a connection that
closes with an incomplete line gets no reply for it. (`frame-012`,
`frame-013`, `frame-032`.)

**RC-14** (documentation, black-box; must). `QUIT` (any case, any further
fields) closes the connection without a reply; requests after it on the
same connection are not processed. `QUIT` inside `BATCH` also closes the
connection, without the batch summary (RC-121).

**RC-15** (black-box; must). A request line may hold up to 8191 bytes
before its LF. A line of 8192 or more bytes before the LF closes the
connection without a reply for it; lines answered before it on the same
connection keep their replies. There is no limit on the number of lines in
one write or on one connection (500 `PING` lines in one write are all
answered). (`frame-019` to `frame-023`, `frame-026` to `frame-028`.)

**RC-16** (black-box; must). Request bytes are not required to be UTF-8.
Bytes 0x80 to 0xFF are ordinary characters in every field: a request
holding them is answered like any other and the connection stays open.
They are echoed unchanged wherever a reply repeats request text: the
command word (`-1 Unknown command: PING\xff`), a file name in every
command's replies and errors (`No such file: <base>/\xe9.rrd`,
`opening '<base>/\xe9.rrd': ...`, `<base>/\xe9.rrd - No such file or
directory`, the `LIST` path), the `FIRST` index and `TUNE` count
(`Invalid index specified: \xe9`), `FETCH` times and consolidation
function, an `UPDATE` value (`Cannot find timestamp in '\xe9'!`), a value
queued and shown by `PENDING`, a `TUNE` option (`invalid option --
'heart\xe9beat=x:1'`), the `CREATE -r` and `-t` names (`Cannot open source
RRD \xe9.rrd`) and the batch error lines. File names are used as bytes, so
on a file system that accepts them (Linux) `CREATE \xe9.rrd` makes that
file and every command then works on it; macOS refuses names that are
not UTF-8, so there `CREATE` answers `-1 RRD Error: Cannot create
temporary file` and the other commands find no such file. `-B` confines
these names like any other. Where a `TUNE` option reads a data source
name, the name ends at the first byte that cannot be part of one
(`-b z\xe9` gives `unknown data source name 'z'`, and `-r x:a\xe9b`
renames `x` to `a`); a structure word holding such bytes is invalid and
leaves the file unchanged. A `CREATE` DS definition holding a byte of
0x80 or above fails with `invalid DS format`, checked in the order of the
definitions; an RRA definition keeps such bytes, so its errors quote them
(`Invalid row count 5\xe9: value has trailing garbage`), and a CF name
ends before them (`Unrecognized consolidation function AV`).
(`frame-024`, `frame-033` to `frame-036`.)

**RC-17** (black-box; must). There is no per-connection request count limit
and replies are not batched or delayed: 100 requests in one write produce
100 replies in order. (`frame-025`.)

**RC-18** (black-box; defect-or-undefined). A reply line longer than 4095
bytes including its LF is sent with its full length, but only the first
4095 bytes are the intended text; the rest is uninitialized memory
(`-1 Unknown command: ` with a 4075-byte word is the first case that shows
it). A replacement sends the whole intended line. Rondi does, and its
replies are pinned as a `policy` divergence (`frame-029`, tagged
`undefined`).

## 3. HELP

**RC-20** (documentation, black-box; must). `HELP` without an argument, or
with an argument that names no command, prints the command overview: the
status line `24 Command overview` followed by these 24 lines:

```
UPDATE <filename> <values> [<values> ...]
TUNE <filename> [options]
DUMP <filename> [-h none|xsd|dtd]
FLUSH <filename>
FLUSHALL
PENDING <filename>
FORGET <filename>
QUEUE
STATS
HELP [<command>]
PING
BATCH
FETCH <file> <CF> [<start> [<end>] [<column>...]]
FETCHBIN <file> <CF> [<start> [<end>] [<column>...]]
INFO <filename>
FIRST <filename> <rra index>
LAST <filename>
CREATE <filename> [-b start] [-s step] [-O] <DS definitions> <RRA definitions>
LIST [RECURSIVE] /[<path>]
SUSPEND <filename>
RESUME <filename>
SUSPENDALL
RESUMEALL
QUIT
```

`WROTE` and `.` count as naming no command here, and so do an empty first
argument (`HELP  PING`) and an unreadable one (RC-12a).

**RC-21** (black-box; must). `HELP <command>` with a known command word (any
case) prints `<n> Help for <COMMAND>` followed by *n* lines: `Usage: ` and
the command's overview line, then the command's description, and the reply
ends with an empty line that is counted in *n*. The exact text for every
command is pinned by `help-002` to `help-025`; the replacement must
reproduce it byte for byte. Only the first argument is read
(`HELP update a b` is help for `UPDATE`; `HELP bogus PING` is the overview).
(`help-*`.)

**RC-22** (documentation, black-box; must). `HELP` and `QUIT` are accepted
on every listener regardless of `-P` (RC-130).

## 4. File names

**RC-30** (documentation, black-box; must). A file argument is resolved
against the base directory given with `-b`. A name starting with `/` is
taken as an absolute path; any other name is appended to the base directory
with one `/`. The result is not normalized: `sub/../a.rrd`, `./a.rrd` and
`a.rrd` are different names, and an empty name (two spaces) is the base
directory followed by `/`. Error replies that show a path show this joined
form (`{ROOT}/b/missing.rrd`). The man page states that `-b` defaults to
`/tmp`; without `-b` the daemon has no base directory (RC-32).

**RC-31** (documentation, black-box; must). With `-B`, a resolved name is
refused unless it starts with the base directory followed by `/`, and any
name containing `../` is refused. The refusal is `-1 <name>: Permission
denied`, where `<name>` is the joined path (`{ROOT}/b/../outside.rrd`) or,
for an absolute name, the name as sent (`{ROOT}/outside.txt`). The check is on the
string only; symbolic links inside the base directory that point elsewhere
(`escape.rrd`, `lnk/`) are followed. `PENDING` and `DUMP` do not apply the
check in the reference (RC-95). `./a.rrd` passes; `sub/../a.rrd` is
refused although it stays inside. Without `-B` any path is used as given. The per-command
results for 20 path forms with and without `-B` are pinned by the `p-*` and
`pB-*` groups.

*Rondi policy (intentional difference)*: under `-B` Rondi walks the path
below the base directory without following symbolic links and refuses a
symlinked final component, so `link.rrd`, `lnk/d.rrd` and `escape.rrd` get
`-1 {ROOT}/b/<name>: Permission denied` for every command; `DUMP` is
confined like the other commands; `CREATE` with an empty name is refused
with `-1 {ROOT}/b/: Permission denied`; and `CREATE` refuses to replace a
directory, symbolic link or other special file (an `-1 RRD Error: `
reply; for a directory, Rondi currently answers `-1 RRD Error: I/O error:
Is a directory (os error 21)`, as pinned in `p-create-003`). Each case is
listed under [Rondi divergences](#rondi-divergences).

**RC-32** (black-box; must). Without `-b`, relative names resolve from the
daemon's working directory, nothing is confined, and `LIST` answers
`-1 No base directory defined`. (`nobase-*`.)

## 5. UPDATE

**RC-40** (documentation, black-box; must). `UPDATE` without a file name
gives `-1 Usage: UPDATE <filename> <values> [<values> ...]`. With a file
name and no values it gives `-1 No values updated.`.

**RC-41** (documentation, black-box; must). `UPDATE <file> <v1> <v2> ...`
appends the values to the file's cache entry and answers
`0 errors, enqueued <n> value(s).` where *n* is the number of values
accepted by this request. Nothing is written to the file yet. Each value is
stored exactly as sent (`+1000000300:1:2` stays so in `PENDING`). When the
name has no cache entry the file is checked first: a missing file gives
`-1 No such file: <path>`, a directory or other non-regular file
`-1 Not a regular file: <path>`, any other `stat` failure `-1 stat failed
with error <errno>.` (decimal errno, 20 for ENOTDIR), and a file that is
not a readable RRD the reader's error (`-1 RRD Error: reached EOF while
loading header rrd->stat_head`). (`p-update-*`.)

**RC-42** (documentation, black-box; must). A value must start with a
timestamp that is a decimal floating-point number followed by `:`. `N`,
`n`, the at-style `@` form, a missing `:`, hexadecimal and trailing text
before the `:` are refused with `-1 Cannot find timestamp in '<value>'!`.
The text after the first `:` is not checked when queueing
(`1000000300:` and `1000000300:x:y` are accepted).

**RC-43** (black-box; must). The timestamp may have a fraction
(`1000000300.5`, `1000000300.123456789`), an exponent (`1e9`), or a leading
`+`. Values larger than any RRD time are accepted when queueing
(`9999999999`, `99999999999999999999`).

**RC-44** (black-box; must). Each value's timestamp must be greater than the
previous accepted timestamp for that cache entry; the first value is
compared with the file's last update time, read when the entry is created.
A value that is not later is refused with `-1 illegal attempt to update
using time <t> when last update time is <last> (minimum one second step)`,
both times printed with six decimals (`1000000300.000000`). Fractions
count: `1000000300.25` then `1000000300.5` is accepted.

**RC-45** (black-box; must). The number of values after the timestamp is
not checked when queueing; a value with too few or too many fields, or with
text that is not a number, is accepted and fails later, when the cache
entry is written: the write stops at the first bad value, values before it
in the same write are applied, and the error is only logged. (`update-012`
to `update-014`.)

**RC-46** (black-box; must). After a flush, later updates are compared with
the timestamp of the last value written (`update-016`).

**RC-47** (black-box; must). The cache is keyed by the resolved name of RC-30
without normalization. `a.rrd` and `{ROOT}/b/a.rrd` share an entry;
`sub/../a.rrd`, `./a.rrd` and `link.rrd` each get their own entry, which
reads the file's last update time on creation. (`update-018`, `update-019`.)

**RC-48** (documentation, black-box; must). `UPDATE` increments the STATS
counter `UpdatesReceived` once per request, whether or not any value is
accepted (RC-55).

**RC-49** (black-box; must). Values are processed left to right. At the
first refused value the request stops: values before it stay queued, the
reply is that value's error, and the values after it are dropped.
A trailing space produces an empty last value, refused with
`-1 Cannot find timestamp in ''!`. (`update-023` to `update-025`.)

*Rondi policy (intentional difference)*: Rondi refuses an `UPDATE` request
whose text after the command word is longer than 4095 bytes or contains a
NUL, with `-1 Request must be under 4096 bytes without NUL`, and queues
nothing from it, because the journal must record exactly what was
acknowledged. The reference accepts any line up to RC-15's limit
(`frame-022`).

## 6. FLUSH, FLUSHALL, PENDING, FORGET, QUEUE, STATS

**RC-50** (documentation, black-box; must). `FLUSH <file>` writes the
entry's pending values to the file and answers only after the write:
`0 Successfully flushed <path>.`. With no entry for the name it answers
`0 Nothing to flush: <path>.` if the file exists and `-1 No such file:
<path>.` if it does not. Without a name: `-1 Usage: FLUSH <filename>`.
`FLUSH` increments `FlushesReceived`. (should) When the entry is already
queued for a write thread, for example after `FLUSHALL`, the reference may
answer before that write has finished; the vectors do not depend on it.

**RC-51** (documentation, black-box; must). `FLUSHALL` answers
`0 Started flush.` at once and schedules every entry with pending values
for writing; it does not wait. Further fields are ignored. `FLUSHALL` does
not count in `FlushesReceived` (`update-022`).

**RC-52** (documentation, black-box; must). `PENDING <file>` answers
`<n> updates pending` followed by the *n* queued values in arrival order,
each exactly as sent. A name without an entry, or a missing file, gives
`0 updates pending`. Without a name: `-1 Usage: PENDING <filename>`.

**RC-53** (documentation, black-box; must). `FORGET <file>` removes the
entry and its pending values: `0 Gone!`. A name without an entry gives
`-1 No such file or directory`. Without a name: `-1 Usage: FORGET
<filename>`.

**RC-54** (documentation, black-box; must). `QUEUE` answers `<n> in queue.`
followed by one line `<count> <path>` for each entry that is waiting for a
write thread. Entries are queued when their oldest pending value is older
than `-w` or by `FLUSHALL`; with `-w 3600` a fresh update is not queued
(`0 in queue.`).

**RC-55** (documentation, black-box; must). `STATS` answers
`9 Statistics follow` and these nine lines in this order, each `<Name>:
<value>` with one space: `QueueLength`, `UpdatesReceived`, `FlushesReceived`,
`UpdatesWritten`, `DataSetsWritten`, `TreeNodesNumber`, `TreeDepth`,
`JournalBytes`, `JournalRotate`. `UpdatesWritten` counts file writes and
`DataSetsWritten` the values written. `TreeNodesNumber` is the number of
cache entries; `TreeDepth` is the height of a height-balanced (AVL) search
tree over the entries' names (1 entry: 1, 2: 2, 3: 2, 4: 3).
`JournalBytes` is the number of journal bytes written since startup, and
counts only once the journal buffer is written out (with `-j`, an update
of `a.rrd` adds 28 bytes; see rrdcached-daemon.md). (`cache-013` to
`cache-016`, `journal-001`, `journal-002`.)
The reference can answer a `STATS` that follows a `FLUSH` on the same
connection before it has counted the write the `FLUSH` waited for:
`UpdatesWritten` and `DataSetsWritten` then still show the values from
before it. In the pinned aarch64 container that happened in 508 of 3000
tries of `BATCH`, `FLUSH a.rrd`, `.`, `STATS` with `-B`, and in none of
300 on macOS. Rondi counts a write before it lets the `FLUSH` that waits
for it answer, so its `STATS` always shows the write.

## 7. INFO, LAST, FIRST

**RC-60** (documentation, black-box; must). `INFO <file>` answers
`<n> Info for <path> follows` and *n* lines `<key> <type> <value>`, where
type 0 is a floating-point value printed like `%.10e` or `NaN`, 1 an
integer and 2 a string. The keys are those of `rrdtool info`, so a
`COMPUTE` source has `ds[<name>].cdef 2 <expression>` in place of its
heartbeat and bounds (`compute.md` CP-9). The cache is
not flushed first, so pending values are not shown. Without a name:
`-1 Usage: INFO <filename>`; file errors come from the RRD reader
(`-1 RRD Error: opening '<path>': No such file or directory`).

**RC-61** (documentation, black-box; must). `LAST <file>` answers
`0 <time>` where *time* is the file's last update time rounded down to a
multiple of the file's step (fixture `a.rrd`, last update 1000000000,
gives `0 999999900`; after a written update at 1000000300 it gives
`0 1000000200`). This differs from `rrdtool last`. The cache is not
flushed first. Without a name: `-1 Usage: LAST <filename>`.

**RC-62** (documentation, black-box; must). `FIRST <file> <index>` answers
`0 <time>`, the time of the oldest row of archive *index*. A missing index
gives `-1 Usage: FIRST <filename> <rra index>`; an index that is not a
whole decimal field from 0 to 2147483647 (RC-94) gives
`-1 Invalid index specified: <text>`; an index past the last archive gives
`-1 RRD Error: invalid rraindex number`. The manual's "default is RRA zero"
does not hold: the index is required (doc conflict).

## 8. FETCH and FETCHBIN

**RC-70** (documentation, black-box; must). `FETCH <file> <CF> [<start>
[<end>] [<column>...]]` flushes the file's pending values, then answers
`<n> Success` followed by `FlushVersion: 1`, `Start: <t>`, `End: <t>`,
`Step: <s>`, `DSCount: <k>`, `DSName: <names separated by spaces>` and one
line per row `<time>: <v> <v> ...`. Known values are printed like
`%0.17e`; unknown values as `nan` or `-nan` according to the sign bit of
the NaN (see the platform notes). *n* counts every line after the status line. The CF is
case sensitive; an unknown CF gives `-1 rrd_fetch_r failed: unknown
consolidation function '<cf>'`. Fewer than two fields gives
`-1 Usage: FETCH <file> <CF> [<start> [<end>] [<column>...]]`.

**RC-71** (black-box; must). *start* and *end* are integers read with an
optional base prefix (`0x` hexadecimal, leading `0` octal); trailing text
after the digits is ignored. A field that does not start with a number, or
whose value does not fit, gives `-1 Cannot parse start time `<text>':
Only simple integers are allowed.` (or `end time`). Values of zero or below
count back from the current time. Without times the range is the day before
now. A start after the end but within one step returns that one row
(`FETCH a.rrd AVERAGE 1000000100 1000000000`).

**RC-71a** (black-box; defect-or-undefined). A start one step or more after
the end asks the reader for a negative number of rows. On macOS and Linux
aarch64 the reference answers `-1 rrd_fetch_r failed: malloc fetch data
area`; under x86_64 emulation the daemon crashed. A replacement answers
with that error and keeps serving; Rondi's replies are pinned as a `policy`
divergence (`fetch-009`, tagged `undefined`).

**RC-72** (black-box; must). Column names after *end* select and order the
returned data sources. A repeated name gives `-1 field <name> already used`;
more names than data sources gives `-1 too many fields given -
duplicates!`; an empty field (two spaces) is skipped; an unknown name gives
`-1 field <name> not found in <path>` (only the prefix up to `in ` is
stable in the reference; see the defect note in
`crates/rondi-cli/tests/rrdcached_protocol_parity.rs`). Names are the
fetched names of `fetch.md` FE-12 and are sent and compared as bytes: the
`DSName:` line carries a name that is not UTF-8 unchanged, and a column
selects it only by the same bytes.

**RC-73** (black-box; must). `FETCH` flushes the entry first, so after it
`PENDING` shows nothing (`fetch-005`).

**RC-74** (black-box; must). `FETCHBIN` takes the same arguments and has the
same errors. Its reply is the status line `<n> Success`, the header lines up
to `DSCount`, then for each selected data source a line
`DSName-<name>: BinaryData <rows> 8 <ENDIAN>` (`LITTLE` on the tested
targets) followed by *rows* native 8-byte IEEE-754 doubles and an LF. *n*
counts the text lines only (header lines plus one per data source). The
name's bytes are sent unchanged, as in RC-72.

**RC-75** (black-box; must). The `Start:` and `End:` header lines and the
row times of `FETCH` print a time as an unsigned 64-bit decimal number: a
time before 1970 (a start or end that counts back past the epoch, RC-71)
appears as 2^64 plus the time, so -3375000 prints `18446744073706176616`.
A row time is right-aligned with spaces in at least ten characters, so
`FETCH a.rrd AVERAGE 900000000 900000600` gives rows ` 900000300: ...` and
a start of 1 gives `       300: ...`; longer times are printed whole
(`99999999300: ...`). The header lines have no padding (`Start: 0`).
`FETCHBIN` prints its header lines the same way. (`fetch-010`.)

## 9. CREATE

**RC-80** (documentation, black-box; must). `CREATE <file> [options]
<DS...> <RRA...>` creates an RRD file and answers `0 RRD created OK`.
Options are read until the first word that does not start with `-`:
`-b <start>`, `-s <step>`, `-r <source>`, `-t <template>` take the next
field as their argument; `-O` refuses to overwrite. An option is
recognized by its first letter after the `-`, so `-bogus` is `-b`, `-step`
is `-s` and `-Ox` is `-O`. `-b` and `-s` read their argument with C `atol`
semantics: leading digits, the rest ignored, 0 for no digits. A start
before 315360000 (including 0 from a non-number) gives
`-1 The first entry must be after 1980.`; `-b -1` means now minus 10
seconds, as does a missing `-b` (pinned by
`rrdcached_protocol_parity.rs`, since it depends on the current time). A
step of 0, including a non-number, uses the default 300; a negative step is
accepted (`create-005`). Any other option letter, an option without its argument, an
empty field before the definitions, or a word after the definitions that
is neither `DS:` nor `RRA:` gives
`-1 Usage: CREATE <filename> [-b start] [-s step] [-O] <DS definitions> <RRA definitions>`.
Errors from the creation itself carry the prefix `RRD Error: `
(`-1 RRD Error: you must define at least one Round Robin Archive`). An
existing file is replaced unless `-O` is given or the daemon runs with
`-O`, which gives `-1 RRD Error: creating '<path>': File exists`. A new
file has mode 0644 (umask 022). Pending values of a replaced file are kept
(`create-047`). (`create-*`.)

`-r` and `-t` (black-box; must) fill the new file from source files and
take definitions from a template exactly as `rrdtool create --source` and
`--template` do (create.md sections 11 and 12): `-r` may be repeated,
the last `-t` counts, and the template's definitions come before the
request's. A missing `-b` or `-b -1` takes the start from the latest
source, then the template, then now minus 10 seconds; `-s 0` or a missing
`-s` takes the template's step, then 300. A relative source or template
name is opened below the base directory and an absolute one as sent, with
or without `-B`; symbolic links are followed. A missing, unreadable or
invalid file gives `-1 RRD Error: Cannot open template RRD <name>` or
`-1 RRD Error: Cannot open source RRD <name>`, with *name* as sent; the
template is opened before the definitions are checked and the sources
after them, so a bad template is reported before a bad source whatever
their order. Values pending for a source or template are written first
only when the option names their cache entry (RC-83). With `-O` an
existing target is reported before the inputs are opened. (`createsrc-*`,
`create_inputs_through_rrdcached_match_rrdtool`.)

*Rondi policy (intentional difference)*: under `-B`, source and template
names are confined like the new file (RC-31): a name outside
`<base>/`, a `..` component or a symbolic link anywhere below the base is
refused with `-1 <joined name>: Permission denied`, where the reference
reads `../outside.rrd`, an absolute path outside the base or a link out of
it. A source or template that is not a regular file is refused at once
with the `Cannot open` error; the reference blocks the request on a FIFO.
A source or template larger than 256 MiB, or a source that would take the
sources of one request past 256 MiB together, is refused the same way,
since what is read from them is held in memory while the file is written.
At most two `CREATE` requests with `-r` or `-t` (any word after the file
name starting `-r` or `-t`) run at once across all connections; another waits, with no
time limit, until one finishes, so the daemon holds at most two requests'
input data in memory. A waiting request holds no worker thread, so other
commands and writes go on; a request whose input read blocks (for example
on a lock held elsewhere under `RRD_LOCKING=block`) keeps its slot until
the read ends, and two such requests hold up every other `CREATE` with
inputs. At shutdown, waiting requests are dropped with their connections.
COMPUTE data sources and Holt-Winters archives are created as by
`rrdtool create` (`create-045`, `create-046`; see compute.md and
create.md section 8).

*Rondi policy (intentional difference)*: Rondi limits the size of a file
created through `CREATE` to 64 MiB and refuses larger layouts before writing
anything.

**RC-81** (documentation, black-box; must). With the daemon option `-O`,
`CREATE` never replaces an existing file.

**RC-82** (documentation, black-box; must). A missing parent directory is
refused with a two-line error, the status line
`-1 No permission to recursively create: <directory>` followed by the line
`Did you pass -R to the daemon?`, where *directory* is the joined parent
path. With the daemon option `-R`, missing parent directories are created
(mode 0755 under umask 022). `-R` works with or without `-B`; the manual
says it requires `-B` (doc conflict), and the daemon prints a warning at
startup without `-B` (rrdcached-daemon.md).

**RC-83** (black-box; must). When `CREATE` reads a `-r` or `-t` option, the
pending values of the cache entry whose name is the option's argument,
byte for byte, are written to that entry's file before the request goes
on, so the new file is filled from them. An entry is named by its joined
path (RC-30), which is not normalized, and the argument is compared as
sent, without joining it to the base directory. So after `UPDATE a.rrd
<values>`, `-r <base>/a.rrd` and `-t <base>/a.rrd` write the values and
use them, while `-r a.rrd`, `-r <base>/./a.rrd`, `-r <base>//a.rrd` and
the name of a symbolic link to the file leave them pending (`PENDING`
still lists them) and read the file as it is on disk; after
`UPDATE <base>/./a.rrd <values>` it is `-r <base>/./a.rrd` that writes
them. This holds with and without `-B`. Every `-r` and every `-t` is
treated so, in request order, also a `-t` that a later one replaces and an
option that follows the definitions.

The write belongs to the reading of the option, not to the creation: it
also happens in a request that fails afterwards, with the usage reply for
a later word, with `The first entry must be after 1980.`, with `-O` and an
existing file, with definitions that are refused, or with a template or
source that cannot be opened. An option after the word that causes the
usage reply is not read, and its entry is not written. A request that is
answered before its options are read writes nothing: a name refused under
`-B` (RC-31) and a missing parent directory without `-R` (RC-82), which
the reference reports before any usage or start error; with `-R` it
creates the directories before the options are read, so they stay behind
a usage reply. A suspended entry is not written (RC-110), and a name
without an entry changes nothing: whether the file can be read is found
when it is opened. Values the file refuses are dropped as in any write
(RC-45). Each entry written counts once in `UpdatesWritten` and with its
values in `DataSetsWritten`; `FlushesReceived` does not change. Observed
on RRDtool 1.11.0 on macOS arm64 and Linux; pinned by
`create_writes_the_entries_its_inputs_name` in
`rrdcached_protocol_parity.rs` and, through both clients, by
`create_inputs_pending_in_the_daemon_match_rrdtool` in
`rrdcached_fallback.rs`. Observed but not pinned by a test: the name of a
symbolic link (Rondi refuses links under `-B`, RC-31), the request
refused under `-B`, the order of the directory check and the options
with and without `-R`, and values the file refuses.

*Rondi today (defect)*: Rondi reads the options before it looks at the
parent directory. For a missing parent directory it therefore writes the
entries the options name, answers a usage or start error where the
reference reports the directory, and with `-R` creates no directories for
a request that ends in a usage or start error.

## 10. TUNE

**RC-90** (black-box; must). `TUNE <file> <argc> <argv0> <args...>` runs the
`rrdtool tune` option parser on the given argument vector: *argc* is the
number of words that follow, starting with an arbitrary program name
(`tune`). It answers `0 Success`, or `-1 Got error <message>` with the
message of `rrdtool tune`; an *argc* that is not a whole positive
decimal field (RC-94) gives
`-1 Invalid argument count specified: <argc>`; more words than *argc*
gives `-1 Too many arguments (expected <argc>)`. Settings before a failing
option are written. Pending values are not flushed. (`tune-*`.)

Rondi implements every option: heartbeat, minimum, maximum, data source
type and rename, the Holt-Winters options of `holt-winters.md` section 4,
`--daemon` (ignored) and `--step` (RC-92).

**RC-91** (black-box; defect-or-undefined). An *argc* larger than the
number of words sent makes the reference stop answering on that connection
and stop responding to SIGTERM on macOS, and crash with SIGSEGV on Linux
(`tune-036`). A replacement must answer
`-1 Invalid argument count specified: <argc>` and keep serving. This is
pinned as a `policy` divergence.

**RC-92** (black-box; must). After the options, the argument vector's
operands are read as `rrdtool tune` reads them: the first is its file name
and is ignored (the request's file is the one changed), and the rest are
the structure words of `tune-modify.md` (`DEL:`, `DS:`, `DELRRA:`,
`RRA#` and `RRA:`, TM-8 to TM-59). Options and operands may be mixed; `--`
ends the options. A failing option stops the request before any structure
change. With no word after the file name nothing more happens, so `--step`
alone changes nothing; otherwise the words change the file with the last
`--step` value (TM-49 to TM-51), exactly as `rrdtool tune` does for the
same words. The reply is `0 Success` whether the change is made or fails:
an unparsable word (`junk`, `DS:`, `RRA#0:x5`, `DELRRA:-1`), an error the
change reports (duplicate DS name, bad RRA definition, step that does not
divide) or an operand that is not a structure word at all (`b.rrd`)
leaves the file unchanged and still answers `0 Success`. Pending values
are not flushed first; values queued for the old layout are written to
the new file when flushed and fail there like any update with the wrong
number of values. (`tune_structure_words_like_rrdcached`.)

*Rondi policy*: when a `DS:` word fails to parse (`DS:bad`,
`DS:n:BOGUS:600:U:U`), the reference writes a data source made of
leftover memory (`tune-modify.md` TM-18); Rondi leaves the file unchanged
and also answers `0 Success`. Holt-Winters archives in the file or
added by a word are changed as `rrdtool tune` changes them
(`tune-modify.md` TM-68 to TM-74). Rondi's own refusals are answered as
errors rather than `0 Success`, as `rrdtool tune` reports them: an
archive whose consolidation function Rondi does not know,
`-1 Got error ... is not supported by Rondi`; a file of version 0001 or
0002, `-1 Got error unsupported RRD operation: tune cannot change the
structure of RRD version <version>`; and a result longer than 64 MiB and
than the original file, `-1 Got error unsupported RRD operation: the file
would exceed the daemon's 64 MiB limit`. The new file replaces the old one
in its directory through the directory's descriptor (`tune-modify.md`
TM-52), after a check that the name still leads to the file that was read
(under `-B`, the file itself and not a symbolic link to it), and
keeps the original's permission bits except set-user-ID, set-group-ID
and sticky; it is staged in a private directory that is removed
afterwards. The file must pass the same checks as any write (a regular
file with one link; under `-B`, not a symbolic link).

**RC-93** (black-box; must). `rrdtool tune <file> ... --daemon <address>`
(or with `RRDCACHED_ADDRESS`) does not change the file itself. It sends
`flush <file>`, then `tune <file> <count> tune <words...>` and then
`forget <file>`, with `<file>` translated as for the other file commands
and every field escaped (space and backslash). The words are the command
line after `tune` as its option reader rearranges it: the options in the
order given, each with its value word, then `--` if one was given, then
the operands, so `tune a.rrd DS:n:GAUGE:600:U:U --daemon X -h x:9` sends
`tune <path> 7 tune --daemon X -h x:9 a.rrd DS:n:GAUGE:600:U:U`. The
words are sent as given (`-hx:900`, `--heartbeat=y:700` and invalid
options included); `<count>` is their number plus one. The replies to
`flush` and `forget` are ignored. A reply error to `tune` fails the
command with `ERROR: rrdcached@<address>: <message>` and exit status 1,
and a connection that cannot be made fails it with
`ERROR: Cannot connect to daemon`. (`tune_sends_its_argument_vector_like_rrdtool`.)

*Rondi policy*: when a long option at the end lacks its value
(`tune a.rrd b.rrd --daemon X --heartbeat`), the reference moves it after
the other options, leaves out the last operand and still counts it, so its
count is one more than the words it sends. The reference daemon then
reads the first operand as the option's value; Rondi's refuses the count
(RC-91). Rondi sends the same words with a count that matches them, which
either daemon reads the same way the reference daemon reads the
reference's request.

**RC-94** (black-box; must). The `TUNE` argument count and the `FIRST`
index are read as a whole decimal field: optional leading white space
(space excluded, as it separates fields: tab, VT, FF), an optional `+` or
`-`, decimal digits, and nothing after them. Leading zeros are decimal
(`010` is ten). The value must lie from 0 to 2147483647, and the count
must also be at least 1. Anything else gives the command's error with the
field as sent: `2x`, `1x`, `3.0`, `0x3`, `3<TAB>`, an empty field, `00`,
`-0`, `-3` and `2147483648` give `-1 Invalid argument count specified:
<field>` for `TUNE`, while `+3`, `03` and `<TAB>3` are three; for
`FIRST`, `-0` and `+1` are valid and `1<TAB>`, `0x1`, `1.0`, `-1` and
`2147483648` give `-1 Invalid index specified: <field>`. No other request
takes a count: `BATCH` reads none, `CREATE` reads `-b` and `-s` as C
`atol` does (RC-80) and `FETCH` its times as RC-71 says. (`info-007`,
`tune-040`.)

**RC-140** (black-box; should). In the foreground the reference prints a
summary of the data sources to its standard output after each successful
`TUNE` (`DS[x] typ: GAUGE\thbt: 900\tmin: nan\tmax: nan`) and logs some
request errors on standard error (`handle_request_update: Could not read RRD
file.`). This output is not part of the protocol; Rondi writes neither and
the vectors do not compare the daemon's output streams in protocol
sessions.

## 11. DUMP

**RC-95** (black-box; must). `DUMP <file>` sends the XML that `rrdtool dump`
writes for the file, with no status line, and then closes the connection.
Further fields (`-h dtd`, `-h none`, anything) are ignored and the header is
always the DTD form. Pending values are flushed first (`dump-007`). An
error keeps the connection open and answers `-1 <name as sent>: failed to
stat: <strerror>` or `-1 <name>: failed to relay dump: <message>`. A name
that is not a regular file (a directory, or the empty name) also gives
`failed to stat:`, followed by the text for errno 0 (`Undefined error: 0`
on macOS, `Success` on glibc); this is a reference defect that the vectors
pin per platform. Without a
name: `-1 Usage: DUMP <filename> [-h none|xsd|dtd]`. The reference does not
apply `-B` to `DUMP` (`pB-dump-007`); Rondi does (RC-31).
*Rondi policy*: the file is copied and unlocked before the reply starts, so
a client that stops reading does not hold up updates to the file. The copy is
in memory up to 16 MiB; above that it is an unnamed file in the temporary
directory (`TMPDIR`, else `/tmp`), and the request fails if none can be made.
At most 16 `DUMP` requests run at once and 64 more wait; further ones are
answered `-1 Too many DUMP requests are waiting.` Other commands do not wait.
While all 16 are taken, a client whose connection takes more than 60 seconds
to accept 64 KiB of the reply is disconnected.

## 12. LIST

**RC-100** (documentation, black-box; must). `LIST [RECURSIVE] <path>`
requires *path* to start with `/` and names a path below the base
directory. It answers `<n> RRDs` followed by one name per line. For a
directory, the entries are its subdirectories and its regular files whose
names end in `.rrd` (whatever their content), not recursing; entries that
are symbolic links are not listed. With `RECURSIVE` (upper case only) the
reply lists the `.rrd` regular files of the whole subtree as paths relative
to *path*; directories are not listed themselves, symbolic links to files
are skipped and symbolic links to directories are descended into
(`lnk/d.rrd`). A *path* that is itself a symbolic link to a directory is
listed. For a path naming a regular file whose name ends in `.rrd` the
reply is `1 RRDs` and the file's name; any other file gives the `Not a
directory` error below. Errors: a missing or relative path, or lower-case
`recursive`, gives `-1 Usage: LIST [RECURSIVE] /[<path>]`; a missing entry
gives `-1 List <path>: No such file or directory`; a path through a file
gives `-1 List <path>: Not a directory`; a path escaping the base (`/../`)
gives `-1 Cannot read: <path>` with `-B` and `-1 List <path>: Permission
denied` without it. A directory whose name ends in `.rrd` gives
`-1 List <path>: ` and the `strerror` text of ENXIO (`Device not
configured` on macOS). *path* in these replies is the base directory joined
with the requested path. Order of entries is not specified (see
Normalization).

*Rondi policy (intentional difference)*: under `-B` Rondi follows no
symbolic link inside the listed tree with `RECURSIVE` (`list-003`), and a
listed path whose links lead out of the base directory lists nothing
(`0 RRDs`).

**RC-101** (black-box; must). Special files (FIFOs, Unix sockets and
devices) are listed like `.rrd` regular files but whatever their name:
`LIST /` gives `fifo`, `fifo.rrd`, `sock` and `sock.rrd` next to the
directories and `.rrd` files, and `LIST RECURSIVE /` gives them at every
level (`sub/s2`, `lnk/f2.rrd`) while still leaving out directories.
Symbolic links to special files are not listed, with or without
`RECURSIVE`. A listed path ending in `.rrd` (without a final `/`) that
names a special file gives `-1 List <path>: ` and the ENXIO text, as a
directory does; one without `.rrd` gives `Not a directory`. A listed path
that is a symbolic link is judged by what it points to: ending in `.rrd`,
a link to nothing gives `No such file or directory`, a link to a regular
file lists nothing (`0 RRDs`) and a link to anything else gives ENXIO;
without `.rrd`, a link to a directory lists that directory, a link to
nothing gives `No such file or directory` and a link to anything else
gives `Not a directory`. `-B` changes none of this. (`list-056` to
`list-061`.)

*Rondi policy (intentional difference)*: under `-B` a listed path that is
a symbolic link is followed only when it leads to a directory below the
base directory; any other link lists nothing (`0 RRDs`), so Rondi never
reports what lies behind a link it would not follow (`list-059`,
`list-061`).

## 13. SUSPEND and RESUME

**RC-110** (documentation, black-box; must). `SUSPEND <file>` stops writes
of an entry: `0 <path> suspended`. `RESUME <file>`: `0 <path> resumed`.
Without a name both give their usage reply and then close the connection
(`-1 Usage: SUSPEND <filename>`). A name without a cache entry gives
`-1 <path> - No such file or directory` and also closes the connection.
Suspending an already suspended entry answers `0 <path> already
suspended`; resuming one that is not suspended answers `0 <path> not
suspended`. (`suspend-001` to `suspend-004`, `suspend-012`,
`suspend-013`.)

**RC-111** (documentation, black-box; must). `SUSPENDALL` answers
`0 <n> rrds suspend` and `RESUMEALL` `0 <n> rrds resumed`, where *n* counts
the entries whose state changed. Further fields are ignored.

**RC-112** (documentation, black-box; must). A suspended entry keeps its
values: `FLUSH` answers success without writing, `FLUSHALL` skips it, and
`PENDING` still lists the values. `RESUME` makes it writable again. A
failing `SUSPEND` inside `BATCH` closes the connection without the batch
summary (`batch-018`, `batch-025`, `suspend-014`).

## 14. BATCH

**RC-120** (documentation, black-box; must). `BATCH` (further fields
ignored) answers `0 Go ahead.  End with dot '.' on its own line.` (two
spaces after `ahead.`). Each following line is a command executed as usual
but without its success reply; error replies are collected. The line whose
command word is `.` (trailing fields ignored, so `. ` also ends the batch)
ends the batch, and the daemon answers `<n> errors` followed by one line
`<k> <message>` per error, where *k* is the line number within the batch
starting at 1 and *message* is the error text without its `-1 `.

**RC-121** (documentation, black-box; must). Inside `BATCH` only `UPDATE`,
`CREATE`, `FLUSH`, `FORGET`, `SUSPEND`, `RESUME`, `SUSPENDALL`,
`RESUMEALL` and `QUIT` are executed (`QUIT` closes the connection, RC-14).
Every other recognized command, including `BATCH`, `HELP`, `PING`, `STATS`,
`QUEUE`, `PENDING`, `FLUSHALL`, `FETCH`, `INFO`, `LAST`, `FIRST`, `LIST`,
`TUNE`, `DUMP` and `WROTE`, is an error `Can't use '<word>' here.` Empty
lines and unknown words are errors as on a normal connection. A `.`
outside `BATCH` is `-1 Can't use '.' here.`. A connection that ends inside
`BATCH` gets no summary.

**RC-122** (black-box; must). The count in `<n> errors` is the number of
lines that follow it. A multi-line error message such as `CREATE`'s
missing-directory reply contributes all its lines: the first is prefixed
with the batch line number and the following ones are sent as they are, and
each counts (`batch-024`: one failing `CREATE` and one unknown command give
`3 errors`). Successive batches on one connection are numbered
independently.

*Rondi policy (intentional difference)*: Rondi drops a `BATCH` whose
collected error text exceeds 16 MiB (RD-007).

## 15. Permissions (-P)

**RC-130** (documentation, black-box; must). `-P <list>` restricts the
listeners that follow it to the listed commands. The list is split on
commas and spaces; empty items are ignored; names are case insensitive. A
later `-P` replaces an earlier one. `HELP` and `QUIT` are always allowed;
allowing `BATCH` also allows `.`. A recognized command that is not allowed
gives `-1 Permission denied.` (with the period). An unknown command word is
still `-1 Unknown command: <word>`, and `WROTE` is still `Can't use 'WROTE'
here.` even when listed. Inside `BATCH`, each line is checked the same way
and a denied line is a batch error `Permission denied.`; when `BATCH`
itself is denied, the lines after it are processed as ordinary requests.
(`perm-*`.)

## Platform notes

- On Linux x86_64 an unknown value that the reference computes is the
  negative quiet NaN (`-nan` in `FETCH`, `00 00 00 00 00 00 f8 ff` in
  `FETCHBIN`); macOS and Linux aarch64 use the positive one (`nan`). A NaN
  read from the file keeps its stored sign: the fixtures were written on
  macOS, so on x86_64 a row stored in the file prints `nan` next to
  computed rows that print `-nan` (`fetch-002`). These are recorded per
  platform as `expect_platform`.
  *Rondi difference (known defect)*: on x86_64 Rondi prints and sends every
  unknown value with the negative sign, so the cases that read stored
  unknown rows carry a `defect` divergence for `linux-x86_64` only.
- The x86_64 results were recorded under emulation (the
  `rondi-restore-oracle:amd64` image on an arm64 host); CI replays them on
  native x86_64.
- `strerror` texts differ between macOS and glibc (`Device not configured`
  for ENXIO on macOS is `No such device or address` on glibc; errno 0 is
  `Undefined error: 0` on macOS and `Success` on glibc), and mapping a
  directory fails with EINVAL or ENODEV depending on the file system (masked, see Normalization); vectors that
  show them are recorded per platform.

## Rondi divergences

The cases below carry a `rondi` entry in the vector table: the frozen
`expect` stays the reference result and `rondi.expect` is what Rondi must
produce. `policy` entries are intentional hardening differences that a
reimplementation keeps; `defect` entries are known gaps that a later change
may close (the test fails once Rondi matches, so the entry is then
removed).

`scripts/rrdcached-spec-vectors.py --record-rondi` assigns each case to the
first matching entry of `DIVERGENCE_RULES` and fails on a divergence no
entry explains; the note of each entry is stored with the case. At the time
of writing (108 cases):

| Class | Cases | Rule | Difference |
|---|---|---|---|
| policy | 33 `pB-*` cases naming `link.rrd`, `lnk/d.rrd`, `escape.rrd` | RC-31 | symbolic links below `-b` refused under `-B` |
| policy | `pB-dump-007`, `pB-dump-008`, `pB-dump-014` | RC-31, RC-95 | `-B` applies to `DUMP` |
| policy | `p-create-003`, `pB-create-003` | RC-31 | `CREATE` does not replace a directory, link or special file |
| policy | `p-create-019`, `pB-create-019` | RC-31 | `CREATE` with an empty name refused |
| policy | `frame-022` | RC-49 | `UPDATE` longer than 4095 bytes refused |
| policy | `frame-029` | RC-18 | replies longer than 4095 bytes sent whole (reference undefined) |
| policy | `frame-030` | RC-12a | trailing backslash answered deterministically (reference undefined) |
| policy | `tune-036` | RC-91 | `TUNE` with too large an argument count answered (reference hangs) |
| policy | `fetch-009` | RC-71a | `FETCH` with start a step after end answered with the reader error (reference undefined) |
| policy | `list-003` | RC-100 | no symbolic links followed by `LIST RECURSIVE` under `-B` |
| policy | `list-059`, `list-061` | RC-100, RC-101 | under `-B` a listed `.rrd` link, and any other link to anything but a directory below the base, lists nothing |
| policy | 17 `opt-*` cases, `opt-037` | RCD-3, RCD-5 | Unix sockets 0600 without `-m`/`-s`; new `-b` directories 0750 |
| policy | `pid-005` | RCD-11 | a live socket is refused, not replaced |
| policy | 29 `signal-*` and `journal-*` cases | RCD-30 | journal files 0600 |
| policy | `createsrc-021` to `createsrc-027` | RC-80, RC-31 | under `-B`, `-r` and `-t` names confined like the new file |
| defect | `update-015`, `fetch-002`, `fetch-005`, `fetch-006`, `fetch-008` (x86_64 only) | RC-70 | stored NaN sign not kept |

Some entries also carry per-platform variants of Rondi's result
(`rondi.expect_platform`): on Linux x86_64 the NaN signs differ from
macOS.

Rondi policies that no vector shows, because the reference cannot be
driven into them on the fixture tree:

- `UPDATE`, `FLUSH` and the write threads write only through a regular
  file with one link, and a daemon running as root only through a file
  owned by root; anything else is refused (`TUNE`: `-1 Got error opening
  ...`) or, for queued values, dropped and logged.
- Under `-B` a `..` component is refused like `../` (`sub/..`), and
  journal replay applies `-B` to the names it reads: a record outside the
  base directory counts in `UpdatesReceived` and queues nothing.
- Memory for file names and pending values is bounded (an estimated 256 MiB
  by default). Near the bound files are written early, and at the bound an
  `UPDATE` first writes waiting files; when none can be written it is
  refused with `-1 Pending updates exceed the daemon's memory limit; retry
  later` before it is journaled (rrdcached-daemon.md RCD-60).
- `CREATE` never replaces `.rondi.lock` or `rondi.journal` (Rondi's store
  files) and refuses a name ending in `/` that names a directory with
  `-1 RRD Error: I/O error: Is a directory (os error 21)`.
- `FETCH` and `FETCHBIN` answer at most 10 million rows
  (`-1 rrd_fetch_r failed: RRD fetch output exceeds the 10000000 row
  safety limit`, RD-017) and send them as they are formatted. The reply
  holds only the archive rows the window covers, but one request for a
  far-off window would keep a connection busy sending unknown rows, so
  the daemon keeps this bound where `rrdtool fetch`, `graph` and `xport`
  have none. `LIST` descends at
  most 64 directories, never into one it is already listing, and stops
  with `E2BIG` (`Argument list too long`) past 1,048,576 names.
- Journal `wrote` and `forget` lines write the name as a request field
  (a space or backslash is escaped), so a name holding a space replays as
  itself; for other names the line is the reference's. Values that arrive
  while an entry is being written are journaled again after its `wrote`
  line, so a replay does not drop them.
- Journal replay reads each file in pieces and skips a line longer than
  8192 bytes and a file that is a symbolic link.
- `TUNE` structure changes: a `DS:` word that fails to parse leaves the
  file unchanged, Holt-Winters archives and results past 64 MiB are
  refused as errors, and the replacement keeps no set-user-ID,
  set-group-ID or sticky bit (RC-92). The `tune --daemon` client counts
  only the words it sends (RC-93).

## Rules settled by black-box runs during the rewrite

The reimplementation of the request handlers found the behaviors below,
which the rules above did not state. Each was observed on
`/opt/homebrew/bin/rrdcached` 1.11.0 with
`scripts/rrdcached-spec-vectors.py`'s fixture tree and step runner, and is
pinned by the vector or test named.

- **RC-12a, Rondi's answer.** A field whose backslash is the line's last
  byte is dropped. A command word dropped this way closes the connection
  without a reply; a dropped argument is missing, so `LAST a.rrd\` is the
  usage reply and `HELP PING\` the overview (`frame-030`).
- **RC-41, RC-48.** A request without a file name is only a usage error and
  counts nowhere; once the name is present the request counts in
  `UpdatesReceived`, also when `-B` refuses it. `UPDATE <file>` without
  values creates the entry and journals the line before answering
  `-1 No values updated.`. Leading white space before a timestamp is
  skipped; `inf`, `nan` and hexadecimal forms are refused; the number
  converts as `rrdtool update` converts decimals, so `1000000300.123456789`
  and `1000000300.1234567891` are different times while
  `1000000300.1234567891` and `1000000300.1234567892` are the same.
- **RC-50.** `FLUSH` counts in `FlushesReceived` once its name is present,
  inside `BATCH` too. `FETCH`, `FETCHBIN` and `DUMP` write the entry first
  without counting.
- **RC-61.** `LAST` uses the latest time the cache accepted for the file
  when it has an entry, else the file's last update, rounded down to a
  multiple of the file's step (`info-004`).
- **RC-80.** Options are read anywhere among the words, also after a
  definition (`DS:a -b 100 RRA:b` gives the 1980 error), and definitions
  may come in any order; a trailing space or a lone `-` is a usage error.
  Options are read before the start time is checked. A name ending in `/`
  gives `-1 RRD Error: Cannot create temporary file` for a missing or
  regular file.
- **RC-90.** The file is opened read-write before the options are read, so
  its errors come first. Each option reads `name:value` before looking the
  name up; a name has 1 to 19 bytes. `-i` and `-a` take `U` alone or a
  finite number with trailing text ignored. `-r` takes the leading run of
  letters, digits, `_` and `-` of the new name, cut at 19 bytes. `-D` is
  ignored and `-t` with a value of zero or less leaves the step alone. On
  a file without Holt-Winters archives, `-x`, `-y`, `-z` and `-v` check
  that the value parses (`Unable to parse Holt-Winters parameter`) and lies
  strictly between 0 and 1 (`Holt-Winters parameter must be between 0 and
  1`), `-s` and `-S` check only that it parses, and all six then give
  `Holt-Winters RRA does not exist in this RRD`; `-f` and `-w` need a value
  from 1 to 28 (`Parameter must be between 1 and 28`) and `-p`, `-n`, `-f`
  and `-w` give `Failures RRA does not exist in this RRD`; `-b <name>`
  checks the name and succeeds. (defect-or-undefined) After a failed
  request on the same connection the reference answers `-b` with that
  failure's text again; Rondi answers `0 Success`. Long options must be spelled out
  (`--heart` is `invalid option -- 'heart'`).
- **RC-100.** With `RECURSIVE` the path need not start with `/`, and is
  joined to the base with one `/` (`LIST RECURSIVE sub`). A path holding
  `..` anywhere is refused with `-1 List <path>: Permission denied`; under
  `-B` one holding `../` gives `Cannot read:` first. A path ending in
  `.rrd` that names a symbolic link to a regular file answers `0 RRDs`
  (other links: RC-101). Names starting with
  `.` are listed like any other.
- **RC-112, shutdown.** A suspended entry is not written at shutdown, by
  SIGTERM or SIGUSR1 (see rrdcached-daemon.md RCD-20).

Verification of these rules is in `rrdcached_protocol_parity.rs`
(`settled_rules_match_upstream`), the vectors, and the unit tests of
`crates/rondi-server/src/rrdcached/`.

## Rules by provenance

- From reference-source inspection: none.
- From the manual, confirmed by black-box runs: the reply status line
  (RC-4), the command set and their purpose, `BATCH` framing, the `-P`
  always-allowed commands, `FLUSH` waiting for the write, `FLUSHALL`
  returning at once, `STATS` names, `-B` confinement and `-R`. Conflicts:
  `FIRST` requires the index (RC-62), `-R` works without `-B` (RC-82).
- Everything else is black-box: field splitting, escapes, CR and NUL
  handling, line limit, every error text, the cache key, `LAST` rounding,
  the timestamp grammar, `CREATE` option handling and the write of its
  inputs' entries (RC-83), `TUNE`'s argument count,
  structure words and the `tune --daemon` request (RC-92, RC-93),
  `LIST` output, `SUSPEND` closing the connection, batch error numbering
  and the `-P` list syntax.
