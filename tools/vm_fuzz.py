#!/usr/bin/env python3
"""Compare the tree walker and the bytecode engine on generated programs.

usage:
  tools/vm_fuzz.py [--count N] [--seed S] [--hawkr PATH] [--locale LOCALE]
                   [--require-vm] [--require-features] [--max-mismatch N]
                   [--dump PATH]

The generator builds typed-ish AWK: scalars are initialised, arrays are
created before they are read, field indexes stay non-negative, loops are
bounded, and recursion carries an explicit depth.  Side effects appear in
every operand position, including assignment targets, redirect destinations
and getline sources.  Functions call each other, pass scalars and arrays,
and print inside the body so a mismatch is visible even when END is skipped.

The command line sometimes carries `-v`, `-F` and `--csv`.  Some runs pass file
operands, rewrite ARGV or ARGC in BEGIN, or put an assignment such as
`FS=:` between two files.  RS may be a regular expression or empty
(paragraph mode), and a record may be very long.  Recursion goes deeper
than two calls, still well below both engines' limits.  `srand` is always
given a fixed seed before `rand`, so the two engines see the same sequence.

Each function increments `_ncall` as its first action.  The summary reports
how many programs actually executed a call, and the total number of calls,
instead of searching the source for the text `f0(`.

A mismatch prints the seed, the program, the command line, and both
engines' output.  The exit status is 1 when fewer than --count programs
ran, when any program mismatched, or when --require-features is set and a
required feature never appeared.

Known non-goal: two redirects that write the same path, where close order
decides the final contents.  Pipe writes and file writes to one path can
finish in different orders even when both engines are right, so the
generator keeps pipe output on a different name (`pipe1`) from file
redirects (`out1`, `out2`).
"""

from __future__ import annotations

import argparse
import os
import random
import shutil
import subprocess
import sys
import tempfile


# Names the generator treats as scalars or arrays.  Special variables are
# used separately so a generated assignment cannot turn FS into an array.
SCALARS = ["a", "b", "c", "i", "n", "s", "t", "x", "y", "w", "k"]
ARRAYS = ["A", "B", "F", "C"]
# Files written by redirects.  Pipes write a different name so close order
# cannot race a pipe against a later append to the same path.
OUT_FILES = ["out1", "out2"]
PIPE_FILE = "pipe1"

# Features a --require-features run must see at least once.
REQUIRED_FEATURES = (
    "cli-v",
    "cli-F",
    "argv-rewrite",
    "argv-assign",
    "rs-regex",
    "rs-paragraph",
    "long-record",
    "deep-recursion",
    "rand",
)

# Depth cap used inside generated functions.  Both engines support far
# more than this; the old generator stopped at 2 because it feared the
# two different runaway limits.
RECURSION_CAP = 8


