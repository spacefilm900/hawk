# hawkr development history

This file keeps technical notes that used to be in the changelog, for anyone working on hawkr's code. The changelog itself, [CHANGELOG.md](../CHANGELOG.md), describes what changed for people using hawkr.

## 1.3.0 (31 December 2026): speed-ups

More speed-ups since 1.2.1. Global variables are found by position
rather than by name, and array keys, `split`, `sub` and `gsub` copy
text less often.

## 1.2.0 (7 November 2026): speed-ups

Released as hawk v1.2. Behaviour is unchanged from 1.1: the full test collection,
both regular-expression test tables, and a check that hawkr reads
programs exactly as pyawk does all gave the same results.

- Built-in variables such as `NR` are updated on every input line
  without allocating new memory.
- Fields are recorded as positions within the input line. A field used
  only as a number is never copied out as a separate string.
- Splitting fields on the pattern `[ ]+` scans the line directly
  rather than using the regular-expression engine.
- Array updates such as `c[$1]++` look up the key without copying it,
  and use a faster hash function.
- When `gsub` replaces fixed text with text of the same length, it
  edits the line in place.
- A `printf` format that never changes is analysed only once.

Bugs in the new code, caught and fixed before the release:

- Five unusual cases that the new faster code handled wrongly, found
  by CodeRabbit, an automated code reviewer.

## The original port plan (to version 1.1)

# hawk plan

The goal is pyawk v1.0 parity: everything in pyawk's tag `v1.0`, judged by
the same corpus. The work proceeds in small TDD commits, and
`tools/regress.sh` runs after each one. Each phase ends at a green, pushed
commit.

## Phases

