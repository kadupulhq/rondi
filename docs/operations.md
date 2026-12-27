# Operating Rondi

This guide covers running Rondi's `rrdtool` and `rrdcached` in place of RRDtool's. The manual pages [rondi-rrdtool(1)](../man/rondi-rrdtool.1), [rondi-rrdcached(1)](../man/rondi-rrdcached.1) and [rondi(1)](../man/rondi.1) describe every option. For the native `.rondi` server see [api.md](api.md).

## Before you switch

1. Check that nothing you need is in [COMPATIBILITY_DEFECTS.md](COMPATIBILITY_DEFECTS.md). The usual blockers are an application that loads `librrd` (PHP `rrd`, Perl `RRDs`, Python `rrdtool`), `rrdcgi`, and Cacti's RRDProxy. Rondi replaces none of these.
2. Check the host: 64-bit little-endian, and for the published binaries glibc 2.34 or later, or macOS.
3. Install a DejaVu font package if you draw graphs. Without fonts, text uses a built-in bitmap face.
4. Run your own graphs and scripts with both programs on copies of your files, and compare the results.

Rondi uses the same `.rrd` files as RRDtool. No conversion is needed in either direction, and files Rondi has written can be read by RRDtool 1.11.0.

## Switching an application

The Linux packages install next to the distribution's `rrdtool`. Point the application at Rondi:

- RRDtool path: `/usr/lib/rondi/bin/rrdtool`
- `rrdcached` address: `unix:/run/rondi/rrdcached.sock`

To go back, restore the old path. If you also used Rondi's `rrdcached`, first [stop it so that everything is written](#stopping).

## Running rrdcached

`rondi-rrdcached.service` serves `/var/lib/rondi` with a journal in `/var/lib/rondi-journal`. It is installed disabled. Clients must belong to the group `rondi`:

```sh
sudo usermod --append --groups rondi www-data
sudo systemctl enable --now rondi-rrdcached
```

Restart the client's own service afterwards, because a running process does not get a new group.

For files elsewhere, override the unit with `sudo systemctl edit rondi-rrdcached`. This example serves Cacti's directory as Cacti's account:

```ini
[Service]
User=www-data
Group=www-data
ExecStart=
ExecStart=/usr/lib/rondi/bin/rrdcached -g -V LOG_NOTICE -B -b /var/lib/cacti/rra -j /var/lib/rondi-journal -m 0660 -s www-data -l unix:/run/rondi/rrdcached.sock
ReadWritePaths=/var/lib/cacti/rra
```

The directory given to `-b` must be a real path without symbolic links. The unit blocks network access; to listen on TCP, also set `PrivateNetwork=false` and `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6`.

### Choosing -w, -z and -f

| Option | Default | Effect of a larger value |
| --- | --- | --- |
| `-w` | 300 | Fewer, larger writes; more updates in memory |
| `-z` | 0 | Spreads writes over time; keep it at or below `-w` |
| `-f` | 3600 | Journal files are kept longer; use at least twice `-w` |

File names and updates waiting in memory are limited to an estimated 256 MiB. From half of that on, about two million waiting updates, the daemon writes files early instead of waiting for `-w`, so a longer `-w` stops helping. Estimate the number of waiting updates as files × `-w` ÷ polling interval. At the limit each `UPDATE` waits while the daemon writes files, so clients slow down to the speed of the disk. If nothing can be written, because file names (about a million) or suspended files fill the memory, `UPDATE` is refused with `Pending updates exceed the daemon's memory limit; retry later`. RRDtool's daemon has no limit.

Updates that are still waiting when their journal file is removed, after two `-f` intervals, are first copied to a journal file of their own.

## What a crash can lose

| Setup | Daemon killed or machine lost |
| --- | --- |
| `rrdtool` without a daemon | Updates the operating system had not yet written |
| `rrdcached` with `-j` | The latest updates, which were still in the journal's buffer |
| `rrdcached` without `-j` | Every update not yet written, up to `-w` plus `-f` seconds |

