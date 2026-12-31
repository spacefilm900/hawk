#!/bin/sh
# Repeat onetrue/t.set0b and measure how much earlier input the mismatch needs.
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

uname -a
if command -v sysctl >/dev/null; then
	sysctl -n machdep.cpu.brand_string 2>/dev/null || true
fi
if command -v shasum >/dev/null; then
	shasum -a 256 "$hawkr" "$inpf" "$expf"
elif command -v sha256sum >/dev/null; then
	sha256sum "$hawkr" "$inpf" "$expf"
fi
# A second pass, and on macOS a pass with the allocator scribbling freed
# and fresh memory, so a stale-byte bug shows up as something other than
# a leftover space.

pass=1
while [ "$pass" -le 3 ]; do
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
					echo "FAIL $engine pass $pass run $i"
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
		echo "$engine pass $pass failures: $fails/$runs"
	done
	pass=$((pass + 1))
done

if [ "$(uname -s)" = Darwin ]; then
	for engine in vm walk; do
		fails=0
		i=1
		while [ "$i" -le 100 ]; do
			out="/tmp/t.set0b.$engine.scribble"
			if [ "$engine" = walk ]; then
				MallocScribble=1 MallocPreScribble=1 HAWKR_VM=0 LC_ALL=C "$hawkr" -f "$awkf" "$inpf" >"$out" || true
			else
				MallocScribble=1 MallocPreScribble=1 LC_ALL=C "$hawkr" -f "$awkf" "$inpf" >"$out" || true
			fi
			if ! cmp -s "$out" "$expf"; then
				fails=$((fails + 1))
				if [ "$fails" -eq 1 ]; then
					echo "SCRIBBLE FAIL $engine"
					python3 - "$expf" "$out" <<'PY'
import sys
exp = open(sys.argv[1], "rb").read().splitlines()
got = open(sys.argv[2], "rb").read().splitlines()
for n, (a, b) in enumerate(zip(exp, got), 1):
    if a != b:
        print(f"line {n}: expected {a!r} got {b!r}")
PY
				fi
			fi
			i=$((i + 1))
		done
		echo "$engine scribble failures: $fails/100"
	done
fi

python3 - "$hawkr" "$awkf" "$inpf" "$expf" <<'PY'
import os, subprocess, pathlib, sys, tempfile
hawkr, awk, inp, exp = sys.argv[1:]
raw = pathlib.Path(inp).read_bytes()
lines = raw.splitlines()
expected = pathlib.Path(exp).read_bytes()

def run(args, data, env):
    return subprocess.run(args, input=data, capture_output=True, env=env)

