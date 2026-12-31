# Changelog

All notable changes to hawkr are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versions up to
and including 1.2.1 were released under the name **hawk**. The project
was renamed hawkr on 31 December 2026.

## [Unreleased]

The version in `Cargo.toml` stays 1.2.1 until the owner approves the
next release.

### Added

- POSIX.1-2024 shortest matching: `*?`, `+?`, `??` and `{m,n}?`.
- A bytecode engine, now the default. `HAWKR_VM=0` still selects the
  tree walker. `HAWKR_VM_STATS` records whether a run used the VM or
  the walker.
- Speed work after v1.2.1: every ordinary global lives in a numbered
  slot; array keys, `split` and `sub`/`gsub` avoid needless copies.
- Fuller `hawkr --help` and `hawkr -h` (stdout, exit 0). Error-path
  usage is still the original one-line message.
- Manual page `man/hawkr.1`.
- This changelog.
- CI job and `make challenge` that run the Independent POSIX AWK
  Challenge at tag v0.6.
- GitHub Actions release workflow for tagged downloads (dry-run with
  `workflow_dispatch`; publishing a release still needs a `v*` tag and
  the owner's approval).
- The main CI check also runs on macOS.

### Changed

- The project, Cargo package, binary and documentation are named
  **hawkr**. `HAWK_VM` and `HAWK_VM_STATS` remain aliases of
  `HAWKR_VM` and `HAWKR_VM_STATS`; if both are set, the new name wins.
- The README front page is shorter; detailed test and layout notes
  moved to `docs/TESTING.md`.

### Fixed

- Assigning `$0` now replaces the record buffer even when the new text
  shares a pointer with the old buffer but has a different length. On
  macOS that collision could leave a rebuilt OFS space in the buffer, so
  `print` wrote a space while `$0` itself was empty. `onetrue/t.set0b`
  hit this intermittently.

## [1.2.1] - 2026-11-08

Released as hawk v1.2.1 (tag `v1.2.1`, commit `ea3a54d`). Bug-fix
release.

### Fixed

- `FILENAME` is `"-"` when awk reads standard input by default (no file
  operands, or only assignment operands), as POSIX requires. Found by
  the Independent POSIX AWK Challenge (AWK-391/392).

### Added

- GitHub Actions CI, with `tools/differential.py`.

## [1.2.0] - 2026-11-07

Released as hawk v1.2 (tag `v1.2`, commit `d24f8d1`). Performance
release: corpus cases, both regex tables and the parse-tree check
against pyawk gave the same results as v1.1.

### Changed

- Special variables such as `NR` are kept in the interpreter, so
  updating them on every record no longer allocates.
- Fields are kept as positions in the record. A field used only as a
  number never becomes a separate string.
- `[ ]+` field splitting scans directly instead of running the regex
  engine.
- Array updates such as `c[$1]++` look up the key without copying it,
  using a faster seeded hash.
- When `gsub` swaps a fixed string for one of the same length, it edits
  the record in place.
- A constant `printf` format is parsed only once.

### Fixed

- Five edge cases in the new fast paths, found by CodeRabbit review.

## [1.1.0] - 2026-11-03

Released as hawk v1.1 (tag `v1.1`, commit `db5aaa9`). Ports pyawk v1.1.

### Added

- POSIX parse-time errors from pyawk v1.1: `next` in BEGIN/END, builtin
  argument counts, `split` and `sub`/`gsub` targets, and a nesting limit.
- `printf` skips C length modifiers such as `%ld` and `%hhd`.
- `nextfile`, with pyawk v1.1's semantics.
- I/O audit and `ENVIRON`: `getline` forms, special file names,
  `close()`, `fflush()`, write errors, and SIGPIPE/SIGINT.
- UTF-8 locale mode from `LC_ALL` / `LC_CTYPE` / `LANG`.

## [1.0.0] - 2026-11-03

Released as hawk v1.0 (tag `v1.0`, commit `f6585db`). First public
release: a POSIX AWK interpreter in Rust, ported from pyawk v1.0, with
no third-party crates.

### Added

- The POSIX awk language at pyawk v1.0 scope, including patterns,
  functions, `getline`, redirection, `close`, `fflush`, `system` and
  `srand`/`rand`.
- Byte-oriented programs and data.
- A POSIX ERE engine with leftmost-longest matching.
- `printf` checked against the C library.

[Unreleased]: https://github.com/spacefilm900/hawkr/compare/v1.2.1...HEAD
[1.2.1]: https://github.com/spacefilm900/hawkr/compare/v1.2...v1.2.1
[1.2.0]: https://github.com/spacefilm900/hawkr/compare/v1.1...v1.2
[1.1.0]: https://github.com/spacefilm900/hawkr/compare/v1.0...v1.1
[1.0.0]: https://github.com/spacefilm900/hawkr/releases/tag/v1.0
