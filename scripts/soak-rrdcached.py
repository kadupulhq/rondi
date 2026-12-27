#!/usr/bin/env python3
"""Load an rrdcached, kill it repeatedly and check what is left on disk.

    scripts/soak-rrdcached.py --daemon PATH --rrdtool PATH [--seconds N]

Clients send batches of updates to many files while other requests read them.
At random moments the daemon gets SIGKILL or SIGTERM and is started again on
the same journal. After each stop every file is checked: the stored values
must be an unbroken run of the values sent, ending at the file's last update.
What a crash may lose is updates at the end, because the journal is buffered;
the script counts them and fails when a crash loses more than MAX_LOST. After
SIGTERM and SIGUSR1 nothing may be missing.

The daemon is any rrdcached, so the script can also run RRDtool's. That one
fails the check now and then: its journal drops a value that arrives while
its file is being written (docs/compatibility/rrdcached-daemon.md RCD-30).
Exits 1 when a check fails.
"""

import argparse
import math
import os
import random
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time

START = 1700000000
ROWS = 5000
# Most updates a file gets between two checks, so that the archive holds them all.
MAX_UNCHECKED = ROWS - 1000
# The journal's buffer of 4 KiB holds about 150 updates of this size. Updates that
# arrive while their file is being written also wait in memory.
MAX_LOST = 1000


def value(index, timestamp):
    return (index * 7 + timestamp) % 1000


class Client:
    def __init__(self, path):
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.settimeout(60)
        self.socket.connect(path)
        self.reader = self.socket.makefile("rb")

    def ask(self, request):
        self.socket.sendall(request.encode())
        return self.reply()

    def reply(self):
        head = self.reader.readline().decode()
        if not head.endswith("\n"):
            raise ConnectionError("connection closed")
        status = int(head.split()[0])
        lines = [self.reader.readline().decode() for _ in range(max(status, 0))]
        return status, head.strip(), lines


