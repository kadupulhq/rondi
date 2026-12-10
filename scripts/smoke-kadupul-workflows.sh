#!/usr/bin/env bash
# Runs Kadupul's graph, export, fetch, info, maintenance and boost code paths
# (the workflows scripts/smoke-kadupul-behavior.sh does not reach) against
# three rrdtool builds inside Kadupul's own Docker test image, and compares what
# each run observed:
#
#   base    the RRDtool the image installs (Debian's 1.7.2)
#   rondi   a Linux Rondi build, behind the image's recording shim
#   oracle  RRDtool 1.11.0, copied out of the oracle image (optional)
#
# Kadupul's PHP is run unchanged: its own functions and CLI scripts over a fresh
# schema, the installer's default device and RRD files seeded with fixed
# timestamps, so a difference is a difference between the tools and not the clock.
# Each workflow starts from the same database dump and RRD directory. For each
# one the script compares the recorded rrdtool argv and stdin (the image's
# shim), the command's standard output, standard error and exit status, the
# status of each step, the application log, a few database tables, and every
# RRD file left behind (as `rrdtool dump`, read by the image's own 1.7.2, plus
# the file size). Images are compared in two ways: their structure (PNG
# dimensions, the opening SVG tag, the graphv report) takes part in the
# classification below, and the SHA-256 of their bytes is compared on its own.
#
# A difference is classified when the oracle leg runs:
#   (a) rondi equals the oracle and the base differs: a 1.7.2 vs 1.11.0 change
#   (b) rondi differs from the oracle: a Rondi incompatibility with 1.11.0
#   (c) noise: timestamps, durations, temporary names and, for the realtime
#       poller, the process count it sampled and the steps its sample's time
#       implies, which are normalised before comparing, and listed so the
#       normalisation stays honest
#   (p) image bytes (pixels or markup) differ between rondi and the oracle
#       while the structure matches: listed, but RD-006 owns it, so it does
#       not fail the run
# Without the oracle only base against rondi is compared, a difference is
# reported as unclassified, and (p) cannot be told from a 1.7.2 change, so it
# is not reported.
#
# Every workflow must also show that it exercised rrdtool: the base leg has to
# exit as expected and record a minimum number of rrdtool commands, or the run
# fails. The SHA-256 of the executable behind each leg is printed, and the run
# stops if two legs ran the same file.
#
# Not covered, and why: the RRDtool proxy (it needs the proxy daemon, which is
# not part of Kadupul), and the web layer (login, CSRF, HTML); the functions
# behind graph_image.php and graph_xport.php are called directly instead.
#
# KADUPUL_ROOT     a Kadupul repository (bare or not); default ../kadupul
# KADUPUL_REF      the commit to test; default HEAD
# RONDI_LINUX_BIN  a `rondi` executable built for the Docker host's Linux
#                  platform (required)
# ORACLE_IMAGE     an image with RRDtool 1.11.0 at /usr/local/bin/rrdtool; when
#                  unset, rondi-oracle-<arch> is used if it exists
# REQUIRE_ORACLE   1 to exit 2 when no oracle image is available
# WORKFLOWS        space-separated workflow names to run; default all
#
# Exit status: 0 no (b) or unclassified difference, 1 such differences or a
# vacuous workflow, 2 a setup problem, 3 the comparison itself failed.
# KEEP_DIFFS       a directory to copy the collected output of each run into
# PYTHON           the interpreter for the comparison; default python3
set -euo pipefail

# Associative arrays below need bash 4 (macOS ships 3.2 as /bin/bash).
if ((BASH_VERSINFO[0] < 4)); then
	printf 'This script needs bash 4 or newer; this is %s.\n' "$BASH_VERSION" >&2
	exit 2
fi
# The terminal's stderr, for messages from inside a workflow whose own stderr
# is captured.
exec 9>&2
die() {
	printf '%s\n' "$*" >&9
	exit 2
}

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
kadupul_root="$(cd "${KADUPUL_ROOT:-$repo_root/../kadupul}" && pwd)"
kadupul_ref="${KADUPUL_REF:-HEAD}"
rondi_bin="${RONDI_LINUX_BIN:-}"
python="${PYTHON:-python3}"
only="${WORKFLOWS-}"
keep_dir="${KEEP_DIFFS:-}"

if [[ -z "$rondi_bin" || ! -f "$rondi_bin" ]]; then
	printf 'Set RONDI_LINUX_BIN to a Linux rondi executable.\n' >&2
	exit 2
fi
for tool in docker git tar "$python"; do
	if ! command -v "$tool" >/dev/null; then
		printf 'Not found: %s\n' "$tool" >&2
		exit 2
	fi
done
if ! git -C "$kadupul_root" rev-parse --verify --quiet "$kadupul_ref^{commit}" >/dev/null; then
	printf 'Not a Kadupul commit: %s in %s\n' "$kadupul_ref" "$kadupul_root" >&2
	exit 2
fi

all_workflows=(fetch info graph_png graph_svg graph_nolegend graphv graph_text graph_scripts xport_csv graph_error create version
	boost dsstats rrdcheck spikekill float heartbeat splice xml_edit tune_resize realtime)
selected=()
if [[ -v WORKFLOWS ]]; then
	read -r -a requested <<<"$only"
	if ((${#requested[@]} == 0)); then
		printf 'WORKFLOWS is set but names no workflow. Known: %s\n' "${all_workflows[*]//_/-}" >&2
		exit 2
	fi
	for name in "${requested[@]}"; do
		known=
		for candidate in "${all_workflows[@]}"; do
			if [[ "$name" == "$candidate" || "$name" == "${candidate//_/-}" ]]; then
				known=$candidate
			fi
		done
		if [[ -z "$known" ]]; then
			printf 'Unknown workflow: %s. Known: %s\n' "$name" "${all_workflows[*]//_/-}" >&2
			exit 2
		fi
		selected+=("$known")
	done
else
	selected=("${all_workflows[@]}")
fi

oracle_image="${ORACLE_IMAGE-}"
if [[ -z "$oracle_image" ]]; then
	case "$(docker info --format '{{.Architecture}}')" in
	aarch64 | arm64) candidate=rondi-oracle-arm64 ;;
	x86_64 | amd64) candidate=rondi-oracle-amd64 ;;
	*) candidate= ;;
	esac
	if [[ -n "$candidate" ]] && docker image inspect "$candidate" >/dev/null 2>&1; then
		oracle_image="$candidate"
	fi
fi
if [[ -z "$oracle_image" ]]; then
	if [[ "${REQUIRE_ORACLE:-}" == 1 ]]; then
		printf 'No oracle image (RRDtool 1.11.0): set ORACLE_IMAGE, or unset REQUIRE_ORACLE.\n' >&2
		exit 2
	fi
	printf 'NOTICE: no oracle image, so only base (1.7.2) and rondi are compared: every difference\n' >&2
	printf '        is "unclassified" and nothing can be called a Rondi incompatibility.\n' >&2
	printf '        Set ORACLE_IMAGE, or REQUIRE_ORACLE=1 to make this an error.\n' >&2
