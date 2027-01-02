# Changelog

This file records the notable changes in each version of hawkr, newest
first. It follows the [Keep a
Changelog](https://keepachangelog.com/en/1.1.0/)
layout. Versions up to and including 1.2.1 were released under the
project's earlier name, **hawk**. The project was renamed hawkr on
31 December 2026.

## [Unreleased]

### Added

- `--csv` reads CSV (comma-separated values) input, with quoted fields that
  can hold commas and line breaks, as gawk and onetrue awk do. `--csv-sep`
  does the same with another separator, such as `;` or a tab.

## [1.5.0] - 2027-01-02

Clearer error messages that show where a problem is, and eleven short AWK
example programs. The documentation has also been rewritten to be easier to
read.

### Added

- Eleven short AWK example programs, with comments, sample input and saved
  output, in the `examples/` folder. New automatic tests run each example on
  both of hawkr's engines and check the saved output.
- The `examples/` folder is now included in every download.
- A warning when a `printf` or `sprintf` format asks for more values
  than it's given, as in `printf "%s and %s\n", "one"`. The missing
  value is still treated as empty, and the program carries on.

### Changed

- Every error message has been rewritten in plain words. For example,
  `unterminated string` is now `this string has no closing "`. When hawkr can
  point to the problem in the program, the message gives the line and column,
  then shows that line with a `^` under the problem, and sometimes ends with a
  `hint:` line. If the program came from a file given with `-f`, the message
  names the file. For an error while the program is running, a second line
  says how far through the input hawkr had got, such as `while reading record
  2 of input.txt`. Errors still give exit status 2.
- Letters outside plain English, such as `é`, now appear as themselves
  in messages, rather than as codes like `'\xc3'`.
- If hawkr hits a problem in its own code, the message now says it's a
  bug in hawkr and asks you to report it on the [hawkr issues
  page](https://github.com/spacefilm900/hawkr/issues).
- The README, manual page, `hawkr --help`, changelog and maintainer guides
  have been revised for readers new to hawkr. `hawkr --help` now has a section
  on errors and warnings. Technical notes moved out of earlier changelog
  entries are kept in [docs/HISTORY.md](https://github.com/spacefilm900/hawkr/blob/main/docs/HISTORY.md).
- [PLAN.md](https://github.com/spacefilm900/hawkr/blob/main/PLAN.md) adds a future phase in which a model from OpenAI reviews
  hawkr and writes tests designed to find mistakes.

### Fixed

- If the output can't be written, for example because the disk is full,
  `--help`, `--version` and `--dump-ast` now give a clear message and
  exit status 2, rather than crashing.
- The automatic comparison with other awks now limits how much memory
  each one can use. Without the limit, mawk could use so much memory on
  one test that the whole check stalled.

### Known issues

- If writing to a file only fails when hawkr finishes and writes its remaining
  output, the error message can name a line of the program that has nothing
  to do with that write.
- Very long program lines are printed in full in error messages.

## [1.4.0] - 2026-12-31

Two new command-line options: `--unbuffered`, for passing output
straight
to another program, and `--dump-bytecode`, for seeing how hawkr will run
a
program. There are also stronger automatic checks on speed and
correctness.

### Added

- `--unbuffered`, which sends output on as soon as it is written:
  standard
  output after each `print` or `printf`, and each write to a command
  opened
  with `|`. Useful when another program reads hawkr's output as it
  arrives.
  Output to files is unchanged.
- `--dump-bytecode`, which lists the instructions a program is turned
  into
  and exits without running it. Useful for debugging and for seeing how
  hawkr carries out a program.
- A check on every pull request that fails if a change makes hawkr
  noticeably slower: 20% or more on any of ten timed workloads.
- Tougher automatic cross-checks between the bytecode engine and the
  older
  engine. They now also cover `-v`, `-F`, changes to the list of input
  files, record separators, very long lines, deeper recursion and random
  numbers.

## [1.3.0] - 2026-12-31

The first release under the name hawkr. It adds a faster bytecode
engine,
shortest matching, a full help page, a manual page and ready-made
downloads, and fixes a macOS bug with empty lines.

### Added

- Shortest matching from POSIX.1-2024: `*?`, `+?`, `??` and
  `{m,n}?` match as little text as possible.
- A faster bytecode engine, now used by default. hawkr turns each
  program into a compact list of instructions and runs those, rather
  than working through the program's structure step by step as the
  older tree-walking engine does. Set `HAWKR_VM=0` to use the older
  engine. Set `HAWKR_VM_STATS` to a file name to record which engine
  ran each program.
- More speed-ups since 1.2.1, mostly for programs that use many
  variables or arrays, or `split`, `sub` and `gsub`. The details are in
  [docs/HISTORY.md](https://github.com/spacefilm900/hawkr/blob/main/docs/HISTORY.md).
- A full help page from `hawkr --help` or `hawkr -h`, printed on
  standard output with exit status 0. A mistake on the command line
  still produces the original one-line usage message.
- A manual page, `man/hawkr.1`. Read it before installing with
  `man ./man/hawkr.1`.
- This changelog.
- The Independent POSIX AWK Challenge (version 0.6), a separate set of
  tests written from the POSIX standard, now runs in the automatic
  checks on GitHub. Run it locally with `make challenge`.
- Ready-made downloads for Linux (Intel and Arm) and macOS (Apple
  Silicon and Intel). GitHub builds them and attaches them to a release
  when a version tag such as `v1.3.0` is added. The build can also be
  test-run without publishing anything.
- The automatic checks now run on macOS as well as Linux.

### Changed

- The project is now called hawkr. The program, the Rust package and
  the documentation all use the new name. The old environment variable
  names `HAWK_VM` and `HAWK_VM_STATS` still work. If an old name and a
  new name are both set, the new name wins.
- The README is shorter. Detailed notes on testing and the layout of
  the source code are now in `docs/TESTING.md`.

### Fixed

- On macOS, after a program set `$0` (the whole input line) to an
  empty string, `print` could sometimes write a single space instead
  of an empty line. An internal shortcut wrongly treated the new empty
  line as unchanged. It showed up only now and then, in one of the
  onetrue awk tests, and never on Linux.

## [1.2.1] - 2026-11-08

Released as hawk v1.2.1 (tag `v1.2.1`, commit `ea3a54d`). A bug-fix
release.

### Added

- Automatic checks that run on GitHub whenever the code changes,
  including one that compares hawkr's output with other awks.

### Fixed

- When no input files are named on the command line, or only
  assignments such as `FS=:` are, hawkr reads standard input. In that
  case `FILENAME` is now `"-"`, as POSIX requires. Found by tests
  AWK-391 and AWK-392 of the Independent POSIX AWK Challenge.

## [1.2.0] - 2026-11-07

Released as hawk v1.2 (tag `v1.2`, commit `d24f8d1`). A speed release.
Common programs run faster, and nothing else changed: every test gave
the same results as in 1.1.

### Changed

- Faster reading of input, splitting lines into fields, updating arrays,
  `gsub` and `printf`. The technical details are in
  [docs/HISTORY.md](https://github.com/spacefilm900/hawkr/blob/main/docs/HISTORY.md).

## [1.1.0] - 2026-11-03

Released as hawk v1.1 (tag `v1.1`, commit `db5aaa9`). It brings in the
changes from pyawk 1.1, the Python awk that hawkr was ported from.

### Added

- Some mistakes are now reported before the program starts, as POSIX
  expects, rather than partway through:
  - `next` inside `BEGIN` or `END`
  - the wrong number of arguments to a built-in function, such as
    `length(a, b)`
  - giving `split`, `sub` or `gsub` something they can't change, such as
    `sub(/a/, "b", "text")`
  - a program nested too deeply, such as brackets inside brackets
    thousands of times over
- `printf` now understands formats written for the C language, such as
  `%ld`. In C, the `l` says how much memory the number takes up. awk
  doesn't need that, so hawkr ignores the letter and `%ld` works just
  like `%d`. Before, hawkr printed `%ld` as it stood.
- `nextfile`, which skips the rest of the current input file and moves
  on to the next one.
- Support for UTF-8, the usual encoding for accented letters and other
  non-English characters. When your locale setting (`LC_ALL`, `LC_CTYPE`
  or `LANG`) says UTF-8, functions such as `length` and `substr` count
  characters rather than bytes, so `length("héllo")` is 5 rather than 6.

### Changed

- Input and output now behave as POSIX describes in several unusual
  cases, including the forms of `getline`, the special file names
  `/dev/stdout`, `/dev/stderr` and `/dev/stdin`, and `close()` and
  `fflush()`. A failed write now always stops hawkr with an error and
  exit status 2. If the program reading hawkr's output stops early, or
  you press Ctrl-C, hawkr stops straight away, as other awks do.

## [1.0.0] - 2026-11-03

Released as hawk v1.0 (tag `v1.0`, commit `f6585db`). The first public
release: a POSIX AWK interpreter written in Rust, ported from pyawk 1.0,
with no third-party libraries.

### Added

- The POSIX AWK language as covered by pyawk 1.0, including patterns,
  functions, `getline`, output redirection, `close`, `fflush`,
  `system`, `srand` and `rand`.
- Programs and data are handled as bytes, so input that is not valid
  text passes through unchanged.
- A pattern-matching engine for the patterns POSIX describes (its
  "extended regular expressions"). When a pattern could match in several
  places, it picks the match that starts first and, of those, the
  longest, as POSIX requires.
- `printf` output checked against the C library's `printf`.

[Unreleased]: https://github.com/spacefilm900/hawkr/compare/v1.5.0...HEAD
[1.5.0]: https://github.com/spacefilm900/hawkr/compare/v1.4.0...v1.5.0
[1.4.0]: https://github.com/spacefilm900/hawkr/compare/v1.3.0...v1.4.0
[1.3.0]: https://github.com/spacefilm900/hawkr/compare/v1.2.1...v1.3.0
[1.2.1]: https://github.com/spacefilm900/hawkr/compare/v1.2...v1.2.1
[1.2.0]: https://github.com/spacefilm900/hawkr/compare/v1.1...v1.2
[1.1.0]: https://github.com/spacefilm900/hawkr/compare/v1.0...v1.1
[1.0.0]: https://github.com/spacefilm900/hawkr/releases/tag/v1.0
