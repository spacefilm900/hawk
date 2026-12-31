#!/usr/bin/env python3
"""Flag a hawkr build that is noticeably slower than another build.

usage:
  tools/slowdown.py --base PATH --head PATH [--runs N] [--threshold R]
                    [--warn-only]
  tools/slowdown.py --base-rev REV [--head PATH] [--runs N]

GitHub runners are noisy, so this harness does not trust a single timing.
It builds nothing by itself when both binaries are given.  When --base-rev
is given, it builds that revision in a temporary git worktree and builds
the current tree, then compares the two release binaries.

The workloads are the ones in tools/speed.py and tools/bench.py that do
not need Shakespeare or another awk: arithmetic, function calls, and the
usual file programs on a generated input.  Each round runs the base
binary and then the head binary, so a slow patch of machine load hits
both.  The score for a workload is the median of the per-round ratios
head_time / base_time.  A shared slow round then cancels out.

A workload is judged only when the base median is at least 0.05 seconds.
File inputs are sized so each GitHub base median is about 0.3 seconds or
more.  It is a slowdown when the paired ratio is at least --threshold
(default 1.20).  The 0.03 second floor is only a noise guard: on a
0.3 second run, 20% is already 0.06 seconds, so the 20% bar decides.
If any workload looks slow, those workloads are measured again; the run
fails only when the second measurement still looks slow.  --warn-only
prints the same report and still exits 0.

Times are wall-clock seconds.  Every command runs with LC_ALL=C.
"""

from __future__ import annotations

import argparse
import os
import random
import shutil
import statistics
import subprocess
import sys
import tempfile
from dataclasses import dataclass


# Default: 20% slower on the paired median, after a confirming re-run.
DEFAULT_THRESHOLD = 1.20
# Do not judge a program whose base median is shorter than this.
MIN_BASE_SECONDS = 0.05
# Noise guard only.  Workloads are sized so a 20% slowdown is larger
# than this, and the 20% bar is the one that decides.
MIN_DELTA_SECONDS = 0.03
DEFAULT_RUNS = 9

# Arithmetic loop from tools/speed.py, lengthened so one run lasts long
# enough to time.  5,000,000 additions is about 0.16 s on a quiet machine.
ARITH = "BEGIN { s = 0; for (i = 1; i <= 20000000; i++) s += i; print s }"
CALLS = (
    "function f(x) { return x + 1 } "
    "BEGIN { s = 0; for (i = 1; i <= 4000000; i++) s += f(i); print s }"
)
CALLS_REAL = (
    "function f(x, y) { y = x + 1; return y } "
    "BEGIN { s = 0; for (i = 1; i <= 4000000; i++) s += f(i); print s }"
)

# File programs from tools/speed.py and tools/bench.py.  The input size
# is chosen per program so a run is long enough to time.
FILE_PROGRAMS = [
    ("field sum", "{ s += $2 } END { print s }", "large"),
    ("regex filter", "/[a-c]+[0-9]+x/ { n++ } END { print n }", "large"),
    ("gsub", '{ gsub(/a/, "A"); n += length($0) } END { print n }', "large"),
    ("whitespace NF", "{ n += NF } END { print n }", "large"),
    ("string building", '{ s = s $1 } END { print length(s) }', "small"),
    ("printf", '{ printf "%5.2f %d %s\\n", $3, $2, $1 }', "printf"),
]
# Same shape as tools/bench.py.  -F has to precede the program.
REGEX_FS = ["-F", "[ ]+", "{ c[$1]++ } END { for (k in c) t += c[k]; print t }"]

# Names the unit tests expect to see.  Each row is (name, kind).
WORKLOADS = (
    [("arithmetic", "arith"), ("function calls", "calls"), ("real calls", "real")]
    + [(name, "file") for name, _prog, _size in FILE_PROGRAMS]
    + [("regex FS + arrays", "fs")]
)

