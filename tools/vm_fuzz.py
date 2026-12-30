#!/usr/bin/env python3
"""Compare the tree walker and the bytecode engine on random programs.

usage:
  tools/vm_fuzz.py [--count N] [--seed S] [--hawk PATH] [--locale LOCALE]
                   [--require-vm]

The generator is grammar-based.  Function bodies use their parameters,
loops are real bounded while/do/for loops, and side effects appear in
replacements, formats, regexes, redirects, getline and exit.  Recursion
is bounded so a generated program finishes.

Each run uses a private temporary directory.  Redirected files are
compared as well as stdout, stderr and exit status.  A mismatch prints
the seed, the program, and both engines' output.

The summary reports how many programs ran, how many ended in a runtime
error, and how many attempts were skipped for a syntax error or a hang.
The exit status is 1 when fewer than --count programs ran, or when any
program mismatched.
"""

from __future__ import annotations

import argparse
import os
import random
import shutil
import subprocess
import sys
import tempfile


class Gen:
    def __init__(self, rng: random.Random, work: str, utf8: bool):
        self.rng = rng
        self.work = work
        self.utf8 = utf8
        self.vars = ["a", "b", "c", "i", "n", "s", "t", "x", "y", "w"]
        self.arrays = ["A", "B", "F"]
        self.funcs: list[tuple[str, list[str], list[str]]] = []
        self.params: list[str] = []
        self.array_params: list[str] = []
        self.depth = 0
        self.in_func = False
        self.in_rule = False
        self.loops = 0
        self.loop_id = 0
        self.files = ["out1", "out2"]
        self.called = False
        self.func_index = 0

    def pick(self, xs):
        return self.rng.choice(xs)

    def maybe(self, p=0.5) -> bool:
        return self.rng.random() < p

    def num(self) -> str:
        return self.pick(["0", "1", "2", "3", "1.5", "-2", "10"])

    def string(self) -> str:
        choices = ["", "a", "ab", "1", "1.5", "x y", "A", "x"]
        if self.utf8:
            choices += ["é", "αβ", "aéb"]
        return '"' + self.pick(choices) + '"'

    def scalar_name(self) -> str:
        names = list(self.vars)
        if self.params:
            names += [p for p in self.params if p != "_d"]
        return self.pick(names)

    def array_name(self) -> str:
        names = list(self.arrays)
        if self.array_params:
            names += self.array_params
        return self.pick(names)

    def lvalue(self) -> str:
        kind = self.rng.randrange(6)
        if kind == 0:
            return self.scalar_name()
        if kind == 1:
            return f"${self.pick(['0', '1', '2', '(1+1)'])}"
        if kind == 2:
            return f"{self.array_name()}[{self.pick(['1', 'k', self.scalar_name()])}]"
        if kind == 3:
            return f"{self.array_name()}[1, 2]"
        if kind == 4:
            return self.pick(["NR", "FNR", "NF"])
        return "w"

    def expr(self, depth: int) -> str:
        self.depth += 1
        if depth <= 0 or self.depth > 6:
            self.depth -= 1
            return self.pick(
                [self.num(), self.string(), self.scalar_name(), "$1", "$0", "NR"]
            )
        kind = self.rng.randrange(24)
        out = self._expr(kind, depth)
        self.depth -= 1
        return out

    def side(self, depth: int) -> str:
        """An expression that often has a side effect."""
        form = self.rng.randrange(6)
        if form == 0:
            return f"({self.lvalue()} = {self.expr(depth)})"
        if form == 1:
            return f"({self.lvalue()} += 1)"
        if form == 2:
            return f"(++{self.scalar_name()})"
        if form == 3:
            return f'({self.pick(["CONVFMT", "OFMT"])} = "%.{self.pick(["1", "3"])}f")'
        return self.expr(depth)

    def _expr(self, kind: int, depth: int) -> str:
        if kind == 0:
            return self.num()
        if kind == 1:
            return self.string()
        if kind == 2:
            return self.scalar_name()
        if kind == 3:
            return f"${self.side(depth - 1)}"
        if kind == 4:
            # Side effects inside the subscript.
            return f"{self.array_name()}[{self.side(depth - 1)}]"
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
            target = self.lvalue()
            return f"({form}{target})" if self.maybe() else f"({target}{form})"
        if kind == 13:
            if self.maybe():
                return f"((1, 2) in {self.array_name()})"
            return f"(({self.expr(depth - 1)}) in {self.array_name()})"
        if kind == 14:
            return self.builtin(depth)
        if kind == 15 and self.funcs:
            return self.call(depth)
        if kind == 16:
            special = self.pick(
                ["CONVFMT", "OFMT", "SUBSEP", "OFS", "ORS", "FS", "RS", "NR", "FNR"]
            )
            if special in ("NR", "FNR"):
                return special
            return f'({special} = "{self.pick(["%.1f", "%.3f", ":", "-", " ", "\\n"])}")'
        if kind == 17:
            return self.pick(["RSTART", "RLENGTH", "FILENAME", "ARGC", "ARGV[0]", 'ENVIRON["PATH"]'])
        if kind == 18:
            op = self.pick(["~", "!~"])
            return f"({self.expr(depth - 1)} {op} {self.regex_operand(depth)})"
        if kind == 19:
            return self.regex()
        if kind == 20:
            return self.getline()
        if kind == 21:
            return f"(s += $2)"
        if kind == 22:
            return f"({self.array_name()}[k]++)"
        return self.scalar_name()

    def regex(self) -> str:
        return self.pick(["/a/", "/x/", "/[0-9]+/", "/^x/", "/b+/", "/./"])

    def regex_operand(self, depth: int) -> str:
        if self.maybe(0.6):
            return self.regex()
        # A dynamic pattern, sometimes built by a side effect.
        if self.maybe(0.4):
            return f'({self.side(depth - 1)} "")'
        return self.pick(['"a"', '"x"', '"[0-9]+"'])

    def builtin(self, depth: int) -> str:
        name = self.pick(
            [
                "length",
                "split",
                "tolower",
                "toupper",
                "sub",
                "gsub",
                "substr",
                "index",
                "match",
                "sprintf",
                "sin",
                "cos",
                "int",
                "sqrt",
                "exp",
                "log",
                "atan2",
                "rand",
                "srand",
                "close",
                "fflush",
                "system",
            ]
        )
        if name == "length":
            if self.maybe(0.25):
                return "length()"
            if self.maybe(0.25):
                return f"length({self.array_name()})"
            return f"length({self.expr(depth - 1)})"
        if name == "split":
            arr = self.array_name()
            sep = self.pick(["/,/", '","', '" "', "FS"])
            return f"split({self.expr(depth - 1)}, {arr}, {sep})"
        if name in ("tolower", "toupper", "sin", "cos", "int", "sqrt", "exp"):
            return f"{name}({self.expr(depth - 1)})"
        if name == "log":
            return "log(2)"
        if name == "atan2":
            return f"atan2({self.expr(depth - 1)}, 1)"
        if name == "rand":
            return "rand()"
        if name == "srand":
            return "srand(1)"
        if name == "close":
            return f'close("{self.pick(self.files)}")'
        if name == "fflush":
            return 'fflush("")' if self.maybe() else "fflush()"
        if name == "system":
            return 'system("true")'
        if name in ("sub", "gsub"):
            # Fast path and a side-effecting replacement both appear.
            if self.maybe(0.35):
                return f'{name}(/x/, "", w)'
            repl = self.pick(['"Z"', f"({self.side(depth - 1)})", '"<"'])
            target = self.pick([self.scalar_name(), "w", f"${self.pick(['1', '2'])}", f"{self.array_name()}[1]"])
            return f"{name}({self.regex_operand(depth)}, {repl}, {target})"
        if name == "substr":
            return f"substr({self.expr(depth - 1)}, 1, 2)"
        if name == "index":
            return f"index({self.expr(depth - 1)}, {self.string()})"
        if name == "match":
            return f"match({self.expr(depth - 1)}, {self.regex_operand(depth)})"
        if name == "sprintf":
            fmt = self.pick(['"%s"', '"%d"', f'(({self.side(1)}) ? "%s" : "%d")'])
            return f"sprintf({fmt}, {self.side(depth - 1)})"
        return self.num()

    def call(self, depth: int) -> str:
        # Inside a function, call only a later function so the call graph
        # stays acyclic.  Recursion itself is the bounded tail call.
        choices = self.funcs
        if self.in_func:
            choices = [f for f in self.funcs if f[0] > self.funcs[self.func_index][0]]
        if not choices:
            return self.expr(max(depth - 1, 0))
        name, scalars, arrays = self.pick(choices)
        self.called = True
        args = []
        for p in scalars:
            if p == "_d":
                args.append("0")
            elif self.maybe(0.15):
                # Missing argument.
                break
            elif self.maybe(0.05):
                # Array or untyped name where a scalar is expected.
                args.append(self.array_name() if self.maybe() else "zz")
            elif depth > 1 and self.maybe(0.35):
                args.append(self.call(depth - 1))
            elif self.maybe(0.7):
                args.append(self.expr(depth - 1))
            else:
                args.append(p)
        for arr in arrays:
            if self.maybe(0.1):
                break
            args.append(arr if self.maybe(0.5) else self.array_name())
        if self.maybe(0.15):
            args.append(self.expr(1))  # extra argument
        return f"{name}({', '.join(args)})"

    def getline(self) -> str:
        path = "input.txt"
        form = self.rng.randrange(6)
        if form == 0:
            return "getline"
        if form == 1:
            return f"getline {self.scalar_name()}"
        if form == 2:
            return f'(getline $2 < "{path}")'
        if form == 3:
            return f'(getline {self.array_name()}[1] < "{path}")'
        if form == 4:
            return f'(getline {self.scalar_name()} < (("input.txt") (n = n)))'
        return f'(("echo hi") | getline {self.scalar_name()})'

    def redirect(self) -> str:
        if self.maybe(0.7):
            return ""
        path = self.pick(self.files)
        if self.maybe(0.25):
            dest = f'(("{path}") (n = n))'
            # Keep a valid filename: the side effect is in a subscript-free concat
            # only when it yields the same name.  Use a plain name plus a pipe.
            dest = f'"{path}"'
        else:
            dest = f'"{path}"'
        if self.maybe(0.2):
            # A separate file: piping into a file the program also writes
            # races with that write, and the two engines can disagree.
            return ' | "cat >> pipe1"'
        return self.pick([f" > {dest}", f" >> {dest}"])

    def stmt(self, depth: int) -> str:
        kind = self.rng.randrange(18)
        if kind == 0:
            return f"print ({self.expr(2)})"
        if kind == 1:
            n = self.rng.randrange(0, 3)
            args = ", ".join(self.side(2) for _ in range(n))
            redir = self.redirect()
            return f"print {args}{redir}" if args else f"print{redir}"
        if kind == 2:
            fmt = self.pick(['"%s\\n"', f'(({self.side(1)}) ? "%s\\n" : "%s\\n")'])
            return f"printf {fmt}, {self.side(2)}{self.redirect()}"
        if kind == 3:
            body = self.stmt(depth - 1)
            if self.maybe():
                return f"if ({self.expr(2)}) {{ {body} }}"
            return f"if ({self.expr(2)}) {{ {body} }} else {{ {self.stmt(depth - 1)} }}"
        if kind == 4:
            return self.loop("while", depth)
        if kind == 5:
            return self.loop("do", depth)
        if kind == 6:
            return self.loop("for", depth)
        if kind == 7:
            arr = self.array_name()
            choices = [p for p in self.params if p != "_d"] + self.vars
            var = self.pick(choices)
            self.loops += 1
            body = self.block(depth - 1)
            self.loops -= 1
            return f"for ({var} in {arr}) {body}"
        if kind == 8 and self.loops:
            return self.pick(["break", "continue"])
        if kind == 9 and self.in_func:
            if self.maybe(0.4):
                return "return"
            return f"return {self.expr(2)}"
        if kind == 10:
            arr = self.array_name()
            if self.maybe():
                return f"delete {arr}"
            return f"delete {arr}[{self.expr(1)}]"
        if kind == 11:
            return self.block(depth - 1)
        if kind == 12 and (self.in_rule or self.in_func):
            return "next"
        if kind == 13 and self.in_rule and not self.in_func:
            return "nextfile"
        if kind == 14 and self.maybe(0.08):
            if self.maybe(0.7):
                return "exit"
            return f"exit {self.side(1)}"
        if kind == 15:
            return self.getline()
        if kind == 16 and self.in_func and self.params:
            return self.param_work()
        return self.expr(2)

    def fast_path(self) -> str:
        return self.pick(
            [
                "s += $2",
                "i < 10",
                f"{self.array_name()}[k]++",
                'sub(/x/, "", w)',
                "n += NF",
            ]
        )

    def param_work(self) -> str:
        usable = [p for p in self.params if p != "_d"] or self.params
        p = self.pick(usable)
        form = self.rng.randrange(5)
        if form == 0:
            return f"{p} = {p} + 1"
        if form == 1 and self.array_params:
            arr = self.pick(self.array_params)
            return f"{arr}[{p}] = {p}"
        if form == 2 and self.array_params:
            arr = self.pick(self.array_params)
            return f'split({p}, {arr}, ",")'
        if form == 3:
            return f'sub(/x/, "y", {p})'
        if self.array_params:
            arr = self.pick(self.array_params)
            return f"for ({p} in {arr}) {p} = {p}"
        return f"{p} = {p}"

    def loop(self, kind: str, depth: int) -> str:
        self.loop_id += 1
        idx = f"_i{self.loop_id}"
        self.loops += 1
        body = self.block(depth - 1)
        self.loops -= 1
        # Increment in the condition so `continue` cannot skip it and hang.
        if kind == "while":
            return f"{idx} = 0; while (({idx}++) < 3) {body}"
        if kind == "do":
            return f"{idx} = 0; do {body} while (({idx}++) < 2)"
        return f"for ({idx} = 0; {idx} < 3; {idx}++) {body}"

    def block(self, depth: int) -> str:
        n = 1 if depth <= 0 else self.rng.randrange(1, 3)
        parts = [self.stmt(depth) for _ in range(n)]
        return "{ " + "; ".join(parts) + " }"

    def function(self) -> str:
        name = f"f{len(self.funcs)}"
        scalars = self.pick([["p", "_d"], ["p", "q", "_d"]])
        arrays = ["arr"] if self.maybe(0.6) else []
        self.funcs.append((name, scalars, arrays))
        self.func_index = len(self.funcs) - 1
        saved = (self.params, self.array_params, self.in_func)
        self.params = scalars
        self.array_params = arrays
        self.in_func = True
        # Bounded recursion: the counter is a parameter, so the scalar path sees it.
        body_bits = [self.param_work(), self.block(2)]
        if self.maybe(0.4):
            # p is incremented by param_work, so recurse on a separate counter.
            extra = ", arr" if arrays else ""
            body_bits.append(
                f"if (_d < 2) return {name}(p, {('q, ' if 'q' in scalars else '')}_d + 1{extra})"
            )
            # The recursive call above only fits functions that have p.
            # Functions always have p.
        body = "{ " + "; ".join(body_bits) + " }"
        self.params, self.array_params, self.in_func = saved
        params = scalars + arrays
        return f"function {name}({', '.join(params)}) {body}"

    def program(self) -> str:
        parts = []
        for _ in range(self.rng.randrange(2, 4)):
            parts.append(self.function())
        # Most programs call a function from BEGIN, including a nested call.
        stmts = []
        nstmt = self.rng.randrange(5, 12)
        if self.maybe(0.75) and self.funcs:
            stmts.append(f"print ({self.call(2)})")
        while len(stmts) < nstmt:
            stmts.append(self.stmt(2))
        # Shapes that the pre-review engine got wrong, so a run is likely
        # to observe them: untyped numeric read, sub target side effect,
        # and a printf format that changes CONVFMT.
        if self.maybe(0.15):
            stmts.append('print (zzq == 0); zzq[1] = 7; print zzq[1]')
        if self.maybe(0.15):
            stmts.append('CONVFMT = "%.3f"; A["%.1f"] = "a"; sub(/a/, 1.234, A[CONVFMT = "%.1f"]); print A["%.1f"]')
        if self.maybe(0.15):
            stmts.append('CONVFMT = "%.3f"; printf ((CONVFMT = "%.1f") ? "%s\\n" : ""), 1.234')
        parts.append("BEGIN { " + "; ".join(stmts) + " }")
        if self.maybe(0.45):
            self.in_rule = True
            if self.maybe(0.5):
                parts.append("{ " + self.stmt(1) + " }")
            else:
                parts.append("/a|x|1/ { " + self.stmt(1) + " }")
            self.in_rule = False
        parts.append(self.dump())
        return "\n".join(parts)

    def dump(self) -> str:
        lines = ['END {']
        for name in self.vars + ["w", "k"]:
            lines.append(f'  print "{name}", {name}')
        for arr in self.arrays:
            lines.append(f'  for (_k in {arr}) print "{arr}", _k, {arr}[_k]')
        lines.append("}")
        return "\n".join(lines)