fi
tools=(base rondi)
[[ -n "$oracle_image" ]] && tools+=(oracle)

tmp="$(mktemp -d "${TMPDIR:-/tmp}/rondi-kadupul-workflows.XXXXXX")"
project="rondi-workflows-$$"
compose_file=
cid=
cleanup() {
	[[ -z "$cid" ]] || docker rm -f "$cid" >/dev/null 2>&1 || true
	if [[ -n "$compose_file" ]]; then
		docker compose -p "$project" -f "$compose_file" down --volumes --remove-orphans >/dev/null 2>&1 || true
		local image
		for image in $(docker image ls -q \
			--filter "label=com.docker.compose.project=$project" | sort -u); do
			docker image rm "$image" >/dev/null 2>&1 || true
		done
	fi
	rm -rf "$tmp"
}
trap cleanup EXIT

# A clone, not an archive: Kadupul's archives leave its tests out.
commit="$(git -C "$kadupul_root" rev-parse --verify "$kadupul_ref^{commit}")"
git clone --quiet --shared --no-checkout "$kadupul_root" "$tmp/kadupul"
git -C "$tmp/kadupul" checkout --quiet --detach "$commit"
compose_file="$tmp/kadupul/tests/behavior/compose.yml"

dc() { docker compose -p "$project" -f "$compose_file" "$@"; }
# The web user with the usual umask: some Docker runtimes start `exec`
# sessions with umask 0, and Kadupul's installer then refuses its own cache.
X() { dc exec -T -u www-data web sh -c 'umask 022; exec "$@"' sh "$@"; }
R() { dc exec -T -u root web "$@"; }
SQL() { dc exec -T db mariadb -uroot -pbehavior-root -N -B cacti; }
# Kadupul's PHP, with the harness's diagnostics recorder in front of it. While
# a workflow runs, the exit status of each call is appended to $step_log, so a
# failing early step is not hidden by the status of the last one.
step_log=
PHP() {
	local rc=0
	X php -d auto_prepend_file=/harness/errors.php "$@" || rc=$?
	[[ -z "$step_log" ]] || printf '%s %s\n' "$rc" "$*" >>"$step_log"
	return "$rc"
}

if ! grep -q '/usr/bin/rrdtool.real' "$tmp/kadupul/tests/behavior/Dockerfile"; then
	printf "Kadupul's test image changed: the rrdtool shim was not found\n" >&2
	exit 2
fi

printf 'Building the Kadupul test image and database...\n'
dc up -d --build --wait db web >"$tmp/up.log" 2>&1 || {
	tail -n 20 "$tmp/up.log" >&2
	exit 2
}

# The shim runs whatever /artifacts/rrd-target names, so one image and one
# database serve all three tools.
R sh -c '
	set -e
	sed -i "s#/usr/bin/rrdtool.real \"\$@\"#\"\$(cat /artifacts/rrd-target 2>/dev/null || echo /usr/bin/rrdtool.real)\" \"\$@\"#g" /usr/bin/rrdtool
	grep -q "rrd-target" /usr/bin/rrdtool
	# `! cmd` is exempt from errexit, so test explicitly.
	if grep -q "^exec /usr/bin/rrdtool.real" /usr/bin/rrdtool; then
		echo "the shim still runs rrdtool.real directly" >&2
		exit 1
	fi
	mkdir -p /opt/rondi /tmp/wf-out
	chown www-data:www-data /tmp/wf-out
'
COPYFILE_DISABLE=1 tar -C "$(dirname "$rondi_bin")" -cf - "$(basename "$rondi_bin")" |
	R sh -c 'tar --warning=no-unknown-keyword -C /opt/rondi -xf - && mv /opt/rondi/'"$(basename "$rondi_bin")"' /opt/rondi/rrdtool && chmod 755 /opt/rondi/rrdtool'
R sh -c '/opt/rondi/rrdtool --version | grep -q "^RRDtool 1.11.0"' || {
	printf 'The Rondi executable did not answer --version when named rrdtool.\n' >&2
	exit 2
}

if [[ -n "$oracle_image" ]]; then
	# The oracle's own loader and libraries run its rrdtool unchanged on the
	# test image's older libc.
	cid="$(docker create "$oracle_image")"
	docker run --rm "$oracle_image" sh -c \
		'ldd /usr/local/bin/rrdtool | awk "/=>/ {print \$3} /ld-linux/ {print \$1}" | sort -u' >"$tmp/oracle-libs.txt"
	mkdir -p "$tmp/oracle-root/lib"
	while read -r path; do
		docker cp -L "$cid:$path" "$tmp/oracle-root/lib/$(basename "$path")" >/dev/null
	done <"$tmp/oracle-libs.txt"
	docker cp -L "$cid:/usr/local/bin/rrdtool" "$tmp/oracle-root/rrdtool.bin" >/dev/null
	docker rm "$cid" >/dev/null
	cid=
	loader="$(basename "$(grep ld-linux "$tmp/oracle-libs.txt")")"
	printf '#!/bin/sh\nexec /opt/rrd1110/lib/%s --library-path /opt/rrd1110/lib /opt/rrd1110/rrdtool.bin "$@"\n' \
		"$loader" >"$tmp/oracle-root/rrdtool"
	chmod 755 "$tmp/oracle-root/rrdtool" "$tmp/oracle-root/rrdtool.bin"
	COPYFILE_DISABLE=1 tar -C "$tmp" -cf - oracle-root |
		R sh -c 'rm -rf /opt/rrd1110 && tar --warning=no-unknown-keyword -C /opt -xf - && mv /opt/oracle-root /opt/rrd1110'
	R sh -c '/opt/rrd1110/rrdtool -v | grep -q "^RRDtool 1.11.0"' || {
		printf 'The oracle image'"'"'s rrdtool did not run in the test image.\n' >&2
		exit 2
	}
fi

# Which executable each leg runs. The oracle's wrapper script execs the .bin.
declare -A leg_binary=([base]=/usr/bin/rrdtool.real [rondi]=/opt/rondi/rrdtool [oracle]=/opt/rrd1110/rrdtool.bin)
declare -A leg_sha=()
printf 'Executables behind each leg:\n'
for tool in "${tools[@]}"; do
	sha="$(R sha256sum "${leg_binary[$tool]}" | awk '{print $1}')"
	[[ "$sha" =~ ^[0-9a-f]{64}$ ]] || die "Could not hash the $tool executable ${leg_binary[$tool]}."
	for other in "${!leg_sha[@]}"; do
		[[ "${leg_sha[$other]}" != "$sha" ]] || die "The $tool and $other legs run the same executable ($sha)."
	done
	leg_sha[$tool]=$sha
	printf '  %-7s %s  %s\n' "$tool" "$sha" "${leg_binary[$tool]}"
