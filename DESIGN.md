# hawkr design notes

hawkr began as a Rust port of pyawk, the Python AWK interpreter, and is now the main Haviland AWK project, developed independently of pyawk. Its early decisions came from pyawk and aren't repeated here. They're recorded in pyawk's design notes, copied as [docs/pyawk-v1.0-DESIGN.md](docs/pyawk-v1.0-DESIGN.md) and [docs/pyawk-v1.1-DESIGN.md](docs/pyawk-v1.1-DESIGN.md). Those notes cover values and strnums, the lexer rules, undefined escapes, parser precedence, ranges, user-defined functions, `substr` clamping, and the golden-corpus overrides. New decisions are recorded in this file. Where a question is still open, the project's tie-break rule applies:

> follow POSIX where it is clear; otherwise follow the majority of onetrue-awk, `gawk --posix` and mawk.

This file covers how hawkr is built: the architecture, how values and bytes are represented, and short notes on the Rust features the code relies on, for readers who know programming well but not Rust. hawkr 1.1 added pyawk 1.1's features: the POSIX checks made while reading a program, `nextfile`, the review of input and output (including `ENVIRON`), and UTF-8 locales. "Porting pyawk v1.1", near the end, records how they were carried over, and "Where hawkr deliberately differs from pyawk v1.0" lists the places hawkr chose differently.

## Bytecode engine

hawkr has two ways of running a program, called engines. Both start from the syntax tree, the structure the parser builds from the program text. The tree walker, in `interp.rs`, follows the tree directly, one step at a time. The bytecode engine, in `vm.rs` and `vm/`, first turns the tree into a flat list of simple instructions and then runs the list, which is faster. The bytecode engine is the default. The walker is kept for the few programs the bytecode engine can't run yet, and as a second opinion in tests, because the two must always give the same results.

The bytecode engine is the default. `HAWKR_VM=0` selects the tree walker.
The old name `HAWK_VM` still works as an alias; if both are set, `HAWKR_VM`
wins. The same rule applies to `HAWKR_VM_STATS` and `HAWK_VM_STATS`.
hawkr compiles the parsed program into a list of instructions and runs that
list. If the program uses a construct the compiler does not yet translate,
compilation stops and the tree walker runs the program, so the result stays
the same. `HAWKR_VM_STATS` records `vm` or `walk` plus the compiler's reason.

The compiled language includes pattern rules and ranges, `~` and `!~`,
regular-expression values, the POSIX builtins, `getline`, redirections and
pipes, `next`, `nextfile`, and `exit`. Literal regular expressions are
compiled once. Builtins receive values the engine has already computed;
they do not walk the tree again. Cold paths such as opening a redirection
stay out of the dispatch loop.

The compiler resolves every global to an index in a program-wide table,
and every function parameter to a local index. The runner binds ordinary
globals to interpreter slots once, so a load or a store does not hash the
name. Evaluation order follows the tree walker: an assignment resolves
its target first, concatenation converts the left side before the right
side runs, and a call binds each argument before the next argument runs.

The runner keeps one value stack. A user call pushes a frame that records
where to resume; it does not allocate a fresh set of buffers. A function
that only uses its parameters as scalars keeps those locals on a stacked
value list. When both sides of arithmetic or a comparison are numbers,
the engine uses the `f64`s directly. The record loop itself is still
ordinary code: it reads a record, then runs the compiled action.

## Pipeline

```text
source bytes --lexer.rs--> Vec<Token> --parser.rs--> ast.rs --vm.rs (or interp.rs)--> output
                                       value.rs, format.rs, array.rs, input.rs, io.rs, rand.rs, regex/
```

| Module | Responsibility |
|---|---|
| `main.rs` | executable; reads the command line as bytes, calls `cli::main` |
| `cli.rs` | the command-line options, the exit status, and running the interpreter on a thread with a large stack |
| `error.rs` | the error type that every part of hawkr uses to report a problem |
| `diagnostic.rs` | turns an error into the message printed on standard error |
| `source.rs` | keeps track of where each part of the program came from, so messages can name the file, line and column |
| `charset.rs` | UTF-8 locale handling |
| `lexer.rs` | tokens, newline rules, regex-vs-division, string escapes, numbers |
| `ast.rs` | expression and statement enums |
| `parser.rs` | recursive descent, one function per precedence level |
| `value.rs` | `Value` (number / string / strnum / uninit), conversions, comparison |
| `format.rs` | `printf` formatting; checked against the C library (a 17,939-case table) |
| `array.rs` | AWK arrays: insertion-ordered hash maps |
| `interp.rs` | the tree-walking interpreter, used as the fallback and with `HAWKR_VM=0`: variables, expressions, statements, functions, main loop, records and fields, builtins |
| `vm.rs`, `vm/` | the default bytecode engine: compile the tree, then run the instructions |
| `input.rs` | record reading for every kind of `RS` |
| `io.rs` | output redirections, pipes, `getline` sources, `close`, `system` |
| `rand.rs` | `rand`/`srand`: CPython's Mersenne Twister, so numbers match pyawk |
| `subst.rs` | sub/gsub replacement and regex splitting |
| `regex/` | ERE parser, then NFA, then lazy DFA, with leftmost-longest matching |

hawkr is built as a library (`src/lib.rs`) plus a small program (`src/main.rs`) that calls it. Rust calls a package like this a crate.
Each module keeps its unit tests at the bottom, in `#[cfg(test)] mod tests`.
That section is compiled only for `cargo test`. `tests/run.rs` runs the `hawkr` binary end to end, and the external corpus
runners check the rest (see docs/TESTING.md).

## Bytes everywhere

AWK has to carry input that is not valid UTF-8 through unchanged. Rust's
`String` and `&str` types *guarantee* valid UTF-8, so hawkr uses them only
for things that really are text: identifiers, which are ASCII, and error
messages. All AWK data uses `Vec<u8>` (an owned, growable byte buffer) or
`&[u8]` (a borrowed view of bytes). That includes program text, string
literals, regex sources, records, fields and values. Lowercasing,
"is a digit" and so on are ASCII operations on bytes, as in the C locale.
UTF-8 mode (below) sits on top of this as a
character-counting layer: the data stays bytes.

Octal escapes give a byte: `"\101"` is `A`. Values above `\377` wrap to
8 bits, as in the C implementations.

## Source positions and error messages

Tokens carry a 1-based line, a 1-based column, and a source-unit index.
Columns count characters, not bytes: a tab is one column (it is not
expanded to a tab stop), a valid UTF-8 sequence is one column, and any
other byte is one column of its own.  That choice is independent of the
locale used for AWK string functions.

