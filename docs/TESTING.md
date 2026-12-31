# Testing and repository layout

This page holds the detailed test notes and the source layout that used
to sit on the README front page. For a first run, start with
[README.md](../README.md). For the rules a change must follow, see
[HANDOVER.md](../HANDOVER.md).

## Current results

Figures below were recorded on 30 December 2026 under the old name
hawk, then confirmed after the 31 December 2026 rename. A later
`make check` should match these counts, or beat them without editing
tests. If a count drops, that is a regression.

| suite | result |
|---|---|
| golden corpus | 154 of 154 |
| imported onetrue suite | 215 passed, 9 skipped |
| imported gawk suite | 192 passed, 112 skipped |
| regex tables | every line agrees (13,503 C-locale lines, 2,152 UTF-8 lines) |
| parse trees vs pyawk | 682 programs, 0 mismatches |

`printf` also agrees with the C library on a table of about 18,000 cases
(`tools/printf_table.py`).

The Independent POSIX AWK Challenge
([spacefilm900/awk-posix-challenge](https://github.com/spacefilm900/awk-posix-challenge),
tag v0.6) is a separate check. `make challenge` clones that tag and runs
the challenge's own runner. Portable cases are the gate; observational
cases are reported and do not fail the run. See HANDOVER.md.

## How to run the tests

```sh
make check                     # every suite, then a one-line-per-suite summary (see HANDOVER.md)
make challenge                 # Independent POSIX AWK Challenge v0.6
tools/regress.sh               # the full regression: run it after every change
cargo test                     # unit tests only
tools/test_tools.py            # unit tests of the Python harness
tools/run_corpus.py [-v] [--diff] [CATEGORY | CATEGORY/NAME ...]
tools/regex_check.py [--show N]
tools/differential.py [--ref NAME=CMD ...] [--only stress|regex|golden]   # needs reference awks
python3 tools/vm_fuzz.py --count 5000 --require-vm --require-features  # walker and VM on random programs
```

### Engine cross-check

`tools/vm_fuzz.py` runs the same generated program on the tree walker and
the bytecode engine and compares stdout, stderr, exit status, and the
redirect files. `--seed` repeats a run. The generator now also covers
`-v` and `-F`, ARGV/ARGC rewrites, operand assignments such as `FS=:`
between files, regex RS, paragraph mode (`RS=""`), very long records,
deeper recursion, and `srand` with a fixed seed followed by `rand`.

Two redirects that write the same path, where close order decides the
contents, stay a known non-goal: pipe and file writes to one path can
finish in different orders even when both engines are right.

CI runs a bounded job on every pull request. It prints the seed in the
log. To reproduce a failure:

```sh
python3 tools/vm_fuzz.py --count 2500 --seed SEED --require-vm --require-features
```

* `tests/corpus/golden/` is pyawk v1.1's golden corpus: 154 cases in 14
  categories. The expected output comes from the reference awks. The `utf8`
  category runs with `LC_ALL=C.UTF-8`, the rest with `LC_ALL=C`; a
  `NAME.environ` file adds environment variables, and each golden case runs
  in a throwaway copy of its directory.
* `tests/corpus/onetrue/` and `tests/corpus/gawk/` are the test suites
  imported from onetrue-awk and GNU awk. `MANIFEST.tsv` marks each case to
  run, to compare in sorted order, or to skip.
* `tests/corpus/regex_differential.json` records the majority answer of mawk,
  onetrue-awk and `gawk --posix` for 570 regex patterns (13,503 lines).
  This table is a hard gate: every line must agree.
* `tests/corpus/regex_differential_utf8.json` does the same for 88 patterns
  on UTF-8 text (2,152 lines, onetrue-awk and `gawk --posix` under
  `LC_ALL=C.UTF-8`). Also a hard gate.

How the runners judge progress: `tests/corpus/PASSING` and `REGEX_PASSING`
list the cases hawkr passed last time. A run fails only if one of those cases
fails now, which is a regression. After an improvement, record it with
`--update-passing`. Each runner takes `--awk CMD` to test another awk
instead. That is how the harness itself was checked: pyawk v1.1 passes 561
of 561 corpus cases (121 skipped) and agrees on all 15,655 regex lines.

`tools/ast_check.py` compares hawkr's parse of every corpus program with
pyawk v1.1's, using the hidden `hawkr --dump-ast` flag (regress.sh runs it
when a pyawk checkout sits next to this repository, and says so when it
skips it).

