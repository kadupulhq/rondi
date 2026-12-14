#!/usr/bin/env bash
# Runs the test scripts RRDtool ships in its `tests/` directory twice, once
# with RRDtool's own executables and once with Rondi under the same names,
# and compares the two runs script by script.
#
# The scripts are used as they are, as a black box: nothing of them is kept in
# this repository. They are run in the three styles RRDtool's own harness
# knows: direct, through an rrdcached on a Unix socket, and through one on
# TCP.
#
# A script counts against Rondi when it passes with RRDtool and fails with
# Rondi. Such a script must be listed in the expectations file with its
# reason, and a listed script that passes is an error too, so the list cannot
# go stale. The file also lists the scripts RRDtool itself is expected not to
# pass here (`oracle-fails`): they say nothing about Rondi, but RRDtool failing
# any other script, or passing a listed one, is an error, because a broken
# environment would otherwise turn scripts into silently uncompared ones.
#
# usage: upstream-tests.sh TESTS_DIR
#
# TESTS_DIR      the `tests` directory of an unpacked RRDtool release
# RONDI_BIN      a `rondi` executable (required)
# ORACLE_BINDIR  the directory holding RRDtool's `rrdtool` and `rrdcached`;
#                default: where `rrdtool` is found on PATH
# EXPECTATIONS   default: upstream-tests.expected next to this script
# TEST_TIMEOUT   seconds allowed for one script; default 300
# KEEP_WORK      a directory to leave the logs and files in, in a fresh
#                subdirectory of it; default: a temporary directory removed on
#                exit
#
# Needs GNU coreutils (`readlink -f`, `timeout`, `od`) and /proc, and perl and
# python3, which the scripts themselves use.
set -euo pipefail

