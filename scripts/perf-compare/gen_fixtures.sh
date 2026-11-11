#!/bin/bash
# Deterministic fixtures and workload command files for the RRDtool
# comparison. Every random stream uses a fixed awk seed, and the template
# databases are created and prefilled by the reference RRDtool so all
# implementations start from identical bytes.
#
# usage: gen_fixtures.sh OUT_DIR   (needs the reference `rrdtool` on PATH)
set -euo pipefail
OUT=${1:?output directory}; export OUT
RRDTOOL=${RRDTOOL:-rrdtool}
rm -rf "$OUT"; mkdir -p "$OUT/tpl" "$OUT/work"

N_FILES=200      # narrow databases for the many-database cases
W_FILES=10       # wide databases (16.6 MiB each)
START=1700000000

# Narrow: Cacti-style, two COUNTER sources, AVERAGE and MAX at 5 min,
# 30 min, 2 h and 1 day, 300 s step. 2.6 MiB of rows in total across 200.
"$RRDTOOL" create "$OUT/tpl/narrow.rrd" --start $START --step 300 \
	DS:in:COUNTER:600:0:U DS:out:COUNTER:600:0:U \
	RRA:AVERAGE:0.5:1:600 RRA:AVERAGE:0.5:6:700 RRA:AVERAGE:0.5:24:775 RRA:AVERAGE:0.5:288:797 \
	RRA:MAX:0.5:1:600 RRA:MAX:0.5:6:700 RRA:MAX:0.5:24:775 RRA:MAX:0.5:288:797

# Wide: 20 GAUGE sources at 60 s, a large 100,000-row base archive plus
# MIN/MAX/LAST/AVERAGE rollups (16.6 MiB per file).
ds=""; for i in $(seq -w 1 20); do ds="$ds DS:g$i:GAUGE:120:U:U"; done
"$RRDTOOL" create "$OUT/tpl/wide.rrd" --start $START --step 60 $ds \
	RRA:AVERAGE:0.5:1:100000 RRA:AVERAGE:0.5:5:20000 RRA:MAX:0.5:5:20000 \
	RRA:MIN:0.5:60:5000 RRA:LAST:0.5:1:1440

# stream SEED STEP COUNT FIRST_TIME NDS KIND
# One "time:v:v..." token per line. Times are irregular (jitter of up to
# a third of the step, and a gap past the heartbeat for 1% of readings),
# about 5% of values are U, counters increase.
stream() {
	awk -v seed=$1 -v step=$2 -v n=$3 -v t=$4 -v nds=$5 -v kind=$6 'BEGIN {
		srand(seed)
		for (d = 1; d <= nds; d++) c[d] = int(rand() * 1e9)
		for (i = 1; i <= n; i++) {
			t += step + int((rand() - 0.5) * 2 * step / 3)
			if (rand() < 0.01) t += 3 * step
			line = t
			for (d = 1; d <= nds; d++) {
				if (kind == "counter") { c[d] += int(rand() * 3e6); v = c[d] }
				else v = sprintf("%.6f", 50 + 40 * sin(i / 97 + d) + rand() * 5)
				if (rand() < 0.05) v = "U"
				line = line ":" v
			}
			print line
		}
		print t > "/dev/stderr"
	}'
}

# prefill FILE STREAM_FILE PER_COMMAND
prefill() {
	awk -v f="$1" -v k=$3 '{ buf = buf " " $0; if (++n % k == 0) { print "update " f buf; buf = "" } }
		END { if (buf != "") print "update " f buf }' "$2" | "$RRDTOOL" - > /dev/null
}

