#!/usr/bin/env python3
"""Compare shortest matching with gawk 5.4.1 --posix.

Usage:
  GAWK=/path/to/gawk python3 shortest_fuzz.py <awk command> [count] [seed]
"""
import os, random, subprocess, sys

count = int(sys.argv[2]) if len(sys.argv) > 2 else 3000
seed = int(sys.argv[3]) if len(sys.argv) > 3 else 11
random.seed(seed)

def atom(depth):
    if depth < 3 and random.random() < 0.28:
        return "(" + alt(depth + 1) + ")"
    return random.choice(["a", "b", "c", ".", "[ab]", "^", "$"])

def piece(depth):
    item = atom(depth)
    quant = random.choice(["", "", "*", "+", "?", "*?", "+?", "??", "{1,3}?", "{0,2}", "{2,}?", "{2,3}"])
    return item + quant

def seq(depth):
    return "".join(piece(depth) for _ in range(random.randint(1, 3)))

def alt(depth):
    return "|".join(seq(depth) for _ in range(random.choice([1, 1, 2, 3])))

cases = []
while len(cases) < count:
    pattern = alt(0)
    if not any(mark in pattern for mark in ["*?", "+?", "??", "}?"]):
        continue
    text = "".join(random.choice("aabbc") for _ in range(random.randint(0, 10)))
    cases.append((pattern, text))

prog = 'BEGIN{FS="\\t"}{match($2,$1); t=$2; n=gsub($1,"<&>",t); print RSTART, RLENGTH, n, t}'
inp = "\n".join(pattern + "\t" + text for pattern, text in cases) + "\n"

def run(cmd):
    return subprocess.run(cmd + [prog], input=inp, capture_output=True, text=True, env=dict(os.environ, LC_ALL="C"), timeout=180)

gawk = run([os.environ.get("GAWK", "gawk"), "--posix"])
other = run(sys.argv[1].split())
gl = gawk.stdout.splitlines()
ol = other.stdout.splitlines()
bad = [(case, g, o) for case, g, o in zip(cases, gl, ol) if g != o]
failed = gawk.returncode != 0 or other.returncode != 0
short = len(gl) != len(cases) or len(ol) != len(cases)
print(
    f"{len(cases)} cases, gawk {len(gl)} lines, other {len(ol)} lines, "
    f"{len(bad)} disagreements"
)
if failed:
    print(gawk.stderr[:400])
    print(other.stderr[:400])
for item in bad[:20]:
    print(item)
if failed or short or bad:
    sys.exit(1)
