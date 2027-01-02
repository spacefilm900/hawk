# Maintainer guide (HANDOVER)

## Purpose

This guide lets any new maintainer, human or AI agent, take over hawkr
from the repository alone. It is the entry point: it says what to read,
how to build and verify the tree, how releases and branches work, and
the rules every change must follow. Nothing outside this repository is
needed to carry on the work.

Start here. Then read [README.md](README.md) for how to use hawkr, [docs/TESTING.md](docs/TESTING.md) for how it's tested, and [DESIGN.md](DESIGN.md) for how it's built and why each behaviour was chosen. [PLAN.md](PLAN.md) has the current plan. If this guide or DESIGN.md disagrees with anyone's memory of events, the files in the repository win.

hawkr was developed by Keith Haviland (the owner) working with AI
assistants: the code was written by Grok Bot and reviewed by CodeRabbit,
with the decisions recorded in DESIGN.md.

## Project overview and scope

hawkr (Haviland Awk) is a POSIX AWK interpreter written in Rust. It began as a port of pyawk, the Python original, and is now the main Haviland AWK project, developed independently of pyawk.

It uses only Rust's standard library: `[dependencies]` and
`[dev-dependencies]` in `Cargo.toml` are empty, and unit tests use
Rust's built-in test framework. Do not add outside Rust libraries (Rust calls them crates). The
helpers in `tools/` are small Python scripts for testing only; they do
not ship with hawkr.

Programs and data are handled as bytes, so input that is not valid UTF-8
passes through unchanged. In a UTF-8 locale, string functions, `printf`
and regexes count characters, as in pyawk. By default hawkr compiles the
syntax tree to bytecode and runs that; the tree walker in `interp.rs` is
the fallback, and `HAWKR_VM=0` selects it on purpose. pyawk turns the tree into a chain of small Python functions instead.

The target is POSIX.1-2024 AWK (IEEE Std 1003.1-2024), including
`nextfile` and shortest matching (`*?`, `+?`, `??`, `{m,n}?`). Gawk-only extensions such as `gensub()`,
`BEGINFILE`/`ENDFILE`, `IGNORECASE` and the time functions are out of
scope unless the owner asks for them as opt-in additions.

The latest release is 1.5.0. Changes made on `enhancements` after it are listed under Unreleased in CHANGELOG.md.

On 31 December 2026 the owner approved renaming the project from hawk
to hawkr, because other AWK tools are called hawk. Living documentation,
the Cargo package, the binary and the `HAWKR_*` environment variables
use the new name. The old `HAWK_*` names remain aliases; if both are
set, the new name wins. Earlier releases keep the name hawk.

## Error messages and warnings

hawkr reports every error in the same layout. The man page's DIAGNOSTICS section describes it for users. The message gives the line and column, says how far through the input hawkr had got, and shows the program line with a `^` under the problem. Some messages add a `hint:` line.

Three parts of the code are involved. `src/error.rs` holds the error type that every part of hawkr uses to report a problem. `src/source.rs` keeps track of where each part of the program came from. `src/diagnostic.rs` turns an error into the printed message. `tests/messages.rs` checks the full printed text of the main messages, and `tests/diagnostic.rs` checks that each error records the right file, line and column. A change to a message's wording shows up as a failing test there. Like all text users see, a new or changed message needs the owner's approval.

## Repository map