`tools/differential.py` is the slow check, and it needs reference awks: mawk,
onetrue-awk (`original-awk`), `gawk --posix` and BusyBox, skipping any that
are missing.

* **Gate:** 18 stress programs on large generated inputs must match the
  majority of the references.
* **Reports only:** the regex probe run live, and the golden corpus, compared
  with the references that agree with each other.

## Continuous integration

`.github/workflows/ci.yml` (canonical copy `ci/github-ci.yml`) runs on push
to `enhancements` or `main`, on pull requests, on manual dispatch and weekly.
It has these jobs:

* `check`: `cargo fmt --check`, clippy with `-D warnings`, `cargo test`, the
  release build, the harness tests, `run_corpus.py` (bytecode engine and
  tree walker) and `regex_check.py`. These are the same steps as
  `tools/regress.sh`, apart from `ast_check.py`, which needs the pyawk
  checkout. The job runs on Linux and on macOS. On macOS the debug unit
  test `regex::parse::tests::deep_nesting_is_an_error_not_a_crash` is
  skipped in the runner: it overflows an 8 MiB debug thread there, while
  the release binary completed the same depth of regex without crashing.
  `runs_when_the_big_stack_cannot_be_reserved` is also skipped on macOS,
  because `ulimit -v` is not supported there. Neither test is edited.
* `vm-fuzz`: builds the release binary and runs `tools/vm_fuzz.py` with a
  seed taken from the run id. The seed is printed in the log. A mismatch
  fails the job.
* `challenge`: checks out awk-posix-challenge at the v0.6 commit, builds
  hawkr, and runs the challenge runner. A portable-case failure fails the
  job.
* `differential`: installs the reference awks with apt, then runs
  `tools/differential.py`. It is separate and slower, and it runs on Linux.

The workflow uses no third-party crates and no secrets.

`.github/workflows/release.yml` builds download archives when a `v*` tag
is pushed. `workflow_dispatch` is a dry run: it builds and uploads
workflow artifacts, and publishes nothing.

## Layout

| Path | What |
|---|---|
| `src/main.rs` | the executable: hands the command line to the library |
| `src/lib.rs` | the library root; declares the modules |
| `src/cli.rs` | command-line options |
| `src/error.rs` | the error type: syntax errors with a source line, runtime errors |
| `src/charset.rs` | UTF-8 locale handling |
| `src/lexer.rs` | program text to tokens; string escapes |
| `src/ast.rs` | the syntax tree, and its canonical text dump |
| `src/parser.rs` | tokens to syntax tree (recursive descent), parse-time checks |
| `src/value.rs` | AWK values: numbers, strings, strnums; conversions and comparison |
| `src/format.rs` | `printf` formatting, checked against the C library |
| `src/interp.rs` | the tree-walking interpreter, used as the fallback and with `HAWKR_VM=0` |
| `src/vm.rs`, `src/vm/` | the default bytecode engine |
| `src/array.rs` | insertion-ordered AWK arrays |
| `src/input.rs` | record reading (`RS`) |
| `src/io.rs` | files, pipes, `close`, `system` |
| `src/rand.rs` | `rand`/`srand`, identical to pyawk's |
| `src/regex/` | the regex engine: ERE parser, NFA, lazy DFA, leftmost-longest search, shortest matching |
| `src/subst.rs` | sub/gsub replacement and regex splitting |
| `src/unicode_tables.rs` | generated Unicode class tables |
| `tests/run.rs` | end-to-end tests of the `hawkr` binary |
| `tests/help.rs` | `--help` and `-h` |
| `tests/io.rs`, `tests/utf8.rs` | end-to-end I/O and UTF-8 tests |
| `tests/data/` | test data: the printf table |
| `man/hawkr.1` | the manual page |
| `DESIGN.md` | architecture and Rust notes |
| `HANDOVER.md` | guide for a new maintainer |
| `CHANGELOG.md` | notable changes by version |
| `PLAN.md` | the phased plan for the port, up to v1.1 (later work is in DESIGN.md and HANDOVER.md) |
| `docs/pyawk-v1.0-DESIGN.md` | pyawk's design notes at v1.0: the semantic decisions hawkr follows |
| `docs/pyawk-v1.1-DESIGN.md` | pyawk's design notes at v1.1 |
| `tools/` | test runners (Python, test tooling only) |
| `tools/vm_fuzz.py` | compare the tree walker and the bytecode engine |
| `tools/check.sh` | what `make check` runs |
| `tools/posix_challenge.sh` | what `make challenge` runs |
