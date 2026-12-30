#!/usr/bin/env python3
"""Compare the tree walker and the bytecode engine on random programs.

usage:
  tools/vm_fuzz.py [--count N] [--seed S] [--hawk PATH] [--locale LOCALE]
                   [--require-vm] [--stage2]

The generator is grammar-based: each program is built from nested
expressions, not from a handful of templates with the numbers changed.
A mismatch prints the seed, the program, and both engines' output.

`--stage2` emits only constructs the stage 2 slice compiles.  Without it
the generator also emits patterns, `~`, the remaining builtins, `getline`,
redirections, `next`, `nextfile` and `exit`.  `--require-vm` fails when a
program falls back to the tree walker.
"""

from __future__ import annotations

import argparse
import os
import random
import subprocess
import sys
import tempfile


class Gen:
    def __init__(self, rng: random.Random, stage2: bool):
        self.rng = rng
        self.stage2 = stage2
        self.vars = ["a", "b", "c", "i", "n", "s", "t", "x", "y"]
        self.arrays = ["A", "B", "F"]
        self.funcs: list[tuple[str, list[str]]] = []
        self.depth = 0
        self.in_func = False
        self.in_rule = False
        self.loops = 0
        self.loop_id = 0

    def pick(self, xs):
        return self.rng.choice(xs)

    def maybe(self, p=0.5) -> bool:
        return self.rng.random() < p

    def num(self) -> str:
        return self.pick(["0", "1", "2", "3", "1.5", "-2", "10"])

    def string(self) -> str:
        return '"' + self.pick(["", "a", "ab", "1", "1.5", "x y", "A"]) + '"'

    def var(self) -> str:
        return self.pick(self.vars)

    def lvalue(self) -> str:
        kind = self.rng.randrange(5)
        if kind == 0:
            return self.var()
        if kind == 1:
            return f"${self.pick(['0', '1', '2', self.var(), '(1+1)'])}"
        if kind == 2:
            return f"{self.pick(self.arrays)}[{self.expr(2)}]"
        if kind == 3:
            return f"{self.pick(self.arrays)}[{self.expr(2)}, {self.expr(2)}]"
        return "NF"

    def expr(self, depth: int) -> str:
        self.depth += 1
        if depth <= 0 or self.depth > 8:
            self.depth -= 1
            return self.pick([self.num(), self.string(), self.var(), "$1", "$0"])
        kind = self.rng.randrange(18 if self.stage2 else 22)
        out = self._expr(kind, depth)
        self.depth -= 1
        return out

    def _expr(self, kind: int, depth: int) -> str:
        if kind == 0:
            return self.num()
        if kind == 1:
            return self.string()
        if kind == 2:
            return self.var()
        if kind == 3:
            return f"${self.expr(depth - 1)}"
        if kind == 4:
            return f"{self.pick(self.arrays)}[{self.expr(depth - 1)}]"
        if kind == 5:
            op = self.pick(["=", "+=", "-=", "*=", "/="])
            return f"({self.lvalue()} {op} {self.expr(depth - 1)})"
        if kind == 6:
            op = self.pick(["+", "-", "*", "/", "%", "^"])
            return f"({self.expr(depth - 1)} {op} {self.expr(depth - 1)})"
        if kind == 7:
            op = self.pick(["<", "<=", "==", "!=", ">", ">="])
            return f"({self.expr(depth - 1)} {op} {self.expr(depth - 1)})"
        if kind == 8:
            return f"({self.expr(depth - 1)} {self.expr(depth - 1)})"
        if kind == 9:
            return f"({self.expr(depth - 1)} ? {self.expr(depth - 1)} : {self.expr(depth - 1)})"
        if kind == 10:
            op = self.pick(["&&", "||"])
            return f"({self.expr(depth - 1)} {op} {self.expr(depth - 1)})"
        if kind == 11:
            return f"({self.pick(['-', '+', '!'])}{self.expr(depth - 1)})"
        if kind == 12:
            form = self.pick(["++", "--"])
            if self.maybe():
                return f"({form}{self.lvalue()})"
            return f"({self.lvalue()}{form})"
        if kind == 13:
            return f"(({self.expr(depth - 1)}) in {self.pick(self.arrays)})"
        if kind == 14:
            return self.builtin(depth)
        if kind == 15 and self.funcs:
            return self.call(depth)
        if kind == 16:
            special = self.pick(["CONVFMT", "OFMT", "SUBSEP", "OFS", "ORS", "FS"])
            return f'({special} = "{self.pick(["%.1f", "%.2g", ":", "-", "|", " ", ","])}")'
        if kind == 17:
            return f"(NF = {self.pick(['0', '1', '2', '1.9'])})"
        if not self.stage2 and kind == 18:
            op = self.pick(["~", "!~"])
            return f"({self.expr(depth - 1)} {op} {self.regex()})"
        if not self.stage2 and kind == 19:
            return self.regex()
        if not self.stage2 and kind == 20:
            return self.getline()
        return self.var()

    def regex(self) -> str:
        return self.pick(["/a/", "/[0-9]+/", "/^x/", "/b+/", "/./"])

    def builtin(self, depth: int) -> str:
        choices = ["length", "split", "tolower", "toupper", "sub"]
        if not self.stage2:
            choices += [
                "gsub",
                "substr",
                "index",
                "match",
                "sprintf",
                "sin",
                "cos",
                "int",
                "sqrt",
            ]
        name = self.pick(choices)
        if name == "length":
            if self.maybe(0.3):
                return "length()"
            if self.maybe(0.3):
                return f"length({self.pick(self.arrays)})"
            return f"length({self.expr(depth - 1)})"
        if name == "split":
            arr = self.pick(self.arrays)
            if self.stage2:
                return f"split({self.expr(depth - 1)}, {arr}, /,/)"
            sep = self.pick(["/,/", '","', "FS", '" "'])
            return f"split({self.expr(depth - 1)}, {arr}, {sep})"
        if name in ("tolower", "toupper", "sin", "cos", "int", "sqrt"):
            return f"{name}({self.expr(depth - 1)})"
        if name == "sub" or name == "gsub":
            pat = self.regex() if self.stage2 or self.maybe() else self.expr(depth - 1)
            if self.maybe(0.4):
                return f'{name}({pat}, "Z")'
            return f'{name}({pat}, "Z", {self.lvalue()})'
        if name == "substr":
            if self.maybe():
                return f"substr({self.expr(depth - 1)}, {self.expr(depth - 1)})"
            return f"substr({self.expr(depth - 1)}, {self.expr(depth - 1)}, {self.expr(depth - 1)})"
        if name == "index":
            return f"index({self.expr(depth - 1)}, {self.expr(depth - 1)})"
        if name == "match":
            return f"match({self.expr(depth - 1)}, {self.regex()})"
        if name == "sprintf":
            return f'sprintf("%s:%d", {self.expr(depth - 1)}, {self.expr(depth - 1)})'
        return self.num()

    def call(self, depth: int) -> str:
        name, params = self.pick(self.funcs)
        args = []
        n = self.rng.randrange(0, len(params) + 2)
        for _ in range(n):
            if self.maybe(0.4):
                args.append(self.pick(self.vars + self.arrays))
            else:
                args.append(self.expr(depth - 1))
        return f"{name}({', '.join(args)})"

    def getline(self) -> str:
        form = self.rng.randrange(4)
        if form == 0:
            return "getline"
        if form == 1:
            return f"getline {self.var()}"
        if form == 2:
            return f"(getline {self.var()} < \"/dev/null\")"
        return '(("echo hi") | getline)'

    def stmt(self, depth: int) -> str:
        kind = self.rng.randrange(12 if self.stage2 else 16)
        if kind == 0:
            return self.expr(3)
        if kind == 1:
            n = self.rng.randrange(0, 4)
            args = ", ".join(self.expr(2) for _ in range(n))
            redir = self.redirect()
            return f"print {args}{redir}" if args else f"print{redir}"
        if kind == 2:
            redir = self.redirect()
            return f'printf "%s\\n", {self.expr(2)}{redir}'
        if kind == 3:
            body = self.stmt(depth - 1)
            if self.maybe():
                return f"if ({self.expr(2)}) {body}"
            return f"if ({self.expr(2)}) {body}; else {self.stmt(depth - 1)}"
        if kind == 4:
            return self.loop(depth, "while")
        if kind == 5:
            return self.loop(depth, "do")
        if kind == 6:
            return self.loop(depth, "for")
        if kind == 7:
            arr = self.pick(self.arrays)
            var = self.var()
            self.loops += 1
            body = self.block(depth - 1)
            self.loops -= 1
            return f"for ({var} in {arr}) {body}"
        if kind == 8 and self.loops:
            return self.pick(["break", "continue"])
        if kind == 9 and self.in_func:
            if self.maybe():
                return "return"
            return f"return {self.expr(2)}"
        if kind == 10:
            arr = self.pick(self.arrays)
            if self.maybe():
                return f"delete {arr}"
            return f"delete {arr}[{self.expr(2)}]"
        if kind == 11:
            return self.block(depth - 1)
        if not self.stage2 and kind == 12 and self.in_rule:
            return "next"
        if not self.stage2 and kind == 13 and self.in_rule:
            return "nextfile"
        if not self.stage2 and kind == 14:
            if self.maybe():
                return "exit"
            return f"exit {self.expr(1)}"
        if not self.stage2 and kind == 15:
            return self.getline()
        return self.expr(2)

    def redirect(self) -> str:
        if self.stage2 or self.maybe(0.85):
            return ""
        path = self.pick(['"/tmp/hawk-fuzz-out"', '"/tmp/hawk-fuzz-out2"'])
        return self.pick([f" > {path}", f" >> {path}", f' | "cat >> /tmp/hawk-fuzz-pipe"'])

    def loop(self, depth: int, kind: str) -> str:
        # Bound the trip count so a random condition cannot spin.
        # Each loop gets its own index: a nested loop must not reset the outer one.
        self.loop_id += 1
        idx = f"_i{self.loop_id}"
        self.loops += 1
        body = self.block(depth - 1)
        self.loops -= 1
        if kind == "while":
            return f"for ({idx} = 0; {idx} < 3 && ({self.expr(2)}); {idx}++) {body}"
        if kind == "do":
            return f"do {body} while (0)"
        return f"for ({idx} = 0; {idx} < 3; {idx}++) {body}"

    def block(self, depth: int) -> str:
        n = 1 if depth <= 0 else self.rng.randrange(1, 4)
        parts = [self.stmt(depth) for _ in range(n)]
        return "{ " + "; ".join(parts) + " }"

    def function(self) -> str:
        name = f"f{len(self.funcs)}"
        params = self.pick([["p"], ["p", "q"], ["p", "arr"], ["a", "b", "c"]])
        self.funcs.append((name, params))
        self.in_func = True
        body = self.block(2)
        self.in_func = False
        return f"function {name}({', '.join(params)}) {body}"

    def program(self) -> str:
        parts = []
        for _ in range(self.rng.randrange(0, 3)):
            parts.append(self.function())
        if self.maybe(0.8):
            parts.append("BEGIN " + self.block(3))
        if self.maybe(0.5):
            self.in_rule = True
            if self.stage2 or self.maybe(0.4):
                parts.append(self.block(2))
            elif self.maybe(0.5):
                parts.append(f"{self.expr(2)} {self.block(2)}")
            else:
                parts.append(f"{self.expr(1)}, {self.expr(1)} {self.block(2)}")
            self.in_rule = False
        if self.maybe(0.3):
            parts.append("END " + self.block(2))
        if not parts:
            parts.append("BEGIN { print 1 }")
        return "\n".join(parts)


