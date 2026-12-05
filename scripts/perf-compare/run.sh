#!/bin/bash
# Run the frozen comparison suite. Each repetition runs every
# implementation once per case, rotating their order; write cases start
# from fresh copies of the template databases, restored outside the
# timed region.
#
# usage: run.sh FIXTURES RESULTS.jsonl REPS NAME=BIN [NAME=BIN ...]
set -euo pipefail
FX=$1 OUT=$2 REPS=$3; shift 3
IMPLS=("$@")
HERE=$(cd "$(dirname "$0")" && pwd)
N_FILES=$(ls "$FX"/ro/n*.rrd | wc -l); W_FILES=$(ls "$FX"/ro/w*.rrd | wc -l)

# case:mode:fixture   fixture = ro (shared, read-only) | narrow | wide
CASES=${CASES:-"w1-single-db:throughput:narrow w1-single-db:latency:narrow
w2-many-db-narrow:throughput:narrow w2-many-db-narrow:latency:narrow
w3-many-db-wide:throughput:wide
w-batch-10:throughput:narrow w-batch-100:throughput:narrow w-batch-1000:throughput:narrow
r1-fetch-short:throughput:ro r1-fetch-short:latency:ro r2-fetch-long:throughput:ro
r3-fetch-wide:throughput:ro x1-xport:throughput:ro
m1-mixed:throughput:narrow m1-mixed:latency:narrow"}

reset() { # fixture dir
	rm -rf "$FX/work/$2"; mkdir -p "$FX/work/$2"
	case $1 in
	narrow) for i in $(seq 1 $N_FILES); do cp "$FX/tpl/narrow.rrd" "$FX/work/$2/n$i.rrd"; done ;;
	wide) for i in $(seq 1 $W_FILES); do cp "$FX/tpl/wide.rrd" "$FX/work/$2/w$i.rrd"; done ;;
	esac
	sync
}

for rep in $(seq 1 "$REPS"); do
	for spec in $CASES; do
		IFS=: read -r name mode fixture <<< "$spec"
		n=${#IMPLS[@]}
		for k in $(seq 0 $((n - 1))); do
			impl=${IMPLS[$(((k + rep) % n))]}
			label=${impl%%=*} bin=${impl#*=}
			if [ "$fixture" = ro ]; then dir="$FX/ro"; else reset "$fixture" "$label"; dir="$FX/work/$label"; fi
			res=$(python3 "$HERE/driver.py" "$bin" "$FX/workloads/$name.cmd" "$dir" "$mode")
			echo "{\"case\":\"$name\",\"mode\":\"$mode\",\"impl\":\"$label\",\"rep\":$rep,\"result\":$res}" >> "$OUT"
			# hash of the resulting databases, to compare final state
			if [ "$fixture" != ro ]; then
				h=$(cd "$dir" && cat $(ls | sort -V) | sha256sum | cut -c1-16)
				echo "{\"case\":\"$name\",\"mode\":\"$mode\",\"impl\":\"$label\",\"rep\":$rep,\"files_sha256\":\"$h\"}" >> "$OUT"
			fi
		done
	done
done