| # | Phase | Contents | Done when |
|---|---|---|---|
| 0 | Bootstrap | cargo crate, README/DESIGN/PLAN/LICENSE, corpus copied from pyawk, Python runners driving `target/release/hawk`, `tools/regress.sh`, baseline recorded | ✅ |
| 1 | Lexer | tokens as an enum, keywords and builtins, `FUNC_NAME` (no space before `(`), newline and semicolon rules (newlines dropped after `, { && \|\| do else`, runs collapse, `\`-newline continuation, comments), regex-vs-division, regex literals (`\/`, `/` inside brackets, `[:class:]`), string escapes (shared with `-v`/`-F`/operands), numbers (`1e` is 1 then `e`), `**` and `**=`, line numbers for errors | unit tests port pyawk's `test_lexer.py` and more ✅ |
| 2 | Parser and AST | recursive descent with pyawk's precedence table; concatenation vs unary minus; `no_gt` inside `print`; `(a,b)` groups and `(a,b) in arr`; `getline` forms; ranges; function definitions and calls; lvalues; the context checks (`return`, `break`/`continue`, `next`); syntax errors with line numbers | parses every corpus program the references accept, and rejects pyawk's syntax-error tests |
| 3 | Values and core runtime | `Value` (num/str/strnum/uninit), number to string (integer rule, `CONVFMT`/`OFMT`), string to number (longest prefix), comparison rules; compile the AST to closures; variables as slots; expressions, assignment operators, `++`/`--`, `print` to stdout, `BEGIN`/`END`, `if`/`while`/`do`/`for`/`break`/`continue`/`exit`; control flow as an enum | `BEGIN`-only golden cases pass |
| 4 | Fields and records, and the CLI | the main loop over operands and stdin, `var=value` operands, `RS` (single char, `""` paragraph mode, regex), `FS` (`" "`, single char, `""`, regex), `$n` read and assign, `NF` assignment, `$0` rebuild with `OFS`, `NR FNR FILENAME`, strnum fields; `next`; options `-F` (with escapes, `t`), `-v`, `-f` (repeatable, `-`), `--` | the `basic`, `fields` and `one_liners` golden categories pass |
| 5 | printf and number formatting | hand-written, C-compatible `%d %i %o %x %X %u %c %s %e %E %f %F %g %G %%`, flags, width, precision, `*`; exact glibc rounding; inf/nan spellings; `strtod`-compatible parsing | `builtins/printf_formats`, `basic/number_output`, and a unit-test table checked against C `printf` |
| 6 | Regex | ERE parser (bracket expressions, classes, `{m,n}` intervals, anchors, escapes), Thompson NFA, lazy DFA with a capped cache, leftmost-longest `find_at`, the repeat limit 32767; dynamic regexes from strings; `~ !~`, regex patterns | most of `tools/regex_check.py`; collating symbols and equivalence classes may wait for v1.1 |
| 7 | Arrays, builtins, functions, ranges, I/O | `in`, `delete`, `SUBSEP`, `for (k in a)`; `length substr index split sub gsub match sprintf tolower toupper sin cos atan2 exp log sqrt int rand srand system close fflush`; user functions (scalars by value, arrays by reference, untyped parameters that become arrays, recursion); range patterns; `getline` (all five forms); `print`/`printf` with `> >> \|`; `close()` status; `ARGV`/`ARGC` | the golden corpus 99/99, onetrue 215/215, gawk 190/190, as pyawk v1.0 |
| 8 | v1.0 release | docs, a performance check against pyawk and mawk, tag `v1.0` | the user signs off |

Later, after v1.0 and in pyawk v1.1's order (all done on `enhancements`,
below): `nextfile`, `ENVIRON` and the full I/O audit, the POSIX parse-time
errors, UTF-8 locale mode, collating symbols and equivalence classes, and
the regex differential at 570/570.

## Baseline (phase 0, stub binary)

The stub binary answers `hawk: not implemented yet` with exit status 2:

| Suite | Pass | Fail | Skip |
|---|---|---|---|
| golden (9 categories) | 0 | 99 | 0 |
| onetrue | 19 | 196 | 9 |
| gawk | 22 | 168 | 114 |
| **corpus total** | **41** | **463** | **123** |
| regex patterns | 37 | 533 | – (878 of 13,503 lines) |

The 41 corpus passes are cases whose expected stdout is empty. The 37 regex
passes are patterns that all three references reject with an error. They
are trivial passes, but they are recorded in `PASSING`/`REGEX_PASSING`, so
they count as regressions if they ever break. To check the harness itself,
pyawk (via `--awk`) scores 504/0/123 and 570/0, the same as its own runners.

## Progress log

* Phase 0: bootstrap and baseline.
* Phase 1: `error.rs` (syntax/runtime errors, pyawk's message format) and
  `lexer.rs` (`process_escapes`, `tokenize`). 16 unit tests: all of
  pyawk's `test_lexer.py` plus CRLF continuation, string continuation,
  line numbers, `[]/]`, `[^]/]`, `[[:alpha:]/]`, `.5`, `1.e2`, `1e999`,
  `0x1A`, octal wrap (`"\501"` is `A`, checked against all three
  references), and non-UTF-8 bytes. Corpus unchanged (41/463/123; regex
  37/533): nothing runs programs yet.
* Phase 2: `ast.rs` (node types in pyawk's shapes, canonical dump) and
  `parser.rs` (recursive descent, a port of pyawk v1.0's `parser.py`:
  precedence with the concatenation, `in` and `cmd | getline` quirks,
  assignment after `|| && ~ <`, `$` operand rules, print `>` redirection and
  `print (a, b)`, `(i, j) in arr`, ranges, functions, and every parse-time
  check with pyawk's messages). 38 parser unit tests (all of pyawk's
  `test_parser.py` plus extras); 55 unit tests in total. Hidden flag
  `hawk --dump-ast`; `tools/ast_check.py` compares it with pyawk v1.0 on all
  627 corpus programs: 599 identical trees, 28 rejected by both with the
  same message, 0 mismatches. Of the 28, 27 are rejected by the reference
  majority; `gawk/getline.awk` (`cmd | getline x + 1`) is accepted by all
  three references but rejected by pyawk v1.0 and so by hawk (the case is
  skipped: the references disagree on its output). Corpus unchanged.
* Phase 3 (and most of 4 and 7, since they fell out of the same code):
  `value.rs` (values, strnum, CONVFMT/OFMT conversion, `strtod`-style
  parsing, comparison) with an interim `format.rs` printf (marked for
  phase 5); `array.rs` (insertion-ordered arrays), `input.rs` (records for
  every RS; regex RS waits for phase 6), `io.rs` (redirections, pipes,
  close, system), `rand.rs` (CPython's MT19937, so `rand()` matches pyawk);
  `interp.rs`, a tree-walking interpreter (DESIGN.md, "Execution model"):
  variables and function cells, expressions, assignments, control flow,
  `exit`, BEGIN/END, the main loop, ranges, fields and NF, getline (all
  forms), every builtin except the regex ones; `cli.rs` with `-F -v -f --`.
  `cmd | getline x + 1` now parses as gawk and mawk do (a deliberate
  difference from pyawk v1.0). Everything still failing needs the regex
  engine (phase 6): golden 79/99, onetrue 159/56/9, gawk 136/54/114,
  corpus total 374/130/123; regex patterns unchanged at 37/533.
* Phase 6: the regex engine in `src/regex/` (ERE parser, Thompson NFA,
  lazy DFA with byte classes and a flushed state cache, leftmost-longest
  search with a reverse-DFA fallback that keeps match loops linear for most
  patterns; pyawk v1.1's limits and messages), `subst.rs` (sub/gsub, regex
  split), and the wiring: `~ !~`, `/re/` patterns, dynamic regexes with a
  capped cache, `match`/`RSTART`/`RLENGTH`, `sub`/`gsub`, `split`, regex FS
  (with paragraph mode) and regex RS. Corpus 504/0/123 (golden 99/99,
  onetrue 215/0/9, gawk 190/0/114); regex patterns 570/570 (13,503 lines
  agree). `tools/bench.py` added for phase 8.
* Phase 5: the formatter in `format.rs` audited against the C library:
  `tools/printf_table.py` records 17,939 glibc `snprintf` answers
  (`tests/data/printf_table.tsv`) and a unit test checks every one. All
  agree except glibc's `%#g` slip when rounding up to a power of ten,
  where hawk keeps pyawk's (and the C standard's) answer. Integers beyond
  128 bits are now exact (`%o` of 1e40 printed a saturated value before).

