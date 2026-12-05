#!/usr/bin/env python3
"""Summarize run.sh results.

For every case it prints each implementation's median elapsed time and
throughput, the median paired ratio against the reference implementation
(time_ref / time_impl per repetition, so above 1 means faster than the
reference) with a 95% bootstrap interval over repetitions, total errors,
and whether the output and resulting database bytes matched the
reference in every repetition.

usage: analyze.py RESULTS.jsonl [REF=C] [IMPL ...]
"""
import collections
import json
import random
import statistics
import sys


def bootstrap(values, rounds=4000):
    rng = random.Random(1)
    medians = sorted(statistics.median(rng.choices(values, k=len(values)))
                     for _ in range(rounds))
    return medians[int(0.025 * rounds)], medians[int(0.975 * rounds)]


def main():
    path = sys.argv[1]
    ref = sys.argv[2] if len(sys.argv) > 2 else "C"
    runs = collections.defaultdict(dict)   # (case, mode, rep) -> impl -> result
    files = collections.defaultdict(dict)
    with open(path) as handle:
        rows = [json.loads(line) for line in handle if line.startswith("{")]
    for row in rows:
        key = (row["case"], row["mode"], row["rep"])
        if "result" in row:
            runs[key][row["impl"]] = row["result"]
        else:
            files[key][row["impl"]] = row["files_sha256"]
    impls = sys.argv[3:] or sorted({i for r in runs.values() for i in r} - {ref})
    cases = sorted({(c, m) for c, m, _ in runs}, key=lambda k: list(runs).index(k + (1,)))
    for case, mode in cases:
        reps = sorted(r for c, m, r in runs if (c, m) == (case, mode))
        per = lambda impl, f: [f(runs[(case, mode, r)][impl]) for r in reps
                               if impl in runs[(case, mode, r)]]
        ref_t = statistics.median(per(ref, lambda x: x["elapsed_s"]))
        line = f"{case:18} {mode:10} {ref} {ref_t*1e3:9.1f} ms"
        for impl in impls:
            times = per(impl, lambda x: x["elapsed_s"])
            if not times:
                continue
            ratios = [runs[(case, mode, r)][ref]["elapsed_s"] / runs[(case, mode, r)][impl]["elapsed_s"]
                      for r in reps if impl in runs[(case, mode, r)]]
            lo, hi = bootstrap(ratios)
            errors = sum(per(impl, lambda x: x["errors"]))
            same_out = all(runs[(case, mode, r)][impl]["output_sha256"] == runs[(case, mode, r)][ref]["output_sha256"]
                           for r in reps if impl in runs[(case, mode, r)])
            same_files = all(files[(case, mode, r)].get(impl) == files[(case, mode, r)].get(ref)
                             for r in reps if files[(case, mode, r)])
            extra = ""
            p99 = per(impl, lambda x: x.get("p99_us"))
            if p99 and p99[0] is not None:
                extra = (f" p50/p95/p99 {statistics.median(per(impl, lambda x: x['p50_us'])):.0f}/"
                         f"{statistics.median(per(impl, lambda x: x['p95_us'])):.0f}/{statistics.median(p99):.0f}us")
            line += (f" | {impl} {statistics.median(times)*1e3:9.1f} ms x{statistics.median(ratios):.2f}"
                     f" [{lo:.2f},{hi:.2f}] err={errors}"
                     f" out={'=' if same_out else 'DIFF'} files={'=' if same_files else 'DIFF'}{extra}")
        print(line)


if __name__ == "__main__":
    main()