class Gen:
    """One program.  `rng` is the only source of choices, so a seed repeats."""

    def __init__(self, rng: random.Random, utf8: bool):
        self.rng = rng
        self.utf8 = utf8
        self.funcs: list[dict] = []
        self.params: list[str] = []
        self.array_params: list[str] = []
        self.scalar_params: list[str] = []
        self.depth = 0
        self.in_func = False
        self.in_rule = False
        self.in_begin = False
        self.loops = 0
        self.loop_id = 0
        self.stmt_id = 0
        # Occasional deliberate errors.  Tuned so a run stays under 15%.
        self.inject_error = False
        self.features: set[str] = set()

    def pick(self, xs):
        return self.rng.choice(xs)

    def maybe(self, p=0.5) -> bool:
        return self.rng.random() < p

    def mark(self, name: str) -> None:
        self.features.add(name)

    # ----- atoms ---------------------------------------------------------

    def num(self) -> str:
        return self.pick(["0", "1", "2", "3", "4", "1.5", "-2", "10"])

    def pos_num(self) -> str:
        """A number that is safe as a field index or a divisor."""
        return self.pick(["1", "2", "3", "4"])

    def string(self) -> str:
        choices = ["", "a", "ab", "1", "1.5", "x y", "A", "x", "01"]
        if self.utf8:
            choices += ["é", "αβ", "aéb"]
        return '"' + self.pick(choices) + '"'

    def regex(self) -> str:
        self.mark("regex-literal")
        return self.pick(["/a/", "/x/", "/[0-9]+/", "/^x/", "/b+/", "/./", "/a|x/"])

    def scalar_name(self) -> str:
        names = list(SCALARS)
        if self.scalar_params:
            names += self.scalar_params
        return self.pick(names)

    def array_name(self) -> str:
        names = list(ARRAYS)
        if self.array_params:
            names += self.array_params
        return self.pick(names)

    def safe_index(self) -> str:
        """A field index that will not raise: 0, 1, 2, or NF (at least 0)."""
        return self.pick(["0", "1", "2", "NF"])

    # ----- lvalues, with side effects in the index -----------------------

    def lvalue(self, depth: int, side: bool = True) -> str:
        """An assignment target.  Subscripts and field indexes often run a
        side effect, which is the case the old generator never produced."""
        kind = self.rng.randrange(8)
        if kind == 0:
            return self.scalar_name()
        if kind == 1:
            self.mark("field-lvalue")
            if side and depth > 0 and self.maybe(0.55):
                return f"$({self.side_index(depth - 1)})"
            return f"${self.safe_index()}"
        if kind == 2:
            self.mark("array-lvalue")
            if self.loops:
                key = self.pick(["1", "2"])
            elif side and depth > 0 and self.maybe(0.6):
                key = self.side_key(depth - 1)
            else:
                key = self.pick(["1", "2", "k", self.scalar_name()])
            return f"{self.array_name()}[{key}]"
        if kind == 3:
            self.mark("multi-sub")
            a = self.side_key(depth - 1) if side and depth > 0 and self.maybe(0.4) else "1"
            b = self.side_key(depth - 1) if side and depth > 0 and self.maybe(0.4) else "2"
            return f"{self.array_name()}[{a}, {b}]"
        if kind == 4:
            # Assigning NF or NR to an arbitrary expression often goes
            # negative.  Keep those names as reads, not random targets.
            return "w"
        if kind == 5:
            return "w"
        if kind == 6:
            # Compiler fast path: c[$1]++ and friends use a constant field.
            self.mark("field-key")
            return f"{self.array_name()}[${self.pick(['1', '2'])}]"
        return self.scalar_name()

    def side_index(self, depth: int) -> str:
        """A field index expression that is still non-negative."""
        form = self.rng.randrange(4)
        if form == 0:
            name = self.scalar_name()
            return f"({name} = {self.pos_num()})"
        if form == 1:
            return f"(({self.scalar_name()}++) % 3 + 1)"
        if form == 2 and self.funcs and depth > 0:
            return f"(({self.call(depth)}) % 3 + 1)"
        return self.pos_num()

    def side_key(self, depth: int) -> str:
        form = self.rng.randrange(5)
        if form == 0:
            return f"({self.scalar_name()} = {self.pos_num()})"
        if form == 1:
            # Inside a loop a growing key would make the next for-in walk
            # a larger array, and repeated calls would square that growth.
            if self.loops:
                return self.pick(["1", "2"])
            return f"({self.scalar_name()}++)"
        if form == 2:
            return f'(CONVFMT = "%.{self.pick(["1", "3"])}g")'
        if form == 3 and self.funcs and depth > 0:
            return f"({self.call(depth)})"
        if self.loops:
            return self.pick(["1", "2"])
        return self.pick(["1", "2", "k", self.scalar_name()])

    # ----- expressions ---------------------------------------------------

    def expr(self, depth: int) -> str:
        self.depth += 1
        if depth <= 0 or self.depth > 7:
            self.depth -= 1
            return self.atom()
        kind = self.rng.randrange(28)
        out = self._expr(kind, depth)
        self.depth -= 1
        return out

    def atom(self) -> str:
        return self.pick(
            [
                self.num(),
                self.string(),
                self.scalar_name(),
                "$1",
                "$0",
                "$2",
                "NR",
                "NF",
            ]
        )

    def side(self, depth: int) -> str:
        """An expression that usually has a side effect."""
        form = self.rng.randrange(8)
        if form == 0:
            target = self.lvalue(depth)
            if target.startswith("$"):
                return f"({target} = {self.pick([self.scalar_name(), self.num()])})"
            return f"({target} = {self.expr(max(depth - 1, 0))})"
        if form == 1:
            return f"({self.lvalue(depth)} += {self.pos_num()})"
        if form == 2:
            target = self.pick(
                [
                    self.scalar_name(),
                    f"${self.safe_index()}",
                    f"{self.array_name()}[{self.pick(['1', '2'])}]",
                ]
            )
            return f"(++{target})" if self.maybe() else f"({target}++)"
        if form == 3:
            return f'({self.pick(["CONVFMT", "OFMT"])} = "%.{self.pick(["1", "3"])}g")'
        if form == 4 and self.funcs:
            return f"({self.call(depth)})"
        if form == 5:
            return f"(OFS = {self.pick(['\" \"', '\":\"', '\"-\"'])})"
        return self.expr(depth)

    def _expr(self, kind: int, depth: int) -> str:
        if kind == 0:
            return self.num()
        if kind == 1:
            return self.string()
        if kind == 2:
            return self.scalar_name()
        if kind == 3:
            # Field index with a side effect.
            self.mark("field-read")
            if self.maybe(0.5):
                return f"$({self.side_index(depth - 1)})"
            return f"${self.safe_index()}"
        if kind == 4:
            self.mark("array-read")
            return f"{self.array_name()}[{self.side_key(depth - 1)}]"
        if kind == 5:
            op = self.pick(["=", "+=", "-=", "*=", "/="])
            target = self.lvalue(depth)
            if target.startswith("$") and op == "=":
                rhs = self.pick([self.scalar_name(), self.num(), self.string()])
            else:
                rhs = self.expr(depth - 1)
            if op == "/=":
                rhs = f"({rhs}) + 1"
            return f"({target} {op} {rhs})"
        if kind == 6:
            op = self.pick(["+", "-", "*", "/", "%", "^"])
            left = self.side(depth - 1) if self.maybe(0.45) else self.expr(depth - 1)
            right = self.side(depth - 1) if self.maybe(0.45) else self.expr(depth - 1)
            if op in ("/", "%"):
                right = f"(({right}) % 7 + 1)"
            return f"({left} {op} {right})"
        if kind == 7:
            op = self.pick(["<", "<=", "==", "!=", ">", ">="])
            # Compiler special case: `var < number`.
            if self.maybe(0.35):
                self.mark("cmp-const")
                return f"({self.scalar_name()} {op} {self.num()})"
            left = self.side(depth - 1) if self.maybe(0.4) else self.expr(depth - 1)
            right = self.side(depth - 1) if self.maybe(0.4) else self.expr(depth - 1)
            return f"({left} {op} {right})"
        if kind == 8:
            # Concatenation converts the left side before the right runs.
            # A numeric left and a right side that changes CONVFMT makes
            # that order visible.
            self.mark("concat")
            if self.maybe(0.4):
                left = self.pick(["1.25", "x", self.scalar_name(), "10"])
                right = f'(CONVFMT = "%.{self.pick(["1", "3"])}g")'
                return f"(({left}) ({right}))"
            left = self.side(depth - 1) if self.maybe(0.5) else self.expr(depth - 1)
            right = self.side(depth - 1) if self.maybe(0.5) else self.expr(depth - 1)
            return f"(({left}) ({right}))"
        if kind == 9:
            self.mark("ternary")
            return (
                f"({self.expr(depth - 1)} ? {self.side(depth - 1)} : {self.side(depth - 1)})"
            )
        if kind == 10:
            op = self.pick(["&&", "||"])
            self.mark("logic")
            return f"({self.expr(depth - 1)} {op} {self.side(depth - 1)})"
        if kind == 11:
            # Parentheses keep `-` followed by a negative number from
            # becoming `--`, which the parser reads as decrement.
            return f"({self.pick(['-', '+', '!'])}({self.expr(depth - 1)}))"
        if kind == 12:
            form = self.pick(["++", "--"])
            # Only names and `$n` / `a[k]`: `--2` is a syntax error.
            target = self.pick(
                [
                    self.scalar_name(),
                    f"${self.safe_index()}",
                    f"{self.array_name()}[{self.pick(['1', '2'])}]",
                ]
            )
            self.mark("incdec")
            return f"({form}{target})" if self.maybe() else f"({target}{form})"
        if kind == 13:
            self.mark("in")
            if self.maybe():
                return f"((1, 2) in {self.array_name()})"
            return f"(({self.side_key(depth - 1)}) in {self.array_name()})"
        if kind == 14:
            return self.builtin(depth)
        if kind == 15 and self.funcs:
            return self.call(depth)
        if kind == 16:
            special = self.pick(["CONVFMT", "OFMT", "SUBSEP", "OFS", "ORS", "FS"])
            return f'({special} = "{self.pick(["%.1g", "%.3g", ":", "-", " ", "\\n"])}")'
        if kind == 17:
            return self.pick(
                ["RSTART", "RLENGTH", "FILENAME", "ARGC", "ARGV[1]", "FNR"]
            )
        if kind == 18:
            op = self.pick(["~", "!~"])
            self.mark("match-op")
            # The walker evaluates the regex operand first.
            left = self.side(depth - 1) if self.maybe(0.4) else self.expr(depth - 1)
            # A numeric regex is converted before the left operand runs.
            if self.maybe(0.25):
                return f'(({left}) {op} 1.234)'
            return f"({left} {op} {self.regex_operand(depth)})"
        if kind == 19:
            return self.regex()
        if kind == 20:
            return self.getline_expr()
        if kind == 21:
            # Shapes the compiler specialises.
            return self.special_expr()
        if kind == 22:
            self.mark("array-read")
            return f"{self.array_name()}[1, 2]"
        if kind == 23:
            return f"length({self.array_name()})"
        if kind == 24 and self.funcs:
            return self.call(depth)
        if kind == 25:
            return f"({self.scalar_name()} += $2)"
        return self.atom()

    def special_expr(self) -> str:
        """Emit a shape `compile.rs` rewrites into a fused instruction."""
        form = self.rng.randrange(8)
        if form == 0:
            self.mark("add-field")
            return f"({self.pick(['s', 'n', 't'])} += ${self.pick(['0', '1', '2'])})"
        if form == 1:
            self.mark("add-globals")
            return f"({self.pick(['s', 'n'])} += {self.pick(['a', 'b', 'i'])})"
        if form == 2:
            self.mark("inc-elem-field")
            return f"{self.array_name()}[${self.pick(['1', '2'])}]++"
        if form == 3:
            self.mark("length-record")
            return "length($0)"
        if form == 4:
            self.mark("length-var")
            return f"length({self.scalar_name()})"
        if form == 5:
            self.mark("sub-literal")
            return f'sub(/x/, "", {self.pick(["w", "s", "$0"])})'
        if form == 6:
            self.mark("split-record")
            return f"split($0, {self.array_name()}, / /)"
        self.mark("gsub-record")
        return 'gsub(/a/, "A")'

    def regex_operand(self, depth: int) -> str:
        if self.maybe(0.55):
            return self.regex()
        if self.maybe(0.45):
            # Dynamic pattern built by a side effect, then concatenated.
            return f'(({self.side(depth - 1)}) "")'
        return self.pick(['"a"', '"x"', '"[0-9]+"', '"."'])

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
                "close",
                "fflush",
                "system",
                "rand",
                "srand",
            ]
        )
        self.mark("builtin-" + name)
        if name == "length":
            form = self.rng.randrange(4)
            if form == 0:
                return "length()"
            if form == 1:
                return f"length({self.array_name()})"
            if form == 2:
                return "length($0)"
            return f"length({self.expr(depth - 1)})"
        if name == "split":
            arr = self.array_name()
            sep = self.pick(["/,/", '","', '" "', "FS", "/ /"])
            text = "$0" if self.maybe(0.4) else self.expr(depth - 1)
            if self.maybe(0.3):
                return f"split({text}, {arr})"
            return f"split({text}, {arr}, {sep})"
        if name in ("tolower", "toupper", "sin", "cos", "int", "sqrt", "exp"):
            arg = self.side(depth - 1) if self.maybe(0.35) else self.expr(depth - 1)
            return f"{name}({arg})"
        if name == "log":
            return "log(2)"
        if name == "atan2":
            return f"atan2({self.expr(depth - 1)}, 1)"
        if name == "close":
            return f'close("{self.pick(OUT_FILES + [PIPE_FILE, "in2.txt"])}")'
        if name == "fflush":
            return 'fflush("")' if self.maybe() else "fflush()"
        if name == "system":
            return 'system("true")'
        if name == "rand":
            # A bare rand() after a time-based srand() would differ between
            # the two sequential runs.  Always pin the seed first.
            self.mark("rand")
            seed = self.pick(["1", "2", "7", "99"])
            return f"(srand({seed}) ? rand() : rand())"
        if name == "srand":
            self.mark("rand")
            return f"srand({self.pick(['1', '2', '7', '99'])})"
        if name in ("sub", "gsub"):
            return self.sub_call(name, depth)
        if name == "substr":
            # A later argument may change CONVFMT.  The text is converted first.
            if self.maybe(0.35):
                return 'substr(1.234, ((CONVFMT = "%.1g") ? 1 : 1))'
            if self.maybe():
                return f"substr({self.expr(depth - 1)}, 1, 2)"
            return f"substr({self.expr(depth - 1)}, {self.side_index(depth - 1)})"
        if name == "index":
            if self.maybe(0.35):
                return 'index(1.234, ((CONVFMT = "%.1g") ? "23" : "2"))'
            return f"index({self.expr(depth - 1)}, {self.string()})"
        if name == "match":
            if self.maybe(0.35):
                return 'match(1.234, ((CONVFMT = "%.1g") ? "23" : "2"))'
            return f"match({self.expr(depth - 1)}, {self.regex_operand(depth)})"
        if name == "sprintf":
            if self.maybe(0.3):
                return 'sprintf(1.234, ((CONVFMT = "%.1g") ? "" : ""))'
            fmt = self.pick(
                [
                    '"%s"',
                    '"%d"',
                    '"%g"',
                    f'(({self.side(1)}) ? "%s" : "%g")',
                    # Format evaluation must not change the CONVFMT snapshot.
                    '((CONVFMT = "%.1g") ? "%s" : "%g")',
                ]
            )
            arg = self.pick([self.side(depth - 1), "1.234", self.scalar_name()])
            return f"sprintf({fmt}, {arg})"
        return self.num()

    def sub_call(self, name: str, depth: int) -> str:
        pattern = self.regex() if self.maybe(0.55) else self.regex_operand(depth)
        if name == "gsub":
            # Replacing every match with a longer string grows the record.
            # A short replacement keeps a later gsub from exhausting memory.
            repl = self.pick(['"Z"', '""', '"<"'])
        elif self.maybe(0.35):
            # A numeric replacement is converted with CONVFMT.  If the
            # target then changes CONVFMT, the conversion must already
            # have happened.
            repl = self.pick(["1.234", "x", f"({self.expr(max(depth - 1, 0))} + 0.5)"])
        elif self.maybe(0.4):
            repl = self.pick(['"Z"', '"<"', '"&"', f"({self.side(depth - 1)})"])
        else:
            repl = self.pick(['"Z"', '""', '"<"'])
        target_kind = self.rng.randrange(5)
        if target_kind == 0:
            return f"{name}({pattern}, {repl})"
        if target_kind == 1:
            return f"{name}({pattern}, {repl}, {self.scalar_name()})"
        if target_kind == 2:
            return f"{name}({pattern}, {repl}, $0)"
        if target_kind == 3:
            # Target subscript with a side effect, including CONVFMT.
            arr = self.array_name()
            if self.maybe(0.45):
                return f'{name}({pattern}, {repl}, {arr}[(CONVFMT = "%.{self.pick(["1", "3"])}g")])'
            return f"{name}({pattern}, {repl}, {arr}[{self.side_key(depth - 1)}])"
        return f"{name}({pattern}, {repl}, $({self.safe_index()}))"

    def call(self, depth: int) -> str:
        """Call any generated function.  Arguments match the parameter kinds.

        Missing arguments are trailing only.  Extra arguments are evaluated
        and dropped.  Nested calls appear as scalar arguments.
        """
        if not self.funcs:
            return self.expr(max(depth - 1, 0))
        # Inside a function every call is gated on `_d`.  Nested calls in
        # argument lists would otherwise recurse with no check and hit the
        # two engines' different depth limits.
        if self.in_func and not getattr(self, "_gated_call", False):
            self._gated_call = True
            try:
                inner = self.call(depth)
            finally:
                self._gated_call = False
            if RECURSION_CAP > 2:
                self.mark("deep-recursion")
            return f"((_d < {RECURSION_CAP}) ? ({inner}) : 0)"
        fn = self.pick(self.funcs)
        self.mark("call")
        args: list[str] = []
        scalars = fn["scalars"]
        arrays = fn["arrays"]
        # `_d` is the first parameter and is always passed.  Other trailing
        # arguments may be omitted; a middle argument is never skipped,
        # because AWK has no empty argument slot.
        if self.in_func:
            args.append("(_d + 1)")
        else:
            args.append("0")
        body_scalars = [p for p in scalars if p != "_d"]
        n_body = len(body_scalars)
        if n_body and self.maybe(0.12):
            n_body = self.rng.randrange(0, n_body)
            self.mark("missing-arg")
        for _p in body_scalars[:n_body]:
            if depth > 0 and self.maybe(0.28):
                args.append(self.call(depth - 1))
            elif self.maybe(0.4):
                args.append(self.side(max(depth - 1, 0)))
            elif self.maybe(0.5):
                args.append(self.expr(max(depth - 1, 0)))
            else:
                # Bare scalar name only.  Passing an array where a scalar
                # is required is a runtime error, and `u` is reserved for
                # the untyped-parameter case below.
                args.append(self.scalar_name())
        if n_body == len(body_scalars):
            # Always pass array parameters.  A missing array that is later
            # read as a scalar cannot be used as an array afterwards.
            for _ in arrays:
                args.append(self.array_name())
        if self.maybe(0.12):
            self.mark("extra-arg")
            args.append(self.side(1))
        return f"{fn['name']}({', '.join(args)})"

    def getline_expr(self) -> str:
        self.mark("getline")
        path = "in2.txt"
        form = self.rng.randrange(8)
        if form == 0:
            # Parentheses keep a following `/` from being read as a regex.
            return "(getline)"
        if form == 1:
            return f"(getline {self.scalar_name()})"
        if form == 2:
            return f'(getline $2 < "{path}")'
        if form == 3:
            # A dedicated array that for-in never walks, so a new key
            # cannot stretch a loop that is already running.
            return f'(getline G[1] < "{path}")'
        if form == 4:
            # Source is evaluated first; the side effect must be visible.
            # The side effect runs, and the source is still the prepared file.
            if self.maybe(0.5):
                return f'(getline {self.scalar_name()} < (((k = k) != "") ? "{path}" : "{path}"))'
            # The target may change RS after the source has been chosen.
            return f'(getline G[(RS = RS)] < "{path}")'
        if form == 5:
            return f'(("echo hi") | getline {self.scalar_name()})'
        if form == 6:
            return f'(getline $({self.safe_index()}) < "{path}")'
        # End of file: the target is still an array element, which must exist.
        self.mark("getline-eof")
        return f'(getline {self.array_name()}[{self.pick(["1", "2"])}] < "/dev/null")'

    def redirect(self) -> str:
        if self.maybe(0.62):
            return ""
        self.mark("redirect")
        path = self.pick(OUT_FILES)
        # A destination expression with a side effect that still names a
        # tracked file.  The comparison reads out1, out2, and pipe1.
        if self.maybe(0.4):
            dest = f'(((k = k) != "") ? "{path}" : "{path}")'
        else:
            dest = f'"{path}"'
        form = self.rng.randrange(5)
        if form == 0:
            return f" > {dest}"
        if form == 1:
            return f" >> {dest}"
        # Pipe to a different file so close order cannot mix the two writes.
        return f' | "cat >> {PIPE_FILE}"'

    # ----- statements ----------------------------------------------------

    def stmt(self, depth: int) -> str:
        kind = self.rng.randrange(22)
        if kind == 0:
            self.stmt_id += 1
            return f'print "o{self.stmt_id}", ({self.expr(2)})'
        if kind == 1:
            n = self.rng.randrange(0, 3)
            args = ", ".join(f"({self.side(2)})" for _ in range(n))
            redir = self.redirect()
            return f"print {args}{redir}" if args else f"print{redir}"
        if kind == 2:
            fmt = self.pick(
                [
                    '"%s\\n"',
                    '"%d\\n"',
                    '"%g\\n"',
                    f'(({self.side(1)}) ? "%s\\n" : "%g\\n")',
                    '((CONVFMT = "%.1g") ? "%s\\n" : "%g\\n")',
                ]
            )
            arg = self.pick([self.side(2), "1.234", self.scalar_name()])
            # Nested printf: an argument may itself print.
            if self.funcs and self.maybe(0.2):
                arg = self.call(1)
            return f"printf {fmt}, {arg}{self.redirect()}"
        if kind == 3:
            self.mark("if")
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
            return self.for_in(depth)
        if kind == 8 and self.loops:
            return self.pick(["break", "continue"])
        if kind == 9 and self.in_func:
            self.mark("return")
            if self.maybe(0.35):
                return "return"
            # `y = expr; return y` is fused by the compiler when it is last.
            if self.maybe(0.25):
                p = self.scalar_params[0] if self.scalar_params else "a"
                return f"{p} = {self.expr(2)}; return {p}"
            return f"return {self.expr(2)}"
        if kind == 10:
            arr = self.array_name()
            self.mark("delete")
            if self.maybe(0.4):
                return f"delete {arr}"
            return f"delete {arr}[{self.side_key(1)}]"
        if kind == 11:
            return self.block(depth - 1)
        if kind == 12 and self.in_rule and not self.in_func:
            self.mark("next")
            return "next"
        if kind == 13 and self.in_rule and not self.in_func and self.maybe(0.4):
            self.mark("nextfile")
            return "nextfile"
        if kind == 14 and self.maybe(0.04):
            self.mark("exit")
            if self.maybe(0.7):
                return "exit"
            return f"exit {self.side(1)}"
        if kind == 15:
            return self.getline_expr()
        if kind == 16 and self.in_func:
            return self.param_work()
        if kind == 17:
            return self.special_stmt()
        if kind == 18 and self.funcs:
            self.stmt_id += 1
            return f'print "c{self.stmt_id}", ({self.call(2)})'
        if kind == 19:
            # Observe a value in the middle of the program, not only at END.
            return f'print "v", {self.scalar_name()}, {self.array_name()}[1]'
        if kind == 20:
            target = self.lvalue(2)
            # `$n = $0` rebuilds the record from its fields.  Repeating that
            # doubles the record and can exhaust memory.
            if target.startswith("$"):
                return f"{target} = {self.pick([self.scalar_name(), self.string(), self.num()])}"
            return f"{target} = {self.expr(2)}"
        return self.expr(2)

    def special_stmt(self) -> str:
        form = self.rng.randrange(6)
        if form == 0:
            self.mark("add-field")
            return "s += $2"
        if form == 1:
            self.mark("inc-elem-field")
            return f"{self.pick(ARRAYS)}[$1]++"
        if form == 2:
            self.mark("sub-literal")
            return 'sub(/x/, "", w)'
        if form == 3:
            self.mark("gsub-record")
            return 'gsub(/a/, "A")'
        if form == 4:
            self.mark("split-record")
            return f"split($0, {self.pick(ARRAYS)}, / /)"
        return "n += NF"

    def param_work(self) -> str:
        usable = self.scalar_params or ["a"]
        p = self.pick(usable)
        form = self.rng.randrange(6)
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
        if form == 4 and self.array_params:
            arr = self.pick(self.array_params)
            return f"for ({p} in {arr}) {p} = {p} \"\""
        if form == 5 and self.funcs:
            return f'print "p", {p}, ({self.call(1)})'
        return f'print "p", {p}'

    def loop(self, kind: str, depth: int) -> str:
        self.loop_id += 1
        idx = f"_i{self.loop_id}"
        self.loops += 1
        self.mark(kind)
        body = self.block(depth - 1)
        self.loops -= 1
        # Bound the loop in the condition so `continue` cannot skip the
        # increment and hang.  The index is a fresh name, not a reused `i`.
        if kind == "while":
            return f"{idx} = 0; while (({idx}++) < 3) {body}"
        if kind == "do":
            return f"{idx} = 0; do {body} while (({idx}++) < 2)"
        return f"for ({idx} = 0; {idx} < 3; {idx}++) {body}"

    def for_in(self, depth: int) -> str:
        self.mark("for-in")
        arr = self.array_name()
        choices = list(self.scalar_params) + list(SCALARS)
        var = self.pick(choices)
        self.loops += 1
        body = self.block(depth - 1)
        self.loops -= 1
        return f"for ({var} in {arr}) {body}"

    def block(self, depth: int) -> str:
        n = 1 if depth <= 0 else self.rng.randrange(1, 3)
        parts = [self.stmt(depth) for _ in range(n)]
        return "{ " + "; ".join(parts) + " }"

    def function(self) -> str:
        name = f"f{len(self.funcs)}"
        # `_d` is first so a trailing missing argument cannot shift it.
        scalars = self.pick([["_d", "p"], ["_d", "p", "q"], ["_d", "p"]])
        arrays = ["arr"] if self.maybe(0.7) else []
        info = {"name": name, "scalars": scalars, "arrays": arrays}
        self.funcs.append(info)
        saved = (
            self.params,
            self.array_params,
            self.scalar_params,
            self.in_func,
        )
        self.params = scalars + arrays
        self.array_params = arrays
        self.scalar_params = [p for p in scalars if p != "_d"]
        self.in_func = True
        # Count the call, then print parameters so a wrong binding shows up
        # even when the function later returns or the program exits.
        bits = [
            "_ncall++",
            # printf keeps the marker on its own line even when OFS or ORS changed.
            f'printf "@call %s %d\\n", "{name}", _ncall',
            # Hard stop so a generator bug cannot recurse until the engines
            # disagree about the depth limit.
            "if (_ncall > 80) return",
            self.param_work(),
            self.block(2),
        ]
        # Call another function, including an earlier one, with a bounded
        # depth.  Mutual recursion is allowed because `_d` grows.
        if self.funcs and self.maybe(0.7):
            # `_d` starts at 0 and grows by 1 on every nested call.  The
            # cap is well below both engines' runaway limits.
            if RECURSION_CAP > 2:
                self.mark("deep-recursion")
            bits.append(f'if (_d < {RECURSION_CAP}) print "r", ({self.call(2)})')
        # A branch that assigns a local and then returns it.  This is last
        # so the compiler's return fusion has to keep the branch target.
        if self.maybe(0.35):
            p = self.pick(self.scalar_params) if self.scalar_params else "p"
            bits.append(f"if ({p}) {p} = {p}; else {p} = {p} + 0")
            bits.append(f"return {p}")
        elif self.maybe(0.45):
            bits.append(f"return {self.pick(self.scalar_params)} + _d")
        body = "{ " + "; ".join(bits) + " }"
        (
            self.params,
            self.array_params,
            self.scalar_params,
            self.in_func,
        ) = saved
        params = scalars + arrays
        return f"function {name}({', '.join(params)}) {body}"

    def prelude(self) -> str:
        """Initialise scalars and arrays so later reads are defined."""
        bits = [
            "a = 1",
            "b = 2",
            "c = 3",
            "i = 1",
            "n = 0",
            's = "x"',
            't = "a"',
            "x = 1.5",
            "y = 0",
            'w = "ax"',
            "k = 1",
            "_ncall = 0",
            'CONVFMT = "%.3g"',
            'A[1] = "a"',
            "A[2] = 2",
            'B[1] = "b"',
            'F[1] = "f"',
            "C[1] = 0",
            "C[2] = 0",
            'G[1] = "g"',
        ]
        return "; ".join(bits)

    def error_stmt(self) -> str:
        """A deliberate runtime error.  Used in a minority of programs."""
        self.mark("deliberate-error")
        form = self.rng.randrange(5)
        if form == 0:
            return "zzz = 1; print zzz[1]"
        if form == 1:
            return "print 1 / 0"
        if form == 2:
            return "print $(-1)"
        if form == 3:
            return "print nosuch()"
        # A dynamic pattern is compiled at runtime, so a bad one is a
        # runtime error rather than a syntax skip.
        return 'print ("x" ~ "[")'

    def rule(self) -> str:
        self.in_rule = True
        action = "{ " + self.stmt(1) + "; " + self.stmt(1) + " }"
        form = self.rng.randrange(6)
        if form == 0:
            self.mark("pattern-none")
            text = action
        elif form == 1:
            self.mark("pattern-regex")
            text = f"{self.regex()} {action}"
        elif form == 2:
            self.mark("pattern-expr")
            text = f"({self.pick(['NR == 1', 'NF > 0', '$1 != \"\"', 'a > 0'])}) {action}"
        elif form == 3:
            self.mark("pattern-range")
            text = f"NR == 1, NR == 2 {action}"
        elif form == 4:
            self.mark("pattern-range")
            text = f"/a/, /x/ {action}"
        else:
            # Missing action means `{ print }`.
            self.mark("pattern-print")
            text = self.pick(["NR == 1", "/a/", "$0 ~ /x/"])
        self.in_rule = False
        return text

    def program(self) -> str:
        self.inject_error = self.maybe(0.03)
        parts = []
        nfunc = self.rng.randrange(3, 6)
        for _ in range(nfunc):
            parts.append(self.function())
        self.in_begin = True
        stmts = [self.prelude()]
        # Always call at least one function from BEGIN, often nested.
        if self.funcs:
            stmts.append(f'print "begin-call", ({self.call(2)})')
            if self.maybe(0.6):
                stmts.append(f'print "nested", ({self.call(2)})')
        nstmt = self.rng.randrange(6, 14)
        while len(stmts) < nstmt:
            stmts.append(self.stmt(2))
        # Untyped read: a name used as a number, then as an array.  This is
        # generated from the same machinery as every other statement, not
        # pasted from a known bug report.
        if self.maybe(0.06):
            # An unused name read as a number must become a scalar, so a
            # later use as an array is an error.  The name and the numeric
            # context vary so this is not one pasted program.
            self.mark("untyped")
            name = self.pick(["u", "v0", "v1", "zz"])
            how = self.pick(
                [
                    f"({name} == 0)",
                    f"({name} + 1)",
                    f"({name} += 0)",
                    f"(-{name})",
                ]
            )
            stmts.append(f'print "u", {how}; {name}[1] = 7; print "u1", {name}[1]')
        if self.maybe(0.2):
            fn = next((f for f in self.funcs if f["arrays"]), None)
            if fn:
                args = ["0"] + ["1"] * (len(fn["scalars"]) - 1) + ["u2"]
                stmts.append(f'{fn["name"]}({", ".join(args)})')
                stmts.append('print "u2-after", (("1" in u2) ? u2[1] : "no")')
        if self.inject_error:
            stmts.append(self.error_stmt())
        # Close redirected streams so END sees a finished file even when
        # close_all walks outputs in hash order.
        stmts.append('close("out1"); close("out2"); close("pipe1")')
        parts.append("BEGIN { " + "; ".join(stmts) + " }")
        self.in_begin = False
        if self.maybe(0.7):
            parts.append(self.rule())
            if self.maybe(0.35):
                parts.append(self.rule())
        # `next` or `exit` inside a function must drop that function's
        # frame.  END then reads the global of the same name.
        if self.maybe(0.16):
            how = self.pick(["next", "exit"])
            self.mark("leave-frame")
            parts.append(f"function leave(a) {{ {how} }}")
            if how == "next":
                parts.append("{ leave(7) }")
            else:
                parts.append("BEGIN { leave(7) }")
        if self.maybe(0.08):
            self.mark("nextfile")
            parts.append("{ nextfile }")
        # An invalid dynamic pattern must fail before a later side effect.
        if self.maybe(0.08):
            self.mark("bad-regex")
            parts.append("function badside() { print \"badside\"; return \"z\" }")
            if self.maybe(0.5):
                parts.append('BEGIN { w = "a"; sub("(", badside(), w) }')
            else:
                parts.append('BEGIN { print (badside() ~ "(") }')
        parts.append(self.dump())
        return "\n".join(parts)

    def invocation(self, utf8: bool):
        """Build one program plus the command line and input files.

        Returns `(prog, argv, files, stdin)`.  `argv` is the argument list
        after the hawkr binary: options, the program, then operands.
        """
        prog = self.program()
        args: list[str] = []
        files: dict[str, bytes] = {}
        stdin = inputs(utf8)[self.rng.randrange(len(inputs(utf8)))].encode()

        if self.maybe(0.28):
            self.mark("cli-v")
            args += ["-v", f"cli_v={self.pick(['1', 'hello', 'a:b', ''])}"]
            prog = 'BEGIN { print "cli_v", cli_v }\n' + prog
        if self.maybe(0.28):
            self.mark("cli-F")
            fs = self.pick([":", ",", "|", " "])
            args += ["-F", fs]
            prog += '\n{ print "cliF", $1, $2, NF }\n'
        if self.maybe(0.12):
            # CSV mode is shared by both engines.  A quoted comma and a
            # quoted newline make the record reader and the splitter run.
            self.mark("cli-csv")
            args += ["--csv"]
            stdin = b'a,"b,c",d\n"e\nf",g\n'
            prog += '\n{ print "csv", NR, NF, $2 }\n'

        operands: list[str] = []
        mode = self.rng.randrange(10)
        if mode <= 2:
            # Two input files, sometimes with FS=: between them.
            files["file1"] = b"a b c\n1 2 3\n"
            files["file2"] = b"x:y:z\np:q\n"
            operands = ["file1", "file2"]
            if mode == 0:
                self.mark("argv-assign")
                operands = ["file1", "FS=:", "file2"]
            prog += '\n{ print "file", FILENAME, FNR, $0, $1 }\n'
            stdin = b""
        elif mode <= 4:
            files["filea"] = b"alpha\n"
            files["fileb"] = b"beta\n"
            operands = ["filea", "fileb"]
            self.mark("argv-rewrite")
            if self.maybe(0.5):
                # Skip filea by rewriting ARGV before any file is read.
                prog = 'BEGIN { ARGV[1] = "fileb"; print "argv", ARGV[1], ARGC }\n' + prog
            else:
                prog = 'BEGIN { ARGC = 2; print "argc", ARGC, ARGV[1] }\n' + prog
            prog += '\n{ print "rw", FILENAME, $0 }\n'
            stdin = b""

        rs_mode = self.rng.randrange(8)
        if rs_mode == 0:
            self.mark("rs-regex")
            prog = 'BEGIN { RS = "[,:;]" }\n' + prog
            stdin = b"a,b:c;d\n"
            operands = []
        elif rs_mode == 1:
            self.mark("rs-paragraph")
            prog = 'BEGIN { RS = "" }\n' + prog
            stdin = b"one two\nstill one\n\nsecond para\n\n"
            operands = []
        elif rs_mode == 2:
            self.mark("long-record")
            # 80_000 bytes is long enough to cross the reader's 64 KiB chunk.
            stdin = (b"x" * 80_000) + b"\nshort\n"
            operands = []
            prog += '\n{ print "long", length($0), NR }\n'

        if self.maybe(0.35):
            self.mark("rand")
            seed = self.pick(["1", "2", "7", "99"])
            prog = f"BEGIN {{ srand({seed}); print \"rand\", rand(), rand() }}\n" + prog

        # RS and long-record branches can drop the file operands.  Keep the
        # coverage marks only when those operands are still on the command line.
        self.features.discard("argv-assign")
        self.features.discard("argv-rewrite")
        if "FS=:" in operands:
            self.mark("argv-assign")
        if "filea" in operands or "fileb" in operands:
            self.mark("argv-rewrite")

        argv = args + [prog] + operands
        return prog, argv, files, stdin

    def dump(self) -> str:
        lines = ["END {"]
        lines.append('  print "@calls", _ncall+0')
        for name in SCALARS:
            lines.append(f'  print "{name}", {name}')
        for arr in ARRAYS + ["G"]:
            lines.append(f'  for (_k in {arr}) print "{arr}", _k, {arr}[_k]')
        lines.append("}")
        return "\n".join(lines)


