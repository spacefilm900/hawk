# Testing and repository layout

This page explains how hawkr is tested, gives the latest results, and describes how the source code is laid out. It's mainly for people working on hawkr. To install and use hawkr, start with the [README](../README.md). For the rules a change must follow, see [HANDOVER.md](../HANDOVER.md).

## Words used on this page

- **Reference awks:** the three other awks that hawkr is compared with. They are onetrue awk (installed as `original-awk`), GNU awk run as `gawk --posix`, and mawk.
- **Golden corpus:** a collection of small awk programs, each with its input and the exact output it must produce.
- **Gate:** a check that must pass before a change is accepted. A **report** is a check whose results are shown but don't block a change.
- **Regression:** something that used to work and now doesn't.
- **The two engines:** hawkr normally runs programs on its bytecode engine (the "VM"). The older tree-walking engine (the "walker") is kept for testing, and for the few programs the bytecode engine can't run.
- **Differential check:** running the same programs through hawkr and the reference awks, and comparing the results.

## Latest results

Recorded on 1 January 2027. Running `make check` should give the same counts or better. If a count drops, that's a regression. The parse-tree check needs a copy of pyawk beside hawkr, and the challenge runs separately, with `make challenge`.

| check | what it tests | result |
|---|---|---|
| golden corpus | 154 small programs, in 14 groups | all 154 pass |
| onetrue suite | tests copied from onetrue awk | 215 pass, 9 skipped |
| gawk suite | tests copied from GNU awk | 192 pass, 112 skipped |
| regex tables | patterns checked against the answer most reference awks give | every line agrees: 13,503 lines of plain text and 2,152 of UTF-8 |
| parse trees | hawkr reads each program into the same structure as pyawk 1.1 | 682 programs: 653 read the same way, 28 rejected by both, 1 deliberate difference |
| printf table | printf output compared with the C library's | all 17,939 cases agree |
| Independent POSIX AWK Challenge, v0.6 | a separate set of tests written from the POSIX standard | all 475 portable cases pass |

A skipped test is one that hawkr isn't expected to pass. It might check gawk's own wording of an error, use a feature only gawk has, need a particular national language setting, or cover a case where the reference awks disagree among themselves.

The deliberate parse-tree difference is `golden/functions/extra_args.awk`. hawkr reads it the same way as pyawk, but words its warning about the extra argument differently.

The challenge sorts its tests into three kinds. *Portable* cases are behaviour the POSIX standard settles, and they're the gate. *Observational* cases record common practice where the standard is unclear, and *nonportable* cases cover behaviour the standard leaves to each awk. Those two kinds are reported only. hawkr matches 48 of the 52 observational cases and the 1 nonportable case.

## How to run the tests

```sh
make check                     # every suite, then a one-line-per-suite summary (see HANDOVER.md)
make challenge                 # Independent POSIX AWK Challenge v0.6
tools/regress.sh               # the full regression: run it after every change
cargo test                     # Rust's own unit and end-to-end tests
tools/test_tools.py            # unit tests of the Python harness
tools/run_corpus.py [-v] [--diff] [CATEGORY | CATEGORY/NAME ...]
tools/regex_check.py [--show N]
tools/differential.py [--ref NAME=CMD ...] [--only stress|regex|golden]   # needs reference awks
python3 tools/vm_fuzz.py --count 5000 --require-vm --require-features  # walker and VM on random programs
python3 tools/slowdown.py --base-rev origin/enhancements   # fail if this tree is slower
```

### Engine cross-check

`tools/vm_fuzz.py` runs the same generated program on the tree walker and
the bytecode engine and compares stdout, stderr, exit status, and the
files it writes. `--seed` repeats a run. The generator also covers
`-v` and `-F`, ARGV/ARGC rewrites, operand assignments such as `FS=:`
between files, regex RS, paragraph mode (`RS=""`), very long records,
deeper recursion, and `srand` with a fixed seed followed by `rand`.

One case isn't tested. If a program writes to the same file both through a pipe and directly, the two writes can finish in either order, so both engines can be right and still produce different files.

CI runs a bounded job on every pull request. It prints the seed in the
log. To reproduce a failure:

```sh
python3 tools/vm_fuzz.py --count 2500 --seed SEED --require-vm --require-features
```

### Slowdown alarm

`tools/slowdown.py` builds two release binaries on the same machine and
times a fixed set of workloads taken from `tools/speed.py` and
`tools/bench.py` (arithmetic, function calls, and the usual file
programs on generated input). Shakespeare is not required.

Each round runs the old build and then the new one. The score is the middle value (the median) of the ratios between them, so a burst of load on the machine slows both builds and cancels out. The inputs are sized so each workload takes about 0.3 seconds or more on GitHub. A workload counts as slower when the new build takes at least 20% longer and at least 0.03 seconds longer. Workloads under 0.05 seconds aren't judged, because timing noise would swamp them. If any workload looks slower, it's measured again, and the check fails only if the second measurement agrees.