stream 11 300 105120 $START 2 counter > "$OUT/narrow.prefill" 2> "$OUT/narrow.last"
prefill "$OUT/tpl/narrow.rrd" "$OUT/narrow.prefill" 1000
stream 12 60 100000 $START 20 gauge > "$OUT/wide.prefill" 2> "$OUT/wide.last"
prefill "$OUT/tpl/wide.rrd" "$OUT/wide.prefill" 500
rm -f "$OUT"/*.prefill
# create starts every ring at a random row; give them one canonical layout.
python3 -I "$(dirname "$0")/normalize_rrd.py" "$OUT/tpl/narrow.rrd" "$OUT/tpl/wide.rrd"
NL=$("$RRDTOOL" last "$OUT/tpl/narrow.rrd"); WL=$("$RRDTOOL" last "$OUT/tpl/wide.rrd")

# Workload command files use the placeholder @ for the per-implementation
# working directory.
W="$OUT/workloads"; mkdir -p "$W"

# continuing streams after the prefilled data
stream 21 300 10000 $NL 2 counter > "$OUT/narrow.next" 2>/dev/null
# W1 single database, one value per command
awk '{ print "update @/n1.rrd " $0 }' "$OUT/narrow.next" > "$W/w1-single-db.cmd"
# W4-W6 batched into one database, 10/100/1000 values per command
for k in 10 100 1000; do
	awk -v k=$k '{ buf = buf " " $0; if (++n % k == 0) { print "update @/n1.rrd" buf; buf = "" } }' \
		"$OUT/narrow.next" > "$W/w-batch-$k.cmd"
done
# W2 200 narrow databases, 50 polling rounds, interleaved like a poller
for i in $(seq 1 $N_FILES); do stream $((1000 + i)) 300 50 $NL 2 counter 2>/dev/null > "$OUT/s.$i"; done
awk -v n=$N_FILES 'BEGIN { for (r = 1; r <= 50; r++) for (i = 1; i <= n; i++) {
		getline line < (ENVIRON["OUT"] "/s." i); print "update @/n" i ".rrd " line } }' > "$W/w2-many-db-narrow.cmd"
# M1 mixed: per round update every database, then fetch 6 h from 20 of them
awk -v n=$N_FILES -v last=$NL 'BEGIN { srand(7); for (r = 1; r <= 25; r++) {
		for (i = 1; i <= n; i++) { getline line < (ENVIRON["OUT"] "/s." i); print "update @/n" i ".rrd " line }
		for (j = 1; j <= 20; j++) printf "fetch @/n%d.rrd AVERAGE -r 300 -s %d -e %d\n", 1 + int(rand() * n), last - 21600, last } }' \
	> "$W/m1-mixed.cmd"
rm -f "$OUT"/s.*
# W3 50 wide databases, 100 rounds
for i in $(seq 1 $W_FILES); do stream $((2000 + i)) 60 100 $WL 20 gauge 2>/dev/null > "$OUT/s.$i"; done
awk -v n=$W_FILES 'BEGIN { for (r = 1; r <= 100; r++) for (i = 1; i <= n; i++) {
		getline line < (ENVIRON["OUT"] "/s." i); print "update @/w" i ".rrd " line } }' > "$W/w3-many-db-wide.cmd"
rm -f "$OUT"/s.* "$OUT/narrow.next"
# R1 short fetch: 6 h at 300 s across the narrow databases
awk -v n=$N_FILES -v last=$NL 'BEGIN { for (q = 0; q < 2000; q++)
		printf "fetch @/n%d.rrd AVERAGE -r 300 -s %d -e %d\n", 1 + q % n, last - 21600, last }' > "$W/r1-fetch-short.cmd"
# R2 long fetch: one year (served from the 1-day archive)
awk -v n=$N_FILES -v last=$NL 'BEGIN { for (q = 0; q < 1000; q++)
		printf "fetch @/n%d.rrd AVERAGE -s %d -e %d\n", 1 + q % n, last - 31536000, last }' > "$W/r2-fetch-long.cmd"
# R3 long fetch over the wide 100,000-row archive: 60,000 rows x 20 sources
awk -v n=$W_FILES -v last=$WL 'BEGIN { for (q = 0; q < 10; q++)
		printf "fetch @/w%d.rrd AVERAGE -r 60 -s %d -e %d\n", 1 + q % n, last - 3600000, last }' > "$W/r3-fetch-wide.cmd"
# X1 xport with a CDEF over 1 day, narrow
awk -v n=$N_FILES -v last=$NL 'BEGIN { for (q = 0; q < 1000; q++) { f = "@/n" (1 + q % n) ".rrd"
		printf "xport -s %d -e %d DEF:i=%s:in:AVERAGE DEF:o=%s:out:AVERAGE CDEF:t=i,o,+,8,* XPORT:i XPORT:o XPORT:t\n", last - 86400, last, f, f } }' \
	> "$W/x1-xport.cmd"
# read-only copies shared by the read workloads
mkdir -p "$OUT/ro"
for i in $(seq 1 $N_FILES); do cp "$OUT/tpl/narrow.rrd" "$OUT/ro/n$i.rrd"; done
for i in $(seq 1 $W_FILES); do cp "$OUT/tpl/wide.rrd" "$OUT/ro/w$i.rrd"; done
(cd "$OUT" && find tpl workloads -type f | LC_ALL=C sort | xargs sha256sum) > "$OUT/FROZEN.sha256"
echo "narrow last=$NL wide last=$WL"; ls -l "$OUT/tpl"; wc -l "$W"/*.cmd
