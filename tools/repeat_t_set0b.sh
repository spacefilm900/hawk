#!/bin/sh
# Repeat onetrue/t.set0b and a few isolated records.
# Used by CI while the intermittent macOS mismatch is under investigation.
# Usage: tools/repeat_t_set0b.sh [runs]
set -eu

runs=${1:-500}
root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
hawkr="$root/target/release/hawkr"
awkf="$root/tests/corpus/onetrue/t.set0b.awk"
inpf="$root/tests/corpus/onetrue/t.set0b.in"
expf="$root/tests/corpus/onetrue/t.set0b.out"

if [ ! -x "$hawkr" ]; then
	echo "no release binary at $hawkr" >&2
	exit 2
fi

for engine in vm walk; do
	fails=0
	saved=0
	i=1
	while [ "$i" -le "$runs" ]; do
		out="/tmp/t.set0b.$engine.out"
		if [ "$engine" = walk ]; then
			HAWKR_VM=0 LC_ALL=C "$hawkr" -f "$awkf" "$inpf" >"$out" || true
		else
			LC_ALL=C "$hawkr" -f "$awkf" "$inpf" >"$out" || true
		fi
		if ! cmp -s "$out" "$expf"; then
			fails=$((fails + 1))
			if [ "$saved" -eq 0 ]; then
				saved=1
				echo "FAIL $engine run $i"
				diff -u "$expf" "$out" || true
				python3 - "$expf" "$out" <<'PY'
import sys
exp = open(sys.argv[1], "rb").read().splitlines()
got = open(sys.argv[2], "rb").read().splitlines()
print("expected lines", len(exp), "got lines", len(got))
for n, (a, b) in enumerate(zip(exp, got), 1):
    if a != b:
        print(f"line {n}: expected {a!r} got {b!r}")
if len(exp) != len(got):
    print("length mismatch")
PY
			fi
		fi
		i=$((i + 1))
	done
	echo "$engine failures: $fails/$runs"
done

python3 - "$hawkr" "$awkf" "$inpf" <<'PY'
import os, subprocess, pathlib, sys
hawkr, awk, inp = sys.argv[1:]
lines = pathlib.Path(inp).read_bytes().splitlines()
cases = {
    "rec1": lines[0] + b"\n",
    "rec2": lines[1] + b"\n",
    "rec140": lines[139] + b"\n",
    "rec139-140": lines[138] + b"\n" + lines[139] + b"\n",
    "rec144": lines[143] + b"\n",
    "rec146": lines[145] + b"\n",
}
for engine, extra in (("vm", {}), ("walk", {"HAWKR_VM": "0"})):
    env = os.environ.copy()
    env["LC_ALL"] = "C"
    env.update(extra)
    for name, data in cases.items():
        bad = 0
        sample = None
        for _ in range(200):
            p = subprocess.run([hawkr, "-f", awk], input=data, capture_output=True, env=env)
            if name == "rec139-140":
                ok = p.stdout == b"sidor\nsidor\nsidor\n\n\n\n"
            else:
                ok = p.stdout == b"\n\n\n"
            if not ok:
                bad += 1
                sample = p.stdout
        print(f"isolated {engine} {name}: {bad}/200 bad sample={sample!r}")
PY