When a program comes from several `-f` files, hawkr joins them with newlines before reading them. A source map keeps each part (the program text from the command line, or each `-f` file with its name), so a position can be turned back into a file name, a line within that file, a column, and the text of that line.

The syntax tree's types weren't changed to hold positions, because many existing tests build trees by hand. Instead, positions are kept in a separate table, filled in once the tree is built. The bytecode engine keeps a similar table from each instruction to its position. Its main loop never reads that table, so it costs nothing unless an error happens. hawkr also tracks which input file and record it's reading, and whether it's in BEGIN, the main rules or END. It keeps these apart from `NR`, `FNR` and `FILENAME`, because a program may change those.

When an error happens, `diagnostic::describe` combines it with its position to work out what the message should say, and `diagnostic::render` turns that into the text printed on standard error. The man page's DIAGNOSTICS section shows the result.

## Errors

A function that can fail returns `Result<T, Error>`. That is an enum
holding either `Ok(value)` or `Err(error)`. Rust has no exceptions; the `?`
operator after a call means "if this is an `Err`, return it from the
current function right away; otherwise unwrap the `Ok` value". `cli::main`
is the one place that turns an `Error` into `hawkr: ...` on stderr and exit
status 2. The owner approved the wording of each message, and `tests/messages.rs` checks the printed text of the main ones.

AWK's own control flow (`next`, `return`, `break`, `continue`) is *not*
an error. pyawk used Python exceptions for it. hawkr's statement executor
returns a small enum (`Flow::Normal`, `Flow::Break`, `Flow::Next`,
`Flow::Return`, ...) that each loop, rule and call site inspects. That is
explicit and costs nothing when nothing happens.

`exit` is different: it can happen inside an expression (a function called
from an expression may `exit`), so it travels on the error side of
`Result`, together with runtime errors, as `Unwind::Exit` /
`Unwind::Err(e)`. `?` carries it up to `Interp::run`, which runs the END
actions after an `exit` in BEGIN or a rule and stops at once for an `exit`
in END. A `next` executed inside a function body has the same problem
(the call may be in the middle of an expression), so the call turns its
`Flow::Next` into `Unwind::Next`, which the record loop catches; from
BEGIN or END it becomes the run-time error "next called from a function
in BEGIN" (pyawk v1.1 and gawk).

## Values

```rust
enum Value { Num(f64), Str(Rc<[u8]>), StrNum(Rc<[u8]>, f64), Uninit }
```

An `enum` in Rust is a *tagged union*: each variant can carry its own data,
and a `match` must handle every variant, or the program does not compile.
`Rc<[u8]>` is a reference-counted, immutable byte string. Copying a value
then copies a pointer and bumps a counter instead of duplicating the bytes.
That matters because AWK copies values constantly (assignments, function
arguments, fields). `Rc` is single-threaded, and hawkr has one thread.

Arrays (`array.rs`) are hash maps that remember insertion order, because
pyawk's `for (k in a)` visits keys in insertion order (Python dictionaries
keep it) and hawkr prints the same. Arrays are passed to functions by
reference, and a variable can turn out to be an array only when a function
uses it as one. So an array slot is `Rc<RefCell<Array>>`: shared
ownership (`Rc`) of a value that may be changed through any of its owners
(`RefCell` checks the borrowing rules at run time instead of compile time).
Array keys come from the input, so each array's key index uses FxHash with
a random per-array seed: input crafted so that every key lands in the same
hash bucket (which made inserts quadratic with the unseeded FxHash used
before) cannot be prepared in advance. FxHash is not cryptographic: a
caller who can time lookups against a live process could still search for
a collision. It is several times faster than SipHash, and the seed
closes the attack the unseeded hash actually had. Global variable names
(chosen by the program text) and the regex cache (at most 512 entries)
keep the fixed-seed FxHash.

## Execution model

This section describes the tree walker, in `interp.rs`: `exec(&Stmt)` runs a statement and `eval(&Expr)` computes a value, each a `match` over the kinds of node. It was hawkr's only engine until the bytecode engine, described above, replaced it as the default. It's kept because it's simple to read and to check, and the bytecode engine is tested against it. Most of the rules below apply to both engines. Correctness comes first.
Performance was measured after v1.1 (see "Performance" below). The hot
spots that section names (variable lookup, a fresh string per field) were
removed without changing what programs print. The bytecode engine in
`src/vm.rs` is now the default; `HAWKR_VM=0` still selects this tree walker.