INPUTS = [
    "",
    "a b c\n",
    "1 2 3\nx y\n",
    "hello\n",
]


def run(hawk, prog, inp, locale, vm: bool, stats: str | None):
    env = dict(os.environ, LC_ALL=locale)
    if vm:
        env["HAWK_VM"] = "1"
    else:
        env["HAWK_VM"] = "0"
    if stats:
        env["HAWK_VM_STATS"] = stats
    try:
        p = subprocess.run(
            [hawk, prog],
            input=inp.encode(),
            capture_output=True,
            env=env,
            timeout=3,
        )
    except subprocess.TimeoutExpired:
        return None
    return p.stdout, p.stderr, p.returncode


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--count", type=int, default=5000)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--hawk", default=os.path.join(os.path.dirname(__file__), "..", "target", "release", "hawk"))
    ap.add_argument("--locale", default="C")
    ap.add_argument("--require-vm", action="store_true")
    ap.add_argument("--stage2", action="store_true")
    opts = ap.parse_args()
    hawk = os.path.abspath(opts.hawk)
    rng = random.Random(opts.seed)
    seen = set()
    mismatches = 0
    fallbacks = 0
    ran = 0
    attempts = 0
    while ran < opts.count and attempts < opts.count * 4:
        attempts += 1
        prog = Gen(rng, opts.stage2).program()
        if prog in seen:
            continue
        seen.add(prog)
        inp = INPUTS[rng.randrange(len(INPUTS))]
        stats = tempfile.mktemp(prefix="hawk-fuzz-")
        walk = run(hawk, prog, inp, opts.locale, False, None)
        vm = run(hawk, prog, inp, opts.locale, True, stats)
        used = ""
        if os.path.exists(stats):
            used = open(stats).read()
            os.remove(stats)
        if walk is None and vm is None:
            # Both engines hung: the generator produced a non-terminating
            # program.  Skip it rather than counting a mismatch.
            continue
        if walk is None or vm is None:
            print(f"timeout on one engine only\n{prog}", file=sys.stderr)
            mismatches += 1
            ran += 1
            continue
        # A syntax error never starts the interpreter, so there is no stats line.
        if walk[2] == 2 and b"syntax error" in walk[1]:
            continue
        if "vm" not in used.split():
            fallbacks += 1
            if opts.require_vm:
                print(f"fallback {used.strip()!r}\n{prog}", file=sys.stderr)
                mismatches += 1
                ran += 1
                continue
        if walk != vm:
            mismatches += 1
            print(f"MISMATCH locale={opts.locale} input={inp!r}", file=sys.stderr)
            print(prog, file=sys.stderr)
            print(f"walk {walk[2]} {walk[0]!r} {walk[1]!r}", file=sys.stderr)
            print(f"vm   {vm[2]} {vm[0]!r} {vm[1]!r}", file=sys.stderr)
            if mismatches >= 20:
                break
        ran += 1
    print(
        f"ran {ran} distinct programs, mismatches {mismatches}, fallbacks {fallbacks}, locale {opts.locale}"
    )
    return 1 if mismatches else 0


if __name__ == "__main__":
    sys.exit(main())
