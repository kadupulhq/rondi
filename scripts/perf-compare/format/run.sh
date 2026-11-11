#!/usr/bin/env bash
# Compare file formats on one workload: RRDtool's library on .rrd, Rondi on
# .rrd, and Rondi's native .rondi, each without and with a sync per update.
# Runs inside the image built from ../Dockerfile, with the repository at /src.
#
# usage: run.sh RESULTS.jsonl REPS UPDATES FETCHES
set -euo pipefail
out=$1 reps=$2 updates=$3 fetches=$4
here=$(cd "$(dirname "$0")" && pwd)
work=${WORK:-/data}
cc -O2 -o /tmp/rrd_bench "$here/rrd_bench.c" -I/usr/local/include -L/usr/local/lib -lrrd
(cd /src && cargo bench -q --locked -p rondi --bench format_compare --no-run 2>/dev/null)
rondi=$(ls -t "${CARGO_TARGET_DIR:-/src/target}"/release/deps/format_compare-* | grep -v '\.d$' | head -1)

fresh() { rm -rf "$work/case"; mkdir -p "$work/case"; }
rrd_template() {
	rrdtool create "$work/case/bench.rrd" --start 1700000000 --step 1 \
		DS:v:GAUGE:2:U:U RRA:AVERAGE:0.5:1:120
}
run_case() {
	fresh
	case $1 in
	c-nosync) /tmp/rrd_bench "$work/case/bench.rrd" "$updates" "$fetches" nosync ;;
	c-sync) /tmp/rrd_bench "$work/case/bench.rrd" "$updates" "$fetches" sync ;;
	rrd-nosync) rrd_template; "$rondi" "$work/case" rrd "$updates" "$fetches" nosync ;;
	rrd-sync) rrd_template; "$rondi" "$work/case" rrd "$updates" "$fetches" sync ;;
	rondi-nosync) eatmydata "$rondi" "$work/case" rondi "$updates" "$fetches" nosync ;;
	rondi-sync) "$rondi" "$work/case" rondi "$updates" "$fetches" sync ;;
	esac
}

# Both .rrd implementations must store the same values before timing them.
fresh
/tmp/rrd_bench "$work/case/bench.rrd" 500 0 nosync >/dev/null
rrdtool fetch "$work/case/bench.rrd" AVERAGE -s 1700000380 -e 1700000500 >/tmp/c.txt
fresh; rrd_template
"$rondi" "$work/case" rrd 500 0 nosync >/dev/null
rrdtool fetch "$work/case/bench.rrd" AVERAGE -s 1700000380 -e 1700000500 >/tmp/r.txt
cmp /tmp/c.txt /tmp/r.txt
echo "fetch output identical after 500 updates" >&2

cases=(c-nosync rrd-nosync rondi-nosync c-sync rrd-sync rondi-sync)
: >"$out"
for rep in $(seq 1 "$reps"); do
	# Rotate the order so no case always runs first or last.
	for offset in "${!cases[@]}"; do
		name=${cases[$(((offset + rep) % ${#cases[@]}))]}
		run_case "$name" | sed "s/^{/{\"case\":\"$name\",\"rep\":$rep,/" >>"$out"
	done
done