done

printf 'Installing the schema and the default device...\n'
SQL <"$tmp/kadupul/cacti.sql"
PHP cli/install_cacti.php --accept-eula --install --mode=1 >"$tmp/install.log" 2>&1 || {
	tail -n 20 "$tmp/install.log" >&2
	exit 2
}
# Stable settings: the shim path, a fixed locale, and nothing polling by itself.
SQL <<'SQL'
REPLACE INTO settings(name,value) VALUES ('path_php_binary','/usr/local/bin/php'),
  ('path_rrdtool','/usr/bin/rrdtool'),('path_snmpget','/usr/bin/snmpget'),('path_snmpwalk','/usr/bin/snmpwalk');
UPDATE host SET disabled='on';
UPDATE automation_networks SET enabled='';
SQL

# Seed. The installer's device has five data sources; the poller creates their
# files once, and the files are then re-made with fixed timestamps and a sample
# every 300 seconds for each data source, so every workflow reads the same
# data. Two sets are made: varied values with a few spikes, and constants for
# workflows that read a window relative to the wall clock.
seed_start=1796800000
seed_end=1796889900
SQL <<<"UPDATE host SET disabled='' WHERE description='Local Linux Machine'"
R sh -c ': > /artifacts/rrd-argv.log; : > /artifacts/rrd-stdin.log'
PHP poller.php --force >"$tmp/seed-poll.log" 2>&1 || true
SQL <<<"UPDATE host SET disabled='on'"
R sh -s "$seed_start" "$seed_end" <<'SEED' || die 'Seeding the RRD files failed.'
set -e
start="$1" end="$2"
cd /var/www/html/rra
fail() {
	echo "seed: $*" >&2
	exit 1
}
test "$(ls ./*.rrd | wc -l)" = 5 || fail "the poller did not create five files"
# The pipe carries CRLF line ends; the shell would keep the CR as an argument.
grep '^create ' /artifacts/rrd-stdin.log | tr -d '\r' | sed "s/--start 0 /--start $start /" >/tmp/seed-create.txt
test "$(wc -l </tmp/seed-create.txt)" = 5 || fail "expected five recorded create commands"
# The substitution must have happened in every command, or the samples below
# fall before the file's start and every update is rejected.
test "$(grep -c -e "--start $start " /tmp/seed-create.txt)" = 5 || fail "--start 0 was not replaced in every create command"
if grep -q -e '--start 0 ' /tmp/seed-create.txt; then fail "--start 0 is still present"; fi

# seed_files varied|flat: make every file again and fill it, one update per
# sample with a value for each data source, in the file's own DS order.
seed_files() {
	mode="$1"
	# The last sample is the last multiple of the step that is not past $end.
	last=$((start + (end - start) / 300 * 300))
	rm -f ./*.rrd
	while read -r line; do
		eval "/usr/bin/rrdtool.real $line"
	done </tmp/seed-create.txt
	for f in /var/www/html/rra/*.rrd; do
		names="$(/usr/bin/rrdtool.real info "$f" | sed -n 's/^ds\[\(.*\)\]\.type.*/\1/p' | paste -sd: -)"
		awk -v f="$f" -v t="$names" -v s="$start" -v e="$end" -v mode="$mode" 'BEGIN {
			n = split(t, d, ":")
			for (ts = s + 300; ts <= e; ts += 300) {
				k = int((ts - s) / 300)
				line = "update " f " --template " t " " ts
				for (i = 1; i <= n; i++) {
					if (mode == "flat") {
						v = 10 * i + 5
					} else {
						v = (k * (7 + i)) % 97 + 10 * i
						# A few spikes for the spike remover to find.
						if (k % 61 == 0) v = v * 50
					}
					line = line ":" v
				}
				print line
			}
		}' >/tmp/seed-updates.txt
		/usr/bin/rrdtool.real - </tmp/seed-updates.txt >/tmp/seed-out.txt 2>&1 || fail "rrdtool failed on $f"
		if grep -q '^ERROR' /tmp/seed-out.txt; then
			grep -m3 '^ERROR' /tmp/seed-out.txt >&2
			fail "an update was rejected for $f"
		fi
		# Every data source must hold a real value at the end, not just the first.
		test "$(/usr/bin/rrdtool.real lastupdate "$f" | tail -n 1 | cut -d: -f1)" = "$last" || fail "$f was not filled up to $last"
		/usr/bin/rrdtool.real fetch "$f" AVERAGE -s $((last - 900)) -e $((last - 300)) >/tmp/seed-fetch.txt
		test "$(grep -c '^[0-9]' /tmp/seed-fetch.txt)" -ge 2 || fail "$f has no rows to check"
		if grep '^[0-9]' /tmp/seed-fetch.txt | grep -qi 'nan'; then fail "$f has NaN in a data source at the end"; fi
	done
}
seed_files varied
: > /artifacts/rrd-argv.log
: > /artifacts/rrd-stdin.log
tar -C /var/www/html -cf /tmp/seed-rra.tar rra
seed_files flat
tar -C /var/www/html -cf /tmp/seed-flat-rra.tar rra
rm -rf /var/www/html/rra
tar -C /var/www/html -xf /tmp/seed-rra.tar
SEED
dc exec -T db mariadb-dump -uroot -pbehavior-root --no-tablespaces cacti >"$tmp/seed.sql"