if [[ $# -ne 1 ]]; then
	printf 'usage: %s TESTS_DIR\n' "$0" >&2
	exit 64
fi
tests_dir="$(cd "$1" && pwd)"
script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
expectations="${EXPECTATIONS:-$script_dir/upstream-tests.expected}"
test_timeout="${TEST_TIMEOUT:-300}"
rondi_bin="${RONDI_BIN:-}"

if [[ -z "$rondi_bin" || ! -x "$rondi_bin" ]]; then
	printf 'Set RONDI_BIN to a rondi executable.\n' >&2
	exit 2
fi
rondi_bin="$(readlink -f -- "$rondi_bin")"
oracle_bindir="${ORACLE_BINDIR:-}"
if [[ -z "$oracle_bindir" ]]; then
	if ! oracle="$(command -v rrdtool)"; then
		printf 'rrdtool is not on PATH; set ORACLE_BINDIR.\n' >&2
		exit 2
	fi
	oracle_bindir="$(dirname "$oracle")"
fi
for tool in rrdtool rrdcached; do
	if [[ ! -x "$oracle_bindir/$tool" ]]; then
		printf 'Not an executable: %s\n' "$oracle_bindir/$tool" >&2
		exit 2
	fi
done
for tool in perl python3 timeout; do
	if ! command -v "$tool" >/dev/null; then
		printf 'Not found: %s\n' "$tool" >&2
		exit 2
	fi
done
if [[ ! -f "$tests_dir/functions" || ! -f "$tests_dir/Makefile.am" ]]; then
	printf 'Not an RRDtool tests directory: %s\n' "$tests_dir" >&2
	exit 2
fi
if [[ ! -f "$expectations" ]]; then
	printf 'No expectations file: %s\n' "$expectations" >&2
	exit 2
fi

# The scripts to run are the ones RRDtool's own `make check` runs, in its
# order: the TESTS assignment of the directory's Makefile.am.
mapfile -t tests < <(
	awk '
		/^TESTS[ \t]*=/ { on = 1; sub(/^TESTS[ \t]*=/, "") }
		on {
			more = /\\[ \t]*$/
			sub(/\\[ \t]*$/, "")
			n = split($0, word, /[ \t]+/)
			for (i = 1; i <= n; i++) if (word[i] != "") print word[i]
			if (!more) exit
		}
	' "$tests_dir/Makefile.am"
)
if [[ ${#tests[@]} -eq 0 ]]; then
	printf 'No TESTS in %s\n' "$tests_dir/Makefile.am" >&2
	exit 2
fi
for name in "${tests[@]}"; do
	if [[ ! -f "$tests_dir/$name" ]]; then
		printf 'Listed in TESTS but missing: %s\n' "$name" >&2
		exit 2
	fi
done

styles=(direct rrdcached-unix rrdcached-tcp)

# Expectations, two kinds of line, each with a reason after `#` (required):
#   STYLE SCRIPT               Rondi is expected to fail a script RRDtool passes
#   oracle-fails STYLE SCRIPT  RRDtool is expected not to pass a script here
# Parsed before anything runs, so a mistake is found at once.
declare -A expected=() oracle_expected=()
parse_error() {
	printf '%s:%d: %s: %s\n' "$expectations" "$1" "$2" "$3" >&2
	exit 2
}
line_no=0
while IFS= read -r line || [[ -n "$line" ]]; do
	line_no=$((line_no + 1))
	line="${line%$'\r'}"
	raw="$line"
	read -r -a field <<<"${line%%#*}"
	[[ ${#field[@]} -eq 0 ]] && continue
	reason="${line#*#}"
	if [[ "$line" != *'#'* || "$reason" != *[![:space:]]* ]]; then
		parse_error "$line_no" "a reason after '#' is required" "$raw"
	fi
	kind=rondi
	if [[ "${field[0]}" == oracle-fails ]]; then
		kind=oracle
		field=("${field[@]:1}")
	fi
	if [[ ${#field[@]} -ne 2 ]]; then
		parse_error "$line_no" "expected 'STYLE SCRIPT' or 'oracle-fails STYLE SCRIPT', then an optional '# reason'" "$raw"
	fi
	style="${field[0]}" name="${field[1]}"
	if [[ " ${styles[*]} " != *" $style "* ]]; then
		parse_error "$line_no" "unknown style '$style' (one of: ${styles[*]})" "$raw"
	fi
	if [[ " ${tests[*]} " != *" $name "* ]]; then
		parse_error "$line_no" "unknown script '$name' (not in TESTS)" "$raw"
	fi
	key="$style $name"
	if [[ -n "${expected[$key]:-}${oracle_expected[$key]:-}" ]]; then
		parse_error "$line_no" "listed twice" "$raw"
	fi
	if [[ "$kind" == oracle ]]; then oracle_expected[$key]=1; else expected[$key]=1; fi
done <"$expectations"

if [[ -n "${KEEP_WORK:-}" ]]; then
	mkdir -p "$KEEP_WORK"
	# Always a fresh subdirectory, so that nothing of the caller's is removed
	# or replaced, wherever KEEP_WORK points.
	work="$(mktemp -d "$(cd "$KEEP_WORK" && pwd)/rondi-upstream-tests.XXXXXX")"
	printf 'Logs and files are kept in %s\n' "$work" >&2
else
	work="$(mktemp -d "${TMPDIR:-/tmp}/rondi-upstream-tests.XXXXXX")"
fi
trap 'reap; if [[ -z "${KEEP_WORK:-}" ]]; then rm -rf "$work"; fi' EXIT

# Every script runs with this variable in its environment, and so do the
# daemons it starts, which keep their environment when they fork. It is not in
# the runner's own environment.
run_var=RONDI_UPSTREAM_TESTS_RUN
run_token="$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')"
if [[ ${#run_token} -ne 32 ]]; then
	printf 'Could not make a run token.\n' >&2
	exit 2
fi

# The runner and its ancestors, which the sweep never touches.
declare -A protected=()
pid=$$
while [[ "$pid" =~ ^[0-9]+$ && "$pid" -gt 0 && -z "${protected[$pid]:-}" ]]; do
	protected[$pid]=1
	# Field 4 of /proc/PID/stat, after the command name, which may hold spaces.
	# A failed read ends the walk; it must not end the runner (set -e).
	read -r stat 2>/dev/null <"/proc/$pid/stat" || break
	stat="${stat##*) }"
	read -r _ pid _ <<<"$stat"
done
protected[$BASHPID]=1

# Kills every process that carries this run's marker: a daemon a script left
# behind would hold the next script's socket or port. Processes are chosen by
# the marker alone, never by a path, so nothing outside this run is touched,
# whatever KEEP_WORK points at. Needs /proc.
reap() {
	local dir pid
	for dir in /proc/[0-9]*; do
		pid="${dir#/proc/}"
		[[ -n "${protected[$pid]:-}" ]] && continue
		# The process may exit, or not be readable, while it is looked at.
		# -z: the entries of the environment are separated by NUL, not newline.
		grep -qazxF "$run_var=$run_token" "$dir/environ" 2>/dev/null || continue
		kill -KILL "$pid" 2>/dev/null || true
	done
}

# One run: every script, in order, in one copy of the directory, as
# `make check` does. The harness finds the executables under
# $TOP_BUILDDIR/src, so each subject gets a directory of that shape.
run_suite() {
	local subject="$1" style="$2" rrdtool="$3" rrdcached="$4"
	local root="$work/$subject/$style"
	rm -rf "$root"
	mkdir -p "$root/src" "$root/logs"
	ln -s "$rrdtool" "$root/src/rrdtool"
	ln -s "$rrdcached" "$root/src/rrdcached"
	cp -R "$tests_dir" "$root/tests"
	local name status tests_style=
	if [[ "$style" != direct ]]; then
		tests_style="$style"
		# The harness serves this directory from its daemon and reads the
		# expected files from it as well.
		cp -R "$tests_dir" "$root/tests/cached"
	fi
	for name in "${tests[@]}"; do
		status=0
		(
			cd "$root/tests"
			env -u RRDTOOL -u RRDCACHED -u RRDCACHED_ADDRESS -u RRDCACHED_STRIPPATH \
				-u VERBOSE -u INTERACTIVE -u CONTINUE \
				"$run_var=$run_token" \
				BASEDIR="$root/tests" BUILDDIR="$root/tests" TOP_BUILDDIR="$root" \
				TESTS_STYLE="$tests_style" \
				timeout --kill-after=10 "$test_timeout" bash "./$name"
		) >"$root/logs/$name.log" 2>&1 </dev/null || status=$?
		reap
		case "$status" in
			0) printf 'pass\n' ;;
			77) printf 'skip\n' ;;
			124 | 137) printf 'timeout\n' ;;
			*) printf 'fail\n' ;;
		esac >"$root/logs/$name.result"
	done
}

for style in "${styles[@]}"; do
	run_suite rrdtool "$style" "$oracle_bindir/rrdtool" "$oracle_bindir/rrdcached"
	run_suite rondi "$style" "$rondi_bin" "$rondi_bin"
done

# Each failure is "SUBJECT STYLE SCRIPT": the subject's log is shown.
failures=()
compared=0
printf '%-16s %-34s %-9s %-9s %s\n' STYLE SCRIPT RRDTOOL RONDI VERDICT
for style in "${styles[@]}"; do
	for name in "${tests[@]}"; do
		oracle_result="$(<"$work/rrdtool/$style/logs/$name.result")"
		rondi_result="$(<"$work/rondi/$style/logs/$name.result")"
		key="$style $name"
		if [[ "$oracle_result" != pass ]]; then
			if [[ -n "${oracle_expected[$key]:-}" ]]; then
				verdict='not compared: RRDtool is expected not to pass it'
			else
				verdict='RRDTOOL FAILS: not listed as oracle-fails'
				failures+=("rrdtool $key")
			fi
			if [[ -n "${expected[$key]:-}" ]]; then
				verdict='STALE: listed, but RRDtool does not pass it'
				failures+=("rondi $key")
			fi
		elif [[ -n "${oracle_expected[$key]:-}" ]]; then
			verdict='STALE: listed as oracle-fails, but RRDtool passes it'
			failures+=("rrdtool $key")
		elif [[ "$rondi_result" == pass ]]; then
			compared=$((compared + 1))
			verdict=ok
			if [[ -n "${expected[$key]:-}" ]]; then
				verdict='STALE: listed, but Rondi passes it'
				failures+=("rondi $key")
			fi
		else
			compared=$((compared + 1))
			if [[ -n "${expected[$key]:-}" ]]; then
				verdict='known difference'
			else
				verdict=DIFFERENT
				failures+=("rondi $key")
			fi
		fi
		printf '%-16s %-34s %-9s %-9s %s\n' "$style" "$name" "$oracle_result" "$rondi_result" "$verdict"
	done
done

# A run in which RRDtool passes nothing would compare nothing and still end
# well, so it is a failure of the harness.
if [[ "$compared" -eq 0 ]]; then
	printf 'RRDtool passed none of its own scripts; nothing was compared.\n' >&2
	exit 1
fi
if [[ ${#failures[@]} -gt 0 ]]; then
	for entry in "${failures[@]}"; do
		read -r subject style name <<<"$entry"
		log="$work/$subject/$style/logs/$name.log"
		if [[ -f "$log" ]]; then
			printf '\n===== %s %s, %s: last lines of the log =====\n' "$style" "$name" "$subject"
			tail -n 60 "$log"
		fi
	done
	printf '\n%d problems; %d scripts were compared.\n' "${#failures[@]}" "$compared" >&2
	exit 1
fi
printf '\n%d scripts compared; all as expected.\n' "$compared"