class Soak:
    def __init__(self, options, root):
        self.options = options
        self.base = os.path.join(root, "base")
        self.journal = os.path.join(root, "journal")
        self.socket = os.path.join(root, "s")
        self.log = open(os.path.join(root, "log"), "ab")
        os.mkdir(self.base)
        os.mkdir(self.journal)
        self.environment = dict(os.environ, LC_ALL="C", TZ="UTC")
        self.environment.pop("RRDCACHED_ADDRESS", None)
        # Last timestamp acknowledged for each file; one client owns a file.
        self.sent = [START] * options.files
        # Last timestamp compared with the file after a stop.
        self.checked = [START] * options.files
        self.stopping = threading.Event()
        self.failures = []
        self.updates = self.reads = self.lost = self.kills = self.stops = 0
        self.lock = threading.Lock()
        self.samples = []
        self.daemon = None

    def fail(self, message):
        with self.lock:
            self.failures.append(message)

    def rrdtool(self, *arguments):
        return subprocess.run(
            [self.options.rrdtool, *arguments],
            cwd=self.base, env=self.environment, capture_output=True, text=True, check=True,
        ).stdout

    def create(self):
        self.rrdtool("create", "0.rrd", "--start", str(START), "--step", "1",
                     "DS:x:GAUGE:1:U:U", f"RRA:AVERAGE:0.5:1:{ROWS}", "RRA:MAX:0.5:60:100")
        with open(os.path.join(self.base, "0.rrd"), "rb") as file:
            contents = file.read()
        for index in range(1, self.options.files):
            with open(os.path.join(self.base, f"{index}.rrd"), "wb") as file:
                file.write(contents)

    def start(self):
        began = time.monotonic()
        if os.path.exists(self.socket):
            os.unlink(self.socket)
        self.daemon = subprocess.Popen(
            [self.options.daemon, "-g", "-B", "-b", self.base, "-j", self.journal,
             "-l", f"unix:{self.socket}", "-p", self.socket + ".pid",
             "-w", str(self.options.write_after), "-z", "3", "-f", "15", "-V", "LOG_NOTICE"],
            env=self.environment, stdout=self.log, stderr=self.log,
        )
        while True:
            try:
                Client(self.socket).ask("PING\n")
                return time.monotonic() - began
            except OSError:
                if self.daemon.poll() is not None:
                    raise SystemExit(f"daemon exited with {self.daemon.returncode}")
                if time.monotonic() - began > 60:
                    raise SystemExit("daemon did not start")
                time.sleep(0.01)

    def client(self, number):
        rng = random.Random(self.options.seed * 1000 + number)
        mine = range(number, self.options.files, self.options.clients)
        try:
            client = Client(self.socket)
            while not self.stopping.is_set():
                chosen = [i for i in rng.sample(mine, min(len(mine), 100))
                          if self.sent[i] - self.checked[i] < MAX_UNCHECKED]
                if not chosen:
                    self.stopping.wait(0.05)
                    continue
                script = ["BATCH\n"]
                for index in chosen:
                    first = self.sent[index] + 1
                    values = " ".join(f"{t}:{value(index, t)}" for t in range(first, first + 3))
                    script.append(f"UPDATE {index}.rrd {values}\n")
                script.append(".\n")
                client.ask(script[0])
                status, head, lines = client.ask("".join(script[1:]))
                if status != 0:
                    self.fail(f"batch: {head} {lines[:2]}")
                    return
                for index in chosen:
                    self.sent[index] += 3
                with self.lock:
                    self.updates += 3 * len(chosen)
                self.read(client, rng.choice(mine), rng)
        except (OSError, ValueError, IndexError) as error:
            if not self.stopping.is_set():
                self.fail(f"client {number}: {error!r}")

    def read(self, client, index, rng):
        request = rng.choice(["FETCH", "FLUSH", "INFO", "PENDING", "STATS", "LAST"])
        if request == "STATS":
            text = "STATS\n"
        elif request == "FETCH":
            text = f"FETCH {index}.rrd AVERAGE {self.sent[index] - 20} {self.sent[index] - 1}\n"
        else:
            text = f"{request} {index}.rrd\n"
        status, head, lines = client.ask(text)
        with self.lock:
            self.reads += 1
        # PENDING of a file with nothing cached is an error in rrdcached.
        if status < 0 and request != "PENDING":
            self.fail(f"{text.strip()}: {head}")
        if request == "FETCH" and status > 0:
            for line in lines:
                stamp, _, number = line.partition(": ")
                if stamp.isdigit() and START + 1 < int(stamp) <= self.sent[index]:
                    if float(number) != value(index, int(stamp)):
                        self.fail(f"FETCH {index}.rrd {line.strip()}")

    def sample(self):
        # macOS and Linux ps both print the resident set in KiB.
        text = subprocess.run(["ps", "-o", "rss=", "-p", str(self.daemon.pid)],
                              capture_output=True, text=True).stdout.strip()
        if text:
            self.samples.append(int(text) / 1024)

    def check(self, label, exact):
        """Reads the files directly and compares them with what was sent."""
        lost = 0
        script = "".join(
            f"last {i}.rrd\nfetch {i}.rrd AVERAGE -s {self.checked[i]} -e {self.sent[i] + 300}\n"
            for i in range(self.options.files))
        output = subprocess.run([self.options.rrdtool, "-"], input=script, cwd=self.base,
                                env=self.environment, capture_output=True, text=True, check=True).stdout
        replies = output.split("OK u:")
        for index in range(self.options.files):
            last = int(replies[2 * index].split("\n")[-2])
            missing = self.sent[index] - last
            if missing < 0:
                # Accepted by the daemon, but it died before the client read the reply.
                self.sent[index] = last
            elif missing and exact:
                self.fail(f"{label}: {index}.rrd lacks {missing} updates")
            lost += max(missing, 0)
            compared = 0
            for line in replies[2 * index + 1].splitlines():
                stamp, _, number = line.partition(": ")
                # The first interval after the start has no earlier update.
                if stamp.isdigit() and self.checked[index] < int(stamp) <= last:
                    compared += 1
                    if int(stamp) == START + 1:
                        continue
                    number = float(number)
                    if math.isnan(number) or number != value(index, int(stamp)):
                        self.fail(f"{label}: {index}.rrd {line} is wrong")
                        break
            else:
                if compared != last - self.checked[index]:
                    self.fail(f"{label}: {index}.rrd has {compared} of {last - self.checked[index]} rows")
            self.sent[index] = self.checked[index] = last
        if lost > MAX_LOST:
            self.fail(f"{label}: {lost} acknowledged updates lost")
        return lost

    def stop(self, name):
        self.daemon.send_signal(getattr(signal, name))
        if self.daemon.wait(120) != 0:
            self.fail(f"{name} exit status {self.daemon.returncode}")

    def run(self):
        self.create()
        self.start()
        rng = random.Random(self.options.seed)
        deadline = time.monotonic() + self.options.seconds
        slowest = 0
        while time.monotonic() < deadline and not self.failures:
            self.stopping.clear()
            clients = [threading.Thread(target=self.client, args=(n,)) for n in range(self.options.clients)]
            for thread in clients:
                thread.start()
            until = min(deadline, time.monotonic() + rng.uniform(3, self.options.cycle))
            while time.monotonic() < until and not self.failures:
                self.sample()
                time.sleep(0.5)
            # Kinds alternate by chance, but both occur in any run of two cycles.
            crash = not self.options.no_kill and (self.kills == 0 or self.stops > 0 and rng.random() < 0.7)
            self.stopping.set()
            if crash:
                self.daemon.send_signal(signal.SIGKILL)
            else:
                for thread in clients:
                    thread.join()
                self.stop("SIGTERM")
            self.daemon.wait(120)
            for thread in clients:
                thread.join()
            # The journal now holds what the files lack; replay it, then stop
            # with SIGUSR1, which writes everything.
            slowest = max(slowest, self.start())
            self.stop("SIGUSR1")
            if crash:
                self.kills += 1
                self.lost += self.check("SIGKILL", False)
            else:
                self.stops += 1
                self.check("SIGTERM", True)
            self.start()
        self.stop("SIGTERM")
        if not self.stops:
            self.fail("no SIGTERM cycle ran, so nothing was checked exactly; raise --seconds")
        third = max(1, len(self.samples) // 3)
        print(f"{self.updates} updates and {self.reads} reads in {self.options.seconds} s, "
              f"{self.options.files} files, {self.options.clients} clients")
        print(f"{self.kills} SIGKILL ({self.lost} acknowledged updates lost), {self.stops} SIGTERM (none may be lost)")
        print(f"slowest start {slowest:.2f} s; RSS peak {max(self.samples):.0f} MiB, "
              f"mean of first third {sum(self.samples[:third]) / third:.0f}, "
              f"last third {sum(self.samples[-third:]) / third:.0f}")
        for failure in self.failures[:20]:
            print("FAIL", failure)
        with open(self.log.name, encoding="utf-8", errors="replace") as log:
            lines = [line.strip() for line in log if not line.startswith("caught ")]
        for line in lines[:10]:
            print("LOG", line)
        return 1 if self.failures else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--daemon", required=True, help="rrdcached executable")
    parser.add_argument("--rrdtool", required=True, help="rrdtool executable that creates and checks the files")
    parser.add_argument("--seconds", type=int, default=60)
    parser.add_argument("--files", type=int, default=2000)
    parser.add_argument("--clients", type=int, default=8)
    parser.add_argument("--cycle", type=float, default=15, help="longest time between stops")
    parser.add_argument("--write-after", type=int, default=5,
                        help="the daemon's -w; a long one, such as 3600, fills Rondi's memory limit")
    parser.add_argument("--no-kill", action="store_true", help="only stop with SIGTERM")
    parser.add_argument("--seed", type=int, default=1)
    options = parser.parse_args()
    options.daemon = os.path.abspath(options.daemon)
    options.rrdtool = os.path.abspath(options.rrdtool)
    with tempfile.TemporaryDirectory(dir="/tmp") as root:
        sys.exit(Soak(options, os.path.realpath(root)).run())


main()