# Put every workflow back to the seeded state.
reset_state() {
	local tool="$1" seed="${2:-rra}" target
	case "$tool" in
	base) target=/usr/bin/rrdtool.real ;;
	rondi) target=/opt/rondi/rrdtool ;;
	oracle) target=/opt/rrd1110/rrdtool ;;
	esac
	SQL <"$tmp/seed.sql"
	R sh -c "
		set -e
		rm -rf /var/www/html/rra /var/www/html/cache/boost/* /var/www/html/cache/realtime/* \
			/var/www/html/cache/spikekill/* /tmp/wf-out/* /tmp/wf-*.php
		tar -C /var/www/html -xf /tmp/seed-$seed.tar
		chown -R www-data:www-data /var/www/html/rra /tmp/wf-out
		: > /artifacts/rrd-argv.log
		: > /artifacts/rrd-stdin.log
		: > /artifacts/php-errors.jsonl
		: > /var/www/html/log/cacti.log
		chown www-data:www-data /artifacts/* /var/www/html/log/cacti.log
		echo $target >/artifacts/rrd-target
	"
}

# Leave one run's observations under $1.
collect_state() {
	local dir="$1"
	mkdir -p "$dir"
	R sh -c '
		rm -rf /tmp/collect && mkdir -p /tmp/collect/dump /tmp/collect/out
		cp /artifacts/rrd-argv.log /artifacts/rrd-stdin.log /tmp/collect/
		cp /artifacts/php-errors.jsonl /tmp/collect/ 2>/dev/null || true
		cp /var/www/html/log/cacti.log /tmp/collect/cacti.log 2>/dev/null || true
		cp -a /tmp/wf-out/. /tmp/collect/out/ 2>/dev/null || true
		cd /var/www/html/rra
		find . -type f | sort | while read -r f; do
			printf "%s %s\n" "$(stat -c %s "$f")" "$f" >>/tmp/collect/files.txt
			case "$f" in
			*.rrd) /usr/bin/rrdtool.real dump "$f" >"/tmp/collect/dump/$(basename "$f").xml" 2>&1 || true ;;
			*) cp "$f" "/tmp/collect/dump/$(basename "$f")" ;;
			esac
		done
		touch /tmp/collect/files.txt
		for d in spikekill realtime boost; do
			cd "/var/www/html/cache/$d" 2>/dev/null || continue
			for f in *; do
				[ -f "$f" ] || continue
				printf "%s cache/%s/%s\n" "$(stat -c %s "$f")" "$d" "$f" >>/tmp/collect/files.txt
				case "$f" in
				*.rrd) /usr/bin/rrdtool.real dump "$f" >"/tmp/collect/dump/cache-$d-$f.xml" 2>&1 || true ;;
				*) cp "$f" "/tmp/collect/dump/cache-$d-$f" ;;
				esac
			done
		done
		tar -C /tmp/collect -cf - .
	' | tar -C "$dir" -xf -
	db_state >"$dir/db.txt"
}

# The tables the maintenance and statistics workflows write.
db_state() {
	local table tables
	tables="$(SQL <<<'SHOW TABLES' | grep -E '^(data_source_stats_|rrdcheck$)')" || true
	[[ -n "$tables" ]] || die 'db_state found none of the tables it dumps; has the schema changed?'
	for table in $tables; do
		printf -- '-- %s\n' "$table"
		SQL <<<"SELECT * FROM $table ORDER BY 1,3,2"
	done
	printf -- '-- poller_output_boost rows\n'
	SQL <<<'SELECT COUNT(*) FROM poller_output_boost'
}

# What each workflow must show on the base leg, or it proved nothing: it exits
# 0 (override in wf_expect_status) and records at least this many rrdtool
# commands (argv invocations other than a bare pipe, plus lines sent down a
# pipe other than `quit`).
declare -A wf_expect_status=()
declare -A wf_min_commands=([fetch]=20 [info]=10 [graph_png]=8 [graph_svg]=8 [graph_nolegend]=8 [graphv]=6
	[graph_text]=14 [graph_scripts]=14 [xport_csv]=8 [graph_error]=2 [create]=8 [version]=3 [boost]=4
	[dsstats]=30 [rrdcheck]=8 [spikekill]=3 [float]=18 [heartbeat]=1 [splice]=5 [xml_edit]=6
	[tune_resize]=8 [realtime]=2)
vacuous=()

count_commands() {
	local dir="$1" argv stdin
	argv="$(grep -c -v -e '^ARGV -$' -e '^$' "$dir/state/rrd-argv.log" || true)"
	stdin="$(grep -c -v -e '^quit' -e '^[[:space:]]*$' "$dir/state/rrd-stdin.log" || true)"
	printf '%s\n' $((argv + stdin))
}

# Run one workflow with one tool; its own stdout, stderr and status are kept.
run_workflow() {
	local name="$1" tool="$2" dir="$tmp/runs/$2/$1" status=0 commands
	reset_state "$tool" "${wf_seed[$name]:-rra}"
	mkdir -p "$dir"
	[[ -z "${wf_clock[$name]:-}" ]] || : >"$dir/clock"
	# Setup is called on its own: inside the `||` below errexit is off, and a
	# failed setup step would pass unnoticed.
	if declare -F "setup_$name" >/dev/null; then
		"setup_$name"
	fi
	step_log="$dir/steps"
	: >"$step_log"
	"wf_$name" >"$dir/stdout" 2>"$dir/stderr" || status=$?
	step_log=
	printf '%s\n' "$status" >"$dir/status"
	collect_state "$dir/state"
	if [[ "$tool" == base ]]; then
		commands="$(count_commands "$dir")"
		if [[ "$status" != "${wf_expect_status[$name]:-0}" ]]; then
			vacuous+=("$name: the base leg exited $status, expected ${wf_expect_status[$name]:-0} (see its stderr)")
		fi
		if ((commands < ${wf_min_commands[$name]:?no minimum command count for $name})); then
			vacuous+=("$name: the base leg recorded $commands rrdtool command(s), expected at least ${wf_min_commands[$name]}")
		fi
	fi
}

# ---------------------------------------------------------------- workflows
# Each prints what the user-facing command would, and writes any product file
# under /tmp/wf-out. All timestamps are fixed. Kadupul data source 1 holds the
# processes count, 2 the load averages (three data sources), 3 users, 4 and 5
# memory; graphs 1 to 4 draw them.

# Common prologue for a PHP driver that calls Kadupul's own functions.
php_driver() {
	local body
	body="$(cat)"
	X sh -c 'cat >/tmp/wf-driver.php' <<PHP
<?php
require('/var/www/html/include/cli_check.php');
include_once(\$config['library_path'] . '/rrd.php');
include_once(\$config['library_path'] . '/api_graph.php');
include_once(\$config['library_path'] . '/graph_variables.php');
include_once(\$config['library_path'] . '/boost.php');
\$_SESSION['sess_user_id'] = 1;
$body
PHP
	PHP /tmp/wf-driver.php
}

# rrdtool_function_fetch(): fetch output parsed into arrays, for each data
# source, with a range that ends before, inside and after the data.
wf_fetch() {
	php_driver <<'PHP'
$ranges = [[1796880000, 1796889900, 300], [1796880000, 1796889900, 3600], [1796700000, 1796820000, 300], [1796889000, 1797000000, 300]];
foreach ([1, 2, 3, 4, 5] as $ds) {
    foreach ($ranges as $r) {
        echo json_encode(rrdtool_function_fetch($ds, $r[0], $r[1], $r[2], true)), "\n";
    }
}
echo json_encode(rrdtool_function_fetch(1, 1796880000, 1796889900, 300, false, null, 'MAX')), "\n";
echo json_encode(rrdtool_function_fetch(1, 1796880000, 1796889900, 300, false, '/var/www/html/rra/missing.rrd')), "\n";
PHP
}

# rrdtool_function_info() and get_rrd_cfs(): `info` output parsed into arrays.
wf_info() {
	php_driver <<'PHP'
foreach ([1, 2, 3, 4, 5] as $ds) {
    echo json_encode(rrdtool_function_info($ds), JSON_PRETTY_PRINT), "\n";
    echo json_encode(get_rrd_cfs($ds)), "\n";
}
// `last`, as boost reads a file's newest timestamp.
$pipe = false;
echo boost_rrdtool_get_last_update_time('/var/www/html/rra/local_linux_machine_proc_1.rrd', $pipe), "\n";
PHP
}

# Graph rendering as graph_image.php calls it: PNG and SVG, with and without
# the legend, and the graph source Kadupul prints for support.
graph_driver() {
	local fmt="$1" extra="$2"
	php_driver <<PHP
foreach ([1, 2, 3, 4] as \$g) {
    \$data = ['graph_start' => 1796880000, 'graph_end' => 1796889900, 'image_format' => '$fmt', $extra];
    \$meta = [];
    \$out = rrdtool_function_graph(\$g, 1, \$data, '', \$meta, 1);
    file_put_contents('/tmp/wf-out/graph-' . \$g . '.$fmt', \$out);
    echo \$g, ' ', (is_string(\$out) && \$out !== '') ? 'image' : var_export(\$out, true), "\n";
}
PHP
}
wf_graph_png() { graph_driver png "'graph_height' => 120, 'graph_width' => 400"; }
wf_graph_svg() { graph_driver svg+xml "'graph_height' => 120, 'graph_width' => 400"; }
wf_graph_nolegend() { graph_driver png "'graph_nolegend' => true, 'graph_height' => 100, 'graph_width' => 300"; }

# graph_xport.php: the xport command and its XML parsed into the CSV rows.
wf_xport_csv() {
	php_driver <<'PHP'
foreach ([1, 2, 3, 4] as $g) {
    $data = ['graph_start' => 1796880000, 'graph_end' => 1796889900, 'export_csv' => true];
    $meta = [];
    $x = rrdtool_function_xport($g, 1, $data, $meta, 1);
    echo json_encode($x), "\n", json_encode($meta), "\n";
}
PHP
}

# The graph-error path of graph_image.php: a graph whose file is damaged, once
# to render and once to fetch the error text.
setup_graph_error() {
	X sh -c 'f=/var/www/html/rra/local_linux_machine_proc_1.rrd; head -c 1000 "$f" >"$f.cut" && mv "$f.cut" "$f"' ||
		die 'The graph_error setup failed.'
}
wf_graph_error() {
	php_driver <<'PHP'
$data = ['graph_start' => 1796880000, 'graph_end' => 1796889900, 'image_format' => 'png'];
$meta = [];
$out = rrdtool_function_graph(1, 1, $data, '', $meta, 1);
echo var_export($out === false || $out === '' ? $out : strlen($out), true), "\n";
$data['get_error'] = true;
ob_start();
$err = rrdtool_function_graph(1, 1, $data, '', $meta, 1);
echo json_encode([$err, ob_get_clean()]), "\n";
PHP
}

# graphv: the key=value report (sizes, coordinates, print values) with the
# image after it, as the legend and graph-sizing code of Kadupul reads it.
wf_graphv() {
	php_driver <<'PHP'
foreach ([1, 2, 4] as $g) {
    $data = ['graph_start' => 1796880000, 'graph_end' => 1796889900, 'image_format' => 'png',
        'graphv' => true, 'graph_height' => 120, 'graph_width' => 400];
    $meta = [];
    $out = rrdtool_function_graph($g, 1, $data, '', $meta, 1);
    file_put_contents('/tmp/wf-out/graphv-' . $g . '.graphv', $out);
    echo $g, ' ', (is_string($out) && $out !== '') ? 'image' : var_export($out, true), "\n";
}
PHP
}

# rrdtool_function_create(): `create` through the one-shot process and through
# an acknowledged pipe, which reads the `OK` line back.
setup_create() {
	X rm -f /var/www/html/rra/local_linux_machine_proc_1.rrd /var/www/html/rra/local_linux_machine_users_3.rrd ||
		die 'The create setup failed.'
}
wf_create() {
	php_driver <<'PHP'
var_dump(rrdtool_function_create(1, false));
$pipe = rrd_init(true, false, true);
var_dump(is_resource($pipe));
var_dump(rrdtool_function_create(3, false, $pipe));
var_dump(rrdtool_execute("update '/var/www/html/rra/local_linux_machine_users_3.rrd' --template users 1796890100:4", true, RRDTOOL_OUTPUT_BOOLEAN, $pipe, 'POLLER'));
var_dump(rrdtool_execute("update '/var/www/html/rra/local_linux_machine_users_3.rrd' --template users 1796890000:4", true, RRDTOOL_OUTPUT_BOOLEAN, $pipe, 'POLLER'));
var_dump(rrdtool_last_rejection());
// The rejection texts Kadupul classifies as permanent or retryable.
foreach (["--template nosuchds 1796890200:1", "--template users 1796890300:1:2", "--template users 1796890400:abc", "--template users 1796890500"] as $arguments) {
    var_dump(rrdtool_execute("update '/var/www/html/rra/local_linux_machine_users_3.rrd' " . $arguments, true, RRDTOOL_OUTPUT_BOOLEAN, $pipe, 'POLLER'));
    var_dump(rrdtool_last_rejection());
}
var_dump(rrdtool_execute("update '/var/www/html/rra/missing.rrd' --template users 1796890500:1", true, RRDTOOL_OUTPUT_BOOLEAN, $pipe, 'POLLER'));
var_dump(rrdtool_last_rejection());
rrd_close($pipe);
echo rrdtool_function_create(1, true), "\n";
PHP
}

# Which rrdtool the version probes see: `rrdtool -v` parsed for the installed
# version, and the usage text printed by a bare `rrdtool`.
wf_version() {
	php_driver <<'PHP'
var_dump(get_installed_rrdtool_version());
echo shell_exec('/usr/bin/rrdtool -v 2>&1');
echo shell_exec('/usr/bin/rrdtool 2>&1 | head -12');
PHP
}

# poller_boost.php: queued samples rotated out of poller_output_boost and
# written through an acknowledged pipe.
setup_boost() {
	SQL <<'SQL' || die 'The boost setup failed.'
REPLACE INTO settings(name,value) VALUES ('boost_rrd_update_enable','on'),
  ('boost_rrd_update_interval','60'),('boost_rrd_update_max_records','1000');
INSERT INTO poller_output_boost VALUES
  (1,'proc',FROM_UNIXTIME(1796890200),'42'),(1,'proc',FROM_UNIXTIME(1796890500),'43'),
  (2,'load_1min',FROM_UNIXTIME(1796890200),'1.5'),(2,'load_5min',FROM_UNIXTIME(1796890200),'1.2'),
  (2,'load_15min',FROM_UNIXTIME(1796890200),'1.0'),(3,'users',FROM_UNIXTIME(1796890200),'7');
SQL
}
wf_boost() { PHP poller_boost.php --force --verbose=1; }

# poller_dsstats.php: `info` and a `graph x ... PRINT` per file, parsed into
# the statistics tables. Constant data, because the window is relative to now.
wf_dsstats() { PHP poller_dsstats.php --force; }

# poller_rrdcheck.php: `info` and `fetch LAST` per file, one file damaged. It
# only looks at the files of enabled devices, so the device is enabled.
setup_rrdcheck() {
	SQL <<<"UPDATE host SET disabled='' WHERE description='Local Linux Machine'" || die 'The rrdcheck setup failed.'
	X sh -c 'f=/var/www/html/rra/local_linux_machine_users_3.rrd; head -c 3000 "$f" >"$f.cut" && mv "$f.cut" "$f"' ||
		die 'The rrdcheck setup failed.'
}
wf_rrdcheck() { PHP poller_rrdcheck.php --force; }

# The spike remover: `dump`, the XML edited, then `restore -r`.
wf_spikekill() {
	PHP cli/removespikes.php --rrdfile=/var/www/html/rra/local_linux_machine_proc_1.rrd --method=stddev --stddev=3 --number=10 --backup
	PHP cli/removespikes.php --rrdfile=/var/www/html/rra/local_linux_machine_load_1min_2.rrd --method=stddev --stddev=2 --avgnan=avg --number=10
}

# float_rrdfiles.php: `dump`, the range rewritten, `restore`, then `info`.
wf_float() { PHP cli/float_rrdfiles.php --start=1796880000 --end=1796882000 --force; }

# update_heartbeat.php: `tune --heartbeat` through a shell command line.
wf_heartbeat() { PHP cli/update_heartbeat.php --prev-heartbeat=600 --new-heartbeat=900 --data-template-id=309 --force; }

# splice_rrd.php: two files merged through `dump` and `restore -r`.
setup_splice() {
	X sh -c '
		cd /var/www/html/rra
		cp local_linux_machine_proc_1.rrd old.rrd
		/usr/bin/rrdtool.real create new.rrd --start 1796889000 --step 300 DS:proc:GAUGE:600:0:U \
			RRA:AVERAGE:0.5:1:600 RRA:AVERAGE:0.5:6:700 RRA:AVERAGE:0.5:24:775 RRA:AVERAGE:0.5:288:797 \
			RRA:MIN:0.5:1:600 RRA:MAX:0.5:1:600 RRA:LAST:0.5:1:600
		/usr/bin/rrdtool.real update new.rrd 1796889300:5 1796889600:7 1796889900:9
		: >/artifacts/rrd-argv.log
		: >/artifacts/rrd-stdin.log
	' || die 'The splice setup failed.'
}
wf_splice() {
	PHP cli/splice_rrd.php --oldrrd=/var/www/html/rra/old.rrd --newrrd=/var/www/html/rra/new.rrd --finrrd=/var/www/html/rra/fin.rrd
}

# The XML maintenance functions: add a data source, delete and clone an RRA.
wf_xml_edit() {
	php_driver <<'PHP'
$d = '/var/www/html/rra/';
foreach (['x1', 'x2', 'x3'] as $n) {
    copy($d . 'local_linux_machine_users_3.rrd', $d . $n . '.rrd');
}
var_dump(rrd_datasource_add([$d . 'x1.rrd'], [['name' => 'extra', 'type' => 'GAUGE', 'heartbeat' => 600, 'min' => '0', 'max' => 'U']], false));
var_dump(rrd_rra_delete([$d . 'x2.rrd'], [['cf' => 'LAST', 'pdp_per_row' => 288, 'xff' => '0.5', 'rows' => 797]], false));
var_dump(rrd_rra_clone([$d . 'x3.rrd'], 'MIN', [['cf' => 'AVERAGE', 'pdp_per_row' => 6, 'xff' => '0.5', 'rows' => 700]], false));
var_dump(rrd_datasource_add([$d . 'x3.rrd'], [['name' => 'extra', 'type' => 'GAUGE', 'heartbeat' => 600, 'min' => '0', 'max' => 'U']], true));
PHP
}

# Tuning and resizing a file to match its data source: the comparison parses
# `info`, `tune` and `resize` change the file, and the repair of the data
# source debugger reads the error text of a failing `tune`.
setup_tune_resize() {
	SQL <<'SQL' || die 'The tune setup failed.'
UPDATE data_template_rrd SET rrd_heartbeat=900, rrd_maximum=5000 WHERE local_data_id=1;
UPDATE data_source_profiles_rra SET `rows`=900 WHERE steps=1 LIMIT 1;
SQL
}
wf_tune_resize() {
	php_driver <<'PHP'
$info = rrdtool_function_info(1);
$diff = rrdtool_cacti_compare(1, $info);
echo json_encode($diff), "\n";
var_dump(rrdtool_tune('/var/www/html/rra/local_linux_machine_proc_1.rrd', $diff, false));
$file = '/var/www/html/rra/local_linux_machine_users_3.rrd';
var_dump(rrdtool_execute('tune ' . $file . ' --heartbeat users:1200 --maximum users:99', false, RRDTOOL_OUTPUT_RETURN_STDERR));
var_dump(rrdtool_execute('tune ' . $file . ' --heartbeat nosuchds:1200', false, RRDTOOL_OUTPUT_RETURN_STDERR));
var_dump(rrdtool_execute('tune /var/www/html/rra/missing.rrd --heartbeat users:1200', false, RRDTOOL_OUTPUT_RETURN_STDERR));
$item = db_fetch_cell("SELECT id FROM data_template_rrd WHERE local_data_id = 3 AND data_source_name = 'users'");
var_dump(rrdtool_function_tune(['data_source_id' => $item, 'heartbeat' => '1500', 'minimum' => '1', 'maximum' => '77', 'data-source-type' => 1, 'data-source-rename' => '']));
PHP
}

# Titles and legends with the given suffix added, drawn and measured (graphv
# reports the legend coordinates).
graph_text_setup() {
	local suffix="$1"
	SQL <<SQL || die 'The graph text setup failed.'
UPDATE graph_templates_item SET text_format = CONCAT(text_format, '$suffix')
  WHERE local_graph_id IN (1, 2, 4) AND text_format <> '';
UPDATE graph_templates_graph SET title = CONCAT('Titles', '$suffix'), title_cache = CONCAT('Titles', '$suffix')
  WHERE local_graph_id IN (1, 2, 4);
SQL
}
graph_text_driver() {
	graph_driver png "'graph_height' => 120, 'graph_width' => 400"
	wf_graphv
}
# Markup characters, an ampersand, a percent sign, quotes and accents.
setup_graph_text() { graph_text_setup ' é ñ a&b <i>x</i> 100% "q"'; }
wf_graph_text() { graph_text_driver; }
# Text in scripts the image's only fonts (DejaVu) do not cover, and right to
# left text: Pango draws missing glyphs as hex boxes and measures them.
setup_graph_scripts() { graph_text_setup ' 日本語 한국어 ไทย שלום'; }
wf_graph_scripts() { graph_text_driver; }

# The realtime poller: `create` and `update` of a per-user file. Its sample is
# the wall clock and the machine's process count, so those are masked.
setup_realtime() {
	SQL <<<"UPDATE host SET disabled='' WHERE description='Local Linux Machine'" || die 'The realtime setup failed.'
}
wf_realtime() { PHP poller_realtime.php --graph=1 --interval=10 --poller_id=1 --force; }

# --------------------------------------------------------------- comparison
# Workflows whose window is relative to the clock start from constant data.
declare -A wf_seed=([dsstats]=flat-rra [rrdcheck]=flat-rra)
# Workflows that read the wall clock (samples, or a fetch window ending now);
# those times are masked.
declare -A wf_clock=([realtime]=1 [float]=1 [rrdcheck]=1)
for name in "${selected[@]}"; do
	for tool in "${tools[@]}"; do
		printf 'Running %s with %s...\n' "$name" "$tool"
		run_workflow "$name" "$tool"
	done
done

if [[ -n "$keep_dir" ]]; then
	mkdir -p "$keep_dir"
	cp -R "$tmp/runs/." "$keep_dir/"
fi

compare_rc=0
"$python" - "$tmp/runs" "${tools[*]}" "${selected[*]}" <<'PY' || compare_rc=$?
import difflib, hashlib, os, re, struct, sys, traceback

root, tools, names = sys.argv[1], sys.argv[2].split(), sys.argv[3].split()
noise = {}


def note(kind):
    noise[kind] = noise.get(kind, 0) + 1


def read(path):
    try:
        with open(path, 'rb') as handle:
            return handle.read()
    except FileNotFoundError:
        return None


def text(data):
    return None if data is None else data.decode('utf-8', 'replace')


def scrub(value, regex, replacement, kind):
    new = re.sub(regex, replacement, value, flags=re.M)
    if new != value:
        note(kind)
    return new


def names_only(value):
    """Names Kadupul and its helpers draw at random."""
    value = scrub(value, r'spikekill\.[0-9a-f]{16}', 'spikekill.<RAND>', 'temporary names')
    value = scrub(value, r'backup\.\d+\.rrd', 'backup.<RAND>.rrd', 'temporary names')
    value = scrub(value, r'\.rrd-restore-[A-Za-z0-9]+', '.rrd-restore-<RAND>', 'temporary names')
    value = scrub(value, r'kadupul-rrd-[0-9a-f]{32}', 'kadupul-rrd-<RAND>', 'temporary names')
    value = scrub(value, r'poller_output_boost_arch_\d+', 'poller_output_boost_arch_<EPOCH>', 'temporary names')
    return value


def fetch_range(match):
    """Mask a fetch range only when it is a script's wall-clock window up to now (float: two minutes; rrdcheck: its profile's span)."""
    start, end = int(match.group(1)), int(match.group(2))
    if end - start in (120, 179700):
        note('wall-clock fetch range')
        return "'-s' '<NOW-2m>' '-e' '<NOW>'"
    return match.group(0)


def log_text(value, clock=False):
    """Text a program wrote: command logs, output and the application log."""
    # The resource summary rrdtool prints after each pipe command.
    value = scrub(value, r'OK u:\S+ s:\S+ r:\S+', 'OK u:<T> s:<T> r:<T>', 'rrdtool user/system/real times')
    # Kadupul's own log line prefix and its durations.
    value = scrub(value, r'^\d\d/\d\d/\d{4} \d\d:\d\d:\d\d - ', '<DATE> - ', 'log timestamps')
    value = scrub(value, r'\b(Time|TotalTime|RRDUser|RRDSystem|RRDReal|RUsage|took):\s*[\d.]+( MB| seconds)?',
                  r'\1:<N>', 'durations')
    value = scrub(value, r'took \d+ seconds', 'took <N> seconds', 'durations')
    # The build date of the `rrdtool -v` banner, which is the line after the copyright line.
    value = scrub(value, r'^(RRDtool \d+\.\d+\.\d+ +Copyright[^\n]*\n\s+)Compiled[^\n]*$', r'\1Compiled <DATE>',
                  'build date in the banner')
    # Kadupul's own "now" inside CDEFs that cut a graph at the present.
    value = scrub(value, r'TIME,\d{10},GT', 'TIME,<NOW>,GT', 'wall-clock in CDEF')
    value = names_only(value)
    if clock:
        # Only the timestamp of a wall-clock sample is masked; its values stay.
        value = scrub(value, r'(--template \S+ )\d{10}:', r'\1<EPOCH>:', 'wall-clock sample times')
        # The realtime poller samples the machine's process count, which moves
        # between runs.
        value = scrub(value, r"(/cache/realtime/\S+ --template proc <EPOCH>:)\d+", r'\1<N>', 'process count samples')
        value = re.sub(r"'-s' '(\d{10})' '-e' '(\d{10})'", fetch_range, value)
    return value


def db_text(value):
    value = log_text(value)
    return scrub(value, r'\b\d{4}-\d\d-\d\d \d\d:\d\d:\d\d\b', '<DATETIME>', 'database timestamps')


def steps_passed(value):
    """Replace each count of the steps passed in an unfinished row by a mark when it is what the file's own last update implies."""
    step = re.search(r'<step>(\d+)</step>', value)
    last = re.search(r'<lastupdate>(\d+)</lastupdate>', value)
    if not step or not last:
        return value
    steps = int(last.group(1)) // int(step.group(1))

    def archive(found):
        want = steps % int(found.group(1))
        return re.sub(r'<unknown_datapoints>%d</unknown_datapoints>' % want,
                      '<unknown_datapoints><AS ITS TIME IMPLIES></unknown_datapoints>', found.group(0))

    changed = re.sub(r'<pdp_per_row>(\d+)</pdp_per_row>.*?</cdp_prep>', archive, value, flags=re.S)
    if changed != value:
        note('steps passed in an unfinished row')
    return changed


def clock_dump(value):
    """A dump of the realtime poller's file: where its sample sits and the process count it took are noise."""
    value = steps_passed(value)
    value = scrub(value, r'^\s*<!--[^\n]*--> <row>(<v> NaN </v>)+</row>\n', '', 'all-NaN rows of a wall-clock file')
    value = scrub(value, r'<!--[^\n]*?\d{10} -->', '<!-- <TIME> -->', 'wall-clock row times')
    value = scrub(value, r'<lastupdate>\d+</lastupdate>', '<lastupdate><EPOCH></lastupdate>', 'wall-clock last update')
    value = scrub(value, r'<(value|unknown_sec)>[^<]*</\1>', r'<\1>-</\1>', 'wall-clock partial intervals')
    value = scrub(value, r'<last_ds>\d+</last_ds>', '<last_ds><N></last_ds>', 'process count samples')
    return scrub(value, r'<!-- \d{4}-\d\d-\d\d[^\n]*-->', '<!-- <DATE> -->', 'wall-clock last update')


def png_info(data):
    if data[:8] != b'\x89PNG\r\n\x1a\n':
        return None
    width, height = struct.unpack('>II', data[16:24])
    return 'PNG %dx%d' % (width, height)


def image_summary(name, data):
    """The structure Kadupul can read from an image; the bytes are hashed separately."""
    if name.endswith('.png'):
        return png_info(data) or 'not a PNG: %r' % data[:40]
    if name.endswith('.svg+xml') or name.endswith('.svg'):
        s = data.decode('utf-8', 'replace')
        head = re.search(r'<svg[^>]*>', s)
        shape = re.sub(r'\s+', ' ', head.group(0)) if head else 'no <svg>'
        shape = re.sub(r'(?:id|clip-path)="[^"]*"', '', shape)
        return 'SVG %s; begins %r' % (shape, s[:5])
    return None


def sha(data):
    return hashlib.sha256(data).hexdigest()


def graphv_parts(data):
    """The key=value report of graphv without its image, and the image's hash."""
    marker = re.search(rb'^image = BLOB_SIZE:(\d+)\n', data, re.M)
    if not marker:
        return data.decode('utf-8', 'replace'), sha(data)
    head = data[:marker.start()].decode('utf-8', 'replace')
    blob = data[marker.end():marker.end() + int(marker.group(1))]
    tail = data[marker.end() + int(marker.group(1)):].decode('utf-8', 'replace')
    report = head + 'image = BLOB_SIZE:<N> (%s)\n' % (png_info(blob) or 'not a PNG') + tail
    return report, sha(blob)


def artifacts(directory):
    """Everything one run observed: ({artifact: normalised text}, {image: sha256})."""
    found, pixels = {}, {}
    clock = os.path.exists(os.path.join(directory, 'clock'))
    for leaf in ('stdout', 'stderr', 'status', 'steps'):
        found[leaf] = log_text(text(read(os.path.join(directory, leaf))) or '', clock)
    found['db.txt'] = db_text(text(read(os.path.join(directory, 'state', 'db.txt'))) or '')
    state = os.path.join(directory, 'state')
    for leaf in ('rrd-argv.log', 'rrd-stdin.log', 'cacti.log', 'php-errors.jsonl'):
        found[leaf] = log_text(text(read(os.path.join(state, leaf))) or '', clock)
    # The sizes of the files left behind; the names are the contract.
    found['files.txt'] = names_only(text(read(os.path.join(state, 'files.txt'))) or '')
    for sub in ('dump', 'out'):
        folder = os.path.join(state, sub)
        if not os.path.isdir(folder):
            continue
        for entry in sorted(os.listdir(folder)):
            data = read(os.path.join(folder, entry))
            key = names_only('%s/%s' % (sub, entry))
            summary = image_summary(entry, data)
            if summary is not None:
                found[key] = summary
                pixels[key] = sha(data)
            elif entry.endswith('.graphv'):
                found[key], pixels[key] = graphv_parts(data)
            else:
                content = data.decode('utf-8', 'replace')
                if clock and entry.startswith('cache-realtime-'):
                    content = clock_dump(content)
                found[key] = content
    return found, pixels


def show(label_a, a, label_b, b, limit=12):
    lines = list(difflib.unified_diff(a.splitlines(), b.splitlines(), label_a, label_b, lineterm='', n=0))
    clipped = [l if len(l) < 300 else l[:300] + '...' for l in lines[2:limit + 2]]
    more = len(lines) - 2 - limit
    return '\n'.join('      ' + l for l in clipped) + ('\n      ... %d more diff lines' % more if more > 0 else '')


def main():
    has_oracle = 'oracle' in tools
    failed = False
    classes = {'a': 0, 'b': 0, 'p': 0, 'unclassified': 0}
    suspect = 0
    for name in names:
        runs, images = {}, {}
        for tool in tools:
            runs[tool], images[tool] = artifacts(os.path.join(root, tool, name))
        keys = sorted(set().union(*[set(r) for r in runs.values()]))
        rows, counts = [], {'a': 0, 'b': 0, 'p': 0, 'unclassified': 0}
        for key in keys:
            got = {t: runs[t].get(key) for t in tools}
            base, rondi, oracle = got['base'], got['rondi'], got.get('oracle')
            if base == rondi and (oracle is None or oracle == rondi):
                continue
            if oracle is None:
                cls = 'unclassified'
            elif rondi == oracle:
                cls = 'a'
            else:
                cls = 'b'
            rows.append((key, cls, got))
            counts[cls] += 1
        differing = {row[0] for row in rows if row[1] == 'b'}
        if has_oracle:
            for key in sorted(images['rondi']):
                if key in differing:
                    continue
                if images['rondi'][key] != images['oracle'].get(key):
                    rows.append((key, 'p', {'rondi': images['rondi'][key], 'oracle': images['oracle'].get(key)}))
                    counts['p'] += 1
        if has_oracle:
            statuses = [runs[t]['status'] for t in ('base', 'rondi', 'oracle')]
            if statuses[2] != statuses[0] and statuses[2] != statuses[1]:
                suspect += 1
        parts = ['(%s) %d' % (c, counts[c]) for c in ('a', 'b', 'p', 'unclassified') if counts[c]]
        print('%-16s %s' % (name.replace('_', '-'), 'identical' if not rows else ', '.join(parts)))
        for key, cls, got in rows:
            classes[cls] += 1
            label = {'a': '(a) 1.7.2 vs 1.11.0', 'b': '(b) RONDI vs 1.11.0',
                     'p': '(p) pixels or markup, RD-006', 'unclassified': 'unclassified'}[cls]
            print('  %-24s %s' % (key, label))
            if cls == 'a':
                print(show('base', got['base'] or '', 'rondi', got['rondi'] or ''))
            elif cls == 'b':
                print(show('oracle', got['oracle'] or '', 'rondi', got['rondi'] or ''))
            elif cls == 'p':
                print('      sha256 oracle %s' % got['oracle'])
                print('      sha256 rondi  %s' % got['rondi'])
            else:
                print(show('base', got['base'] or '', 'rondi', got['rondi'] or ''))
            if cls in ('b', 'unclassified'):
                failed = True
    print()
    print('Normalised before comparing (c, noise): ' + (', '.join('%s x%d' % kv for kv in sorted(noise.items())) or 'nothing'))
    print('Differences: (a) %d, (b) %d, (p) %d, unclassified %d' % (
        classes['a'], classes['b'], classes['p'], classes['unclassified']))
    if has_oracle and suspect * 2 > len(names):
        print('WARNING: oracle leg suspect: its exit status differed from both other legs in %d of %d workflows.' % (
            suspect, len(names)))
    return 1 if failed else 0


try:
    code = main()
except Exception:
    traceback.print_exc()
    code = 3
sys.exit(code)
PY
if ((compare_rc > 1)); then
	printf 'The comparison itself failed (exit %s); the results above are incomplete.\n' "$compare_rc" >&2
	exit 3
fi
if ((${#vacuous[@]} > 0)); then
	printf '\nVacuous workflows (they did not exercise rrdtool as expected):\n' >&2
	printf '  %s\n' "${vacuous[@]}" >&2
	exit 1
fi
exit "$compare_rc"
