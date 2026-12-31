# Changelog

This file records the notable changes in each version of hawkr, newest
first. It follows the [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)
layout. Versions up to and including 1.2.1 were released under the
project's earlier name, **hawk**. The project was renamed hawkr on
31 December 2026.

## [Unreleased]

## [1.4.0] - 2026-12-31

Two new command-line options: `--unbuffered`, for passing output straight
to another program, and `--dump-bytecode`, for seeing how hawkr will run a
program. There are also stronger automatic checks on speed and correctness.

### Added

- `--unbuffered`, which sends output on as soon as it is written: standard
  output after each `print` or `printf`, and each write to a command opened
  with `|`. Useful when another program reads hawkr's output as it arrives.
  Output to files is unchanged.
- `--dump-bytecode`, which lists the instructions a program is turned into
  and exits without running it. Useful for debugging and for seeing how
  hawkr carries out a program.
- A check on every pull request that fails if a change makes hawkr
  noticeably slower: 20% or more on any of ten timed workloads.
- Tougher automatic cross-checks between the bytecode engine and the older
  engine. They now also cover `-v`, `-F`, changes to the list of input
  files, record separators, very long lines, deeper recursion and random
  numbers.

## [1.3.0] - 2026-12-31

The first release under the name hawkr. It adds a faster bytecode engine,
non-greedy repetition, a full help page, a manual page and ready-made
downloads, and fixes a macOS bug with empty lines.

### Added

- Non-greedy repetition from POSIX.1-2024: `*?`, `+?`, `??` and
  `{m,n}?` match as little text as possible.
- A faster bytecode engine, now used by default. hawkr turns each
  program into a compact list of instructions and runs those, rather
  than working through the program's structure step by step as the
  older tree-walking engine does. Set `HAWKR_VM=0` to use the older
  engine. Set `HAWKR_VM_STATS` to a file name to record which engine
  ran each program.
- More speed-ups since 1.2.1. Global variables are found by position
  rather than by name, and array keys, `split`, `sub` and `gsub` copy
  text less often.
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
  line as unchanged. The problem came to light intermittently in test
  `t.set0b` from the One True AWK test suite, and never appeared on
  Linux.

## [1.2.1] - 2026-11-08

Released as hawk v1.2.1 (tag `v1.2.1`, commit `ea3a54d`). A bug-fix
release.

### Fixed

- When no input files are named on the command line, or only
  assignments such as `FS=:` are, hawkr reads standard input. In that
  case `FILENAME` is now `"-"`, as POSIX requires. Found by tests
  AWK-391 and AWK-392 of the Independent POSIX AWK Challenge.

### Added

- Automatic checks on GitHub, including `tools/differential.py`,
  which compares hawkr's output with other AWK implementations.

## [1.2.0] - 2026-11-07

Released as hawk v1.2 (tag `v1.2`, commit `d24f8d1`). A performance
release. Behaviour is unchanged from 1.1: the full test collection,
both regular-expression test tables, and a check that hawkr reads
programs exactly as pyawk does all gave the same results.

### Changed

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

### Fixed

- Five unusual cases that the new faster code handled wrongly, found
  by CodeRabbit, an automated code reviewer.

## [1.1.0] - 2026-11-03

Released as hawk v1.1 (tag `v1.1`, commit `db5aaa9`). Brings in the
changes from pyawk 1.1. pyawk is the Python AWK interpreter that hawkr
was ported from.

### Added

- Errors that POSIX expects to be reported before the program runs,
  matching pyawk 1.1: `next` inside BEGIN or END, the wrong number of
  arguments to a built-in function, an invalid target for `split`,
  `sub` or `gsub`, and programs nested too deeply.
- `printf` accepts and ignores C size prefixes such as the `l` in
  `%ld` and the `hh` in `%hhd`.
- `nextfile`, which skips the rest of the current input file, behaving
  as in pyawk 1.1.
- A review of input and output and of `ENVIRON`, covering the forms of
  `getline`, special file names, `close()`, `fflush()`, write errors,
  and the SIGPIPE and SIGINT signals.
- Character-aware text handling when the locale, set by `LC_ALL`,
  `LC_CTYPE` or `LANG`, uses UTF-8.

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
- A regular-expression engine for POSIX extended regular expressions
  that picks the leftmost, longest match, as POSIX requires.
- `printf` output checked against the C library's `printf`.

[Unreleased]: https://github.com/spacefilm900/hawkr/compare/v1.4.0...HEAD
[1.4.0]: https://github.com/spacefilm900/hawkr/compare/v1.3.0...v1.4.0
[1.3.0]: https://github.com/spacefilm900/hawkr/compare/v1.2.1...v1.3.0
[1.2.1]: https://github.com/spacefilm900/hawkr/compare/v1.2...v1.2.1
[1.2.0]: https://github.com/spacefilm900/hawkr/compare/v1.1...v1.2
[1.1.0]: https://github.com/spacefilm900/hawkr/compare/v1.0...v1.1
[1.0.0]: https://github.com/spacefilm900/hawkr/releases/tag/v1.0