# GitHub ubuntu-latest timed the old 1,000,000-line file programs at
# about 0.07-0.13 s.  Five million lines puts those base medians near
# or above 0.3 s, so a 20% slowdown is at least 0.06 s.
LARGE_LINES = 5_000_000
SMALL_LINES = 80_000
# printf writes one line per record.  200,000 lines was about 0.07 s
# on GitHub; 1,000,000 lines is about 0.34 s.
PRINTF_LINES = 1_000_000


@dataclass
class Verdict:
    """One workload's result: ok, slow, or skip (too short to judge)."""

    name: str
    kind: str
    ratio: float
    base_median: float
    head_median: float
    detail: str


def effective_ratio_threshold(
    base_median,
    threshold=DEFAULT_THRESHOLD,
    min_delta=MIN_DELTA_SECONDS,
):
    """Informational ratio: the larger of the 20% bar and the noise guard.

    The decision itself uses two separate checks: the paired ratio must
    be at least `threshold`, and the median delta must be at least
    `min_delta`.  Those two numbers can disagree, because the paired
    ratio and the difference of medians are independent.  This helper
    only estimates how large a ratio would be if the floor were turned
    into a cutoff on the base median.  Once that median is at least
    0.3 s, 20% is more than 0.03 s, so this returns 1.20.
    """
    if base_median <= 0:
        return threshold
    return max(threshold, 1.0 + (min_delta / base_median))


def paired_ratio(base_times, head_times):
    """Median of head/base for each interleaved round.

    `base_times` and `head_times` must be the same length: index i is
    one round, base first and then head.
    """
    if len(base_times) != len(head_times) or not base_times:
        raise ValueError("paired_ratio needs two non-empty lists of equal length")
    ratios = []
    for base, head in zip(base_times, head_times):
        if base <= 0:
            raise ValueError("base time must be positive")
        ratios.append(head / base)
    return statistics.median(ratios)


def judge_workload(
    name,
    base_times,
    head_times,
    threshold=DEFAULT_THRESHOLD,
    min_base=MIN_BASE_SECONDS,
    min_delta=MIN_DELTA_SECONDS,
):
    """Decide whether `head` is slower than `base` on one workload."""
    base_median = statistics.median(base_times)
    head_median = statistics.median(head_times)
    ratio = paired_ratio(base_times, head_times)
    if base_median < min_base:
        return Verdict(
            name,
            "skip",
            ratio,
            base_median,
            head_median,
            f"base median {base_median:.3f}s is under {min_base:.3f}s",
        )
    delta = head_median - base_median
    # Report the two checks the decision actually uses.  The paired
    # ratio and the difference of medians are independent, so folding
    # the 0.03 s floor into a ratio cutoff can print a false comparison.
    if ratio >= threshold and delta >= min_delta:
        return Verdict(
            name,
            "slow",
            ratio,
            base_median,
            head_median,
            f"paired ratio {ratio:.3f} >= {threshold:.3f} and "
            f"head is {delta:.3f}s slower (noise guard {min_delta:.3f}s)",
        )
    return Verdict(
        name,
        "ok",
        ratio,
        base_median,
        head_median,
        f"paired ratio {ratio:.3f}; threshold {threshold:.3f}; "
        f"noise guard {min_delta:.3f}s",
    )


def write_lines(path, n, rng):
    """Write `n` generated records, the same shape as tools/speed.py."""
    words = ["alpha", "beta", "gamma", "delta", "abc123x", "foo", "bar", "zeta99"]
    with open(path, "w", encoding="ascii") as out:
        for _ in range(n):
            out.write(
                f"{rng.choice(words)} {rng.randint(1, 1000)} "
                f"{rng.random() * 100:.4f} {rng.choice(words)}\n"
            )


def prepare_inputs(directory):
    """Create the three generated inputs.  Seed 1 matches speed.py."""
    rng = random.Random(1)
    large = os.path.join(directory, "large.txt")
    small = os.path.join(directory, "small.txt")
    printf = os.path.join(directory, "printf.txt")
    write_lines(large, LARGE_LINES, rng)
    # Continue the same generator so the smaller files are prefixes in
    # spirit, even though they are written separately.
    write_lines(small, SMALL_LINES, rng)
    write_lines(printf, PRINTF_LINES, rng)
    return {"large": large, "small": small, "printf": printf}