def inputs(utf8: bool) -> list[str]:
    rows = ["", "a b c\n", "1 2 3\nx y\n", "hello\n", "x1\na2\n", "a\nx\n"]
    if utf8:
        rows += ["é α\n", "aéb 2\n"]
    return rows


def run(hawkr, argv, inp, locale, vm: bool, stats: str | None, cwd: str):
    env = dict(os.environ, LC_ALL=locale)
    env["HAWKR_VM"] = "1" if vm else "0"
    if stats:
        env["HAWKR_VM_STATS"] = stats
    if isinstance(inp, str):
        inp = inp.encode()
    try:
        p = subprocess.run(
            [hawkr] + list(argv),
            input=inp,
            capture_output=True,
            env=env,
            cwd=cwd,
            timeout=8,
        )
    except subprocess.TimeoutExpired:
        return None
    files = {}
    for name in ("out1", "out2", "pipe1", "in2.txt", "file1", "file2", "filea", "fileb"):
        path = os.path.join(cwd, name)
        if os.path.exists(path):
            with open(path, "rb") as f:
                files[name] = f.read()
    return p.stdout, p.stderr, p.returncode, files


def count_calls(stdout: bytes) -> int:
    # The marker is written with printf, so OFS and ORS cannot hide it.
    return stdout.count(b"@call ")


