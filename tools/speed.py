#!/usr/bin/env python3
"""Time hawkr against gawk 5.3.2 and the other installed awks.

usage:
  tools/speed.py [--runs N] [--hawkr PATH] [--baseline PATH]

The Shakespeare text is not in this repository. The harness looks for the
awk-volume-tests checkout in HAWKR_VOLUME_TESTS (or HAWK_VOLUME_TESTS), then ../awk-volume-tests,
then /tmp/awk-volume-tests. That checkout's fetch.sh downloads the text
and checks the pinned SHA-256. If the checkout or the text is missing,
the harness says so and does not invent a time.

Every command runs with LC_ALL=C. Times are wall-clock seconds. The
report prints every run, then the median, so a single slow run is visible.
Ratios are median(hawkr) / median(gawk 5.3.2). gawk 5.3.2 is run with its
default matcher, not --posix.
"""
import argparse
import os
import statistics
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(__file__))
import corpus  # noqa: E402  (needs the sys.path line above)

# The arithmetic loop used for the stage 1 checkpoint.  It is 5,000,000
# additions of a loop index into a scalar, then one print.
ARITH = "BEGIN { s = 0; for (i = 1; i <= 5000000; i++) s += i; print s }"

# Other workloads from the redesign plan.  The file programs use a
# generated 500,000-line input, the same shape as tools/bench.py.
FILE_PROGRAMS = [
    ("field sum", "{ s += $2 } END { print s }"),
    ("regex filter", "/[a-c]+[0-9]+x/ { n++ } END { print n }"),
    ("gsub", '{ gsub(/a/, "A"); n += length($0) } END { print n }'),
    ("whitespace NF", "{ n += NF } END { print n }"),
    # Quadratic concatenation.  20,000 lines is enough to time it without
    # making the harness take many minutes.
    ("string building", '{ s = s $1 } END { print length(s) }'),
    ("printf", '{ printf "%5.2f %d %s\\n", $3, $2, $1 }'),
]
# Same shape as tools/bench.py.  -F has to precede the program.
REGEX_FS = ["-F", "[ ]+", "{ c[$1]++ } END { for (k in c) t += c[k]; print t }"]
CALLS = "function f(x) { return x + 1 } BEGIN { s = 0; for (i = 1; i <= 1000000; i++) s += f(i); print s }"
# A real call: the body is not a single return, so the VM cannot inline it.
CALLS_REAL = "function f(x, y) { y = x + 1; return y } BEGIN { s = 0; for (i = 1; i <= 1000000; i++) s += f(i); print s }"


def trusted(path):
    """Accept a discovered path only when this user owns it and others cannot write it."""
    # The file itself must belong to this user and must not be writable
    # by anyone else.  Parent directories such as /tmp are sticky and
    # world-writable, so the walk stops at the file.
    try:
        st = os.stat(path)
    except OSError:
        return False
    return st.st_uid == os.getuid() and not (st.st_mode & 0o022)


def volume_root():
    candidates = [
        corpus.env_hawkr("HAWKR_VOLUME_TESTS", "HAWK_VOLUME_TESTS"),
        os.path.join(os.path.dirname(__file__), "..", "..", "awk-volume-tests"),
        "/tmp/awk-volume-tests",
    ]
    for path in candidates:
        if path and os.path.isfile(os.path.join(path, "volume.awk")) and trusted(path):
            return os.path.abspath(path)
    return None


def ensure_shakespeare(root):
    body = os.path.join(root, "data", "shakespeare_body.txt")
    rev = os.path.join(root, "data", "shakespeare_reversed.txt")
    if os.path.isfile(body) and os.path.isfile(rev):
        return body, rev
    fetch = os.path.join(root, "fetch.sh")
    if not os.path.isfile(fetch):
        return None
    subprocess.run(["bash", fetch], cwd=root, check=False)
    if os.path.isfile(body) and os.path.isfile(rev):
        return body, rev
    return None


def version(cmd):
    try:
        p = subprocess.run(cmd + ["--version"], capture_output=True, text=True)
    except OSError:
        return "missing"
    text = (p.stdout or p.stderr).splitlines()
    return text[0] if text else "unknown"


def run_once(cmd, env):
    t = time.perf_counter()
    p = subprocess.run(cmd, capture_output=True, env=env)
    dt = time.perf_counter() - t
    return dt, p.returncode, p.stdout, p.stderr


def measure(label, cmd, env, runs, expect=None):
    times = []
    out = None
    for _ in range(runs):
        dt, rc, stdout, stderr = run_once(cmd, env)
        if rc != 0:
            err = stderr.decode("utf-8", "replace").strip()[:200]
            raise SystemExit(f"{label}: exit {rc}: {err}")
        if expect is not None and stdout != expect:
            raise SystemExit(f"{label}: output differed from the reference")
        if out is None:
            out = stdout
        elif stdout != out and not same_number(stdout, out):
            raise SystemExit(f"{label}: output changed between runs")
        times.append(dt)
    return times, out


def same_number(left, right):
    try:
        return float(left) == float(right)
    except ValueError:
        return False


