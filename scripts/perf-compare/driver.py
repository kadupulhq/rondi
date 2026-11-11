#!/usr/bin/env python3
"""Run one workload through an RRDtool-compatible `-` (pipe mode) process.

Throughput mode writes the whole command stream from a separate thread
and reads responses as they come, as a poller pipelines commands.
Latency mode sends one command, waits for its OK/ERROR line, then sends
the next, and records each request's latency. Both modes count failed
commands, read the child's /proc/<pid>/io counters before it exits, and
take CPU time and peak RSS from wait4(). The SHA-256 of the output, with
the per-command timing fields of OK lines removed, shows whether two
implementations produced the same results.

usage: driver.py BIN WORKLOAD.cmd WORKDIR {throughput,latency}
Prints one JSON object.
"""
import hashlib
import json
import os
import re
import subprocess
import sys
import threading
import time

OK_TIMES = re.compile(rb"^OK u:[0-9.]+ s:[0-9.]+ r:[0-9.]+$")


def read_io(pid):
    counters = {}
    with open(f"/proc/{pid}/io") as io:
        for line in io:
            key, value = line.split(":")
            counters[key] = int(value)
    return counters


def main():
    binary, workload, workdir, mode = sys.argv[1:5]
    with open(workload, "rb") as f:
        commands = f.read().replace(b"@", workdir.encode()).splitlines(keepends=True)
    child = subprocess.Popen([binary, "-"], stdin=subprocess.PIPE,
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    out = child.stdout
    digest = hashlib.sha256()
    errors = 0
    latencies = []

    def read_response():
        nonlocal errors
        while True:
            line = out.readline()
            if not line:
                raise SystemExit("child exited early")
            if line.startswith(b"OK "):
                digest.update(b"OK\n" if OK_TIMES.match(line.rstrip()) else line)
                return
            digest.update(line)
            if line.startswith(b"ERROR"):
                errors += 1
                return

    started = time.perf_counter_ns()
    if mode == "throughput":
        def feed():
            child.stdin.write(b"".join(commands))
            child.stdin.flush()
        writer = threading.Thread(target=feed)
        writer.start()
        for _ in commands:
            read_response()
        writer.join()
    else:
        for command in commands:
            sent = time.perf_counter_ns()
            child.stdin.write(command)
            child.stdin.flush()
            read_response()
            latencies.append(time.perf_counter_ns() - sent)
    elapsed = time.perf_counter_ns() - started
    io = read_io(child.pid)
    child.stdin.close()
    _, status, usage = os.wait4(child.pid, 0)
    result = {
        "commands": len(commands), "errors": errors, "exit": status,
        "elapsed_s": elapsed / 1e9, "ops_per_s": len(commands) / (elapsed / 1e9),
        "user_s": usage.ru_utime, "sys_s": usage.ru_stime,
        "max_rss_kib": usage.ru_maxrss,
        "read_bytes": io["rchar"], "write_bytes": io["wchar"],
        "read_syscalls": io["syscr"], "write_syscalls": io["syscw"],
        "output_sha256": digest.hexdigest(),
    }
    if latencies:
        latencies.sort()
        pick = lambda q: latencies[min(len(latencies) - 1, int(q * len(latencies)))] / 1e3
        result.update(p50_us=pick(0.50), p95_us=pick(0.95), p99_us=pick(0.99))
    print(json.dumps(result))


if __name__ == "__main__":
    main()