def inputs(utf8: bool) -> list[str]:
    rows = ["", "a b c\n", "1 2 3\nx y\n", "hello\n", "x1\n"]
    if utf8:
        rows += ["é α\n", "aéb 2\n"]
    return rows


def run(hawk, prog, inp, locale, vm: bool, stats: str | None, cwd: str):
    env = dict(os.environ, LC_ALL=locale)
    env["HAWK_VM"] = "1" if vm else "0"
    if stats:
        env["HAWK_VM_STATS"] = stats
    try:
        p = subprocess.run(
            [hawk, prog],
            input=inp.encode(),
            capture_output=True,
            env=env,
            cwd=cwd,
            timeout=5,
        )
    except subprocess.TimeoutExpired:
        return None
    files = {}
    for name in ("out1", "out2", "pipe1", "input.txt"):
        path = os.path.join(cwd, name)
        if os.path.exists(path):
            with open(path, "rb") as f:
                files[name] = f.read()
    return p.stdout, p.stderr, p.returncode, files


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--count", type=int, default=5000)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument(
        "--hawk",
        default=os.path.join(os.path.dirname(__file__), "..", "target", "release", "hawk"),
    )
    ap.add_argument("--locale", default="C")
    ap.add_argument("--require-vm", action="store_true")
    opts = ap.parse_args()
    hawk = os.path.abspath(opts.hawk)
    utf8 = "UTF-8" in opts.locale.upper() or "utf8" in opts.locale.lower()
    rng = random.Random(opts.seed)
    seen = set()
    mismatches = 0
    fallbacks = 0
    runtime_errors = 0
    syntax_skips = 0
    hang_skips = 0
    called = 0
    output_bytes = 0
    ran = 0
    attempts = 0
    root = tempfile.mkdtemp(prefix="hawk-fuzz-")
    try:
        while ran < opts.count and attempts < opts.count * 8:
            attempts += 1
            work = os.path.join(root, f"run{attempts}")
            os.makedirs(work)
            with open(os.path.join(work, "input.txt"), "w", encoding="utf-8") as f:
                f.write("one\ntwo\n")
            prog = Gen(rng, work, utf8).program()
            if prog in seen:
                continue
            seen.add(prog)
            inp = inputs(utf8)[rng.randrange(len(inputs(utf8)))]
            stats = os.path.join(work, "stats")
            walk_dir = os.path.join(work, "walk")
            vm_dir = os.path.join(work, "vm")
            shutil.copytree(work, walk_dir)
            shutil.copytree(work, vm_dir)
            walk = run(hawk, prog, inp, opts.locale, False, None, walk_dir)
            vm = run(hawk, prog, inp, opts.locale, True, stats, vm_dir)
            used = ""
            if os.path.exists(stats):
                used = open(stats).read()
            if walk is None and vm is None:
                hang_skips += 1
                continue
            if walk is None or vm is None:
                print(f"timeout on one engine only\n{prog}", file=sys.stderr)
                mismatches += 1
                ran += 1
                continue
            if walk[2] == 2 and b"syntax error" in walk[1]:
                syntax_skips += 1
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
                print(f"walk {walk[2]} {walk[0]!r} {walk[1]!r} {walk[3]!r}", file=sys.stderr)
                print(f"vm   {vm[2]} {vm[0]!r} {vm[1]!r} {vm[3]!r}", file=sys.stderr)
                if mismatches >= 20:
                    break
            else:
                if walk[2] != 0:
                    runtime_errors += 1
                begin = prog.split("BEGIN", 1)[-1]
                if "f0(" in begin or "f1(" in begin or "f2(" in begin:
                    called += 1
                output_bytes += len(walk[0])
            ran += 1
    finally:
        shutil.rmtree(root, ignore_errors=True)
    share = (runtime_errors / ran) if ran else 0.0
    print(
        f"ran {ran} distinct programs, mismatches {mismatches}, fallbacks {fallbacks}, "
        f"runtime errors {runtime_errors} ({share:.1%}), syntax skips {syntax_skips}, "
        f"hang skips {hang_skips}, calls {called} ({(called / ran) if ran else 0:.1%}), "
        f"avg stdout {((output_bytes / ran) if ran else 0):.0f} bytes, "
        f"locale {opts.locale}, seed {opts.seed}"
    )
    if ran < opts.count:
        print(f"only {ran} programs ran, wanted {opts.count}", file=sys.stderr)
        return 1
    return 1 if mismatches else 0


if __name__ == "__main__":
    sys.exit(main())