def fmt_times(times):
    return " ".join(f"{t:.3f}" for t in times)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--hawkr", default=os.path.join(os.path.dirname(__file__), "..", "target", "release", "hawkr"))
    ap.add_argument("--baseline", default="/tmp/hawk-stage1/hawk-08ccc6e")
    ap.add_argument("--locale", default="C")
    opts = ap.parse_args()
    env = dict(os.environ, LC_ALL=opts.locale)

    awks = []
    gawk532 = "/tmp/gawk-5.3.2/bin/gawk"
    if not os.path.isfile(gawk532) or not trusted(gawk532):
        print("speed.py: gawk 5.3.2 is not at /tmp/gawk-5.3.2/bin/gawk", file=sys.stderr)
        return 2
    awks.append(("gawk 5.3.2", [gawk532]))
    if os.path.isfile(opts.baseline) and trusted(opts.baseline):
        awks.append(("hawk 08ccc6e", [opts.baseline]))
    awks.append(("hawkr", [os.path.abspath(opts.hawkr)]))
    gawk541 = "/tmp/src/gawk-5.4.1/gawk"
    if os.path.isfile(gawk541) and trusted(gawk541):
        awks.append(("gawk 5.4.1", [gawk541]))
    if os.path.isfile("/usr/bin/mawk"):
        awks.append(("mawk", ["/usr/bin/mawk"]))

    print("versions:", flush=True)
    for name, cmd in awks:
        print(f"  {name}: {version(cmd)}")
    print("gawk matcher: default (not --posix)")
    print(f"runs: {opts.runs}; LC_ALL={opts.locale}; times are seconds")
    print(f"arithmetic loop: {ARITH}")

    root = volume_root()
    if root is None:
        print("speed.py: awk-volume-tests checkout not found; Shakespeare times omitted")
        inputs = None
    else:
        inputs = ensure_shakespeare(root)
        if inputs is None:
            print("speed.py: Shakespeare text missing and fetch.sh did not produce it; times omitted")

    rows = []
    if inputs is not None:
        body, rev = inputs
        prog = os.path.join(root, "volume.awk")
        rows.append(("shakespeare body", lambda cmd: cmd + ["-f", prog, body]))
        rows.append(("shakespeare reversed", lambda cmd: cmd + ["-f", prog, rev]))
    rows.append(("arithmetic", lambda cmd: cmd + [ARITH]))
    rows.append(("function calls", lambda cmd: cmd + [CALLS]))
    rows.append(("real calls", lambda cmd: cmd + [CALLS_REAL]))

    cache = os.path.join(os.path.expanduser("~"), ".cache", "hawkr-stage1")
    os.makedirs(cache, mode=0o700, exist_ok=True)
    data = os.path.join(cache, "bench-lines.txt")
    def line_count(path):
        if not os.path.isfile(path):
            return -1
        with open(path) as f:
            return sum(1 for _ in f)

    if line_count(data) != 500_000:
        import random
        rng = random.Random(1)
        words = ["alpha", "beta", "gamma", "delta", "abc123x", "foo", "bar", "zeta99"]
        tmp = data + ".tmp"
        if os.path.exists(tmp):
            os.remove(tmp)
        with open(tmp, "x") as f:
            for _ in range(500_000):
                f.write(f"{rng.choice(words)} {rng.randint(1, 1000)} {rng.random() * 100:.4f} {rng.choice(words)}\n")
        os.replace(tmp, data)
    small = os.path.join(cache, "bench-lines-20k.txt")
    if line_count(small) != 20_000:
        tmp = small + ".tmp"
        if os.path.exists(tmp):
            os.remove(tmp)
        with open(data) as src, open(tmp, "x") as dst:
            for i, line in enumerate(src):
                if i >= 20_000:
                    break
                dst.write(line)
        os.replace(tmp, small)
    for name, program in FILE_PROGRAMS:
        path = small if name == "string building" else data
        # printf writes one line per record; 20,000 lines keeps the harness short.
        if name == "printf":
            path = small
        rows.append((name, lambda cmd, program=program, path=path: cmd + [program, path]))
    rows.append(
        (
            "regex FS + arrays",
            lambda cmd, path=data: cmd + REGEX_FS + [path],
        )
    )

    print()
    print(f"{'workload':22} {'awk':14} {'median':>8} {'min':>8} {'ratio':>8}  runs")
    medians = {}
    for name, build in rows:
        # Interleave the engines: one run of each, then the next round.
        # A slow patch of machine load then hits every awk, not just one.
        samples = {awk_name: [] for awk_name, _ in awks}
        expect = None
        for _ in range(opts.runs):
            for awk_name, cmd in awks:
                try:
                    times, out = measure(f"{awk_name} {name}", build(cmd), env, 1, expect)
                except SystemExit as err:
                    # mawk's UTF-8 Shakespeare output differs from gawk.
                    # That is not a hawkr failure; skip that awk for this row.
                    if (
                        awk_name == "hawkr"
                        or awk_name.startswith("hawk ")
                        or awk_name == "gawk 5.3.2"
                    ):
                        raise
                    print(err, flush=True)
                    samples[awk_name] = None
                    continue
                if samples[awk_name] is not None:
                    samples[awk_name].extend(times)
                if awk_name == "gawk 5.3.2" and expect is None:
                    expect = out
        base = statistics.median(samples["gawk 5.3.2"])
        for awk_name, _ in awks:
            times = samples[awk_name]
            if not times:
                continue
            ratio = statistics.median(times) / base
            medians[(name, awk_name)] = statistics.median(times)
            print(
                f"{name:22} {awk_name:14} {statistics.median(times):8.3f} {min(times):8.3f} {ratio:8.2f}  {fmt_times(times)}",
                flush=True,
            )
        print()
    return 0


if __name__ == "__main__":
    sys.exit(main())
