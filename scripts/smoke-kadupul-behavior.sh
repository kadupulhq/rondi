#!/usr/bin/env bash
# Runs Kadupul's Docker behaviour suite twice, once with the RRDtool its test
# image installs and once with Rondi behind the same recording shim, and
# compares what the two runs observed, scenario by scenario.
#
# The suite drives the database-backed poller (`poller.php` creating and
# updating files through an `rrdtool -` pipe), the installer, the CLI and the
# web UI. It does not render graphs, export data or run maintenance.
#
# Two things in the copy of Kadupul are changed, for both runs or for the
# second: the harness's exec helper sets the usual umask (see below), and the
# test image's rrdtool shim is pointed at Rondi for the second run.
#
# KADUPUL_ROOT   a Kadupul repository (bare or not); default ../kadupul
# KADUPUL_REF    the commit to test; default HEAD
# RONDI_LINUX_BIN  a `rondi` executable built for the Docker host's Linux
#                  platform (required)
# PYTHON         the interpreter for Kadupul's harness; default python3
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
kadupul_root="$(cd "${KADUPUL_ROOT:-$repo_root/../kadupul}" && pwd)"
kadupul_ref="${KADUPUL_REF:-HEAD}"
rondi_bin="${RONDI_LINUX_BIN:-}"
python="${PYTHON:-python3}"

if [[ -z "$rondi_bin" || ! -f "$rondi_bin" ]]; then
	printf 'Set RONDI_LINUX_BIN to a Linux rondi executable.\n' >&2
	exit 2
fi
for tool in docker git "$python"; do
	if ! command -v "$tool" >/dev/null; then
		printf 'Not found: %s\n' "$tool" >&2
		exit 2
	fi
done
if ! git -C "$kadupul_root" rev-parse --verify --quiet "$kadupul_ref^{commit}" >/dev/null; then
	printf 'Not a Kadupul commit: %s in %s\n' "$kadupul_ref" "$kadupul_root" >&2
	exit 2
fi

tmp="$(mktemp -d "${TMPDIR:-/tmp}/rondi-kadupul-behavior.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
# A clone, not an archive: Kadupul's archives leave its tests out.
commit="$(git -C "$kadupul_root" rev-parse --verify "$kadupul_ref^{commit}")"
git clone --quiet --shared --no-checkout "$kadupul_root" "$tmp/kadupul"
cd "$tmp/kadupul"
git checkout --quiet --detach "$commit"

harness=tests/Support/Behavior/harness.py
dockerfile=tests/behavior/Dockerfile

# Some Docker runtimes start `exec` sessions with umask 0. Kadupul's
# installer then creates a world-writable cache directory and refuses it, so
# every exec session of the harness is given the usual umask.
"$python" - "$harness" <<'PY'
import sys
path = sys.argv[1]
text = open(path).read()
old = "return self.compose('exec', '-T', '-u', 'www-data', 'web', *args, check=check)"
new = ("return self.compose('exec', '-T', '-u', 'www-data', 'web', "
       "'sh', '-c', 'umask 022; exec \"$@\"', 'sh', *args, check=check)")
if text.count(old) != 1:
    sys.exit("Kadupul's harness changed: the exec helper was not found")
open(path, 'w').write(text.replace(old, new))
PY

observations=tests/behavior/results/kadupul/observations.json

run() {
	local label="$1" status=0
	# A run that dies early must not leave the other run's file to be read.
	rm -f "$observations"
	"$python" "$harness" run --target kadupul --project "rondi-behavior-$label" \
		>"$tmp/$label.log" 2>&1 || status=$?
	# 1 means a scenario differs from Kadupul's committed goldens, which is
	# Kadupul's concern; anything else means the run did not finish.
	if ((status > 1)); then
		tail -n 20 "$tmp/$label.log" >&2
		printf 'The %s run failed with status %s.\n' "$label" "$status" >&2
		exit 2
	fi
	if [[ ! -f "$observations" ]]; then
		tail -n 20 "$tmp/$label.log" >&2
		printf 'The %s run wrote no observations.\n' "$label" >&2
		exit 2
	fi
	cp "$observations" "$tmp/$label.json"
	# The harness removes its containers and volumes; the images it built
	# would stay.
	local image
	for image in $(docker image ls -q \
		--filter "label=com.docker.compose.project=rondi-behavior-$label" | sort -u); do
		docker image rm "$image" >/dev/null 2>&1 || true
	done
}

run base

if ! grep -q '/usr/bin/rrdtool.real' "$dockerfile"; then
	printf "Kadupul's test image changed: the rrdtool shim was not found\n" >&2
	exit 2
fi
mkdir rondi-bin
cp "$rondi_bin" rondi-bin/rondi
cat >>"$dockerfile" <<'DOCKER'

COPY rondi-bin/rondi /opt/rondi/rrdtool
RUN chmod 0755 /opt/rondi/rrdtool \
    && sed -i 's#/usr/bin/rrdtool.real "\$@"#/opt/rondi/rrdtool "$@"#g' /usr/bin/rrdtool \
    && grep -q '/opt/rondi/rrdtool "\$@"' /usr/bin/rrdtool \
    && ! grep -q 'rrdtool.real "\$@"' /usr/bin/rrdtool \
    && ln -s /opt/rondi/rrdtool /opt/rondi/rondi \
    && /opt/rondi/rondi --version | grep -q '^rondi '
DOCKER

run rondi

"$python" - "$tmp/base.json" "$tmp/rondi.json" <<'PY'
import difflib, json, sys
base, rondi = (json.load(open(path)) for path in sys.argv[1:3])
for name, run in (("base", base), ("rondi", rondi)):
    if not run.get("complete"):
        sys.exit(f"The {name} run is incomplete: {run.get('error')}")
ours, theirs = rondi["scenarios"], base["scenarios"]
calls = sum(len(s.get("rrd_calls", [])) for s in ours.values() if isinstance(s, dict))
if calls == 0:
    sys.exit("The Rondi run recorded no rrdtool calls")
names = set(ours) | set(theirs)
different = sorted(
    name for name in names
    if json.dumps(ours.get(name), sort_keys=True) != json.dumps(theirs.get(name), sort_keys=True)
)
def lines(value):
    return json.dumps(value, indent=1, sort_keys=True).splitlines()
for name in different:
    print(f"DIFFERENT {name}")
    print("\n".join(difflib.unified_diff(
        lines(theirs.get(name)), lines(ours.get(name)), "base", "rondi", lineterm="", n=1)))
print(f"{len(names) - len(different)} of {len(names)} scenarios identical; "
      f"{calls} recorded rrdtool calls in the Rondi run")
sys.exit(1 if different else 0)
PY