for engine, extra in (("vm", {}), ("walk", {"HAWKR_VM": "0"})):
    env = os.environ.copy()
    env["LC_ALL"] = "C"
    env.update(extra)
    # Full input on stdin, and the same bytes written to a fresh file.
    stdin_bad = file_bad = 0
    stdin_sample = file_sample = None
    with tempfile.TemporaryDirectory() as tmp:
        path = pathlib.Path(tmp) / "t.set0b.in"
        path.write_bytes(raw)
        for _ in range(100):
            p = run([hawkr, "-f", awk], raw, env)
            if p.stdout != expected:
                stdin_bad += 1
                stdin_sample = p.stdout
            p = run([hawkr, "-f", awk, str(path)], None, env)
            if p.stdout != expected:
                file_bad += 1
                file_sample = p.stdout
    print(f"full stdin {engine}: {stdin_bad}/100 sample_differs={stdin_sample is not None}")
    print(f"full file {engine}: {file_bad}/100 sample_differs={file_sample is not None}")

    # Prefixes: does the mismatch need the records before the passwd lines?
    for n in (2, 50, 139, 140, 144, 147):
        prefix = b"\n".join(lines[:n]) + b"\n"
        want = b"\n".join(expected.splitlines()[: n * 3]) + b"\n"
        bad = 0
        sample = None
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "prefix.in"
            path.write_bytes(prefix)
            for _ in range(200):
                p = run([hawkr, "-f", awk, str(path)], None, env)
                if p.stdout != want:
                    bad += 1
                    sample = p.stdout
        print(f"prefix {engine} {n}: {bad}/200 sample={sample!r}")

    # Same one-field record, but after 139 copies of the preceding line.
    history = (lines[138] + b"\n") * 139 + lines[139] + b"\n"
    bad = 0
    sample = None
    with tempfile.TemporaryDirectory() as tmp:
        path = pathlib.Path(tmp) / "history.in"
        path.write_bytes(history)
        for _ in range(200):
            p = run([hawkr, "-f", awk, str(path)], None, env)
            # 139 records print "sidor" three times, then three empty lines.
            want = b"sidor\n" * (139 * 3) + b"\n\n\n"
            if p.stdout != want:
                bad += 1
                sample = p.stdout[-20:]
    print(f"history {engine}: {bad}/200 sample_tail={sample!r}")

    for n in (1, 2, 4, 8, 16, 32, 64, 100, 139):
        history = (lines[138] + b"\n") * n + lines[139] + b"\n"
        want = b"sidor\n" * (n * 3) + b"\n\n\n"
        bad = 0
        for _ in range(80):
            p = run([hawkr, "-f", awk], history, env)
            if p.stdout != want:
                bad += 1
        print(f"history-len {engine} {n}: {bad}/80")

    trace_awk = pathlib.Path("/tmp/t.set0b.trace.awk")
    trace_awk.write_text(
        "function dump(tag) {\n"
        "  printf \"%s NR=%d NF=%d len=%d $0=[%s] $1=[%s] $2=[%s]\\n\", tag, NR, NF, length($0), $0, $1, $2 > \"/dev/stderr\"\n"
        "}\n"
        "{ dump(\"before1\"); x=$1 = $0 = $2; dump(\"after1\"); print }\n"
        "{ dump(\"before2\"); $0 = $2 = $1; dump(\"after2\"); print }\n"
        "{ dump(\"before3\"); $(0) = $(2) = $(1); dump(\"after3\"); print }\n"
    )
    history = (lines[138] + b"\n") * 139 + lines[139] + b"\n"
    want = b"sidor\n" * (139 * 3) + b"\n\n\n"
    traced = 0
    for _ in range(80):
        p = run([hawkr, "-f", str(trace_awk)], history, env)
        if p.stdout != want:
            err = p.stderr.decode("utf-8", "replace").splitlines()
            print(f"trace {engine} failing run, last lines:")
            print("\n".join(err[-12:]))
            traced = 1
            break
    if not traced:
        print(f"trace {engine}: no failing run in 80")

# Pointer identity of an empty string and a one-byte record buffer.
probe = pathlib.Path("/tmp/hawkr-ptr-probe.rs")
probe.write_text(
    "fn main() {\n"
    "    let mut same_empty = 0;\n"
    "    let mut same_space = 0;\n"
    "    for _ in 0..10000 {\n"
    "        let empty: std::rc::Rc<[u8]> = std::rc::Rc::from(&b\"\"[..]);\n"
    "        let mut rec = Vec::new();\n"
    "        rec.push(b' ');\n"
    "        let blank: Vec<u8> = Vec::new();\n"
    "        if empty.as_ptr() == blank.as_ptr() { same_empty += 1; }\n"
    "        if empty.as_ptr() == rec.as_ptr() { same_space += 1; }\n"
    "    }\n"
    "    println!(\"empty rc ptr == empty vec ptr: {same_empty}/10000\");\n"
    "    println!(\"empty rc ptr == space vec ptr: {same_space}/10000\");\n"
    "}\n"
)
subprocess.check_call(["rustc", str(probe), "-o", "/tmp/hawkr-ptr-probe"])
subprocess.check_call(["/tmp/hawkr-ptr-probe"])
PY