def prepare_work(work: str, extra: dict[str, bytes] | None = None) -> None:
    os.makedirs(work, exist_ok=True)
    with open(os.path.join(work, "in2.txt"), "w", encoding="utf-8") as f:
        f.write("one\ntwo\nthree\n")
    if extra:
        for name, data in extra.items():
            with open(os.path.join(work, name), "wb") as f:
                f.write(data)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--count", type=int, default=5000)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument(
        "--hawkr",
        default=os.path.join(os.path.dirname(__file__), "..", "target", "release", "hawkr"),
    )
    ap.add_argument("--locale", default="C")
    ap.add_argument("--require-vm", action="store_true")
    ap.add_argument("--require-features", action="store_true")
    ap.add_argument("--max-mismatch", type=int, default=20)
    ap.add_argument("--dump", default="")
    opts = ap.parse_args()
    hawkr = os.path.abspath(opts.hawkr)
    utf8 = "UTF-8" in opts.locale.upper() or "utf8" in opts.locale.lower()
    rng = random.Random(opts.seed)
    seen = set()
    mismatches = 0
    fallbacks = 0
    runtime_errors = 0
    syntax_skips = 0
    hang_skips = 0
    programs_with_calls = 0
    calls_executed = 0
    output_bytes = 0
    ran = 0
    attempts = 0
    feature_counts: dict[str, int] = {}
    root = tempfile.mkdtemp(prefix="hawkr-fuzz-")
    try:
        while ran < opts.count and attempts < opts.count * 8:
            attempts += 1
            work = os.path.join(root, f"run{attempts}")
            gen = Gen(rng, utf8)
            prog, argv, extra_files, inp = gen.invocation(utf8)
            prepare_work(work, extra_files)
            key = tuple(argv)
            if key in seen:
                continue
            seen.add(key)
            if opts.dump:
                with open(opts.dump, "a", encoding="utf-8") as df:
                    df.write(repr(argv) + "\n" + prog + "\n\n####\n\n")
            stats = os.path.join(work, "stats")
            walk_dir = os.path.join(work, "walk")
            vm_dir = os.path.join(work, "vm")
            shutil.copytree(work, walk_dir)
            shutil.copytree(work, vm_dir)
            walk = run(hawkr, argv, inp, opts.locale, False, None, walk_dir)
            vm = run(hawkr, argv, inp, opts.locale, True, stats, vm_dir)
            used = ""
            if os.path.exists(stats):
                used = open(stats).read()
            if walk is None and vm is None:
                hang_skips += 1
                continue
            if walk is None or vm is None:
                print(f"timeout on one engine only\nargv={argv!r}\n{prog}", file=sys.stderr)
                mismatches += 1
                ran += 1
                continue
            if walk[2] == 2 and b"syntax error" in walk[1]:
                syntax_skips += 1
                if syntax_skips <= 5:
                    print(f"SYNTAX skip\n{prog}\n{walk[1]!r}", file=sys.stderr)
                continue
            if "vm" not in used.split():
                fallbacks += 1
                if opts.require_vm:
                    print(f"fallback {used.strip()!r}\n{prog}", file=sys.stderr)
                    mismatches += 1
                    ran += 1
                    if mismatches >= opts.max_mismatch:
                        break
                    continue
            if walk != vm:
                mismatches += 1
                print(f"MISMATCH locale={opts.locale} seed={opts.seed} input={inp!r}", file=sys.stderr)
                print(f"argv={argv!r}", file=sys.stderr)
                print(prog, file=sys.stderr)
                print(
                    f"walk {walk[2]} stdout={walk[0][:400]!r} stderr={walk[1][:400]!r} files={ {k: v[:80] for k, v in walk[3].items()} }",
                    file=sys.stderr,
                )
                print(
                    f"vm   {vm[2]} stdout={vm[0][:400]!r} stderr={vm[1][:400]!r} files={ {k: v[:80] for k, v in vm[3].items()} }",
                    file=sys.stderr,
                )
                if mismatches >= opts.max_mismatch:
                    break
            else:
                if walk[2] != 0:
                    runtime_errors += 1
                ncall = count_calls(walk[0])
                if ncall:
                    programs_with_calls += 1
                    calls_executed += ncall
                output_bytes += len(walk[0])
                for feat in gen.features:
                    feature_counts[feat] = feature_counts.get(feat, 0) + 1
            ran += 1
    finally:
        shutil.rmtree(root, ignore_errors=True)
    share = (runtime_errors / ran) if ran else 0.0
    call_share = (programs_with_calls / ran) if ran else 0.0
    print(
        f"ran {ran} distinct programs, mismatches {mismatches}, fallbacks {fallbacks}, "
        f"runtime errors {runtime_errors} ({share:.1%}), syntax skips {syntax_skips}, "
        f"hang skips {hang_skips}, programs with calls {programs_with_calls} "
        f"({call_share:.1%}), calls executed {calls_executed}, "
        f"avg stdout {((output_bytes / ran) if ran else 0):.0f} bytes, "
        f"locale {opts.locale}, seed {opts.seed}"
    )
    if feature_counts:
        top = ", ".join(
            f"{k}={v}" for k, v in sorted(feature_counts.items(), key=lambda kv: -kv[1])[:32]
        )
        print(f"features {top}")
        missing = [name for name in REQUIRED_FEATURES if feature_counts.get(name, 0) == 0]
        if missing:
            print("missing features: " + ", ".join(missing), file=sys.stderr)
            if opts.require_features:
                return 1
    elif opts.require_features:
        print("missing features: no programs recorded features", file=sys.stderr)
        return 1
    if ran < opts.count:
        print(f"only {ran} programs ran, wanted {opts.count}", file=sys.stderr)
        return 1
    return 1 if mismatches else 0


if __name__ == "__main__":
    sys.exit(main())
