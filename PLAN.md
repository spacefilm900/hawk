# hawkr plan

This page says what's being worked on now and what's planned next. [CHANGELOG.md](CHANGELOG.md) lists what each release changed, and [docs/HISTORY.md](docs/HISTORY.md) keeps the original plan for porting pyawk.

Work is done in phases. Each phase goes through reviewed pull requests, and nothing is released without the owner's approval.

## Done

- **Phase 1, a polished release** (hawkr 1.3.0): downloads for macOS and Linux, a manual page, a fuller `--help`, a changelog, and the independent POSIX tests run on every change.
- **Phase 2, trust and upkeep** (hawkr 1.4.0): an automatic check for slowdowns, stronger tests comparing the two engines, and the `--unbuffered` and `--dump-bytecode` options.
- **Phase 3, easier to use** (hawkr 1.5.0): clearer error messages that show the program line with a `^` under the problem, a documentation review, and a folder of eleven example programs.

## Now: Phase 4, optional extras

These are off by default, so POSIX programs behave exactly as they do now.

- **`--csv`** for reading CSV files, matching gawk and onetrue awk: fields are split at commas, quoted fields can contain commas, and the program can't change the field separator. A separate option will allow other separators, such as a semicolon or a tab. The design is approved. The option names and wording aren't yet.
- **`--gawk`,** adding some of gawk's own features: first the date and time functions, then `gensub()`, `BEGINFILE` and `ENDFILE`.
- **Basic JSON support.** It's confirmed, but the design isn't settled yet.

## Next: Phase 5, independent adversarial testing

A model from OpenAI reviews the repository, the documentation and the source code, and writes new tests designed to find mistakes. It works only through memos and files exchanged with the maintainer, with no access to the repository. Its tests are added to the Independent POSIX AWK Challenge as a new version, and each finding is either fixed in hawkr, with a test, or recorded with the reason.

## Later: Phase 6, to decide

- A safe mode that blocks shell commands, pipes and access to files.
- A version that runs in a web browser, so people can try hawkr without installing it. It depends on the safe mode.
- A native Windows version. Windows users can already run the Linux download through WSL, Microsoft's built-in Linux layer. A native version would need decisions on running commands, line endings and file names, and some tests adapted for Windows.

Known problems are listed in [HANDOVER.md](HANDOVER.md), under "Known open items".