```sh
# Compare two binaries you already built:
python3 tools/slowdown.py --base /path/to/old/hawkr --head target/release/hawkr

# Build a git revision as the base, and this tree as the head:
python3 tools/slowdown.py --base-rev origin/enhancements

# Same check, but print a slowdown and still exit 0:
python3 tools/slowdown.py --base-rev origin/enhancements --warn-only
```

CI runs this on every pull request and on pushes to `enhancements` or
`main`. The job fails when the check finds a confirmed slowdown.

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
  This table is a gate: every line must agree.
* `tests/corpus/regex_differential_utf8.json` does the same for 88 patterns
  on UTF-8 text (2,152 lines, onetrue-awk and `gawk --posix` under
  `LC_ALL=C.UTF-8`). Also a gate.
* `tests/corpus/shortest_match.json` holds 701 shortest-matching cases, checked by `tests/shortest.rs`.

How the runners judge progress: `tests/corpus/PASSING` and `REGEX_PASSING`
list the cases hawkr passed last time. A run fails only if one of those cases
fails now, which is a regression. After an improvement, record it with
`--update-passing`. Each runner takes `--awk CMD` to test another awk
instead. That is how the harness itself was checked: pyawk v1.1 passes 561
of 561 corpus cases (121 skipped) and agrees on all 15,655 regex lines.

`tools/ast_check.py` compares hawkr's parse of every corpus program with
pyawk v1.1's, using the hidden `hawkr --dump-ast` flag (regress.sh runs it
when a pyawk checkout sits next to this repository, and says so when it
skips it). One program is listed as a deliberate difference; see Latest results.

`tools/differential.py` is the slow check, and it needs reference awks: mawk,
onetrue-awk (`original-awk`), `gawk --posix` and BusyBox, skipping any that
are missing. Each awk is limited to 1 GiB of memory where the system supports it, because mawk can use far more than that on one regex test and stall the check. macOS doesn't support this limit, so there the awks run without it.

* **Gate:** 18 stress programs on large generated inputs must match the
  majority of the references.
* **Reports only:** the regex tables, run against the installed reference awks, and the golden corpus, compared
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
* `slowdown`: builds the base revision and this revision on one Linux
  runner, then runs `tools/slowdown.py`. A confirmed slowdown fails the
  job. See "Slowdown alarm" above.
* `differential`: installs the reference awks with apt, then runs
  `tools/differential.py`. It is separate and slower, and it runs on Linux.

The workflow uses no outside Rust libraries (called crates) and no passwords or keys.

`.github/workflows/release.yml` builds download archives when a `v*` tag
is pushed. `workflow_dispatch` is a dry run: it builds and uploads
workflow artifacts, and publishes nothing.

## Layout

| Path | What |
|---|---|
| `src/main.rs` | the executable: hands the command line to the library |
| `src/lib.rs` | the library root; declares the modules |
| `src/cli.rs` | command-line options |
| `src/error.rs` | the error type that every part of hawkr uses to report a problem |
| `src/diagnostic.rs` | turns an error into the message printed on standard error |
| `src/source.rs` | keeps track of where each part of the program came from, so messages can name the file, line and column |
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
| `tests/io.rs`, `tests/utf8.rs` | end-to-end tests of input and output, and of UTF-8 |
| `tests/messages.rs` | the full printed text of the main error messages |
| `tests/diagnostic.rs` | the file, line and column each error records |
| `tests/cli_options.rs` | `--unbuffered` and `--dump-bytecode` |
| `tests/csv.rs` | `--csv` and `--csv-sep`, on both engines |
| `tests/shortest.rs` | POSIX shortest matching |
| `tests/vm_engine.rs` | the bytecode engine matches the tree walker |
| `tests/examples.rs` | runs each documented example on both engines and checks the saved output |
| `tests/data/` | test data: the printf table |
| `examples/` | eleven short AWK programs, with sample input and saved output |
| `man/hawkr.1` | the manual page |
| `DESIGN.md` | architecture and Rust notes |
| `HANDOVER.md` | guide for a new maintainer |
| `CHANGELOG.md` | notable changes by version |
| `PLAN.md` | the current plan |
| `docs/HISTORY.md` | technical notes moved out of the changelog |
| `docs/pyawk-v1.0-DESIGN.md` | pyawk's design notes at v1.0: the semantic decisions hawkr follows |
| `docs/pyawk-v1.1-DESIGN.md` | pyawk's design notes at v1.1 |
| `tools/` | test runners (Python, test tooling only) |
| `tools/vm_fuzz.py` | compare the tree walker and the bytecode engine |
| `tools/check.sh` | what `make check` runs |
| `tools/posix_challenge.sh` | what `make challenge` runs |
| `tools/slowdown.py` | compare two hawkr builds on a fixed set of workloads |