def commands_for(binary, inputs):
    """Build the argv list for every workload, for one hawkr binary."""
    rows = []
    rows.append(("arithmetic", [binary, ARITH], None))
    rows.append(("function calls", [binary, CALLS], None))
    rows.append(("real calls", [binary, CALLS_REAL], None))
    for name, program, size in FILE_PROGRAMS:
        rows.append((name, [binary, program, inputs[size]], None))
    rows.append(("regex FS + arrays", [binary] + REGEX_FS + [inputs["large"]], None))
    return rows


def run_once(cmd, env):
    """Run one command; return (seconds, stdout).  A failure stops the harness."""
    import time

    started = time.perf_counter()
    proc = subprocess.run(cmd, capture_output=True, env=env)
    elapsed = time.perf_counter() - started
    if proc.returncode != 0:
        err = proc.stderr.decode("utf-8", "replace").strip()[:300]
        raise SystemExit(f"{cmd[0]}: exit {proc.returncode}: {err}")
    return elapsed, proc.stdout


def measure_pair(base_cmd, head_cmd, env, runs, warmup=True):
    """Interleave base and head.  Return (base_times, head_times, stdout)."""
    if warmup:
        run_once(base_cmd, env)
        run_once(head_cmd, env)
    base_times = []
    head_times = []
    expect = None
    for _ in range(runs):
        base_dt, base_out = run_once(base_cmd, env)
        head_dt, head_out = run_once(head_cmd, env)
        if expect is None:
            expect = base_out
        if base_out != expect or head_out != expect:
            raise SystemExit(
                "output differed between the two binaries or between runs:\n"
                f"  command: {head_cmd!r}\n"
                f"  base: {base_out[:120]!r}\n"
                f"  head: {head_out[:120]!r}"
            )
        base_times.append(base_dt)
        head_times.append(head_dt)
    return base_times, head_times, expect


def fmt_times(times):
    return " ".join(f"{t:.3f}" for t in times)


def report_row(verdict, base_times, head_times):
    print(
        f"{verdict.name:22} {verdict.kind:4}  "
        f"base {verdict.base_median:7.3f}  head {verdict.head_median:7.3f}  "
        f"ratio {verdict.ratio:6.3f}  {verdict.detail}"
    )
    print(f"{'':22}       base runs  {fmt_times(base_times)}")
    print(f"{'':22}       head runs  {fmt_times(head_times)}")


def compare_binaries(base, head, runs, threshold, only=None):
    """Time every workload.  Return the list of Verdicts."""
    env = dict(os.environ, LC_ALL="C")
    work = tempfile.mkdtemp(prefix="hawkr-slowdown-")
    try:
        inputs = prepare_inputs(work)
        base_rows = commands_for(os.path.abspath(base), inputs)
        head_rows = commands_for(os.path.abspath(head), inputs)
        verdicts = []
        print(
            f"runs: {runs} interleaved pairs after one warmup; "
            f"threshold {threshold:.2f}; LC_ALL=C"
        )
        print(f"base: {os.path.abspath(base)}")
        print(f"head: {os.path.abspath(head)}")
        print()
        for (name, base_cmd, _), (_, head_cmd, _) in zip(base_rows, head_rows):
            if only is not None and name not in only:
                continue
            base_times, head_times, _ = measure_pair(
                base_cmd, head_cmd, env, runs
            )
            verdict = judge_workload(
                name, base_times, head_times, threshold=threshold
            )
            report_row(verdict, base_times, head_times)
            print()
            verdicts.append(verdict)
        return verdicts
    finally:
        shutil.rmtree(work, ignore_errors=True)


def git_root():
    here = os.path.dirname(os.path.abspath(__file__))
    return os.path.abspath(os.path.join(here, ".."))


def build_release(src_dir, target_dir):
    """Build a release binary in `src_dir`, writing into `target_dir`."""
    env = dict(os.environ, CARGO_TARGET_DIR=target_dir)
    subprocess.run(
        ["cargo", "build", "--release", "--quiet"],
        cwd=src_dir,
        env=env,
        check=True,
    )
    binary = os.path.join(target_dir, "release", "hawkr")
    if not os.path.isfile(binary):
        raise SystemExit(f"release build did not produce {binary}")
    return binary