This matches RRDtool: neither syncs the journal or `.rrd` files to disk on every update. The native `rondi server` does, before it acknowledges an update.

After a crash, start the daemon again. It replays the journal before it answers requests, which can take several seconds when many updates were waiting. `scripts/soak-rrdcached.py` tests this by killing the daemon under load.

## Stopping

| Command | Waiting updates |
| --- | --- |
| `systemctl stop rondi-rrdcached` (SIGTERM) | Stay in the journal for the next start |
| `systemctl kill --signal=SIGUSR1 rondi-rrdcached` | All written; the journal is removed |

Use `SIGUSR1` before you go back to RRDtool, move files or remove the package, and wait until `systemctl is-active rondi-rrdcached` prints `inactive`.

**Send `RESUMEALL` first if a client uses `SUSPEND`.** `SIGUSR1` does not write the updates of suspended files, and removes the journal that holds them, so they are lost. RRDtool's daemon does the same.

## Backup and restore

1. Stop the daemon with `SIGUSR1`, as above. To keep it running, send `FLUSHALL` and wait until `QueueLength` in `STATS` is 0; the last few files may still be being written then.
2. Copy the `.rrd` files, preferably from a filesystem snapshot. A file copied while it is being updated can be inconsistent.

To move files to a machine with another architecture, use `rrdtool dump` there and `rrdtool restore` on the new one. To restore, stop the daemon with `SIGUSR1`, put the files in place, and start it.

## Upgrading

Read the [changelog](../CHANGELOG.md), then install the new package. It restarts the daemon if it is running, and waiting updates survive in the journal. To roll back, install the previous package. Verify downloads with `gh attestation verify <file> --owner kadupulhq`.

## Monitoring

`PING` answers `0 PONG`. `STATS` returns counters:

```sh
printf 'STATS\nQUIT\n' | socat - UNIX:/run/rondi/rrdcached.sock
```

| Watch | Meaning |
| --- | --- |
| `QueueLength` keeps growing | The disk is not keeping up. Raise `-w`, add `-z`, or raise `-t`. |
| `DataSetsWritten` ÷ `UpdatesWritten` | Updates combined into each write. Close to 1 means the cache is not helping. |
| `UpdatesReceived` stops growing | Clients are not reaching the daemon. |
| `cannot write <file>` in the log | A file could not be updated, and its waiting values were dropped. |
| `older journal files ... are kept` in the log | Writing takes longer than `-f`, or copying waiting updates to a new journal file failed, so journal files add up. If the log also says a copy failed, fix that error. Otherwise raise `-f`, or `-t` if the disk has capacity left. |
| `cannot write the journal` or `cannot start a journal file` in the log | A crash now loses more, usually because the disk is full. |

The packaged service logs to the systemd journal (`journalctl -u rondi-rrdcached`). Failed writes are logged at `LOG_NOTICE`, as in RRDtool, and the default level hides them, so give `-V LOG_NOTICE` when you start the daemon yourself. A file given to `-o` is not reopened; rotate it with logrotate's `copytruncate`.

### DUMP and temporary space

`DUMP` copies the file before it answers, so that a slow client does not hold up updates. A file above 16 MiB is copied to `TMPDIR`, else `/tmp`, and at most 16 copies exist at once. If your files are large, or `/tmp` is in memory, point `TMPDIR` at a disk with room for them; if a copy does not fit, that `DUMP` fails.

At most 16 `DUMP` requests run and 64 wait. `Too many DUMP requests are waiting.` means that clients are not reading their replies, or that too many dump at once.

## Security

- Use a Unix socket. `rrdcached` on TCP has no authentication or encryption; if you need it, bind a private address, restrict it with a firewall, and allow only the needed commands with `-P`.
- Give `-B` and `-b` together, so that clients can reach only that directory. `-B` alone only prints a warning, and the daemon then runs without the restriction. Rondi refuses to run as root without them.
- Keep the journal outside the base directory and private to the daemon's account. Its content is trusted at startup.
- Run the daemon as its own account, or as the application's.

Report vulnerabilities as [SECURITY.md](../SECURITY.md) describes.