## v1.1 port (branch `enhancements`)

pyawk v1.1's extras, in four stages; `main` stays at v1.0.

* Harness: pyawk v1.1's corpus categories, the UTF-8 regex table and the
  C regex table as a hard gate. Corpus 535/26/121, AST 0 mismatches with
  8 programs pending.
* Stage 1, POSIX parse-time errors and settled decisions: `next` in
  BEGIN/END is a syntax error and allowed in a function; builtin argument
  counts; `split` and `sub`/`gsub` targets; `printf` skips C length
  modifiers; tests for `-v NF=3`, deep nesting and the regex corners.
  Corpus 535/26/121 (the failures are stages 2-4), AST 7 pending.
* Stage 2, `nextfile`: corpus 542/19/121 (golden `nextfile` 7/7), AST
  0 pending. Left: 6 `io` cases (stage 3), 13 `utf8` cases (stage 4).
* Stage 3, I/O audit and ENVIRON: `cmd | getline` leaves NR alone,
  `getline < dir` is -1 and a directory operand an error; null names are
  fatal; `-` is a file for output; special names, `close()` and `fflush()`
  as in pyawk v1.1's decision table; write errors ("write error on NAME",
  exit 2); SIGPIPE death; deep nesting uses pyawk's message. Corpus
  548/13/121 (golden `io` 18/18, `environ` 5/5); the 13 failures are all
  `utf8` (stage 4). `tests/io.rs` has 19 end-to-end I/O tests.
* Stage 4, UTF-8 mode: the locale picks UTF-8 or C mode; string
  builtins, `split`/`FS = ""` and `printf` count characters; Unicode
  classes and case maps from gawk 5.4.1 (equal to pyawk's); regexes
  match characters (code-point sets compiled to UTF-8 byte tries, invalid
  bytes as U+DC80..DCFF); `%c` in C mode is the low byte. Corpus
  561/0/121 (golden `utf8` 13/13), UTF-8 regex table 2152/0 and now a
  hard gate, C table 13503/0, AST 654 same + 28 rejected by both, 0
  pending. Benchmark: UTF-8 mode within noise of C mode.