| Path | What |
|---|---|
| `src/main.rs` | The executable: hands the command line to the library |
| `src/lib.rs` | The library root; declares the modules |
| `src/cli.rs` | the command line and options |
| `src/error.rs` | the error type that every part of hawkr uses to report a problem |
| `src/source.rs` | keeps track of where each part of the program came from |
| `src/diagnostic.rs` | turns an error into the printed message |
| `src/lexer.rs`, `src/parser.rs`, `src/ast.rs` | Lexer, recursive-descent parser, syntax tree |
| `src/interp.rs` | Tree-walking interpreter, still available with `HAWKR_VM=0` (`HAWK_VM` is an alias) |
| `src/vm.rs`, `src/vm/` | Default bytecode engine |
| `src/value.rs`, `src/array.rs`, `src/format.rs` | Values, arrays, printf |
| `src/input.rs` | cutting input into records |
| `src/io.rs` | files, pipes and commands that a program reads or writes by name |
| `src/charset.rs` | whether hawkr counts bytes or characters, depending on the locale |
| `src/subst.rs` | the replacement rules for `sub()`, `gsub()` and `split()` |
| `src/rand.rs` | `rand()` and `srand()`, giving the same numbers as pyawk |
| `src/regex/` | POSIX ERE engine: parser, NFA, lazy DFA, longest search, and a shortest-match walk for `*?`, `+?`, `??`, `{m,n}?` |
| `src/unicode_tables.rs` | Generated Unicode class and case tables (from gawk under C.UTF-8) |
| `tests/run.rs` | end-to-end tests of the `hawkr` binary |
| `tests/io.rs` | end-to-end input and output tests |
| `tests/utf8.rs` | end-to-end UTF-8 tests |
| `tests/help.rs` | `--help` and `-h` |
| `tests/messages.rs` | the full printed text of the main error messages |
| `tests/diagnostic.rs` | the file, line and column each error records |
| `tests/cli_options.rs` | `--unbuffered` and `--dump-bytecode` |
| `tests/csv.rs` | `--csv` and `--csv-sep`, on both engines |
| `tests/shortest.rs` | POSIX shortest matching |
| `tests/vm_engine.rs` | the bytecode engine matches the tree walker |
| `tests/examples.rs` | Runs each documented example on both engines and checks the saved output |
| `examples/` | Eleven short AWK programs with comments, sample input and saved output |
| `tests/corpus/golden/` | Golden corpus copied from pyawk (154 cases; see below) |
| `tests/corpus/gawk/`, `tests/corpus/onetrue/` | Imported suites, with licence notices in those folders |
| `tests/corpus/regex_differential.json` | Regex results for plain text, each the answer most reference awks give. A gate: see docs/TESTING.md. |
| `tests/corpus/regex_differential_utf8.json` | Regex results for UTF-8 text, each the answer most reference awks give. A gate: see docs/TESTING.md. |
| `tests/corpus/PASSING`, `REGEX_PASSING` | Cases that passed last time; a run fails only on a regression |
| `tools/regress.sh` | Full local regression; stops on the first failure |
| `tools/check.sh` | The same suites, with a pass/fail summary for every suite |
| `tools/run_corpus.py`, `tools/regex_check.py` | Corpus and regex runners |
| `tools/vm_fuzz.py` | compare the tree walker and the bytecode engine |
| `tools/slowdown.py` | compare two hawkr builds; CI fails a confirmed slowdown |
| `tools/ast_check.py` | Parser parity with pyawk, when `../pyawk` is present |
| `tools/differential.py` | Slow live comparison with reference awks (CI's separate job) |
| `ci/github-ci.yml` | Canonical GitHub Actions workflow (copied to `.github/workflows/ci.yml`) |
| `.github/workflows/release.yml` | Builds download archives on a `v*` tag; `workflow_dispatch` is a dry run |
| `man/hawkr.1` | Manual page |
| `CHANGELOG.md` | Notable changes by version (Keep a Changelog) |
| `docs/` | Copies of pyawk's DESIGN notes at v1.0 and v1.1, plus `docs/TESTING.md` and `docs/HISTORY.md` |
| `DESIGN.md`, `PLAN.md` | How hawkr is built and why; the current plan |
| `LICENSE` | MIT licence, copyright Keith Haviland |

## Setup and build

A stable Rust toolchain is required. `rust-toolchain.toml` asks rustup
for stable plus `rustfmt` and `clippy`.

```sh
cargo build --release          # produces target/release/hawkr
target/release/hawkr --version
target/release/hawkr 'BEGIN { print "hello" }'
```

There is nothing to install from crates.io. The Python scripts in
`tools/` need Python 3 and the standard library only.

## Running the tests

The committed `.out` files and regex tables are enough for the main
gate. Reference awks are needed only for `tools/differential.py` and
for regenerating tables.

```sh
make check                     # the single command: every suite, then a summary
python3 tools/speed.py --runs 9   # times hawkr against gawk 5.3.2
python3 tools/slowdown.py --base-rev origin/enhancements   # fail if this tree is slower
python3 tools/vm_fuzz.py --count 5000 --require-vm --require-features  # walker and VM on random programs
make challenge                 # Independent POSIX AWK Challenge v0.6
tools/check.sh                 # the same, invoked directly
tools/regress.sh               # the same suites; stops on the first failure
cargo test                     # Rust's own unit and end-to-end tests
python3 tools/test_tools.py    # unit tests of the Python harness
python3 tools/run_corpus.py [-v] [--diff]
python3 tools/regex_check.py
python3 tools/ast_check.py     # needs a pyawk checkout at ../pyawk
```

`tools/speed.py` expects gawk 5.3.2 at `/tmp/gawk-5.3.2/bin/gawk`. If an older hawkr build from commit `08ccc6e`, the last one before the bytecode engine, is at `/tmp/hawk-stage1/hawk-08ccc6e`, it's timed too, for comparison.

`make check` / `tools/check.sh` must not be given flags that rewrite
test data (`--update-passing` and the like). After a genuine
improvement, `--update-passing` on the individual runners records newly
passing cases; do that only on purpose, in its own commit.

`tools/differential.py` is the slow extra check (CI's `differential`
job). It needs reference awks and is not part of `make check`. docs/TESTING.md explains it.

## Expected current results

docs/TESTING.md records the latest results. A run of `make check` should give the same counts or better, without editing any tests. If a count drops, that's a regression.

The golden corpus is pyawk's, minus four cases that are pyawk-specific
(`errors/missing_brace`, `errors/next_in_begin`,
`builtins/printf_c_strnum`, `control/exit_status`). The imported onetrue
and gawk counts match pyawk's. A later run should match these counts,
or beat them without editing tests. If a count drops, that is a
regression.

## Release and git workflow

* **`main` is the published branch.** It holds the latest release, 1.5.0. It changes only through a release pull request the owner approves, and its history is never rewritten. Each release is marked by a tag, a named label for one commit: `v1.0`, `v1.1`, `v1.2`, `v1.2.1`, `v1.3.0`, `v1.4.0` and `v1.5.0`.
* **Do all work on a branch made from `enhancements`,** and bring it back through a pull request (a proposed change put up for review). CodeRabbit, an automated reviewer on GitHub, comments on every pull request. Each finding it makes is turned into a test before it's fixed. Only the owner approves a merge.
* **Review history.** Pull requests #1 and #2 were opened only so CodeRabbit could review the early work. They were closed without merging and kept for the record. Every change since then has come in through a reviewed pull request, from #3 onwards. The
  branches they used are kept as the tags `archive/review-base` and
  `archive/cursor-faster-interpreter-993d`; never merge those tags.
* **Tags and GitHub releases only with the owner's approval.** A tag is
  a named label for one commit, used to mark a release. Do not create
  one yourself.
* **CI** (GitHub Actions, `.github/workflows/ci.yml`) runs on push to
  `enhancements` or `main`, on pull requests into `enhancements` or `main`, on
  manual dispatch, and weekly. The `check` job is fmt, clippy with
  `-D warnings`, `cargo test`, the release build, the harness tests,
  `run_corpus.py` and `regex_check.py` (the same steps as
  `tools/regress.sh`, apart from `ast_check.py`, which needs pyawk).
  It runs on Linux and on macOS. The `slowdown` job builds the base
  revision and this revision on one Linux runner and fails if
  `tools/slowdown.py` confirms that this revision is slower. The
  `vm-fuzz` job builds hawkr and runs `tools/vm_fuzz.py` with a seed
  printed in the log. The
  `challenge` job checks out awk-posix-challenge at tag v0.6 and runs
  that project's runner; a portable-case failure fails the job. The
  `differential` job installs reference awks and runs
  `tools/differential.py`. The workflow uses no outside Rust libraries and no passwords or keys.
* **Release archives.** `.github/workflows/release.yml` builds macOS downloads for Apple Silicon and Intel, and Linux downloads for x86-64 and 64-bit Arm, when a `v*` tag is pushed. Do not push a tag yourself.
  Starting that workflow by hand on GitHub is a dry run. It builds the archives but publishes nothing.

## Standing rules

These come from the owner (Keith Haviland) and apply to every change:

1. **Never alter tests.** If there is a problem with an imported test,
   a golden case, or a POSIX-challenge case, report it back. Do not edit
   the test to make it pass.
2. **Test first.** Add or extend a test that fails, then change the
   interpreter, then confirm the test passes.
3. **Small commits.** One idea per commit, with a clear message.
4. **Full regression after each change.** Run `make check` (or
   `tools/regress.sh`) after each change, not only at the end.
5. **Freeze results before a fix.** Record what fails today before you
   change anything, so you can tell a fix from a new breakage.
6. **Tie-break.** When behaviour is unclear: POSIX first; then the
   majority of onetrue awk, `gawk --posix` and mawk. Record the choice
   in DESIGN.md and pin it with a test. BusyBox is not part of the
   tie-break.
7. **No third-party crates.** hawkr must keep an empty `[dependencies]`
   and `[dev-dependencies]`.

## Code style

These are the written rules. They are not extra CI gates.

* **Comments.** Moderately generous, aimed at a bright reader who does
  not know Rust well. Say what a part does and why. Explain a
  non-obvious Rust idiom. Do not comment every line.
* **Formatting and lints.** `cargo fmt` (default rustfmt) and
  `cargo clippy --all-targets -- -D warnings`. CI also sets
  `RUSTFLAGS=-D warnings`. Do not add pedantic or nursery clippy groups,
  a complexity limit, or a missing-docs lint, unless the owner asks.
* **No crates, no `unsafe`.** `[dependencies]` and `[dev-dependencies]`
  stay empty. Production code does not add `unsafe`. The existing
  SIGPIPE path in `src/cli.rs` is the documented exception: two C
  library calls, wrapped in a safety comment.

## Licences

* The interpreter is MIT, copyright (c) 2026 Keith Haviland; see
  [LICENSE](LICENSE).
* The shortest-match code adapts MinRX under BSD-2-Clause; see
  [MINRX-LICENSE](MINRX-LICENSE).
* `tests/corpus/gawk/` is GNU Awk 5.4.1 test data, GPL v3 or later; see
  [tests/corpus/gawk/NOTICE.md](tests/corpus/gawk/NOTICE.md) and
  [tests/corpus/gawk/LICENSE-GPL-3.0.txt](tests/corpus/gawk/LICENSE-GPL-3.0.txt).
* `tests/corpus/onetrue/` is onetrue awk test data, Lucent Technologies
  1997 notice; see
  [tests/corpus/onetrue/NOTICE.md](tests/corpus/onetrue/NOTICE.md).

Those imported files are test data only and are not part of the
interpreter. hawkr's import tooling does not delete those folders first,
so re-importing does not strip the notices.

## Related resources

These are sibling GitHub repositories under `spacefilm900`. They are not part of
the hawkr tree.

* **[spacefilm900/pyawk](https://github.com/spacefilm900/pyawk)** — the
  Python original. `tools/ast_check.py` and `tools/regress.sh` look for
  a checkout at `../pyawk`.
* **[spacefilm900/awk-posix-challenge](https://github.com/spacefilm900/awk-posix-challenge)**
  — an independent POSIX AWK challenge (v0.6 is the final tagged
  corpus). Run it with `make challenge`, or
  `python3 tools/runner.py --cmd /path/to/hawkr` in a checkout of that
  repository. Observational cases record common practice where the standard is unclear, so failing one isn't a POSIX failure. Some cite Austin Group interpretation #1198, a ruling by the group that maintains POSIX. DESIGN.md explains it. Do not edit the case
  files.
* **[spacefilm900/awk-volume-tests](https://github.com/spacefilm900/awk-volume-tests)**
  — a large-input check that runs a portable program over the complete
  works of Shakespeare. Output must match the committed expected text
  byte for byte.
* **Reference awks** used for votes, imports and the differential job.
  hawkr does not hard-code their locations; put them on `PATH`:

  | reference | usual name on PATH |
  |---|---|
  | mawk | `mawk` |
  | onetrue awk (the "one true awk") | `original-awk`, `onetrue-awk` or `bwk-awk` |
  | gawk 5.4.1 (the differential job runs `gawk --posix`) | `gawk` |
  | BusyBox (comparison only, not a tie-break voter) | `busybox awk` |

  `tools/differential.py` finds these on `PATH` and skips any that are
  missing; `--ref NAME=CMD` overrides a name. `tools/gen_unicode_tables.py`
  uses `--gawk`, else `$HAWKR_REF_GAWK` (or `$HAWK_REF_GAWK`), else `gawk` on `PATH`.

## Known open items

* **A late write failure can point to the wrong place.** If writing to a file only fails when hawkr finishes and empties its output buffers, the error message can name a line of the program that has nothing to do with that write.
* **Very long program lines are printed in full in error messages.** A program line 200,000 characters long appears whole above the `^`. Trimming the line around the `^` is under consideration.
* **One approved message can't be triggered.** No known program produces `unexpected )`, because other messages catch those mistakes first. It's kept in case a later change makes it reachable.
* **Arrays use a fast hash, not a secure one.** Each array mixes a random number into its hash, so input can't be prepared in advance to make arrays slow. It's still not a cryptographic hash. DESIGN.md, under "Values", explains the trade-off.

## Suggested first task for a new maintainer

A good first task, if the owner wants to test a handover, is to add
**`gensub()`** as an opt-in gawk extension, following gawk's behaviour.

`gensub()` is gawk's general substitution function. It is self-contained,
well documented in the gawk manual, and gawk itself is the oracle (the
program you check correct output against). It exercises the regex engine,
the builtins and the test workflow without changing the POSIX core.

Rules for that work:

* Implement it only if the owner asks, and only on a branch created for
  the experiment (or in a separate copy of the repository). Do not put
  it straight onto `enhancements` unless the owner says to.
* It must be opt-in. A POSIX program that does not call `gensub()` must
  behave exactly as it does today.
* **Every POSIX result must stay unchanged.** Run `make check` before
  and after; the unit, golden, onetrue, gawk-imported, and regex counts
  must not regress. Do not edit existing tests to make a change look
  green.
* Add new tests for `gensub()` itself, rather than altering the imported
  suites.
* Do not add a third-party crate in order to implement it.

A harder second task, if that one goes well, is `BEGINFILE`/`ENDFILE`,
which touches the parser and the main input loop. Avoid `IGNORECASE`
(it changes behaviour almost everywhere) and the time functions (they
are hard to test reliably).