def build_base_rev(rev, work_root):
    """Check `rev` out into a worktree and build it.  Return the binary path."""
    root = git_root()
    src = os.path.join(work_root, "base-src")
    target = os.path.join(work_root, "base-target")
    subprocess.run(
        ["git", "worktree", "add", "--detach", src, rev],
        cwd=root,
        check=True,
    )
    try:
        return build_release(src, target)
    except Exception:
        subprocess.run(
            ["git", "worktree", "remove", "--force", src],
            cwd=root,
            check=False,
        )
        raise


def parse_args(argv):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--base", help="already-built base hawkr binary")
    ap.add_argument("--head", help="already-built head hawkr binary")
    ap.add_argument(
        "--base-rev",
        help="git revision to build as the base (builds this tree as head)",
    )
    ap.add_argument("--runs", type=int, default=DEFAULT_RUNS)
    ap.add_argument("--threshold", type=float, default=DEFAULT_THRESHOLD)
    ap.add_argument(
        "--warn-only",
        action="store_true",
        help="print a slowdown and still exit 0",
    )
    ap.add_argument(
        "--only",
        action="append",
        default=[],
        help="measure only this workload name (repeatable)",
    )
    return ap.parse_args(argv)


def main(argv=None):
    opts = parse_args(argv if argv is not None else sys.argv[1:])
    if opts.runs < 3:
        print("slowdown.py: --runs must be at least 3", file=sys.stderr)
        return 2
    known = {row[0] for row in WORKLOADS}
    unknown = [name for name in opts.only if name not in known]
    if unknown:
        print(
            "slowdown.py: unknown workload name: " + ", ".join(unknown),
            file=sys.stderr,
        )
        print("known names: " + ", ".join(row[0] for row in WORKLOADS), file=sys.stderr)
        return 2
    work_root = None
    base = opts.base
    head = opts.head
    try:
        if opts.base_rev:
            work_root = tempfile.mkdtemp(prefix="hawkr-slowdown-build-")
            print(f"building base revision {opts.base_rev}", flush=True)
            base = build_base_rev(opts.base_rev, work_root)
            if not head:
                print("building head (current tree)", flush=True)
                head_target = os.path.join(work_root, "head-target")
                head = build_release(git_root(), head_target)
        if not base or not head:
            print(
                "slowdown.py: give --base and --head, or --base-rev",
                file=sys.stderr,
            )
            return 2
        only = set(opts.only) if opts.only else None
        verdicts = compare_binaries(
            base, head, opts.runs, opts.threshold, only=only
        )
        slow = [v for v in verdicts if v.kind == "slow"]
        if slow:
            names = {v.name for v in slow}
            print(
                "first pass flagged: " + ", ".join(v.name for v in slow),
                flush=True,
            )
            print("confirming those workloads with a second measurement", flush=True)
            confirm = compare_binaries(
                base, head, opts.runs, opts.threshold, only=names
            )
            slow = [v for v in confirm if v.kind == "slow"]
        skipped = [v.name for v in verdicts if v.kind == "skip"]
        if skipped:
            print("skipped (too short to judge): " + ", ".join(skipped))
        if not slow:
            print("slowdown check: no noticeable slowdown")
            return 0
        print("slowdown check: head is slower on:")
        for verdict in slow:
            print(
                f"  {verdict.name}: ratio {verdict.ratio:.3f} "
                f"(base {verdict.base_median:.3f}s, head {verdict.head_median:.3f}s)"
            )
        if opts.warn_only:
            print("slowdown check: warning only; exit status stays 0")
            return 0
        return 1
    finally:
        if work_root is not None:
            src = os.path.join(work_root, "base-src")
            if os.path.isdir(src):
                subprocess.run(
                    ["git", "worktree", "remove", "--force", src],
                    cwd=git_root(),
                    check=False,
                )
            shutil.rmtree(work_root, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