* **Variables.** Each ordinary global has a numbered slot holding
  `Var::Scalar(Value)` or `Var::Array(ArrayRef)`; a missing slot is still
  untyped. Spellings in the syntax tree are interned at start-up, so a
  lookup can use the address of that spelling and then check the letters.
  Function parameters live in the current `Frame` as `Cell`s; an
  untyped parameter remembers (`Link`) which caller variable it came from,
  so that if the function uses it as an array the caller's variable becomes
  that same array (pyawk's binder rules, ported one-to-one).
* **Evaluation order** follows pyawk: an assignment resolves its target
  (array and subscript, or field number) before evaluating the right-hand
  side, and a getline target is resolved before reading.
* **Fields** are split lazily, the first time a field or NF is used, with
  the FS that was current when the record was read.
* **Output** to stdout goes through a 64 KiB buffer, flushed before running
  a command, at exit, and after every write when stdout is a terminal.
  Output files are buffered too. When a flush fails, see "I/O"
  below for what happens.
* **Recursion.** The interpreter recurses on the native stack, so `cli.rs`
  runs it on a thread with a 1 GiB stack (reserved address space, not
  memory); if that much cannot be reserved (`ulimit -v`), it tries 256, 64
  and 16 MiB, then the main thread. Each user function call compares the
  stack position with the start of the run and stops with pyawk's
  "function call nesting too deep (runaway recursion?)" before the stack
  runs out (about 300 000 levels in a release build with 1 GiB), instead
  of crashing. On a stack under 8 MiB the function-call budget is half
  the stack (the usual 4 MiB margin would leave nothing). The bytecode
  engine does not grow the Rust stack on a call, so it stops at a fixed
  depth instead: 300 000 calls on that 1 GiB stack, scaled down with a
  smaller stack, and never below 3000. A debug walker stops earlier than
  the release walker because each call uses more stack; the VM cap does
  not follow that debug depth.
  Evaluating an expression, a condition or a statement also checks the
  stack (one comparison; no measurable cost in `tools/bench.py`), at a
  limit halfway between that budget and the end of the stack, and stops
  with "expression nesting too deep". Each tree level costs the
  interpreter about 1 KiB in a release build and several in a debug
  build, more than parsing it did, so the parser's limits alone cannot
  keep a small stack safe. On hawkr's own 1 GiB stack this never fires for
  a program the parser accepts.
* **Nesting in the program text.** The parser recurses too. Every
  recursive parsing function counts its depth and checks the stack it has
  used (at most half the thread's stack); past 20,100 levels (5,000
  nested parentheses, as many as gawk takes) or the stack budget it stops
  with "program is nested too deeply" (pyawk's wording; exit status 2)
  instead of overflowing.
  Operator chains such as `1+1+...+1` are parsed by loops, but build a
  tree as deep as the chain is long, which the interpreter (and freeing
  the tree) recurse over; so each link counts as a level too, and
  reserves 512 bytes of the parser's stack budget for freeing and running
  the tree later. Links keep counting until the statement or pattern they
  are in is finished, not just until their parentheses close: a chain
  inside parentheses can start another chain, as in `((1+1)+1)+1`, and
  the depths add up. (Separate chains in one statement are counted
  together too, which is more than needed.) A chain of 4
  million terms used to overflow the 1 GiB stack; now chains past about
  20,000 terms are "program is nested too deeply", exit status 2 (about
  2,000 on a 2 MiB stack).
* **Unknown stack size.** `cli.rs` tells the parser and the interpreter
  how big their stack is. Library callers of `parser::parse` (or an
  interpreter `Config` with `stack_size` 0) do not, so both then assume
  2 MiB, what Rust gives the threads it spawns, rather than the main
  thread's usual 8 MiB: limits are then hit sooner. These checks only
  hold if the size is right: a caller that runs them on a thread with
  less than 2 MiB of stack left (a smaller thread, or deep in its own
  recursion) must pass the real size to `parse_with_stack` and
  `Config::stack_size`, or deep input may still overflow its stack.

## Regex

hawkr cannot use the `regex` crate (no dependencies), and that crate does not
implement POSIX leftmost-longest matching anyway. hawkr has its own engine in
`src/regex/`, modelled on pyawk v1.1's `regex.py` (semantics, error messages
and limits):

* `parse.rs`: ERE text to an AST (`Node`). Bracket expressions are resolved
  at parse time into a `ByteSet` (256 bits), so `[[:alpha:]_-]`, ranges,
  negation, `[.x.]` and `[=x=]` all become one set. Intervals `{m,n}` are
  checked against `DUP_MAX` = 32767 and expanded by `repeat()`. Errors are
  pyawk's: `bad regular expression /src/: why`. The tree's depth (nested
  groups and stacked repeats such as `a**`) is capped at `MAX_DEPTH` =
  2,000, so `((((...))))` a million deep is "too deeply nested" rather
  than a stack overflow; mawk and pyawk stop at 500 groups.
* `nfa.rs`: the AST to a Thompson NFA (byte-set, split, `^`, `$`, match
  instructions). Its size is computed before it is built and capped at
  `NFA_LIMIT` = 1,000,000 instructions, as in pyawk, so `(a{1000}){1000}`
  is an error rather than a memory blow-up. The same AST also builds a
  *reversed* NFA (used to find match starts, below).
* `dfa.rs`: a lazy DFA. A state is the set of NFA instructions reachable
  without consuming a byte; states and transitions are built only when a
  byte is first seen in that state. Bytes the regex cannot tell apart share
  one transition column (byte classes). When a DFA grows past `DFA_LIMIT` =
  10,000 states, or when its states together hold more than `KERNEL_LIMIT` =
  2^20 NFA positions (4 MiB; a big regex can have states of thousands of
  positions each), its cache is flushed and rebuilt on demand, so memory
  stays bounded while the run time stays linear. Each state's position list
  is stored once, shared between the state table and the lookup map.
* `mod.rs`: `Regex` (`new`, `is_match`, `find_at`, `size`) and `Finder`,
  a search over one text that remembers work between calls (gsub and split
  call it repeatedly). `find_at` returns the *leftmost-longest* match: the
  forward DFA runs anchored from each candidate start, remembering the last
  accepting position. Candidates skip bytes that cannot begin a match. If
  this gets expensive (more than 2n+64 steps on a text of n bytes), one pass
  of the reversed DFA over the text marks every position where a match can
  start, and the search jumps straight to the next mark. Pure literals of up
  to 32 bytes skip the automata entirely.

Nothing backtracks, so no pattern can take exponential time; one match is
linear in the text. A loop of matches can still be quadratic for patterns
like `a*b|a` on `aaaa…`: finding the *longest* match at each start may have
to read to the end of the text before settling on a short one. That is
inherent to leftmost-longest (mawk and gawk share it).

The interpreter keeps compiled regexes in a cache keyed by source text, for
`/literals/` and dynamic (string) regexes alike, capped at 512 entries and
`NFA_LIMIT` NFA instructions in total; when either cap is hit the cache is
cleared, as pyawk does.

`src/subst.rs` holds what sits on top of matching: sub/gsub replacement
text (in the replacement's string value, `&` is the match, `\&` a literal
`&` and `\\` a backslash: mawk's and pyawk's rule for backslash runs; in
program text `"\\&"` is the literal `&`), the empty-match rules for gsub (an empty
match next to the previous match is skipped, so `gsub(/x*/, "-", "abc")` is
`-a-b-c-`), and splitting at a regex (at non-empty matches only).

The FS and split rules: `" "` splits at runs of blanks, tabs and newlines;
any other single byte, regex-special or not (`|`, `.`, `\`), is a literal
separator; `""` gives one field per byte; anything longer is a regex. In
paragraph mode (`RS = ""`) newline is a separator as well (the regex becomes
`\n|(FS)`). A multi-byte RS is a regex: hawkr reads the whole input first
(as pyawk does, so a match is never cut at a buffer boundary), and empty
matches do not end a record.

**The UTF-8 seam.** The engine works on bytes. Everything that knows about
characters is in `parse.rs`: `.`, bracket expressions and classes become
`ByteSet`s there. UTF-8 mode changes only the parser, which turns a
character set into an alternation of byte sequences (the usual way to run
UTF-8 through a byte automaton); the NFA, DFA and search did not change.
`RSTART`/`RLENGTH` and `substr` convert byte offsets to character offsets
at the interpreter boundary. See "UTF-8" below.

## printf and numbers

Rust's `format!` is not C's `printf`, but its float formatting with an
explicit precision (`{:.17e}`, `{:.60}`) is exact: it expands the double's
true binary value and rounds an exact tie to even, which is what glibc
does. So `format.rs` takes the digits from there and adds C's layout
itself: the exponent style (`e+05`, at least two digits), `%g`'s choice
between the `e` and `f` styles and its zero stripping, flags `-+ #0`,
width and precision (also from `*`), `inf`/`nan` spelled `+inf`/`-nan` as
gawk and pyawk do, and `%c` with a number or a string. Integers follow C
(`%.0d` of 0 prints nothing, `0` is ignored with a precision, negative
numbers are reinterpreted as unsigned 64-bit by `%u %o %x %X`); integers
too big for 128 bits are printed exactly with a small bignum, as pyawk does
with Python integers (C would overflow).

`tools/printf_table.py` compiles a C program that records the C library's
`snprintf` output for about 18,000 (format, value) pairs: 58 float formats
over 295 doubles (ties, powers of ten, subnormals, the largest double,
random bit patterns, up to `%.1000f`), 35 integer formats and 9 string
formats. The table is committed (`tests/data/printf_table.tsv`) and the
unit test `matches_the_c_library` checks every line, so the test needs no
C compiler. hawkr agrees with glibc on all of them but one family (below).

Number parsing follows `strtod` for the AWK subset: leading blanks, sign,
digits, `.`, exponent, the longest valid prefix. Rust's
`str::parse::<f64>` is correctly rounded, so it does the final conversion
once hawkr has found that prefix.

## Rust idioms used, in brief

* **Ownership and borrowing.** Every value has one owner and is freed when
  the owner goes away. `&x` lends it out read-only, and `&mut x` lends it
  out for writing (only one writer at a time). The compiler checks this,
  so there are no dangling pointers and no data races.
* **Enums with data and `match`.** These are used for tokens, AST nodes,
  values and control flow (see above).
* **`Option<T>`** is `Some(value)` or `None`. Rust's null is explicit.
* **`Result<T, E>` and `?`.** Error propagation (see "Errors").
* **Traits.** A trait is an interface (`Display` for "can be printed",
  `Fn` for "can be called"). `impl Trait for Type` implements it.
  `#[derive(Debug, PartialEq)]` asks the compiler to write standard
  implementations automatically.
* **`Rc` and `RefCell`.** Shared ownership, and mutation checked at run time
  (see "Values").
* **Lifetimes** (`'a`) name how long a borrow lasts. The lexer and parser
  avoid them by owning their data. Where they appear, they say "this
  borrowed view must not outlive the buffer it points into".

## Where hawkr deliberately differs from pyawk v1.0

* **Regex alternation.** pyawk v1.0 translated EREs to Python's `re`, which
  picks the *first* matching alternative (`a|ab` on "ab" matched "a"; a
  documented known gap). hawkr's own engine is leftmost-longest from the
  start, as POSIX requires and pyawk v1.1 does.
* **Bytes.** pyawk v1.0 decoded input as text. hawkr works on bytes, so
  `length`, `substr` and `index` count bytes in v1.0 scope, which is the
  C-locale behaviour and what the corpus (run under `LC_ALL=C`) expects.
* **Lexer details.** Numeric literals are converted to `f64` in the lexer
  (pyawk kept the text). A non-ASCII byte in program text is reported as
  `unexpected character '\xc3'` rather than as a decoded character. A
  string literal continued with backslash-newline carries the line it
  *starts* on (pyawk used the line it ended on); this only affects which
  line a later error message names. A regex literal continued the same
  way also counts the continued line, which pyawk v1.0 forgot, so errors
  after it name the right line (as onetrue-awk does).
* **`cmd | getline` result in arithmetic.** `"cmd" | getline x + 1` is
  `("cmd" | getline x) + 1` in hawkr, as in gawk and mawk; the same holds for
  `- * / % ^`. pyawk v1.0 rejects it as a syntax error, and onetrue-awk
  reads it as a concatenation with `+1`. hawkr follows the reference
  majority (`gawk/getline.awk` in the corpus). pyawk v1.1 made the same
  change, so this is no longer a difference from the current pyawk.
* **ASCII-only names.** `-v name=value`, `name=value` operands and program
  identifiers accept only ASCII letters, digits and `_`, as POSIX
  specifies. pyawk v1.0 used Python's `str.isidentifier()`, which also
  accepts non-ASCII letters for `-v`.
* **`%#g` rounding up to a power of ten.** glibc prints
  `printf "%#g", 999999.5` as `1.e+06` (it keeps the precision of the `f`
  style it first chose); C and POSIX ask for `1.00000e+06`, which pyawk
  prints, and so does hawkr (the user's decision: follow POSIX here). gawk,
  mawk and onetrue-awk show the glibc output since they call it.
* **`%c` of 128 to 255** writes that single raw byte, as gawk does in the
  C locale (the user's decision, in keeping with hawkr working on bytes).
  pyawk v1.0 wrote the Unicode character, UTF-8 encoded (two bytes).
  Since hawkr 1.1, C mode writes the low byte of any code
  (`%c` of 321 is `A`), as pyawk v1.1, gawk and mawk do; UTF-8 mode
  writes the character as UTF-8 (see "UTF-8").
* **`%c` of a numeric string or an unset variable.** A field such as
  `65` is a numeric string, so `printf "%c", $1` writes `A`, and an unset
  variable is the number 0, so it writes a NUL byte. This is POSIX, and
  gawk, mawk and onetrue-awk all agree; pyawk v1.0 used the string (`6`,
  and nothing). A missing argument still writes nothing, as in pyawk.
* **Huge printf widths and precisions** are cut to 1,048,576 (2^20,
  `MAX_WIDTH` in `format.rs`) whether written in the format
  (`%99999999999d`) or given by `*` (the user's decision). pyawk v1.0
  tried to honour them and could run out of memory. Precisions past
  Rust's own formatting limit (65,535) still print exactly: the digits a
  double has are at most 1,074 decimals or 767 significant digits, and
  the rest are zeros.
* **Write errors on close.** pyawk v1.0 ignores a failed flush when a
  file is closed (`print > "/dev/full"` exits 0); hawkr reports it and
  exits 2, as gawk, mawk and onetrue-awk do.
* **Deep nesting.** pyawk v1.0 fails (Python's recursion limit) before
  1,000 nested parentheses; hawkr accepts up to 5,000 and reports anything
  deeper as "program is nested too deeply" (pyawk v1.1's wording; exit
  status 2). Likewise for operator chains: pyawk v1.0
  fails before 1,000 terms of `1+1+...`, onetrue-awk's parser stack
  before 100,000; hawkr takes about 20,000 (gawk and mawk take millions).
  In a regex, nesting is "too deeply nested" past 2,000 levels;
  pyawk v1.0 gives up at 500 nested groups.
* **Misplaced parenthesised lists.** A list `(a, b)` is valid only right
  before `in` or as print's whole argument list. pyawk v1.0 found other
  uses only when running them ("parenthesised expression list used as a
  value", and only if reached) and accepted `print ((a, b))`; hawkr
  rejects them all as syntax errors while parsing, as gawk, mawk and
  onetrue-awk do.
* **`tolower`/`toupper`** change ASCII letters only (bytes, the C locale);
  pyawk v1.0 used Python's Unicode case mapping.

## Porting pyawk v1.1

### Test harness

* The golden corpus has pyawk v1.1's five new categories (`environ`,
  `io`, `nextfile`, `regex_posix`, `utf8`; 154 cases in all), its
  `OVERRIDES` and `DECISIONS` files, and the updated onetrue/gawk
  manifests (gawk's `close_status` and `regrange` now run).
* `tools/corpus.py` runs cases as pyawk v1.1's harness does: `utf8` under
  `LC_ALL=C.UTF-8` and the rest under `LC_ALL=C`; `NAME.environ` lines are
  added to the environment (inherited `PYAWK_T_*` variables are dropped
  first; a line that is not `NAME=value` is an error, not an empty
  variable); golden cases run in a temporary copy of their directory.
  `tools/test_tools.py` unit-tests the harness and runs in
  `tools/regress.sh`.
* `tools/regex_check.py` also runs the UTF-8 record. Both regex tables are gates.
* `tools/ast_check.py` compares with pyawk **v1.1**'s parser. Programs that hawkr reads differently from pyawk on purpose are listed in `DELIBERATE`, with the reason. `tools/ast_dump.py` now decodes the
  program as Latin-1, as pyawk v1.1 does in the C locale, so a string
  escape such as `"\303"` dumps as the single byte it stands for.

### Parse-time errors

These are rejected while parsing, so even code that never runs (`if (0)
...`) makes the program fail with exit status 2, as in mawk and gawk:

* `next` written in a BEGIN or END action ("next used in BEGIN action").
  `next` inside a function body is allowed (POSIX, gawk); if such a
  function is called from BEGIN or END the run stops with "next called
  from a function in BEGIN" (see "Errors" above for `Unwind::Next`).
* A builtin called with the wrong number of arguments: "function substr
  called with 1 args (takes 2 to 3)". The counts live in
  `Builtin::arity` in `src/lexer.rs`; gawk's extensions (`match` with an
  array, `close` with "to"/"from") count as wrong.
* `split`'s second argument must be a plain name, and `sub`/`gsub`'s third
  must be a variable, element or field. `(x)` is rejected in both places,
  because all three reference awks treat a parenthesised name as a value.
  `x` and `(x)` make the same tree, so `parse_call_args` also records
  whether each argument starts with `(`.

### Other settled items

* `printf` skips C length modifiers (`h`, `l`, `ll`, `L`, `q`, `j`, `z`,
  `t`): `%ld` is `%d`, `%Lf` is `%f`, as in all three reference awks. With
  no letter after them (`%l|`) the last modifier is taken as an unknown
  conversion letter and the text is copied verbatim, as gawk does.
* Already agreeing with pyawk v1.1, now with tests: `-v NF=3` just sets NF
  (BEGIN sees 3, the first record recomputes it); very deep nesting stops
  with exit status 2 (with pyawk's message, "program is
  nested too deeply"); a repeat count above 32767, or a regex
  needing more than `NFA_LIMIT` automaton states, is a bad regex; `[z-a]`
  is invalid, and `[a-c-e]` reads as mawk does (`a-c`, `-`, `e`).
  `a+?` is a shortest `+` (see "Shortest matching" below).

### `nextfile`

`nextfile` is a statement like `next` and travels the same way, as
`Flow::NextFile`, out of loops and blocks to the rule loop, which calls
`Interp::skip_file` and stops running rules on this record. It is a syntax
error in BEGIN and END ("nextfile used in BEGIN action", mawk and gawk)
and in a function ("nextfile is not allowed inside a function (f)"; POSIX
leaves it undefined there, mawk and onetrue-awk reject it), so unlike
`next` it never has to unwind through a function call.

`skip_file` drops the current file, so the next record comes from the
next operand and FNR starts again. Range state is not reset, so a range
left open continues into the next file. Standard input cannot be reopened,
so skipping it *uses it up* (`RecordReader::use_up`): a later `-` operand
or `getline < "-"` finds nothing (mawk, gawk; onetrue-awk carries on).
The rest is not read first, which could block on a terminal.

### I/O

The audit followed pyawk v1.1's I/O checklist and decision table item by
item (probes against pyawk v1.1 plus `tests/io.rs`, which runs the binary
with real pipes, `/dev/full` and signals). What changed:

* **getline.** `cmd | getline` leaves NR alone (all three references,
  against POSIX's text). `getline < dir` returns -1, and a directory
  operand stops the run with "cannot open DIR (Is a directory)", as for a
  missing file (pyawk, mawk, gawk; onetrue skips it).
* **Null names.** An empty file or command name in getline or a
  redirection is fatal: "null file name in print redirection" and the
  like (`IoManager::check_name`).
* **`-` for output** is a file called `-` (mawk, onetrue); for input it
  is standard input.
* **Special names.** `/dev/stdout`, `/dev/stderr`, `-` and `/dev/stdin`
  are remembered once used (`specials_used`). `close()` of one in use
  returns 0: for `/dev/stdout` and `/dev/stderr` it flushes and output
  carries on (gawk; onetrue and mawk lose stdout, which is never useful);
  for stdin it *uses it up*, so later reads find nothing (all agree).
  `close()` of a special never used returns -1, like any name not open
  (gawk). All names for standard input share one reader, so `getline <
  "-"`, `getline < "/dev/stdin"` and plain getline read consecutive lines
  (onetrue; the others lose lines to separate buffers).
* **close() and exit order.** `close()` of a command does not flush our
  stdout first; at exit, commands are closed before stdout is flushed
  (mawk, gawk). `close()` of a command returns its exit status, 256 + N
  for a signal (the owner's decision, recorded in pyawk's DECISIONS).
* **fflush.** `fflush()` and `fflush("")` flush everything; `fflush(name)`
  flushes only that output and returns -1 if it is not open for output.
  `system()` flushes everything before running.
* **Write errors.** A failed flush of a file or of `/dev/stderr` stops
  the run with "write error
  on NAME (reason)", exit status 2, wherever it happens (`close()`,
  `fflush()`, or exit): the data is lost. Standard output is the
  exception, following onetrue (the majority on each point): a failed
  flush of stdout makes `fflush()` return -1 and the program carries on;
  at exit hawkr reports "write error on standard output (reason)" and
  exits 2, even after `exit 3`. When standard error itself cannot be
  written, hawkr still exits 2 and drops the message: `eprintln!` would
  panic there, so `cli.rs` writes messages with a `report` function that
  ignores the failure.
* **Broken pipe.** When the reader of our stdout goes away (also at the
  final flush), or a command we print to exits while we are still writing
  to it (`print | "head -1"` in a loop), hawkr dies of SIGPIPE: no
  message, and the shell sees status 141, as for any C program. Only at
  `close()` (or exit) is a command that stopped reading not an error:
  the rest of its buffer is dropped and `close()` returns its status. The Rust runtime ignores SIGPIPE at
  start-up, so the write fails with `BrokenPipe` instead; `cli.rs` then
  restores the default action and raises the signal with two libc
  functions, `signal` and `raise`, declared in an `unsafe extern "C"`
  block. This is hawkr's only `unsafe` code; it is a call into the C
  library every Rust program already links, not a crate.
* **Ctrl-C** kills hawkr by SIGINT, so the shell sees 130, as with the C
  awks. pyawk instead catches it and exits with code 130; a signal death
  is better for shells and scripts (a loop around hawkr stops on Ctrl-C),
  so hawkr keeps the default. The owner approved keeping this behaviour.
* **ENVIRON** was already right: values are strnums, so ` 42 ` and `1e2`
  compare as numbers, but `0x1A` is a string (onetrue and mawk; gawk
  reads hex), values are not escape-processed, and child processes see
  the original environment even after ENVIRON is changed.

Unchanged and confirmed: getline's NR/FNR rules, `>` truncating once per
name, the redirection-target and `cmd | getline` precedence rules,
`"echo " "hi" | getline` running `echo hi`, and stdout not being flushed
before every getline (mawk, gawk).

### UTF-8

hawkr now has pyawk v1.1's two locale modes. The data stays bytes in both;
what changes is where the characters are.

* **Mode.** The first of `LC_ALL`, `LC_CTYPE` and `LANG` that is set and
  not empty decides: a name containing `UTF-8` or `utf8` (any case) is
  UTF-8 mode, anything else (and nothing) is C mode, where a byte is a
  character (`charset::locale_is_utf8`). Remember that the box and many
  CI images set `LC_ALL=C.UTF-8`; the end-to-end tests pin `LC_ALL=C`
  where they test bytes.
* **Characters.** A valid UTF-8 sequence is one character. Any other
  byte (stray continuation, truncated or overlong sequence, encoded
  surrogate) is an *invalid byte*: one character of its own, never
  changed, so any input is written back unchanged. `charset.rs` has the
  helpers (`next`, `count`, `char_offsets`, `round_up`, ...).
* **Builtins.** `length`, `substr`, `index`, `match`'s RSTART/RLENGTH,
  `split(s, a, "")` and `FS = ""` count characters; `toupper`/`tolower`
  map Unicode letters and leave invalid bytes alone; `printf` widths and
  precisions of `%s`/`%c` count characters. `%c` of a number writes that
  code point as UTF-8 (gawk's extended form above U+10FFFF, as pyawk);
  `%c` of a string writes its first character. Byte offsets are turned
  into character offsets only at the interpreter boundary.
* **Tables.** Classes (`[[:alpha:]]` and the rest) and case mappings come
  from gawk 5.4.1 under C.UTF-8, which takes them from glibc:
  `tools/gen_unicode_tables.py` asks gawk about every code point and
  writes `src/unicode_tables.rs` (sorted ranges); `--check` regenerates
  and compares, `--pyawk DIR` checks they equal pyawk v1.1's (they do).
  It is not part of `tools/regress.sh`, since another gawk or glibc may
  answer differently.
* **Regex.** The NFA, DFA and search are unchanged; only `parse.rs`
  knows about characters. The pattern is decoded into code points (an
  invalid byte becomes U+DC00 + byte; byte escapes such as `\303\251`
  that spell valid UTF-8 are joined into one character). Every set of
  characters (`.`, a bracket, a class, a negation) becomes a list of
  merged code-point ranges, which is split into UTF-8 byte-range
  sequences (the standard split by encoded length and lead byte) and
  built into a trie with shared prefixes; the ASCII part stays one
  `ByteSet`, so `[a-z]` costs what it did. `.` and negated sets leave out
  the escaped bytes, so they match characters only (pyawk, gawk).
  Matching starts only at character boundaries (`Finder::find` rounds
  up, looking back at most 3 bytes), and after an empty match `gsub`,
  and `split` step one character (an empty match never splits a field).
* **Patterns that match invalid bytes.** A pattern that names an escaped
  byte (`/\377/` when that is not valid UTF-8) is marked *raw*. Run
  against a text with invalid bytes, it searches a transcoded copy in
  which each invalid byte is written as the 3-byte encoding of its
  escape code point (ED B2/B3 xx), and the match positions are mapped
  back (`Transcoded`). Valid text, and every pattern that is not raw,
  runs on the bytes as they are, so the common case pays nothing.
  A raw regex `RS` would otherwise transcode the whole unread buffer
  once per record (quadratic: 20,000 records took 75 s), so the record
  reader keeps the transcoded copy of its buffer (`Transcoding`) and
  drops it only when the buffer changes (`fill`, `use_up`, `rest`).
  `Finder::cached` searches through that copy.
* **Size limit.** A character set is many byte states (`.` 35,
  `[[:alpha:]]` about 1,100) where pyawk counts one, so UTF-8 mode
  allows 4,000,000 states (`NFA_LIMIT_UTF8`) instead of 1,000,000:
  `.{32767}` compiles, as in C mode and pyawk. `[[:alpha:]]{4000}` is
  still "too big", which pyawk accepts.
* **Gates.** The corpus `utf8` category passes 13/13 and the UTF-8 regex
  table (2,152 lines against pyawk v1.1) is a gate, as is the C
  table. `tools/bench.py --locale C.UTF-8` runs the benchmark in UTF-8
  mode (the default is `C`).

Decisions:

* **`%c` in C mode** is the low byte of the code (pyawk v1.1, gawk,
  mawk), replacing v1.0's "256 and up as UTF-8".
* **`%c` of a numeric string or unset variable** stays as in v1.0
  (POSIX: the number). pyawk v1.0 used the string; pyawk since 2026-11-03
  (commit 8e43a30) uses the number too, so this is no longer a difference.
* **String comparison** is by bytes in both modes. For valid UTF-8 that
  is code-point order. pyawk v1.1 first compared Python strings (invalid
  bytes at U+DC80..DCFF), so `"\200" < "é"` was 0 there and 1 in hawkr,
  mawk and gawk. pyawk since 2026-11-03 (commit fcc39f5) also compares
  by bytes, so the two now agree.
* **Speed.** On the benchmark UTF-8 mode is within noise of C mode
  (the table in "Performance" below); on non-ASCII text `gsub(/./, ...)`
  and class matches cost the same as in C mode and `length` about 20%
  more (it counts characters).

## Performance

The figures in this section were measured on the tree walker, before the
bytecode engine. The interpreter still walks the syntax tree when
`HAWKR_VM=0`. What changed in that earlier round is everything
the walk was doing besides the arithmetic: hashing a name, allocating a
string, parsing that string back into a number, and throwing the string
away. Callgrind (instruction counts, not a sampling profiler) on an
8,000-line cut of `tools/bench.py`'s input said where. On the original
v1.1 binary, a field sum spent about 45% of its instructions inside
`get_field` and the allocator was the single largest callee in every
program; `bump("NR")` allocated a fresh map key on every record; `printf`
parsed its format string on every record.

Each change below kept the output identical to the previous binary (the
benchmark refuses a time when the awks disagree, and the corpus is the
real check). Times are the best of 3, 500,000 lines,
`LC_ALL=C`, seconds. The "before" column is hawk at the v1.1 tag; mawk
and gawk are on the same box. Absolute times will differ elsewhere; the
ratios are the point.

| program | hawkr before | hawkr after | mawk | gawk |
|---|---:|---:|---:|---:|
| field sum | 0.26 | 0.07 | 0.05 | 0.07 |
| regex filter | 0.13 | 0.06 | 0.05 | 0.06 |
| gsub | 0.25 | 0.09 | 0.05 | 0.20 |
| regex FS + arrays | 0.29 | 0.08 | 0.08 | 0.12 |
| printf | 0.47 | 0.21 | 0.22 | 0.34 |

UTF-8 mode (`tools/bench.py --locale C.UTF-8`, same ASCII input) is the
same story. hawkr after / mawk / gawk:

| program | hawkr | mawk | gawk |
|---|---:|---:|---:|
| field sum | 0.07 | 0.05 | 0.07 |
| regex filter | 0.06 | 0.05 | 0.10 |
| gsub | 0.10 | 0.05 | 0.23 |
| regex FS + arrays | 0.08 | 0.08 | 0.12 |
| printf | 0.22 | 0.22 | 0.35 |

What each change did, and the hawkr time before it and after it on the
field that moved (the others are in the commit message):

* **Special variables live in fields, not the hash map** (`FS`, `RS`,
  `NR`, `FNR`, `OFS`, `ORS`, `OFMT`, `CONVFMT`, `SUBSEP`). Bumping `NR`
  is an addition, not an allocation. A numeric `FS` is still formatted
  with the `CONVFMT` current at the read, not the one current when `FS`
  was assigned. Regex filter 0.13 to 0.07.
* **Fields are spans into the record.** Splitting records where each
  field sits. Arithmetic parses the number off those bytes and remembers
  it; the string value (a strnum when the whole field is numeric, so
  `print $2` still shows `10.0`) is built only when something needs the
  text. Plain integers skip the general float parser. Field sum 0.20 to
  0.09, regex FS 0.22 to 0.15, printf 0.41 to 0.34.
* **One copy of each record, and a word-at-a-time search for a one-byte
  RS.** The reader used to copy the line into a `Vec` and the interpreter
  copied it again into the `Rc` it stored. Regex filter 0.07 to 0.06.
* **A repeated byte set splits by scanning.** `[ ]+` and `:+` are a run
  of one byte. The DFA is still used for every other pattern, and in
  UTF-8 mode for a set that contains a non-ASCII byte. Regex FS 0.14 to
  0.13.
* **Array updates borrow the key.** `c[$1]++` copied the key into an
  `Rc` on every record, then hashed it with SipHash. The key is now
  copied into a reused buffer and looked up borrowed; only a new key is
  allocated. The hash is FxHash with a random per-array seed and a
  finalizer. Without the finalizer the low bits, which `HashMap` uses
  as the bucket index, were identical for keys that differ in the middle,
  and inserts were quadratic (the `colliding_keys_stay_fast` test).
  Regex FS 0.13 to 0.09.
* **`gsub(/a/, "A")` overwrites the record in place** when the pattern
  is a fixed string, the replacement is the same number of plain bytes,
  and a saved `$0` does not share the buffer. `length($0)` counts the
  buffer. Gsub 0.16 to 0.09 across this and the record-buffer change.
* **A constant `printf` format is parsed once.** `%d` and `%f` receive
  the number, so those fields are not turned into strings first. The
  line is built in a buffer that is recycled. Printf 0.33 to 0.21.
* **The last ordinary global stays in a field of the interpreter.**
  `s += $2` was two hash lookups. A different expression that spells
  `s` writes the value back to the map first, so `END` and a function
  argument still see it. Field sum 0.08 to 0.07, now level with gawk.
* **The current record is one reused `Vec`.** The next record is read
  into a spare buffer and the two are swapped only when the read
  succeeds, so end of input does not wipe `$0`. A value that escapes
  (`x = $0`) is copied out. `END { print NR }` on the benchmark file is
  0.022 s (mawk 0.007, gawk 0.037).
* **`panic = "abort"` in the release profile.** Times did not move. The
  binary went from about 1.1 MiB to 993,000 bytes.

### Shakespeare volume round (December 2026)

The five small benchmarks were already close to mawk. The Shakespeare
volume test was not: hawkr took about 1.65 s on the body. gawk 5.4.1 with
its default matcher took about 0.99 s; gawk 5.3.2, and gawk 5.4.1 with
`GAWK_GNU_MATCHERS=1`, took about 0.62 s. gawk 5.4's default matcher is
slower on this regex work than the matcher gawk 5.3 uses. The earlier
tables in this section that name gawk were measured against that older
matcher, so they are not comparable with a gawk 5.4 default timing.
Callgrind and scratch programs showed the cost was the AWK loop over the
split pieces, not the regex split itself. Four general changes followed,
each keeping the printed results the same:

* Array reads, `in` and `delete` build the key in the reused buffer.
  Integer subscripts are written as digits into that buffer.
* `sub` and `gsub` keep the original string when the pattern misses,
  instead of copying it and throwing the copy away.
* `split` reuses the keys `"1"` .. `"n"` when it fills the same array
  again and nothing else has disturbed those keys.
* Every ordinary global lives in a slot. The one-name cache is gone.

Times below are interleaved medians on the investigation VM, `LC_ALL=C`,
seconds. Absolute times differ on other machines.

| awk | body | reversed |
|---|---:|---:|
| mawk | 0.251 | 0.241 |
| gawk 5.3.2 | 0.615 | 0.590 |
| gawk 5.4.1, `GAWK_GNU_MATCHERS=1` | 0.631 | 0.602 |
| gawk 5.4.1 default | 0.995 | 0.956 |
| hawkr before | 1.656 | 1.563 |
| hawkr after | 0.836 | 0.792 |

hawkr after this round is faster than gawk 5.4.1 with the default matcher
and slower than gawk 5.3.2 and than gawk 5.4.1 with the older matchers.

On the same VM the five `tools/bench.py` programs stayed level with the
previous hawkr. Against gawk 5.3.2 hawkr is still ahead on gsub (0.09
against 0.21) and on regex FS (0.08 against 0.13), and close on the
regex filter. Against
gawk 5.4.1 default those gawk times are higher because of the new matcher
(regex filter 0.28, gsub 0.34, regex FS 0.29) and should not be read as
the old gawk column. UTF-8 mode on Shakespeare, measured earlier on this
VM against gawk 5.4.1 default, was hawkr 0.872 s and gawk 1.140 s on the
body.

### What the bytecode engine changed

The tree-walker figures above are the earlier measurement. The default
engine is now the bytecode compiler in `src/vm.rs`. `tools/speed.py`
times that engine against gawk 5.3.2 with gawk's default matcher, not
`--posix`, and against hawk `08ccc6e`. On this machine the Shakespeare
body is 0.658 s against gawk 5.3.2 at 0.770 s, the arithmetic loop is
0.151 s against 0.270 s, and function calls are 0.103 s against 0.120 s.
The regex filter is 0.058 s against `08ccc6e` at 0.064 s, and `gsub` is
0.077 s against 0.104 s.
`tools/vm_fuzz.py` checks the two engines against each other.

The notes below are what the tree-walker round left open. They are kept
because `HAWKR_VM=0` still runs that walker.

* **Slots for every variable** are now in place. A pass over the tree
  gives each name a number, and `get` and `set` index a `Vec`. That is
  the storage a compiler wants anyway.
* **Closures or bytecode.** pyawk turns each expression into a Python
  function before running. The Rust equivalent is either a closure per
  node (awkward, because the closure has to hold a mutable interpreter)
  or a small bytecode the main loop switches on: load slot, add, store
  slot, next record. The `match` on `Expr` and the stack check on every
  node go away. Control flow (`next`, `break`, `exit`) is a jump or a
  status code, which hawkr already uses a status code for.
* **What it would not speed up.** Printf's digits, the DFA scan in the
  regex filter (already 0.06 against 0.05), and the array update (already
  level with mawk) are the work, not the walk. A compiler does not make
  those much faster. Gsub of a one-byte literal is already an in-place
  scan; the remaining factor of about two against mawk is the loop
  around it plus `length`.
* **Expected gain.** On field sum and on `END { print NR }`, in the
  neighbourhood of the gap that is left: field sum from 0.07 toward
  mawk's 0.05, and the empty record loop from 0.022 toward something
  closer to 0.01, if the reader stays a copy out of a 64 KiB chunk. Not
  a further halving of printf or the regex filter. The cost is a second
  implementation of every expression, which has to stay in lockstep with
  the tree walk or replace it. That is the point at which this round
  stopped.

## Decisions approved by the owner

This section lists decisions the owner approved that don't belong to any section above. Dates are the day the behaviour landed, or the
day it was written into the notes.

* **Ctrl-C** (owner decision, recorded 1 January 2027). hawkr lets Ctrl-C end it the normal Unix way, so the shell sees exit status 130, as with the C awks. pyawk instead catches it and exits with code 130.

* **`FILENAME` when reading standard input** (2026-11-07).
  If no file operand is processed (there are none, or only `var=value`
  assignments), hawkr reads standard input and sets `FILENAME` to `"-"`,
  as POSIX.1-2024 requires: "awk shall set FILENAME to '-' and process
  standard input as if it was given as a file operand". mawk, gawk and
  pyawk do the same. `FILENAME` stays unset in `BEGIN` until input is
  opened.

* **Empty and missing fields, and Austin Group interpretation #1198**
  (noted 2026-11, during the POSIX challenge work).
  The Austin Group is the body that maintains the POSIX standard.
  Interpretation #1198 (2019) records that POSIX is unclear whether an
  empty or missing field has a string value. hawkr follows the three
  reference awks and pyawk: a field past `NF`, and an existing empty
  field, is the empty string, not the uninitialized value, so `$5 == 0`
  is a *string* comparison and false. Those cases are *observational*:
  a difference is not treated as a POSIX failure.

* **`[[=é=]]` matches only itself** (2026-11-02, with pyawk's UTF-8
  choices). An equivalence class or collating symbol in a bracket
  expression matches that character only, in both the C locale and
  UTF-8 mode. It does not expand to glibc's class (`e`, `E`, `É`, ...).
  The same rule is in pyawk's "Locales and UTF-8".

* **Rename to hawkr** (2026-12-31). The owner approved renaming the
  project from hawk to hawkr, because other AWK tools are called hawk.
  The Cargo package, library crate, binary, error prefix (`hawkr:`),
  and `HAWKR_*` environment variables use the new name. The old
  `HAWK_*` names still work as aliases; if both are set, the new name
  wins. Earlier releases keep the name hawk.

* **Shortest matching follows POSIX.1-2024** (decision of 30 December 2026).
  `*?`, `+?`, `??` and `{m,n}?` are shortest repetitions. A `?` after one
  repeat is no longer read as "the repeat, made optional". Two repeat
  operators in a row stay undefined and keep the older reading, so `a+??`
  is still `((a+)?)?`. Mixed patterns and alternatives follow gawk 5.4.1
  `--posix`. The matcher keeps one path per automaton node. Each iteration
  of a shortest repetition is wrapped separately, one counter is kept per
  nesting level, and competing paths are merged by the same ordering gawk
  5.4.1 uses. The scan is unanchored: a match that starts later can be
  found before the leftmost match has finished, and that earlier minimized
  count stays in force. Ordinary patterns stay on the longest-match path.
  In UTF-8 mode, match lengths and the minimized counts are in characters.
  gawk 5.4.1 counts bytes here: `match("aé", /.*.+?/)` gives RLENGTH 1,
  while the same pattern on the ASCII string `ae` gives 2, and hawkr gives 2
  for `aé`. An empty match still does not separate records when RS is a
  regex. POSIX leaves a multi-character RS unspecified. Without `--posix`,
  gawk 5.4.1 does treat RS as a regular expression, and hawkr agrees with
  it on the cases checked: `RS = "a*?"` on `abcabc` is one record,
  `RS = "b+?"` on `abcabc` is `a`, `ca`, `c`, `RS = "bc"` on `xabcx` is
  `xa`, `x`, and `RS = "a??"` on `aaa` is one record. With `--posix`,
  gawk 5.4.1 does not compile a multi-character RS as a regular expression:
  `set_RS` in `io.c` builds the RS regex only when `--posix` is off. Under
  `--posix`, `RS = "a*?"` therefore separates on the first character `a`.
  hawkr keeps the same match `match()` uses, and an empty match does not
  separate records. The shared table is `tests/corpus/shortest_match.json`.
  `tools/shortest_fuzz.py` compares random patterns with gawk.

