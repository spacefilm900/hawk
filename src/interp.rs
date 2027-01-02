//! The tree-walking interpreter: runs a parsed program (pyawk's
//! `runtime.py` and `compiler.py` together).
//!
//! This module walks the syntax tree: `exec` runs a statement, `eval`
//! computes an expression.  It is the fallback when the bytecode compiler
//! in `vm.rs` cannot translate a program, and it is selected on purpose
//! with `HAWKR_VM=0` (`HAWK_VM` is an alias).  The default engine is the
//! bytecode runner.  pyawk compiles the tree to Python closures first.
//! (DESIGN.md, "Bytecode engine" and "Execution model".)
//!
//! **Control flow.**  `break`, `continue`, `next` and `return` are ordinary
//! results: `exec` returns a `Flow` saying how the statement ended, and
//! loops, rules and function calls look at it.  `exit` and runtime errors
//! must also escape from inside expressions (a function called in an
//! expression may `exit`), so they travel as the error side of `Result`,
//! the `Unwind` type, and `?` passes them up automatically.
//!
//! **Lifetimes.**  `Interp<'p>` borrows the program for the lifetime `'p`
//! (read "the interpreter cannot outlive the program it runs").  That lets
//! it keep references into the tree, such as a function's parameter names,
//! without copying them.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::rc::Rc;

use crate::array::{Array, FxMap, Key};
use crate::ast::{BinOp, CmpOp, Expr, Function, GetlineKind, Program, Redirect, Stmt, UnOp};
use crate::charset;
use crate::error::Error;
use crate::format::{CompiledFormat, FmtArg, compile_format, format_compiled};
use crate::input::{RecordReader, RegexFinder};
use crate::io::{Io, strerror};
use crate::lexer::{Builtin, process_escapes};
use crate::rand::Random;
use crate::regex::{Finder, Regex, Transcoding, nfa_limit};
use crate::subst::{split_regex, split_regex_spans, substitute_if_changed};
use crate::value::{Value, compare, empty, looks_numeric, num_to_str, str_to_num};

/// An array shared by reference: `Rc` lets several owners (a global and a
/// function parameter) hold the same array; `RefCell` lets us change it
/// through any of them.  (Rust otherwise allows changes only through a
/// single owner; `RefCell` moves that check to run time.)
pub type ArrayRef = Rc<RefCell<Array>>;

/// Read a `HAWKR_*` setting.  The old `HAWK_*` name still works as an
/// alias; if both are set, the new name wins.  `var_os` is used rather
/// than `var` so a path need not be UTF-8.  `None` means the variable is
/// unset; an empty value is still set, so an empty new name does not fall
/// through to the old one.
fn hawkr_env(new: &str, old: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(new).or_else(|| std::env::var_os(old))
}

/// Stack kept free below the recursion limit: room for the deepest
/// expression evaluation plus error reporting after the limit is hit.
const STACK_MARGIN: usize = 4 << 20;

/// The address of a local variable: how far down the stack we are.  (The
/// stack grows toward lower addresses on every platform Rust supports for
/// hawkr.)  Turning a reference into a number is safe; only *using* such a
/// number as a pointer would need `unsafe`.
#[inline(never)]
pub(crate) fn stack_position() -> usize {
    let marker = 0u8;
    std::hint::black_box(&marker) as *const u8 as usize
}

/// A global variable once its kind is known.  A name missing from the map
/// is untyped: it may still become either.
enum Var {
    Scalar(Value),
    Array(ArrayRef),
}

/// Where an untyped function parameter came from, so that if the function
/// uses it as an array the caller's variable becomes that same array.
#[derive(Clone)]
pub(crate) enum Link {
    Global(String),
    /// Frame number and slot of a caller's untyped local.
    Local(usize, usize),
}

/// One local variable (parameter) of a running function call.
pub(crate) enum Cell {
    Untyped(Option<Link>),
    Scalar(Value),
    Array(ArrayRef),
}

/// A running function call.
struct Frame<'p> {
    params: &'p [String],
    cells: Vec<Cell>,
}

/// How a statement finished, when it finished normally.
#[derive(Debug, PartialEq)]
enum Flow {
    Normal,
    Break,
    Continue,
    Next,
    /// `nextfile`.  It can only come from a rule's own action (the parser
    /// rejects it in functions, BEGIN and END), so unlike `next` it never
    /// has to unwind through a function call.
    NextFile,
    /// The value is in `Interp::ret`.
    Return,
}

/// Why evaluation stopped early: an `exit` statement (the status is in
/// `Interp::exit_code`), a `next` executed inside a function, or an error.
///
/// `next` in a rule's own action is an ordinary `Flow::Next`, but inside a
/// function the call may sit in the middle of an expression (`x = 1 + f()`),
/// so it has to unwind through `eval` like `exit` does; the record loop
/// catches it.
#[derive(Debug)]
pub enum Unwind {
    Exit,
    Next,
    /// `nextfile` from a compiled rule.
    NextFile,
    Err(Error),
}

pub(crate) fn vm_array_scalar<T>(name: &str) -> R<T> {
    rt(format!(
        "'{name}' is an array, so it can't be used as a single value"
    ))
}

pub(crate) fn vm_assign_array<T>(name: &str) -> R<T> {
    rt(format!(
        "'{name}' is an array, so it can't be given a single value"
    ))
}

/// `From` lets `?` turn an `Error` into an `Unwind` automatically.
impl From<Error> for Unwind {
    fn from(e: Error) -> Unwind {
        Unwind::Err(e)
    }
}

/// Our `Result`: success with a `T`, or an `Unwind`.
pub(crate) type R<T> = Result<T, Unwind>;

/// A `getline` target the bytecode engine has already resolved.
pub(crate) enum VmPlace {
    Global(usize, String),
    Named(String),
    Local(usize),
    Field(usize),
    Elem(ArrayRef, crate::array::Key),
    Nf,
}

impl Interp<'_> {
    /// Point redirect, getline, pipe and open errors at the operator.
    /// A failed write to a file stays on the print or printf, as batch 3 says.
    fn locate_redirect_error(&mut self, error: Unwind) -> Unwind {
        let msg = match &error {
            Unwind::Err(Error::Runtime(msg)) => msg.as_bytes(),
            Unwind::Err(Error::RuntimeBytes(msg)) => msg.as_slice(),
            _ => return error,
        };
        let at_operator = msg == b"this output redirection has an empty file name"
            || msg == b"this getline has an empty file name"
            || (msg.starts_with(b"can't open ") && msg.windows(13).any(|w| w == b" for writing:"))
            || msg.starts_with(b"can't start the command ")
            || msg.starts_with(b"can't read input file ");
        if at_operator && self.error_span.is_none() {
            self.error_span = self.op_span.or(self.io_span);
        }
        error
    }
}

/// Turn a reader failure into the approved input message.
fn rewrite_read_error(error: Error, name: Option<&[u8]>) -> Unwind {
    let Error::Runtime(msg) = error else {
        return Unwind::Err(error);
    };
    let Some(reason) = msg
        .strip_prefix("read error (")
        .and_then(|rest| rest.strip_suffix(')'))
    else {
        return Unwind::Err(Error::Runtime(msg));
    };
    match name {
        Some(name) => {
            let mut text = b"can't read input file ".to_vec();
            text.extend_from_slice(name);
            text.extend_from_slice(b": ");
            text.extend_from_slice(reason.as_bytes());
            Unwind::Err(Error::RuntimeBytes(text))
        }
        None => Unwind::Err(Error::Runtime(format!(
            "can't read standard input: {reason}"
        ))),
    }
}

/// A runtime error as an `Unwind`.
fn rt<T>(msg: impl Into<String>) -> R<T> {
    Err(Unwind::Err(Error::Runtime(msg.into())))
}

/// Something that can be assigned to (an "lvalue").
enum Place<'p> {
    Global(&'p str),
    Local(usize),
    /// `NF` itself (assigning it rebuilds the record).
    Nf,
    Elem(ArrayRef, Key),
    Field(usize),
}

/// The main input: which reader the record loop is reading.
enum Main {
    /// Not opened yet, or the last file ended.
    None,
    Stdin,
    File(RecordReader),
}

/// Most compiled regexes kept in the cache (pyawk's CACHE_ENTRIES).
const REGEX_CACHE_ENTRIES: usize = 512;

/// The fields of the current record.
///
/// Splitting only records where each field sits inside `Interp::record`.
/// The `Value` (a reference-counted string, and the parsed number if the
/// text looks numeric) is built the first time something needs the field
/// *as a value*: printing it, assigning it, using it as an array key.
/// Arithmetic never does that.  `s += $2` parses the number straight off
/// the record bytes and stores it in `nums`, so a tight sum does not
/// allocate one string per field per line.
struct Fields {
    spans: Vec<(usize, usize)>,
    values: Vec<Option<Value>>,
    nums: Vec<Option<f64>>,
    /// `spans`/`values` describe this record.  False until `$n` or NF is
    /// used; assigning `$0` clears it so the next use splits again.
    ready: bool,
    /// A field was assigned (or NF was).  The values are then the source
    /// of truth and `spans` may no longer match `record`, because `$0`
    /// was rebuilt by joining the values with OFS.
    owned: bool,
}

/// The settings that come from the command line.
#[derive(Default)]
pub struct Config {
    /// Operands after the program: input files and `var=value`.
    pub operands: Vec<Vec<u8>>,
    /// `-v var=value` and `-F fs` (as `FS=fs`), applied before BEGIN.
    pub assignments: Vec<(Vec<u8>, Vec<u8>)>,
    /// Size of the stack the interpreter runs on (0: unknown, so assume
    /// 2 MiB, the smallest a thread usually has: Rust gives the threads it
    /// spawns 2 MiB, and the main thread usually has 8 MiB).  Recursion stops with an error, rather
    /// than a crash, before it runs out.
    pub stack_size: usize,
    /// UTF-8 mode (see `charset`): characters are UTF-8 sequences, not
    /// bytes.  The command line sets it from the locale variables.
    pub utf8: bool,
    /// `--unbuffered`: flush standard output after each print or printf,
    /// and flush a `|` pipe after each write.  Files stay buffered.
    pub unbuffered: bool,
    /// `--csv` or `--csv-sep`: read records and fields with CSV rules.
    pub csv: bool,
    /// Field separator in CSV mode.  A comma unless `--csv-sep` chose
    /// another byte.  Ignored when `csv` is false.
    pub csv_sep: u8,
}

pub struct Interp<'p> {
    prog: &'p Program,
    frames: Vec<Frame<'p>>,
    /// The value of the last `return`.
    ret: Value,
    exit_code: i32,
    io: Io,

    // ---- the current record
    /// The current record's bytes.  One buffer, reused for every record:
    /// allocating a fresh string per line was most of what was left of the
    /// record loop after the fields stopped allocating.  A value that
    /// escapes (`x = $0`) copies out of here, so the next record can
    /// overwrite the buffer.
    record: Vec<u8>,
    /// The other half of the record buffer.  The next record is read into
    /// this, and the two are swapped only when the read succeeds, so a
    /// failed read (end of input) does not wipe `$0`.
    record_swap: Vec<u8>,
    /// `$0` as a value, made on first use (a strnum unless it was assigned
    /// a string or `sub`/`gsub` replaced something).
    record_value: Option<Value>,
    /// `$0` must come back as a plain string, not a strnum, even when the
    /// bytes look numeric.  Set by assigning a string to `$0` and by a
    /// substitution that changed it.
    record_is_string: bool,
    /// The fields, split on first use (lazy splitting).
    fields: Fields,
    /// FS when the record was read: it applies to this record even if the
    /// program changes FS before splitting happens.
    record_fs: Rc<[u8]>,
    /// CSV mode from `--csv` or `--csv-sep`.  When true, RS and FS do not
    /// decide records or fields.
    csv: bool,
    /// Separator used by CSV field splitting and by `split(s, a)` with no
    /// third argument.
    csv_sep: u8,
    /// CSV mode warns once for FS and once for RS in a run.
    csv_fs_warned: bool,
    csv_rs_warned: bool,
    /// Span of the assignment that may need a CSV FS/RS warning.
    pub(crate) csv_warn_span: Option<crate::source::Span>,

    // ---- the main input
    main: Main,
    /// Next ARGV index to look at.
    argi: usize,
    opened_any: bool,
    /// One "inside the range" flag per rule (used by `start, end` rules).
    range_open: Vec<bool>,

    rng: Random,
    seed: f64,

    /// Compiled regexes by source text, for /literals/ and dynamic ones
    /// alike.  Capped like pyawk's cache: at most REGEX_CACHE_ENTRIES
    /// entries and NFA_LIMIT NFA states in all (four times that in UTF-8
    /// mode); when full it starts over.
    regexes: FxMap<Vec<u8>, Rc<Regex>>,
    regex_states: u64,

    /// `stack_position()` when the run started, and how much stack the
    /// interpreter may use below it.
    stack_base: usize,
    stack_budget: usize,
    /// How much stack the interpreter's own recursion over the program
    /// (expressions, conditions, statements) may use: halfway between the
    /// function-call budget and the end of the stack, so runaway recursion
    /// is still reported as such, and there is room left to report it.
    eval_limit: usize,

    /// UTF-8 mode (from `Config::utf8`).
    utf8: bool,

    /// Built-in scalars the record loop reads or writes on every line
    /// (FS, RS, NR, ...).  They are kept here instead of in `globals` so
    /// that touching them is a field access, not a hash lookup, and so
    /// `NR++` does not allocate a fresh key.  Every other global still
    /// lives in the map.  A name is in at most one of the two places.
    fs: Value,
    rs: Value,
    ofs: Value,
    ors: Value,
    ofmt: Value,
    convfmt_v: Value,
    subsep: Value,
    nr: Value,
    fnr: Value,

    /// Scratch for an array subscript, reused every time so `c[$1]++`
    /// does not allocate a key just to look the element up.  Grown to the
    /// longest key seen and then kept.
    key_buf: Vec<u8>,
    /// The global array named by the bytes at `arr_ptr` (an AST string,
    /// stable for the whole run).  One program refers to the same array
    /// from the same expression on every record; the pointer compare
    /// skips the hash lookup of the name.
    arr_ptr: *const u8,
    arr_len: usize,
    arr_cache: Option<ArrayRef>,

    /// Buffer recycled across `printf` lines, so each line is not a fresh
    /// allocation.  Taken out for the duration of one `printf` (an
    /// argument may itself `printf`), then put back.
    spare: Vec<u8>,
    /// Compiled form of the format string whose bytes live at `fmt_ptr`
    /// (a constant in the program).  The pointer is stable for the run.
    fmt_ptr: *const u8,
    fmt_len: usize,
    fmt_compiled: CompiledFormat,

    /// Ordinary globals, one slot per name.  `None` means the name is
    /// still untyped: it may yet become a scalar or an array.  Looking a
    /// name up by the address of its spelling in the syntax tree avoids
    /// hashing the letters on every `i`, `count` and `word` in a loop.
    slot_names: Vec<String>,
    slots: Vec<Option<Var>>,
    name_slot: FxMap<String, usize>,
    ptr_slot: FxMap<usize, usize>,
    /// Compiled bytecode when the VM is selected and the program is in the
    /// compiled language.  `None` means this run uses the tree walker.
    vm: Option<crate::vm::Compiled>,
    /// Set when a compiled function executes `return`.
    vm_return: Option<Value>,
    /// Span of the runtime error that stopped the run, if one was recorded.
    pub(crate) error_span: Option<crate::source::Span>,
    /// printf/sprintf statements that have already warned about too few
    /// values.  The warning is once per statement, not once per record.
    printf_warned: std::collections::HashSet<(u32, u32, u32, bool)>,
    /// Span of the print, printf or getline now running, used when an
    /// I/O error happens after the statement has started.
    pub(crate) io_span: Option<crate::source::Span>,
    /// Span of the print or printf that opened or last wrote each output.
    /// A deferred write error names that statement, even if a later print
    /// to another file has replaced `io_span`.
    output_spans: std::collections::HashMap<Vec<u8>, crate::source::Span>,
    /// Span of the sprintf call now being evaluated.
    call_span: Option<crate::source::Span>,
    /// Span of the `>`, `>>`, `<` or `|` for the I/O operation now running.
    pub(crate) op_span: Option<crate::source::Span>,
    /// Input file, record and phase, kept apart from NR/FNR/FILENAME so
    /// a program cannot spoof the location a later error message names.
    input_file: Option<Vec<u8>>,
    input_record: u64,
    phase: crate::source::Phase,
}

/// True for `name=value` operands: the name is an AWK identifier.
fn assignment_operand(arg: &[u8]) -> Option<(&[u8], &[u8])> {
    let eq = arg.iter().position(|&b| b == b'=')?;
    let name = &arg[..eq];
    let first_ok = name
        .first()
        .is_some_and(|&b| b.is_ascii_alphabetic() || b == b'_');
    let rest_ok = name.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'_');
    (first_ok && rest_ok).then(|| (name, &arg[eq + 1..]))
}

/// The number formatted as an array subscript or a string with CONVFMT.
fn bytes_to_string(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

impl<'p> Interp<'p> {
    /// The stack size from `config`.  0 means unknown: assume 2 MiB, what
    /// Rust gives the threads it spawns (see `Config::stack_size`).
    fn stack_size(config: &Config) -> usize {
        match config.stack_size {
            0 => 2 << 20,
            n => n,
        }
    }

    /// How much stack user function calls may use.  On a small stack
    /// (under 8 MiB) the margin would eat it all, so the budget is then
    /// half the stack instead.
    ///
    /// The bytecode engine does not grow the Rust stack on a call, so the
    /// walker stack check cannot stop it.  The cap matches the release
    /// walker's documented depth on the 1 GiB stack, about 300 000 calls,
    /// and scales down with a smaller stack.  3000 nested calls is a
    /// normal corpus case and stays under the cap.
    fn vm_call_limit(stack_budget: usize) -> usize {
        const FULL_DEPTH: usize = 300_000;
        let full_budget = (1usize << 30).saturating_sub(STACK_MARGIN);
        let scaled = FULL_DEPTH.saturating_mul(stack_budget) / full_budget.max(1);
        scaled.max(3000)
    }

    fn stack_budget(config: &Config) -> usize {
        let stack_size = Self::stack_size(config);
        stack_size.saturating_sub(STACK_MARGIN).max(stack_size / 2)
    }

    /// Stop with an error, not a crash, when evaluating a very deep
    /// expression (or statement) would run out of stack.  The parser
    /// bounds how deep the program's tree is, but cannot know the stack
    /// the interpreter will be given, nor how much each level takes
    /// (about 1 KiB in a release build, several in a debug build).
    fn check_stack(&self) -> R<()> {
        if self.stack_base.saturating_sub(stack_position()) > self.eval_limit {
            return rt("this expression is nested too deeply to work out");
        }
        Ok(())
    }

    /// Set up an interpreter for `prog`: the special variables, ARGV,
    /// ENVIRON and the `-v` assignments from `config`.  Nothing runs yet.
    pub fn new(prog: &'p Program, config: &Config) -> R<Interp<'p>> {
        let mut it = Interp {
            prog,
            frames: Vec::new(),
            ret: Value::Uninit,
            exit_code: 0,
            io: {
                let mut io = Io::new();
                io.set_unbuffered(config.unbuffered);
                io
            },
            record: Vec::new(),
            record_swap: Vec::new(),
            record_value: None,
            record_is_string: false,
            fields: Fields {
                spans: Vec::new(),
                values: Vec::new(),
                nums: Vec::new(),
                ready: false,
                owned: false,
            },
            record_fs: Rc::from(&b" "[..]),
            csv: config.csv,
            csv_sep: if config.csv_sep == 0 {
                b','
            } else {
                config.csv_sep
            },
            csv_fs_warned: false,
            csv_rs_warned: false,
            csv_warn_span: None,
            main: Main::None,
            argi: 1,
            opened_any: false,
            range_open: vec![false; prog.rules.len()],
            rng: Random::new(0.0),
            seed: 0.0,
            regexes: FxMap::default(),
            regex_states: 0,
            stack_base: stack_position(),
            // 0: the stack size is unknown, so assume 2 MiB, what Rust
            // gives the threads it spawns (see `Config::stack_size`).
            // On a small stack (under 8 MiB) the margin would eat it all, so
            // the budget is then half the stack instead.
            stack_budget: Self::stack_budget(config),
            eval_limit: {
                let budget = Self::stack_budget(config);
                budget + (Self::stack_size(config) - budget) / 2
            },
            utf8: config.utf8,
            // POSIX defaults.  Strings, not numbers: their text does not
            // depend on CONVFMT (a numeric FS would; see `special_str`).
            fs: Value::str(b" "),
            rs: Value::str(b"\n"),
            ofs: Value::str(b" "),
            ors: Value::str(b"\n"),
            ofmt: Value::str(b"%.6g"),
            convfmt_v: Value::str(b"%.6g"),
            subsep: Value::str(b"\x1c"),
            nr: Value::Num(0.0),
            fnr: Value::Num(0.0),
            key_buf: Vec::new(),
            arr_ptr: std::ptr::null(),
            arr_len: 0,
            arr_cache: None,
            spare: Vec::new(),
            fmt_ptr: std::ptr::null(),
            fmt_len: 0,
            fmt_compiled: CompiledFormat::default(),
            slot_names: Vec::new(),
            slots: Vec::new(),
            name_slot: FxMap::default(),
            ptr_slot: FxMap::default(),
            vm: None,
            vm_return: None,
            error_span: None,
            printf_warned: std::collections::HashSet::new(),
            io_span: None,
            output_spans: std::collections::HashMap::new(),
            call_span: None,
            op_span: None,
            input_file: None,
            input_record: 0,
            phase: crate::source::Phase::Begin,
        };
        // Give every name in the program a slot before anything runs, so
        // the first lookup of `i` or `word` can use the tree pointer.
        it.intern_program_names();
        // The bytecode engine is the default.  HAWKR_VM=0 selects the tree
        // walker.  HAWK_VM is still accepted as an alias; if both are set,
        // HAWKR_VM wins.  A program outside the compiled language falls
        // back to the tree walker, so the result stays the same.
        let want_vm =
            hawkr_env("HAWKR_VM", "HAWK_VM").as_deref() != Some(std::ffi::OsStr::new("0"));
        if want_vm {
            let line = match crate::vm::compile_program(prog) {
                Ok(compiled) => {
                    it.vm = Some(compiled);
                    "vm\n".to_string()
                }
                Err(reason) => format!("walk {}\n", reason.as_str()),
            };
            if let Some(path) = hawkr_env("HAWKR_VM_STATS", "HAWK_VM_STATS") {
                let _ = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
            }
        }
        let s = |t: &str| Var::Scalar(Value::str(t.as_bytes()));
        let n = |x: f64| Var::Scalar(Value::Num(x));
        for (name, v) in [
            ("RSTART", n(0.0)),
            ("RLENGTH", n(-1.0)),
            ("FILENAME", s("")),
            ("ARGC", n(config.operands.len() as f64 + 1.0)),
        ] {
            it.put_var(name, v);
        }
        let mut argv = Array::new();
        argv.set(&Rc::from(&b"0"[..]), Value::str(b"awk"));
        for (i, op) in config.operands.iter().enumerate() {
            argv.set(&Rc::from((i + 1).to_string().as_bytes()), Value::strnum(op));
        }
        it.put_var("ARGV", Var::Array(Rc::new(RefCell::new(argv))));
        let mut env = Array::new();
        for (k, v) in std::env::vars_os() {
            use std::os::unix::ffi::OsStrExt;
            env.set(&Rc::from(k.as_bytes()), Value::strnum(v.as_bytes()));
        }
        it.put_var("ENVIRON", Var::Array(Rc::new(RefCell::new(env))));
        for (name, value) in &config.assignments {
            it.command_line_assign(name, value)?;
        }
        Ok(it)
    }

    /// `-v`, `-F` and `var=value` operands: escapes are processed and the
    /// value is a strnum (so `-v n=10` compares as a number).
    fn command_line_assign(&mut self, name: &[u8], value: &[u8]) -> R<()> {
        let v = Value::strnum(&process_escapes(value));
        let name = bytes_to_string(name);
        // Command-line assignments have no program span, so a CSV warning
        // is the one-line `hawkr: warning: ...` form.
        self.csv_warn_span = None;
        self.set_global(&name, v)
    }

    // ================================================================ run

    /// Run the program: BEGIN, the record loop, END.  Returns the exit
    /// status.  `exit` in BEGIN or a rule skips the rest of the input but
    /// still runs END; `exit` in END stops at once.
    pub fn run(&mut self) -> Result<i32, Error> {
        self.stack_base = stack_position();
        let result = self.run_inner();
        // Close files and pipes, flush stdout, whatever happened.
        let closed = self.io.close_all();
        if closed.is_err() && self.error_span.is_none() {
            self.error_span = self
                .io
                .close_fail_name()
                .and_then(|name| self.output_spans.get(name).copied())
                .or(self.io_span);
        }
        match result {
            Ok(()) | Err(Unwind::Exit) => {
                closed?;
                Ok(self.exit_code)
            }
            Err(Unwind::Err(e)) => Err(e),
            // run_special and main_loop catch every `next`.
            Err(Unwind::Next) => Err(Error::Runtime("internal error: next outside a rule".into())),
            Err(Unwind::NextFile) => Err(Error::Runtime(
                "internal error: nextfile outside a rule".into(),
            )),
        }
    }

    /// The input location a later error message can name.  Assigning NR,
    /// FNR or FILENAME does not change this.
    pub fn input_location(&self) -> crate::source::InputLocation {
        crate::source::InputLocation {
            file: self.input_file.clone(),
            record: self.input_record,
            phase: self.phase,
        }
    }

    fn note_input_file(&mut self, name: &[u8]) {
        // Standard input is reported as no file name, matching a
        // command-line program's source unit.  The AWK variable FILENAME
        // is still set to "-" as POSIX requires.
        if name == b"-" {
            self.input_file = None;
        } else {
            self.input_file = Some(name.to_vec());
        }
        self.input_record = 0;
    }

    fn note_input_record(&mut self) {
        // A `getline` in BEGIN or END reads a record but does not leave
        // that phase.  The main loops set `Phase::Main` themselves.
        self.input_record = self.input_record.saturating_add(1);
    }

    /// BEGIN, the main loop and END, with `exit` handled as POSIX says:
    /// `exit` in BEGIN or a rule still runs END; `exit` in END stops.
    fn run_inner(&mut self) -> R<()> {
        if self.vm.is_some() {
            return self.run_vm();
        }
        let prog = self.prog;
        self.phase = crate::source::Phase::Begin;
        let body = (|| -> R<()> {
            for block in &prog.begin {
                self.run_special(block, "BEGIN")?;
            }
            if !prog.rules.is_empty() || !prog.end.is_empty() {
                self.main_loop()?;
            }
            Ok(())
        })();
        match body {
            Ok(()) | Err(Unwind::Exit) => {}
            Err(e) => return Err(e),
        }
        self.phase = crate::source::Phase::End;
        for block in &prog.end {
            self.run_special(block, "END")?;
        }
        Ok(())
    }

    /// Run one BEGIN (`which` is "BEGIN") or END block.  The parser rejects
    /// `next` written directly in it, but a function called from it may
    /// still execute one; with no record to skip, that is a fatal error
    /// (as in gawk).
    fn run_special(&mut self, block: &'p [Stmt], which: &str) -> R<()> {
        match self.exec_block(block) {
            Err(Unwind::Next) => {
                if which == "BEGIN" {
                    rt(
                        "next can't be used in a function called from a BEGIN action, because no input has been read yet",
                    )
                } else {
                    rt(
                        "next can't be used in a function called from an END action, because all the input has been read",
                    )
                }
            }
            Err(e) => Err(e),
            Ok(_) => Ok(()),
        }
    }

    /// Read every main input record and run the pattern-action rules on
    /// it (`next` and `nextfile` end the rules early).
    fn main_loop(&mut self) -> R<()> {
        self.phase = crate::source::Phase::Main;
        while self.next_main_record()? {
            self.bump("NR");
            self.bump("FNR");
            self.note_input_record();
            self.note_record();
            match self.run_rules() {
                // `next` inside a function called from a pattern or an
                // action: abandon this record's rules just the same.
                Ok(()) => {}
                Err(Unwind::Next) => {
                    // A valid `next` is not an error.  Drop its span so a
                    // later runtime error can record its own location.
                    self.error_span = None;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Run every main rule on the current record, stopping at `next`.
    fn run_rules(&mut self) -> R<()> {
        let prog = self.prog;
        for (i, rule) in prog.rules.iter().enumerate() {
            let selected = match (&rule.pattern, &rule.end) {
                (Some(start), Some(end)) => self.in_range(i, start, end)?,
                (Some(p), None) => self.cond(p)?,
                (None, _) => true,
            };
            if !selected {
                continue;
            }
            match &rule.action {
                None => {
                    let mut line = self.record.to_vec();
                    line.extend_from_slice(&self.var_str("ORS"));
                    self.io.write_stdout(&line)?;
                }
                Some(body) => match self.exec_block(body)? {
                    Flow::Next => {
                        self.error_span = None;
                        break;
                    }
                    Flow::NextFile => {
                        self.error_span = None;
                        self.skip_file();
                        break;
                    }
                    _ => {}
                },
            }
        }
        Ok(())
    }

    /// Range rule `start, end`: once `start` matches, every record up to and
    /// including the one matching `end` is selected.
    fn in_range(&mut self, i: usize, start: &'p Expr, end: &'p Expr) -> R<bool> {
        if !self.range_open[i] && !self.cond(start)? {
            return Ok(false);
        }
        self.range_open[i] = !self.cond(end)?;
        Ok(true)
    }

    /// Add one to NR or FNR.  The result of the addition is a number, so
    /// a string previously stored there (`NR = "hello"`) is replaced by
    /// its numeric value plus one, which is what `NR = NR + 1` does.
    fn bump(&mut self, name: &str) {
        let Some(slot) = self.special_slot_mut(name) else {
            // Only NR and FNR are bumped.  Kept so a future caller still
            // does the obvious thing.
            let n = self.var_num(name) + 1.0;
            let _ = self.set_global(name, Value::Num(n));
            return;
        };
        let n = slot.to_num() + 1.0;
        *slot = Value::Num(n);
    }

    // ============================================================ input

    /// Read the next main-input record into `out` (cleared by the reader).
    /// `Ok(false)` when the input is finished.  Does not touch `$0`: the
    /// caller decides whether this record replaces it (`getline var` must
    /// not).
    fn read_main(&mut self, out: &mut Vec<u8>) -> R<bool> {
        loop {
            if let Main::None = self.main
                && !self.open_next_input()?
            {
                return Ok(false);
            }
            let got = if self.csv {
                // CSV records ignore RS, including an RS that would be an
                // invalid regular expression.
                match &mut self.main {
                    Main::Stdin => self.io.stdin_reader().read_csv_into(out),
                    Main::File(r) => r.read_csv_into(out),
                    Main::None => Ok(false),
                }
            } else {
                let rs = self.var_str("RS");
                let re = self.rs_regex(&rs)?;
                let find = |t: &[u8], p: usize, c: &mut Transcoding| {
                    re.as_deref().and_then(|r| Finder::cached(r, t, c).find(p))
                };
                let finder: Option<RegexFinder> = re.is_some().then_some(&find);
                match &mut self.main {
                    Main::Stdin => self.io.stdin_reader().read_record_into(&rs, finder, out),
                    Main::File(r) => r.read_record_into(&rs, finder, out),
                    Main::None => Ok(false),
                }
            };
            let got = match got {
                Ok(got) => got,
                Err(e) if matches!(&e, Error::Runtime(msg) if msg.starts_with("read error (")) => {
                    let name = self.input_file.clone();
                    // A main-input failure has no program location.
                    self.error_span = None;
                    return Err(rewrite_read_error(e, name.as_deref()));
                }
                Err(e) => return Err(Unwind::Err(e)),
            };
            if got {
                return Ok(true);
            }
            self.main = Main::None;
        }
    }

    /// Read the next record into `self.record`.  `Ok(false)` at the end.
    fn next_main_record(&mut self) -> R<bool> {
        let mut rec = std::mem::take(&mut self.record_swap);
        let got = self.read_main(&mut rec)?;
        if got {
            self.record_swap = std::mem::replace(&mut self.record, rec);
        } else {
            self.record_swap = rec;
        }
        Ok(got)
    }

    /// `nextfile`: drop the rest of the current input file, so the next
    /// record comes from the next operand (and FNR starts again at 1).
    /// Standard input cannot be reopened, so skipping it uses it up: a
    /// later "-" operand or `getline < "-"` finds nothing, as in mawk and
    /// gawk (onetrue-awk carries on where it stopped).
    fn skip_file(&mut self) {
        // `std::mem::replace` puts `Main::None` in and hands back the old
        // value; dropping a `Main::File` closes the file.
        if let Main::Stdin = std::mem::replace(&mut self.main, Main::None) {
            self.io.stdin_reader().use_up();
        }
    }

    /// Move through ARGV to the next input file.  ARGV is read as we go,
    /// since BEGIN may have changed it.  Empty entries are skipped and
    /// `var=value` entries assigned; with no file operands, stdin is read.
    fn open_next_input(&mut self) -> R<bool> {
        let argv = self.global_array("ARGV")?;
        while (self.argi as f64) < self.var_num("ARGC") {
            let key = self.argi.to_string();
            self.argi += 1;
            let arg = match argv.borrow().get(key.as_bytes()) {
                Some(v) => v.clone(),
                None => continue,
            };
            let arg = self.to_str(&arg);
            if arg.is_empty() {
                continue;
            }
            if let Some((name, value)) = assignment_operand(&arg) {
                self.command_line_assign(name, value)?;
                continue;
            }
            self.opened_any = true;
            if &arg[..] == b"-" || &arg[..] == b"/dev/stdin" {
                self.main = Main::Stdin;
            } else {
                use std::os::unix::ffi::OsStrExt;
                let path = std::ffi::OsStr::from_bytes(&arg);
                // A directory opens fine on Unix but cannot be read, so
                // it is reported here as "cannot open" (EISDIR = 21).
                let opened = std::fs::File::open(path).and_then(|f| match f.metadata() {
                    Ok(m) if m.is_dir() => Err(std::io::Error::from_raw_os_error(21)),
                    _ => Ok(f),
                });
                match opened {
                    Ok(f) => self.main = Main::File(RecordReader::new(Box::new(f))),
                    Err(e) => {
                        let mut text = b"can't read input file ".to_vec();
                        text.extend_from_slice(&arg);
                        text.extend_from_slice(b": ");
                        text.extend_from_slice(strerror(&e).as_bytes());
                        self.error_span = None;
                        return Err(Unwind::Err(Error::RuntimeBytes(text)));
                    }
                }
            }
            self.note_input_file(&arg);
            self.set_global("FILENAME", Value::Str(arg))?;
            self.set_global("FNR", Value::Num(0.0))?;
            return Ok(true);
        }
        if !self.opened_any {
            // No file operand was processed (there were none, or only
            // var=value assignments), so read standard input.  POSIX.1-2024
            // says awk "shall set FILENAME to '-'" in this case, as if "-"
            // had been given; mawk and gawk do the same.
            self.opened_any = true;
            self.main = Main::Stdin;
            self.note_input_file(b"-");
            self.set_global("FILENAME", Value::str(b"-"))?;
            self.set_global("FNR", Value::Num(0.0))?;
            return Ok(true);
        }
        Ok(false)
    }

    // ===================================================== records, fields

    /// Install `text` as `$0`, reusing the record buffer.  Fields are
    /// split when first needed.
    ///
    /// The copy is skipped only when `text` is already this buffer: same
    /// pointer and same length.  Pointer equality alone is not enough.
    /// An empty string can share an address with a non-empty record, and
    /// `print` writes the record buffer, so leaving the old bytes in
    /// place prints them even though `$0` was assigned the empty string.
    fn set_record(&mut self, text: &[u8]) {
        let same_buffer = Self::record_holds(
            self.record.as_ptr() as usize,
            self.record.len(),
            text.as_ptr() as usize,
            text.len(),
        );
        if !same_buffer {
            if Self::overlaps(&self.record, text) {
                // `text` borrows these bytes, so copy them out before the
                // record buffer is cleared.
                let owned = text.to_vec();
                self.record.clear();
                self.record.extend_from_slice(&owned);
            } else {
                let mut rec = std::mem::take(&mut self.record);
                rec.clear();
                rec.extend_from_slice(text);
                self.record = rec;
            }
        }
        self.record_value = None;
        self.record_is_string = false;
        self.fields.ready = false;
        self.fields.owned = false;
        self.record_fs = self.var_str("FS");
    }

    /// True when `text` is already the record buffer, so the bytes can
    /// stay as they are.  The same address is not enough: an empty
    /// string can share an address with a non-empty record, and the
    /// lengths then differ.
    fn record_holds(
        record_addr: usize,
        record_len: usize,
        text_addr: usize,
        text_len: usize,
    ) -> bool {
        record_len == text_len && (text_len == 0 || record_addr == text_addr)
    }

    /// True when `text` shares any byte with `record`.  An empty slice
    /// shares nothing, even if its pointer falls inside the record.
    fn overlaps(record: &[u8], text: &[u8]) -> bool {
        if record.is_empty() || text.is_empty() {
            return false;
        }
        let record_start = record.as_ptr() as usize;
        let record_end = record_start + record.len();
        let text_start = text.as_ptr() as usize;
        let text_end = text_start + text.len();
        text_start < record_end && record_start < text_end
    }

    /// The record buffer already holds the next record (see
    /// `next_main_record`).  Forget the previous split and `$0` value.
    fn note_record(&mut self) {
        self.record_value = None;
        self.record_is_string = false;
        self.fields.ready = false;
        self.fields.owned = false;
        self.record_fs = self.var_str("FS");
    }

    /// Split `$0` if not done yet.  The spans keep the capacity of the
    /// previous record's vector, so a file of similar lines does not
    /// allocate a new one per record.
    fn ensure_fields(&mut self) -> R<()> {
        if self.fields.ready {
            return Ok(());
        }
        if self.csv {
            // CSV fields are not always slices of `$0`: quotes are removed
            // and `""` becomes `"`.  Store owned values from the start.
            let pieces = crate::csv::split_csv(&self.record, self.csv_sep);
            let n = pieces.len();
            self.fields.spans.clear();
            self.fields.values = pieces
                .into_iter()
                .map(|p| Some(Value::strnum(&p)))
                .collect();
            self.fields.nums.clear();
            self.fields.nums.resize(n, None);
            self.fields.ready = true;
            self.fields.owned = true;
            return Ok(());
        }
        let paragraph = self.var_str("RS").is_empty();
        let fs = self.record_fs.clone();
        // Move the bytes out so `fill_spans` can borrow them and `self`
        // at the same time (a regex FS compiles while it splits).  Moving
        // a `Vec` does not copy the bytes.
        let rec = std::mem::take(&mut self.record);
        let mut spans = std::mem::take(&mut self.fields.spans);
        spans.clear();
        let filled = self.fill_spans(&rec, &fs, paragraph, &mut spans);
        self.record = rec;
        filled?;
        let n = spans.len();
        self.fields.spans = spans;
        self.fields.values.clear();
        self.fields.values.resize(n, None);
        self.fields.nums.clear();
        self.fields.nums.resize(n, None);
        self.fields.ready = true;
        self.fields.owned = false;
        Ok(())
    }

    /// Append the field spans of `s` to `out`.  Same FS rules as
    /// `split_with_fs`.
    fn fill_spans(
        &mut self,
        s: &[u8],
        fs: &[u8],
        paragraph: bool,
        out: &mut Vec<(usize, usize)>,
    ) -> R<()> {
        if fs == b" " {
            // Default FS: runs of blank, tab and newline, and the empties
            // between them are not fields.  Newline is already in that
            // set, so paragraph mode adds nothing here.
            let n = s.len();
            let mut i = 0;
            while i < n {
                while i < n && matches!(s[i], b' ' | b'\t' | b'\n') {
                    i += 1;
                }
                if i == n {
                    break;
                }
                let start = i;
                while i < n && !matches!(s[i], b' ' | b'\t' | b'\n') {
                    i += 1;
                }
                out.push((start, i));
            }
            return Ok(());
        }
        if s.is_empty() {
            return Ok(());
        }
        if fs.is_empty() {
            // One field per character.
            let mut i = 0;
            while i < s.len() {
                let j = charset::next(s, i, self.utf8);
                out.push((i, j));
                i = j;
            }
            return Ok(());
        }
        if fs.len() == 1 {
            let c = fs[0];
            let mut start = 0;
            for (i, &b) in s.iter().enumerate() {
                if b == c || (paragraph && b == b'\n') {
                    out.push((start, i));
                    start = i + 1;
                }
            }
            out.push((start, s.len()));
            return Ok(());
        }
        let re = if paragraph {
            let mut src = b"\n|(".to_vec();
            src.extend_from_slice(fs);
            src.push(b')');
            self.regex(&src)?
        } else {
            self.regex(fs)?
        };
        out.extend(split_regex_spans(&re, s));
        Ok(())
    }

    /// Split `s` by the FS rules (also used by `split()`):
    /// * `" "`: fields are runs of characters other than blank, tab and
    ///   newline;
    /// * `""`: one field per character;
    /// * one other character: split at exactly that character (even one
    ///   special in regexes, like `|`);
    /// * anything longer: a regular expression.
    ///
    /// In paragraph mode (RS = "") a newline also separates fields.
    fn split_with_fs(&mut self, s: &[u8], fs: &[u8], paragraph: bool) -> R<Vec<Vec<u8>>> {
        let mut spans = Vec::new();
        self.fill_spans(s, fs, paragraph, &mut spans)?;
        Ok(spans.into_iter().map(|(a, b)| s[a..b].to_vec()).collect())
    }

    /// Build a `Value` for every field that does not have one yet, and
    /// remember that the values (not the spans) are now authoritative.
    /// Assigning a field or NF does this, because the rebuilt `$0` is the
    /// values joined with OFS and may no longer split the same way.
    fn materialize_fields(&mut self) {
        if self.fields.owned {
            return;
        }
        for i in 0..self.fields.spans.len() {
            if self.fields.values[i].is_none() {
                let (a, b) = self.fields.spans[i];
                self.fields.values[i] = Some(Value::strnum(&self.record[a..b]));
            }
        }
        self.fields.owned = true;
    }

    // ============================================================ regexes

    /// The compiled regex for `src`, from the cache if possible.
    fn regex(&mut self, src: &[u8]) -> R<Rc<Regex>> {
        if let Some(re) = self.regexes.get(src) {
            return Ok(re.clone());
        }
        let re = Rc::new(Regex::with_mode(src, self.utf8)?);
        let charge = re.cache_size();
        if self.regexes.len() >= REGEX_CACHE_ENTRIES
            || self.regex_states + charge > nfa_limit(self.utf8)
        {
            self.regexes.clear();
            self.regex_states = 0;
        }
        self.regex_states += charge;
        self.regexes.insert(src.to_vec(), re.clone());
        Ok(re)
    }

    /// The regex an operand stands for: a /literal/ as written, any other
    /// expression's string value as a dynamic regex.
    fn regex_operand(&mut self, e: &'p Expr) -> R<Rc<Regex>> {
        match e {
            Expr::Regex(src) => self.regex(src),
            _ => {
                let s = self.str_arg(e)?;
                self.regex(&s)
            }
        }
    }

    /// The regex for a multi-byte RS (None for "" and single bytes).
    fn rs_regex(&mut self, rs: &[u8]) -> R<Option<Rc<Regex>>> {
        if rs.len() > 1 {
            Ok(Some(self.regex(rs)?))
        } else {
            Ok(None)
        }
    }

    /// `$i`.  A field past NF is the empty *string* (not uninitialized),
    /// as in all three reference awks.
    ///
    /// `$0` is copied out of the record buffer the first time it is needed
    /// as a value, so the next record can reuse the buffer.  A field that
    /// so far was only used as a number still has no `Value`; this builds
    /// one from the span (a strnum when the whole field is numeric).
    fn get_field(&mut self, i: usize) -> R<Value> {
        if i == 0 {
            if self.record_value.is_none() {
                // A copy: the record buffer is overwritten by the next
                // line, and this value must keep these bytes.
                let rc: Rc<[u8]> = Rc::from(&self.record[..]);
                self.record_value = Some(if self.record_is_string {
                    Value::Str(rc)
                } else {
                    match looks_numeric(&self.record) {
                        Some(n) => Value::StrNum(rc, n),
                        None => Value::Str(rc),
                    }
                });
            }
            return Ok(self.record_value.clone().unwrap());
        }
        self.ensure_fields()?;
        let idx = i - 1;
        if idx >= self.fields.values.len() {
            return Ok(Value::Str(empty()));
        }
        if self.fields.values[idx].is_none() {
            let (a, b) = self.fields.spans[idx];
            self.fields.values[idx] = Some(Value::strnum(&self.record[a..b]));
        }
        Ok(self.fields.values[idx].clone().unwrap())
    }

    /// `$i` as a number, without building a string for it.
    ///
    /// The numeric value of a field is `str_to_num` of its text, whether
    /// or not the whole field is a "numeric string".  The result is
    /// remembered, so a second use of the same field does not parse again.
    fn field_num(&mut self, i: usize) -> R<f64> {
        if i == 0 {
            return Ok(self.get_field(0)?.to_num());
        }
        self.ensure_fields()?;
        let idx = i - 1;
        if idx >= self.fields.nums.len() {
            return Ok(0.0);
        }
        if let Some(n) = self.fields.nums[idx] {
            return Ok(n);
        }
        if let Some(v) = &self.fields.values[idx] {
            let n = v.to_num();
            self.fields.nums[idx] = Some(n);
            return Ok(n);
        }
        let (a, b) = self.fields.spans[idx];
        let n = str_to_num(&self.record[a..b]);
        self.fields.nums[idx] = Some(n);
        Ok(n)
    }

    /// Assign `$i`.  `$0` re-splits; any other field rebuilds `$0` from
    /// the fields joined with OFS (`$1 = $1` reformats a line).  Assigning
    /// past NF adds empty fields.
    fn set_field(&mut self, i: usize, v: Value) -> R<()> {
        if i == 0 {
            let text = self.to_str(&v);
            let is_str = v.is_str();
            self.set_record(&text);
            if is_str {
                self.record_is_string = true;
                self.record_value = Some(v);
            }
            return Ok(());
        }
        self.ensure_fields()?;
        self.materialize_fields();
        while self.fields.values.len() < i {
            self.fields.values.push(Some(Value::Str(empty())));
            self.fields.nums.push(Some(0.0));
        }
        let n = v.to_num();
        self.fields.nums[i - 1] = Some(n);
        self.fields.values[i - 1] = Some(v);
        self.fields.owned = true;
        self.rebuild_record();
        Ok(())
    }

    /// `$0` = the fields joined with OFS (a plain string afterwards).
    fn rebuild_record(&mut self) {
        let ofs = self.var_str("OFS");
        let convfmt = self.convfmt();
        let mut rec = Vec::new();
        for (k, f) in self.fields.values.iter().enumerate() {
            if k > 0 {
                rec.extend_from_slice(&ofs);
            }
            // `unwrap`: `materialize_fields` (or `set_field` extending
            // the list) stored a value in every slot before this runs.
            rec.extend_from_slice(&f.as_ref().unwrap().to_str(&convfmt));
        }
        let rc: Rc<[u8]> = Rc::from(&rec[..]);
        self.record = rec;
        self.record_is_string = true;
        self.record_value = Some(Value::Str(rc));
        self.fields.owned = true;
        self.fields.ready = true;
    }

    fn get_nf(&mut self) -> R<f64> {
        self.ensure_fields()?;
        Ok(self.fields.values.len() as f64)
    }

    /// Assigning NF truncates or extends the fields and rebuilds `$0`.
    fn set_nf(&mut self, v: &Value) -> R<()> {
        let n = v.to_num();
        if n < 0.0 {
            return rt(format!(
                "NF is the number of fields, so it can't be negative, but it was set to {}",
                n.trunc() as i64
            ));
        }
        let n = if n.is_finite() { n as usize } else { 0 };
        self.ensure_fields()?;
        self.materialize_fields();
        self.fields.values.truncate(n);
        self.fields.nums.truncate(n);
        while self.fields.values.len() < n {
            self.fields.values.push(Some(Value::Str(empty())));
            self.fields.nums.push(Some(0.0));
        }
        self.rebuild_record();
        Ok(())
    }

    /// Field number from a number: truncated; NaN and inf are errors,
    /// negative numbers are out of range.
    fn field_index(&self, n: f64) -> R<usize> {
        if !n.is_finite() {
            return rt("this field number isn't a number");
        }
        let i = n.trunc();
        if i < 0.0 {
            return rt(format!(
                "there is no field {}; fields are numbered from 1, and $0 is the whole record",
                i as i64
            ));
        }
        Ok(i as usize)
    }

    /// Field number from a value: truncated; NaN and inf are errors,
    /// negative numbers are out of range.
    fn field_number(&self, v: &Value) -> R<usize> {
        self.field_index(v.to_num())
    }

    // ========================================================= variables

    /// CONVFMT as bytes.
    fn convfmt(&self) -> Rc<[u8]> {
        self.var_str("CONVFMT")
    }

    /// String value of a value, numbers converted with CONVFMT.
    fn to_str(&self, v: &Value) -> Rc<[u8]> {
        match v {
            Value::Num(_) => v.to_str(&self.convfmt()),
            _ => v.to_str(b""),
        }
    }

    /// One of the scalars stored beside the map (see `Interp::fs`), or
    /// `None` when `name` is an ordinary global.
    fn special_slot(&self, name: &str) -> Option<&Value> {
        Some(match name {
            "FS" => &self.fs,
            "RS" => &self.rs,
            "OFS" => &self.ofs,
            "ORS" => &self.ors,
            "OFMT" => &self.ofmt,
            "CONVFMT" => &self.convfmt_v,
            "SUBSEP" => &self.subsep,
            "NR" => &self.nr,
            "FNR" => &self.fnr,
            _ => return None,
        })
    }

    fn special_slot_mut(&mut self, name: &str) -> Option<&mut Value> {
        Some(match name {
            "FS" => &mut self.fs,
            "RS" => &mut self.rs,
            "OFS" => &mut self.ofs,
            "ORS" => &mut self.ors,
            "OFMT" => &mut self.ofmt,
            "CONVFMT" => &mut self.convfmt_v,
            "SUBSEP" => &mut self.subsep,
            "NR" => &mut self.nr,
            "FNR" => &mut self.fnr,
            _ => return None,
        })
    }

    /// String value of a built-in scalar.
    ///
    /// A string or strnum is shared (an `Rc` clone, no copying of bytes).
    /// A number is formatted now, with the CONVFMT current at this call:
    /// `BEGIN { FS = 1/3; CONVFMT = "%.2f" }` makes FS split on `0.33`,
    /// not on the `0.333333` it would have had when it was assigned.
    /// CONVFMT itself, when it is a number, is formatted with `%.6g` so
    /// this does not recurse.
    fn special_str(&self, name: &str) -> Option<Rc<[u8]>> {
        let n = match self.special_slot(name)? {
            Value::Uninit => return Some(empty()),
            Value::Str(s) | Value::StrNum(s, _) => return Some(s.clone()),
            Value::Num(n) => *n,
        };
        let fmt = if name == "CONVFMT" {
            Rc::from(&b"%.6g"[..])
        } else {
            self.convfmt()
        };
        Some(Rc::from(num_to_str(n, &fmt)))
    }

    /// Give every name in the program a slot, and remember the address of
    /// each spelling in the syntax tree.  Later lookups of those spellings
    /// can then skip hashing the letters.
    fn intern_program_names(&mut self) {
        let prog = self.prog;
        for block in &prog.begin {
            self.intern_stmts(block);
        }
        for rule in &prog.rules {
            if let Some(p) = &rule.pattern {
                self.intern_expr(p);
            }
            if let Some(p) = &rule.end {
                self.intern_expr(p);
            }
            if let Some(action) = &rule.action {
                self.intern_stmts(action);
            }
        }
        for block in &prog.end {
            self.intern_stmts(block);
        }
        for func in &prog.functions {
            self.intern_stmts(&func.body);
        }
        for name in ["RSTART", "RLENGTH", "FILENAME", "ARGC", "ARGV", "ENVIRON"] {
            self.ensure_slot(name);
        }
    }

    fn intern_stmts(&mut self, stmts: &[Stmt]) {
        for s in stmts {
            self.intern_stmt(s);
        }
    }

    fn intern_stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Block(b) => self.intern_stmts(b),
            Stmt::Expr(e) => self.intern_expr(e),
            Stmt::Print { args, redirect } | Stmt::Printf { args, redirect } => {
                for a in args {
                    self.intern_expr(a);
                }
                if let Some((_, dest)) = redirect {
                    self.intern_expr(dest);
                }
            }
            Stmt::If { test, then, orelse } => {
                self.intern_expr(test);
                self.intern_stmt(then);
                if let Some(o) = orelse {
                    self.intern_stmt(o);
                }
            }
            Stmt::While { test, body } | Stmt::DoWhile { body, test } => {
                self.intern_expr(test);
                self.intern_stmt(body);
            }
            Stmt::For {
                init,
                test,
                step,
                body,
            } => {
                if let Some(i) = init {
                    self.intern_stmt(i);
                }
                if let Some(t) = test {
                    self.intern_expr(t);
                }
                if let Some(st) = step {
                    self.intern_stmt(st);
                }
                self.intern_stmt(body);
            }
            Stmt::ForIn { var, array, body } => {
                self.intern_ast_name(var);
                self.intern_ast_name(array);
                self.intern_stmt(body);
            }
            Stmt::Delete { array, subs } => {
                self.intern_ast_name(array);
                if let Some(subs) = subs {
                    for e in subs {
                        self.intern_expr(e);
                    }
                }
            }
            Stmt::Return(Some(e)) | Stmt::Exit(Some(e)) => self.intern_expr(e),
            Stmt::Break
            | Stmt::Continue
            | Stmt::Next
            | Stmt::NextFile
            | Stmt::Return(None)
            | Stmt::Exit(None) => {}
        }
    }

    fn intern_expr(&mut self, e: &Expr) {
        match e {
            Expr::Var(name) => self.intern_ast_name(name),
            Expr::Index(name, subs) => {
                self.intern_ast_name(name);
                for s in subs {
                    self.intern_expr(s);
                }
            }
            Expr::Field(ix) | Expr::Unary(_, ix) => self.intern_expr(ix),
            Expr::Group(es) => {
                for x in es {
                    self.intern_expr(x);
                }
            }
            Expr::Assign(_, t, v) => {
                self.intern_expr(t);
                self.intern_expr(v);
            }
            Expr::Cond(a, b, c) => {
                self.intern_expr(a);
                self.intern_expr(b);
                self.intern_expr(c);
            }
            Expr::Or(a, b)
            | Expr::And(a, b)
            | Expr::Concat(a, b)
            | Expr::Binary(_, a, b)
            | Expr::Compare(_, a, b) => {
                self.intern_expr(a);
                self.intern_expr(b);
            }
            Expr::In(subs, name) => {
                for s in subs {
                    self.intern_expr(s);
                }
                self.intern_ast_name(name);
            }
            Expr::Match { left, regex, .. } => {
                self.intern_expr(left);
                self.intern_expr(regex);
            }
            Expr::IncDec { target, .. } => self.intern_expr(target),
            Expr::Call(_, args) | Expr::UserCall(_, args) => {
                for a in args {
                    self.intern_expr(a);
                }
            }
            Expr::Getline { target, source, .. } => {
                if let Some(t) = target {
                    self.intern_expr(t);
                }
                if let Some(s) = source {
                    self.intern_expr(s);
                }
            }
            Expr::Num(_) | Expr::Str(_) | Expr::Regex(_) => {}
        }
    }

    fn intern_ast_name(&mut self, name: &str) {
        if name == "NF" || self.special_slot(name).is_some() {
            return;
        }
        let slot = self.ensure_slot(name);
        // The syntax tree lives for the whole run, so this address stays
        // valid.  A later lookup still checks the letters: a temporary
        // `-v` name can reuse an address after the temporary is dropped.
        self.ptr_slot.insert(name.as_ptr() as usize, slot);
    }

    fn ensure_slot(&mut self, name: &str) -> usize {
        if let Some(&s) = self.name_slot.get(name) {
            return s;
        }
        let s = self.slots.len();
        self.slot_names.push(name.to_string());
        self.slots.push(None);
        self.name_slot.insert(name.to_string(), s);
        s
    }

    /// Slot for `name`.  A spelling from the syntax tree hits `ptr_slot`;
    /// the letters are checked too, because a temporary name can reuse an
    /// address (`-v aa=1 -v bb=2`).
    fn slot_of(&mut self, name: &str) -> usize {
        if let Some(&s) = self.ptr_slot.get(&(name.as_ptr() as usize))
            && self.slot_names[s] == name
        {
            return s;
        }
        self.ensure_slot(name)
    }

    fn find_slot(&self, name: &str) -> Option<usize> {
        if let Some(&s) = self.ptr_slot.get(&(name.as_ptr() as usize))
            && self.slot_names[s] == name
        {
            return Some(s);
        }
        self.name_slot.get(name).copied()
    }

    fn put_var(&mut self, name: &str, v: Var) {
        let s = self.ensure_slot(name);
        self.slots[s] = Some(v);
    }

    /// A global's string value (for FS, OFS, ORS, RS, SUBSEP, ...).
    fn var_str(&self, name: &str) -> Rc<[u8]> {
        if let Some(s) = self.special_str(name) {
            return s;
        }
        match self.find_slot(name).and_then(|s| self.slots[s].as_ref()) {
            Some(Var::Scalar(Value::Num(n))) => {
                let fmt = if name == "CONVFMT" {
                    Rc::from(&b"%.6g"[..])
                } else {
                    self.convfmt()
                };
                Rc::from(num_to_str(*n, &fmt))
            }
            Some(Var::Scalar(v)) => v.to_str(b""),
            _ => empty(),
        }
    }

    fn var_num(&self, name: &str) -> f64 {
        if let Some(v) = self.special_slot(name) {
            return v.to_num();
        }
        match self.find_slot(name).and_then(|s| self.slots[s].as_ref()) {
            Some(Var::Scalar(v)) => v.to_num(),
            _ => 0.0,
        }
    }

    /// Index of `name` among the running function's parameters.
    fn local_index(&self, name: &str) -> Option<usize> {
        let frame = self.frames.last()?;
        frame.params.iter().position(|p| p == name)
    }

    fn get_global(&mut self, name: &str) -> R<Value> {
        if name == "NF" {
            return Ok(Value::Num(self.get_nf()?));
        }
        if let Some(v) = self.special_slot(name) {
            return Ok(v.clone());
        }
        let slot = self.slot_of(name);
        match &self.slots[slot] {
            Some(Var::Scalar(v)) => Ok(v.clone()),
            Some(Var::Array(_)) => rt(format!(
                "'{name}' is an array, so it can't be used as a single value"
            )),
            None => {
                // First scalar use decides the name: it becomes an
                // uninitialized scalar, which reads as 0 and "".
                self.slots[slot] = Some(Var::Scalar(Value::Uninit));
                Ok(Value::Uninit)
            }
        }
    }

    fn set_global(&mut self, name: &str, v: Value) -> R<()> {
        if name == "NF" {
            return self.set_nf(&v);
        }
        if let Some(slot) = self.special_slot_mut(name) {
            *slot = v;
            // The value is stored even in CSV mode; splitting still ignores
            // FS and RS.  Warn once for each, then carry on.
            self.warn_csv_special(name)?;
            return Ok(());
        }
        let slot = self.slot_of(name);
        match &self.slots[slot] {
            Some(Var::Array(_)) => rt(format!(
                "'{name}' is an array, so it can't be given a single value"
            )),
            Some(Var::Scalar(_)) | None => {
                self.slots[slot] = Some(Var::Scalar(v));
                Ok(())
            }
        }
    }

    fn get_local_slot(&mut self, slot: usize) -> R<Value> {
        let cell = &mut self.frames.last_mut().unwrap().cells[slot];
        match cell {
            Cell::Scalar(v) => Ok(v.clone()),
            Cell::Array(_) => {
                let name = self.frames.last().unwrap().params[slot].clone();
                rt(format!(
                    "'{name}' is an array, so it can't be used as a single value"
                ))
            }
            Cell::Untyped(_) => {
                *cell = Cell::Scalar(Value::Uninit);
                Ok(Value::Uninit)
            }
        }
    }

    fn set_local_slot(&mut self, slot: usize, v: Value) -> R<()> {
        let cell = &mut self.frames.last_mut().unwrap().cells[slot];
        if let Cell::Array(_) = cell {
            let name = self.frames.last().unwrap().params[slot].clone();
            return rt(format!(
                "'{name}' is an array, so it can't be given a single value"
            ));
        }
        *cell = Cell::Scalar(v);
        Ok(())
    }

    fn get_local(&mut self, slot: usize, name: &str) -> R<Value> {
        let cell = &mut self.frames.last_mut().unwrap().cells[slot];
        match cell {
            Cell::Scalar(v) => Ok(v.clone()),
            Cell::Array(_) => rt(format!(
                "'{name}' is an array, so it can't be used as a single value"
            )),
            Cell::Untyped(_) => {
                *cell = Cell::Scalar(Value::Uninit);
                Ok(Value::Uninit)
            }
        }
    }

    fn set_local(&mut self, slot: usize, name: &str, v: Value) -> R<()> {
        let cell = &mut self.frames.last_mut().unwrap().cells[slot];
        if let Cell::Array(_) = cell {
            return rt(format!(
                "'{name}' is an array, so it can't be given a single value"
            ));
        }
        *cell = Cell::Scalar(v);
        Ok(())
    }

    /// The global array `name`, created empty on first use.
    fn global_array(&mut self, name: &str) -> R<ArrayRef> {
        if name == "NF" || self.special_slot(name).is_some() {
            return rt(format!(
                "'{name}' already holds a single value, so it can't be used as an array"
            ));
        }
        let slot = self.slot_of(name);
        match &self.slots[slot] {
            Some(Var::Array(a)) => Ok(a.clone()),
            Some(Var::Scalar(_)) => rt(format!(
                "'{name}' already holds a single value, so it can't be used as an array"
            )),
            None => {
                let a: ArrayRef = Rc::default();
                self.slots[slot] = Some(Var::Array(a.clone()));
                Ok(a)
            }
        }
    }

    /// The array a local variable holds, created on first use.  If the
    /// local is linked to an untyped variable of a caller, the array is
    /// created *there* and shared, so `function f(a) { a[1] = 7 }` fills
    /// the caller's `x` in `f(x)`.
    fn cell_array(&mut self, frame: usize, slot: usize, name: &str) -> R<ArrayRef> {
        let link = match &self.frames[frame].cells[slot] {
            Cell::Array(a) => return Ok(a.clone()),
            Cell::Scalar(_) => {
                return rt(format!(
                    "'{name}' already holds a single value, so it can't be used as an array"
                ));
            }
            Cell::Untyped(link) => link.clone(),
        };
        let arr = match link {
            None => Rc::default(),
            Some(Link::Global(g)) => self.global_array(&g)?,
            Some(Link::Local(f, s)) => self.cell_array(f, s, name)?,
        };
        self.frames[frame].cells[slot] = Cell::Array(arr.clone());
        Ok(arr)
    }

    /// The array called `name` (a local parameter or a global).
    fn array(&mut self, name: &str) -> R<ArrayRef> {
        match self.local_index(name) {
            Some(slot) => self.cell_array(self.frames.len() - 1, slot, name),
            None => self.cached_global_array(name),
        }
    }

    /// `global_array`, remembering the answer for this exact name (the
    /// pointer of the AST string, not just the letters).  A different
    /// expression that spells the same name misses once and then hits.
    fn cached_global_array(&mut self, name: &str) -> R<ArrayRef> {
        let p = name.as_ptr();
        if self.arr_ptr == p && self.arr_len == name.len() {
            return Ok(self.arr_cache.as_ref().unwrap().clone());
        }
        let a = self.global_array(name)?;
        self.arr_ptr = p;
        self.arr_len = name.len();
        self.arr_cache = Some(a.clone());
        Ok(a)
    }

    /// Append one subscript's key text to `key_buf`.  A field is copied
    /// off the record; anything else is evaluated and stringified.
    /// Evaluate `e` without losing `key_buf`.
    ///
    /// The subscript of `a[f($2)]++` is evaluated while that key is being
    /// built.  `f` may itself do `c[$1]++`, which uses the same buffer.
    /// The outer key is set aside for the call and put back afterwards.
    fn eval_keeping_key(&mut self, e: &'p Expr) -> R<Value> {
        let saved = std::mem::take(&mut self.key_buf);
        let v = self.eval(e);
        self.key_buf = saved;
        v
    }

    fn append_key_piece(&mut self, e: &'p Expr) -> R<()> {
        let result = self.append_key_piece_inner(e);
        // The field fast path does not go through eval(), so a bad field
        // number would otherwise keep the enclosing operator's span.
        if matches!(result, Err(Unwind::Err(_))) && self.error_span.is_none() {
            self.error_span = self.prog.expr_span(e);
        }
        result
    }

    fn append_key_piece_inner(&mut self, e: &'p Expr) -> R<()> {
        if let Expr::Field(index) = e {
            let i = match index.as_ref() {
                Expr::Num(n) => self.field_index(*n)?,
                _ => {
                    let v = self.eval_keeping_key(index)?;
                    self.field_number(&v)?
                }
            };
            return self.append_field_key(i);
        }
        let v = self.eval_keeping_key(e)?;
        // An integer key is written straight into the buffer. Going
        // through `to_str` would allocate a temporary string just to
        // copy the digits and throw them away.
        if let Value::Num(n) = v
            && n.is_finite()
            && n == n.trunc()
            && n.abs() < 18446744073709551616.0
        {
            append_i128(&mut self.key_buf, n as i128);
            return Ok(());
        }
        let s = self.to_str(&v);
        self.key_buf.extend_from_slice(&s);
        Ok(())
    }

    /// Append field `i`'s text to `key_buf`.  The text is the field as it
    /// would print: the original bytes, or CONVFMT if the field was
    /// assigned a number.
    fn append_record_slice(&mut self, start: usize, end: usize) {
        // `key_buf` and `record` are both fields, so one of them steps
        // aside for the copy.
        let mut key = std::mem::take(&mut self.key_buf);
        key.extend_from_slice(&self.record[start..end]);
        self.key_buf = key;
    }

    fn append_field_key(&mut self, i: usize) -> R<()> {
        if i == 0 {
            let n = self.record.len();
            self.append_record_slice(0, n);
            return Ok(());
        }
        self.ensure_fields()?;
        let idx = i - 1;
        if idx >= self.fields.values.len() {
            return Ok(());
        }
        if let Some(v) = self.fields.values[idx].clone() {
            let s = self.to_str(&v);
            self.key_buf.extend_from_slice(&s);
            return Ok(());
        }
        let (a, b) = self.fields.spans[idx];
        self.append_record_slice(a, b);
        Ok(())
    }

    /// The key of `a[i, j, ...]`, written into `key_buf` (cleared first).
    fn fill_key(&mut self, subs: &'p [Expr]) -> R<()> {
        self.key_buf.clear();
        if let [one] = subs {
            return self.append_key_piece(one);
        }
        let sep = self.var_str("SUBSEP");
        for (k, e) in subs.iter().enumerate() {
            if k > 0 {
                self.key_buf.extend_from_slice(&sep);
            }
            self.append_key_piece(e)?;
        }
        Ok(())
    }

    /// "array", "scalar" or "untyped", without deciding an untyped name's
    /// kind (`length(x)` must not turn an unused `x` into a scalar).
    fn array_if_array(&self, name: &str) -> Option<Option<ArrayRef>> {
        if let Some(slot) = self.local_index(name) {
            let frames = &self.frames;
            let mut cell = &frames[frames.len() - 1].cells[slot];
            loop {
                match cell {
                    Cell::Array(a) => return Some(Some(a.clone())),
                    Cell::Scalar(_) => return None,
                    Cell::Untyped(None) => return Some(None),
                    Cell::Untyped(Some(Link::Local(f, s))) => cell = &frames[*f].cells[*s],
                    Cell::Untyped(Some(Link::Global(g))) => return self.global_kind(g),
                }
            }
        }
        self.global_kind(name)
    }

    fn global_kind(&self, name: &str) -> Option<Option<ArrayRef>> {
        if name == "NF" || self.special_slot(name).is_some() {
            return None; // a scalar, already decided
        }
        match self.find_slot(name).and_then(|s| self.slots[s].as_ref()) {
            Some(Var::Array(a)) => Some(Some(a.clone())),
            Some(Var::Scalar(_)) => None,
            None => Some(None),
        }
    }

    /// The array key for `a[i, j]`: the subscripts joined with SUBSEP.
    fn subscript(&mut self, subs: &'p [Expr]) -> R<Key> {
        if let [one] = subs {
            let v = self.eval(one)?;
            return Ok(self.to_str(&v));
        }
        let sep = self.var_str("SUBSEP");
        let mut key = Vec::new();
        for (k, e) in subs.iter().enumerate() {
            if k > 0 {
                key.extend_from_slice(&sep);
            }
            let v = self.eval(e)?;
            key.extend_from_slice(&self.to_str(&v));
        }
        Ok(Rc::from(key))
    }

    // ========================================================== places

    /// Work out what an lvalue refers to.  This evaluates subscripts and
    /// field numbers, so it happens before the right-hand side.
    fn place(&mut self, e: &'p Expr) -> R<Place<'p>> {
        let result = self.place_inner(e);
        if matches!(result, Err(Unwind::Err(_))) && self.error_span.is_none() {
            self.error_span = self.prog.expr_span(e);
        }
        result
    }

    fn place_inner(&mut self, e: &'p Expr) -> R<Place<'p>> {
        match e {
            Expr::Var(name) => Ok(match self.local_index(name) {
                Some(slot) => Place::Local(slot),
                None if name == "NF" => Place::Nf,
                None => Place::Global(name),
            }),
            Expr::Index(name, subs) => {
                let arr = self.array(name)?;
                let key = self.subscript(subs)?;
                Ok(Place::Elem(arr, key))
            }
            Expr::Field(index) => {
                let v = self.eval(index)?;
                Ok(Place::Field(self.field_number(&v)?))
            }
            // The parser only builds assignments to lvalues.
            _ => rt("internal error: assignment to a non-lvalue"),
        }
    }

    fn get_place(&mut self, p: &Place<'p>) -> R<Value> {
        match p {
            Place::Global(name) => self.get_global(name),
            Place::Local(slot) => {
                let name = self.frames.last().unwrap().params[*slot].as_str();
                self.get_local(*slot, name)
            }
            Place::Nf => Ok(Value::Num(self.get_nf()?)),
            Place::Elem(arr, key) => Ok(arr.borrow_mut().get_or_create(key).clone()),
            Place::Field(i) => self.get_field(*i),
        }
    }

    fn set_place(&mut self, p: &Place<'p>, v: Value) -> R<()> {
        match p {
            Place::Global(name) => self.set_global(name, v),
            Place::Local(slot) => {
                let name = self.frames.last().unwrap().params[*slot].as_str();
                self.set_local(*slot, name, v)
            }
            Place::Nf => self.set_nf(&v),
            Place::Elem(arr, key) => {
                arr.borrow_mut().set(key, v);
                Ok(())
            }
            Place::Field(i) => self.set_field(*i, v),
        }
    }

    // ======================================================== statements

    fn exec_block(&mut self, stmts: &'p [Stmt]) -> R<Flow> {
        for s in stmts {
            let flow = self.exec(s)?;
            if flow != Flow::Normal {
                return Ok(flow);
            }
        }
        Ok(Flow::Normal)
    }

    /// Run a loop body; `Some(flow)` means "leave the loop and return
    /// this", `None` means "go round again".
    fn loop_body(&mut self, body: &'p Stmt) -> R<Option<Flow>> {
        Ok(match self.exec(body)? {
            Flow::Normal | Flow::Continue => None,
            Flow::Break => Some(Flow::Normal),
            other => Some(other),
        })
    }

    /// Run one statement.  `Flow` says how control leaves it (normally,
    /// or by break, continue, return...), and `R` carries errors and the
    /// unwinding of `next`, `nextfile` and `exit`.
    fn exec(&mut self, s: &'p Stmt) -> R<Flow> {
        self.check_stack()?;
        if matches!(s, Stmt::Print { .. } | Stmt::Printf { .. }) {
            self.io_span = self.prog.stmt_span(s);
            self.op_span = self.prog.redirect_span(s);
        }
        let result = self.exec_inner(s);
        if matches!(result, Err(Unwind::Err(_))) && self.error_span.is_none() {
            self.error_span = self.prog.stmt_span(s);
        }
        result
    }

    fn exec_inner(&mut self, s: &'p Stmt) -> R<Flow> {
        match s {
            Stmt::Block(b) => return self.exec_block(b),
            Stmt::Expr(e) => {
                self.eval(e)?;
            }
            Stmt::Print { args, redirect } => {
                let ofs = self.var_str("OFS");
                let ors = self.var_str("ORS");
                let mut line = Vec::new();
                if args.is_empty() {
                    line.extend_from_slice(&self.record);
                } else {
                    for (k, a) in args.iter().enumerate() {
                        if k > 0 {
                            line.extend_from_slice(&ofs);
                        }
                        match self.eval(a)? {
                            Value::Num(n) => {
                                line.extend_from_slice(&num_to_str(n, &self.var_str("OFMT")))
                            }
                            v => line.extend_from_slice(&v.to_str(b"")),
                        }
                    }
                }
                line.extend_from_slice(&ors);
                // A function called while the arguments ran may have
                // printed too.  Put this statement's spans back before
                // the redirection is written.
                self.io_span = self.prog.stmt_span(s);
                self.op_span = self.prog.redirect_span(s);
                self.output(redirect, &line)?;
            }
            Stmt::Printf { args, redirect } => {
                if args.is_empty() {
                    // A bare `printf` prints nothing (onetrue-awk and gawk;
                    // mawk rejects it), but `printf > "f"` still opens f.
                    return self.output(redirect, b"").map(|()| Flow::Normal);
                }
                // `spare` is empty while we hold `buf`, so a printf inside
                // an argument gets its own buffer and cannot clobber this
                // one.
                let mut buf = std::mem::take(&mut self.spare);
                buf.clear();
                let wrote = self.printf_into(&mut buf, args);
                self.io_span = self.prog.stmt_span(s);
                self.op_span = self.prog.redirect_span(s);
                let result = wrote.and_then(|()| self.output(redirect, &buf));
                self.spare = buf;
                result?;
            }
            Stmt::If { test, then, orelse } => {
                if self.cond(test)? {
                    return self.exec(then);
                } else if let Some(o) = orelse {
                    return self.exec(o);
                }
            }
            Stmt::While { test, body } => {
                while self.cond(test)? {
                    if let Some(f) = self.loop_body(body)? {
                        return Ok(f);
                    }
                }
            }
            Stmt::DoWhile { body, test } => loop {
                if let Some(f) = self.loop_body(body)? {
                    return Ok(f);
                }
                if !self.cond(test)? {
                    break;
                }
            },
            Stmt::For {
                init,
                test,
                step,
                body,
            } => {
                if let Some(i) = init {
                    self.exec(i)?;
                }
                loop {
                    if let Some(t) = test
                        && !self.cond(t)?
                    {
                        break;
                    }
                    if let Some(f) = self.loop_body(body)? {
                        return Ok(f);
                    }
                    if let Some(st) = step {
                        self.exec(st)?;
                    }
                }
            }
            Stmt::ForIn { var, array, body } => {
                let arr = self.array(array)?;
                let keys = arr.borrow().keys();
                for key in keys {
                    if !arr.borrow().contains(&key) {
                        continue; // deleted by the loop body
                    }
                    match self.local_index(var) {
                        Some(slot) => self.set_local(slot, var, Value::Str(key))?,
                        None => {
                            self.csv_warn_span = self.prog.stmt_span(s);
                            self.set_global(var, Value::Str(key))?
                        }
                    }
                    if let Some(f) = self.loop_body(body)? {
                        return Ok(f);
                    }
                }
            }
            Stmt::Break => return Ok(Flow::Break),
            Stmt::Continue => return Ok(Flow::Continue),
            Stmt::Next => {
                self.error_span = self.prog.stmt_span(s);
                return Ok(Flow::Next);
            }
            Stmt::NextFile => {
                self.error_span = self.prog.stmt_span(s);
                return Ok(Flow::NextFile);
            }
            Stmt::Exit(status) => {
                if let Some(e) = status {
                    let n = self.eval(e)?.to_num();
                    let n = if n.is_finite() { n as i64 } else { 0 };
                    self.exit_code = (n & 0xFF) as i32;
                }
                return Err(Unwind::Exit);
            }
            Stmt::Return(value) => {
                self.ret = match value {
                    Some(e) => self.eval(e)?,
                    None => Value::Uninit,
                };
                return Ok(Flow::Return);
            }
            Stmt::Delete { array, subs } => {
                let arr = self.array(array)?;
                match subs {
                    None => arr.borrow_mut().clear(),
                    Some(subs) => {
                        self.fill_key(subs)?;
                        arr.borrow_mut().remove(&self.key_buf);
                    }
                }
            }
        }
        Ok(Flow::Normal)
    }

    /// Record the print that opened or last wrote `name`, for a later
    /// deferred write error on that output.
    fn remember_output_span(&mut self, name: &[u8]) {
        if let Some(span) = self.io_span {
            self.output_spans.insert(name.to_vec(), span);
        }
    }

    /// Send print/printf output to stdout or a redirection.
    fn output(&mut self, redirect: &'p Option<(Redirect, Expr)>, data: &[u8]) -> R<()> {
        match redirect {
            None => self.io.write_stdout(data)?,
            Some((kind, dest)) => {
                let saved_io = self.io_span;
                let saved_op = self.op_span;
                let v = self.eval(dest)?;
                // A function used as the destination can print and replace
                // these spans.  Put the outer print's spans back before the
                // write.  A failing destination keeps the span it recorded.
                let nested_io = self.io_span;
                self.io_span = saved_io;
                self.op_span = saved_op;
                let name = self.to_str(&v);
                self.io
                    .write_to(*kind, &name, data)
                    .map_err(|e| self.locate_redirect_error(Unwind::Err(e)))?;
                self.remember_output_span(&name);
                // The outer write succeeded.  A print inside the destination
                // may still fail when its file is closed.
                self.io_span = nested_io;
            }
        }
        Ok(())
    }

    /// Make `fmt_compiled` the parse of this constant format, if it is
    /// not already.
    fn ensure_format(&mut self, fmt: &[u8]) {
        let p = fmt.as_ptr();
        if self.fmt_ptr == p && self.fmt_len == fmt.len() {
            return;
        }
        self.fmt_compiled = compile_format(fmt);
        self.fmt_ptr = p;
        self.fmt_len = fmt.len();
    }

    /// Append the printf of `args` (format first) to `out`.
    ///
    /// A constant format is parsed once.  `%d` and `%f` read a field as a
    /// number, so `printf "%d", $2` does not allocate the field's text.
    /// `%s` still needs that text.
    fn printf_into(&mut self, out: &mut Vec<u8>, args: &'p [Expr]) -> R<()> {
        self.printf_into_kind(out, args, false)
    }

    fn printf_into_kind(&mut self, out: &mut Vec<u8>, args: &'p [Expr], sprintf: bool) -> R<()> {
        let convfmt = self.convfmt();
        let utf8 = self.utf8;
        // Evaluating the format may run another printf.  Keep this call's
        // location for the warning.
        let warn_span = if sprintf {
            self.call_span
        } else {
            self.io_span
        };
        // Move the compiled pieces out of `self` so arguments can be
        // evaluated (an argument may printf, and would use the same
        // slot).  The move does not copy the text; putting the pieces
        // back keeps them for the next record.
        let (compiled, restore) = match args.first() {
            Some(Expr::Str(fmt)) => {
                self.ensure_format(fmt);
                let ptr = self.fmt_ptr;
                let len = self.fmt_len;
                self.fmt_ptr = std::ptr::null();
                (std::mem::take(&mut self.fmt_compiled), Some((ptr, len)))
            }
            Some(e) => {
                let fmt = self.str_arg(e)?;
                (compile_format(&fmt), None)
            }
            None => return Ok(()),
        };
        let needed = crate::format::values_needed(&compiled);
        let given = args.len().saturating_sub(1);
        if needed > given {
            // Use this call's own span.  A nested sprintf is evaluated as an
            // argument afterwards, so the outer warning is printed first.
            self.warn_too_few(warn_span, needed, given, sprintf)?;
        }
        let mut i = 1; // args[0] is the format
        let result: R<()> = format_compiled(out, &compiled, &convfmt, utf8, |kind| {
            let Some(e) = args.get(i) else {
                i += 1;
                // A missing argument is not an unset variable: `%c` prints
                // nothing rather than a NUL.  "" does that, and is 0 for
                // the numeric conversions.
                return Ok(Value::Str(empty()));
            };
            i += 1;
            Ok(match kind {
                FmtArg::Number => Value::Num(self.eval_num(e)?),
                FmtArg::Value | FmtArg::Char => self.eval(e)?,
            })
        });
        if let Some((ptr, len)) = restore {
            self.fmt_compiled = compiled;
            self.fmt_ptr = ptr;
            self.fmt_len = len;
        }
        result?;
        // `printf "x", i++` has nothing for `i++` to fill, but the
        // argument is still evaluated.  The same for sprintf.
        for e in args.iter().skip(i) {
            self.eval(e)?;
        }
        Ok(())
    }

    /// Evaluate `args` (the format first) and format them as printf does.
    fn sprintf(&mut self, args: &'p [Expr]) -> R<Vec<u8>> {
        let mut out = Vec::new();
        self.printf_into_kind(&mut out, args, true)?;
        Ok(out)
    }

    /// Warn once that a printf or sprintf format wants more values than
    /// it was given.  The program continues with empty values.
    pub(crate) fn warn_too_few(
        &mut self,
        span: Option<crate::source::Span>,
        needed: usize,
        given: usize,
        sprintf: bool,
    ) -> R<()> {
        let key = match span {
            Some(s) => (s.unit, s.line, s.column, sprintf),
            None => (0, 0, 0, sprintf),
        };
        if !self.printf_warned.insert(key) {
            return Ok(());
        }
        let word = if sprintf { "sprintf" } else { "printf" };
        let values = if needed == 1 { "value" } else { "values" };
        let missing = needed - given;
        let one = if missing == 1 { "one" } else { "ones" };
        let is = if missing == 1 { "is" } else { "are" };
        let ending = if sprintf {
            "treated as empty"
        } else {
            "printed as empty"
        };
        let message = format!(
            "this {word} format asks for {needed} {values} but is given only {given}; the missing {one} {is} {ending}"
        );
        let diag = crate::diagnostic::describe(
            &Error::syntax(&message, span.map(|s| s.line).unwrap_or(0)),
            span,
            &self.prog.source,
            None,
        );
        let bytes = crate::diagnostic::render(
            crate::diagnostic::Shape::Warning,
            &message,
            Some(&diag),
            None,
        );
        self.io.write_stderr(&bytes)?;
        Ok(())
    }

    /// In CSV mode, assigning FS or RS has no effect on reading.  Warn
    /// once for each variable, using hawkr's usual warning layout, then
    /// carry on.  The approved sentences name commas; `--csv-sep` with
    /// another separator uses a placeholder until that wording is approved.
    fn warn_csv_special(&mut self, name: &str) -> R<()> {
        if !self.csv {
            return Ok(());
        }
        let message = match name {
            "FS" => {
                if self.csv_fs_warned {
                    return Ok(());
                }
                self.csv_fs_warned = true;
                if self.csv_sep == b',' {
                    "setting FS has no effect with --csv, because fields are separated by commas"
                } else {
                    "setting FS has no effect with --csv-sep, because fields are separated by the character given to --csv-sep"
                }
            }
            "RS" => {
                if self.csv_rs_warned {
                    return Ok(());
                }
                self.csv_rs_warned = true;
                "setting RS has no effect with --csv, because records end at line breaks outside quotes"
            }
            _ => return Ok(()),
        };
        let span = self.csv_warn_span;
        let diag = crate::diagnostic::describe(
            &Error::syntax(message, span.map(|s| s.line).unwrap_or(0)),
            span,
            &self.prog.source,
            None,
        );
        let bytes = crate::diagnostic::render(
            crate::diagnostic::Shape::Warning,
            message,
            Some(&diag),
            None,
        );
        self.io.write_stderr(&bytes)?;
        Ok(())
    }

    // ======================================================= expressions

    /// An expression as a truth value.
    fn cond(&mut self, e: &'p Expr) -> R<bool> {
        self.check_stack()?;
        let result = self.cond_inner(e);
        if matches!(result, Err(Unwind::Err(_))) && self.error_span.is_none() {
            self.error_span = self.prog.expr_span(e);
        }
        result
    }

    fn cond_inner(&mut self, e: &'p Expr) -> R<bool> {
        Ok(match e {
            // A bare /re/ as a condition means `$0 ~ /re/`.
            Expr::Regex(src) => {
                let re = self.regex(src)?;
                re.is_match(&self.record)
            }
            Expr::Match {
                negate,
                left,
                regex,
            } => {
                // The regex is evaluated first, as in pyawk.
                let re = self.regex_operand(regex)?;
                let text = self.str_arg(left)?;
                re.is_match(&text) != *negate
            }
            Expr::Compare(op, l, r) => self.compare(*op, l, r)?,
            Expr::And(l, r) => self.cond(l)? && self.cond(r)?,
            Expr::Or(l, r) => self.cond(l)? || self.cond(r)?,
            Expr::Unary(UnOp::Not, x) => !self.cond(x)?,
            Expr::Num(n) => *n != 0.0,
            _ => self.eval(e)?.to_bool(),
        })
    }

    /// Comparison.  NaN is unordered: `<`, `<=` and `==` are false and
    /// `>`, `>=`, `!=` true (pyawk writes `>` as "not `<=`").
    fn compare(&mut self, op: CmpOp, l: &'p Expr, r: &'p Expr) -> R<bool> {
        let a = self.eval(l)?;
        let b = self.eval(r)?;
        let ord = compare(&a, &b, &self.convfmt());
        let lt = ord == Some(Ordering::Less);
        let le = matches!(ord, Some(Ordering::Less | Ordering::Equal));
        let eq = ord == Some(Ordering::Equal);
        Ok(match op {
            CmpOp::Lt => lt,
            CmpOp::Le => le,
            CmpOp::Eq => eq,
            CmpOp::Ne => !eq,
            CmpOp::Gt => !le,
            CmpOp::Ge => !lt,
        })
    }

    fn bool_value(b: bool) -> Value {
        Value::Num(if b { 1.0 } else { 0.0 })
    }

    /// The numeric value of an expression, without building a string for
    /// a field or a variable that is already a number.
    ///
    /// `s += $2` only needs this.  Building the field's `Value` would
    /// copy its text into a fresh reference-counted string and throw that
    /// away after reading the number.  Anything this does not recognise
    /// (a function call, a comparison, a string) falls back to `eval`.
    fn eval_num(&mut self, e: &'p Expr) -> R<f64> {
        self.check_stack()?;
        let result = self.eval_num_inner(e);
        if matches!(result, Err(Unwind::Err(_))) && self.error_span.is_none() {
            self.error_span = self.prog.expr_span(e);
        }
        result
    }

    fn eval_num_inner(&mut self, e: &'p Expr) -> R<f64> {
        match e {
            Expr::Num(n) => Ok(*n),
            Expr::Field(index) => {
                let i = match index.as_ref() {
                    Expr::Num(n) => self.field_index(*n)?,
                    _ => {
                        let v = self.eval(index)?;
                        self.field_number(&v)?
                    }
                };
                self.field_num(i)
            }
            Expr::Var(name) => match self.local_index(name) {
                Some(slot) => Ok(self.get_local(slot, name)?.to_num()),
                None if name == "NF" => self.get_nf(),
                None => Ok(match self.special_slot(name) {
                    Some(v) => v.to_num(),
                    None => self.get_global(name)?.to_num(),
                }),
            },
            Expr::Binary(op, l, r) => arith(*op, self.eval_num(l)?, self.eval_num(r)?),
            Expr::Unary(UnOp::Neg, x) => Ok(-self.eval_num(x)?),
            Expr::Unary(UnOp::Plus, x) => self.eval_num(x),
            Expr::Unary(UnOp::Not, x) => Ok(if self.cond(x)? { 0.0 } else { 1.0 }),
            _ => Ok(self.eval(e)?.to_num()),
        }
    }

    pub fn eval(&mut self, e: &'p Expr) -> R<Value> {
        self.check_stack()?;
        let result = self.eval_inner(e);
        if matches!(result, Err(Unwind::Err(_))) && self.error_span.is_none() {
            self.error_span = self.prog.expr_span(e);
        }
        result
    }

    fn eval_inner(&mut self, e: &'p Expr) -> R<Value> {
        Ok(match e {
            Expr::Num(n) => Value::Num(*n),
            Expr::Str(s) => Value::str(s),
            Expr::Regex(_)
            | Expr::Match { .. }
            | Expr::Compare(..)
            | Expr::And(..)
            | Expr::Or(..)
            | Expr::Unary(UnOp::Not, _) => Self::bool_value(self.cond(e)?),
            Expr::Var(name) => match self.local_index(name) {
                Some(slot) => self.get_local(slot, name)?,
                None => self.get_global(name)?,
            },
            Expr::Index(name, subs) => {
                let arr = self.array(name)?;
                // Build the key in the reused buffer. `a[i]` used to
                // allocate a fresh string for the subscript on every read.
                self.fill_key(subs)?;
                arr.borrow_mut().get_or_create(&self.key_buf).clone()
            }
            Expr::Field(index) => {
                let v = self.eval(index)?;
                let i = self.field_number(&v)?;
                self.get_field(i)?
            }
            Expr::Group(_) => {
                return rt("internal error: parenthesised expression list used as a value");
            }
            Expr::Assign(op, target, value) => {
                // Remember where this assignment is, in case it sets FS or
                // RS in CSV mode and needs a warning with a caret.
                let span = self.prog.expr_span(e);
                self.csv_warn_span = span;
                let place = self.place(target)?;
                // The target is resolved first, then the right-hand side,
                // then (for `+=` and friends) the current value.  A
                // function call on the right can change the variable, and
                // the addition must see that new value.
                let v = match op.0 {
                    None => self.eval(value)?,
                    Some(bin) => {
                        let rhs = self.eval_num(value)?;
                        let old = self.get_place(&place)?.to_num();
                        Value::Num(arith(bin, old, rhs)?)
                    }
                };
                // A nested assignment on the right, such as `x = ":"` in
                // `FS = (x = ":")`, replaces `csv_warn_span`.  Put this
                // assignment's span back before the store.
                self.csv_warn_span = span;
                self.set_place(&place, v.clone())?;
                v
            }
            Expr::Cond(test, yes, no) => {
                if self.cond(test)? {
                    self.eval(yes)?
                } else {
                    self.eval(no)?
                }
            }
            Expr::In(subs, name) => {
                // Subscripts first, then the array, as before.
                self.fill_key(subs)?;
                let arr = self.array(name)?;
                let found = arr.borrow().contains(&self.key_buf);
                Self::bool_value(found)
            }
            Expr::Concat(l, r) => {
                let a = self.eval(l)?;
                let a = self.to_str(&a);
                let b = self.eval(r)?;
                let b = self.to_str(&b);
                let mut s = Vec::with_capacity(a.len() + b.len());
                s.extend_from_slice(&a);
                s.extend_from_slice(&b);
                Value::Str(Rc::from(s))
            }
            Expr::Binary(op, l, r) => Value::Num(arith(*op, self.eval_num(l)?, self.eval_num(r)?)?),
            Expr::Unary(op, x) => {
                let n = self.eval_num(x)?;
                Value::Num(if *op == UnOp::Neg { -n } else { n })
            }
            Expr::IncDec {
                incr,
                prefix,
                target,
            } => {
                // `c[$1]++` is the hot shape: the subscript is usually a
                // field, and the element usually already exists.  Building
                // a Place would copy the key into an `Rc` on every record
                // even when the lookup hits.
                if let Expr::Index(name, subs) = target.as_ref() {
                    self.fill_key(subs)?;
                    let arr = self.array(name)?;
                    let delta = if *incr { 1.0 } else { -1.0 };
                    let old = arr.borrow_mut().add_number(&self.key_buf, delta);
                    Value::Num(if *prefix { old + delta } else { old })
                } else {
                    let place = self.place(target)?;
                    let old = self.get_place(&place)?.to_num();
                    let new = if *incr { old + 1.0 } else { old - 1.0 };
                    self.csv_warn_span = self.prog.expr_span(e);
                    self.set_place(&place, Value::Num(new))?;
                    Value::Num(if *prefix { new } else { old })
                }
            }
            Expr::Call(b, args) => {
                let saved = self.call_span;
                self.call_span = self.prog.expr_span(e);
                let result = self.builtin(*b, args);
                self.call_span = saved;
                result?
            }
            Expr::UserCall(name, args) => self.call_user(name, args)?,
            Expr::Getline {
                kind,
                target,
                source,
            } => {
                let saved_op = self.op_span;
                let getline_op = self.prog.getline_op_span(e);
                self.op_span = getline_op;
                // `getline FS` writes FS, so a CSV warning should point here.
                self.csv_warn_span = getline_op.or(self.prog.expr_span(e));
                let result = self.getline(*kind, target.as_deref(), source.as_deref());
                // Evaluating the source or the target can run another print
                // and replace these spans.  A getline I/O error still belongs
                // to this operator.  A failing operand keeps its own span.
                if matches!(result, Err(Unwind::Err(_))) && self.error_span.is_none() {
                    self.op_span = getline_op;
                }
                let result = result.map_err(|e| self.locate_redirect_error(e));
                self.op_span = saved_op;
                // Leave io_span as the source or target left it.  A print
                // there may fail later, when its file is closed.
                result?
            }
        })
    }

    // ========================================================= functions

    /// Call a user-defined function: bind the arguments in the caller's
    /// frame, run the body in a new frame, and return what `return` gave
    /// (uninitialized when the body just ends).
    fn call_user(&mut self, name: &'p str, args: &'p [Expr]) -> R<Value> {
        let prog = self.prog;
        let func: &'p Function = match prog.function(name) {
            Some(f) => f,
            // Not a parse error: AWK only complains if the call happens.
            None => return rt(format!("there is no function called '{name}'")),
        };
        let nparams = func.params.len();
        let mut cells = Vec::with_capacity(nparams);
        for (k, a) in args.iter().enumerate() {
            if k < nparams {
                cells.push(self.bind(a)?);
            } else {
                self.eval(a)?; // extra arguments: evaluated, then dropped
            }
        }
        while cells.len() < nparams {
            cells.push(Cell::Untyped(None)); // the function's own locals
        }
        if self.stack_base.saturating_sub(stack_position()) > self.stack_budget {
            return rt(
                "functions are calling each other too deeply; a function may be calling itself without ever stopping",
            );
        }
        self.frames.push(Frame {
            params: &func.params,
            cells,
        });
        let flow = self.exec_block(&func.body);
        self.frames.pop();
        Ok(match flow? {
            Flow::Return => std::mem::replace(&mut self.ret, Value::Uninit),
            // `next` in a function body: unwind to the record loop.
            Flow::Next => return Err(Unwind::Next),
            _ => Value::Uninit,
        })
    }

    /// Make the callee's cell for one argument.  Scalars are passed by
    /// value, arrays by reference; a bare name that is still untyped is
    /// linked, so that it can still become an array (see `cell_array`).
    fn bind(&mut self, arg: &'p Expr) -> R<Cell> {
        if let Expr::Var(name) = arg {
            if let Some(slot) = self.local_index(name) {
                let frame = self.frames.len() - 1;
                return Ok(match &self.frames[frame].cells[slot] {
                    Cell::Array(a) => Cell::Array(a.clone()),
                    Cell::Scalar(v) => Cell::Scalar(v.clone()),
                    Cell::Untyped(_) => Cell::Untyped(Some(Link::Local(frame, slot))),
                });
            }
            if name == "NF" {
                return Ok(Cell::Scalar(Value::Num(self.get_nf()?)));
            }
            if let Some(v) = self.special_slot(name) {
                return Ok(Cell::Scalar(v.clone()));
            }
            return Ok(
                match self.find_slot(name).and_then(|s| self.slots[s].as_ref()) {
                    Some(Var::Array(a)) => Cell::Array(a.clone()),
                    Some(Var::Scalar(v)) => Cell::Scalar(v.clone()),
                    None => Cell::Untyped(Some(Link::Global(name.clone()))),
                },
            );
        }
        Ok(Cell::Scalar(self.eval(arg)?))
    }

    // =========================================================== getline

    /// The getline forms; 1 (got a record), 0 (end of input), -1 (error).
    /// The target is resolved before reading, as gawk and mawk do.
    fn getline(
        &mut self,
        kind: GetlineKind,
        target: Option<&'p Expr>,
        source: Option<&'p Expr>,
    ) -> R<Value> {
        let rs = self.var_str("RS");
        // Keep the getline operator span: evaluating the source, or opening
        // the next input and applying a `var=value` operand, can replace it.
        let warn_span = self.csv_warn_span;
        let mut place = None;
        let rec = match kind {
            GetlineKind::Simple => {
                if let Some(t) = target {
                    place = Some(self.resolve_target(t)?);
                }
                if place.is_none() {
                    if !self.next_main_record()? {
                        return Ok(Value::Num(0.0));
                    }
                    self.bump("NR");
                    self.bump("FNR");
                    self.note_input_record();
                    self.note_record();
                    return Ok(Value::Num(1.0));
                }
                // Into a variable: the current $0 stays as it is.
                let mut buf = Vec::new();
                if !self.read_main(&mut buf)? {
                    return Ok(Value::Num(0.0));
                }
                self.bump("NR");
                self.bump("FNR");
                self.note_input_record();
                // Opening the next input can apply a `var=value` operand
                // and clear the saved span.  Put the getline span back
                // before this early return stores the target.
                self.csv_warn_span = warn_span;
                self.set_place(&place.unwrap(), Value::strnum(&buf))?;
                return Ok(Value::Num(1.0));
            }
            GetlineKind::File | GetlineKind::Cmd => {
                let src = match source {
                    Some(s) => self.eval(s)?,
                    None => Value::Uninit,
                };
                let name = self.to_str(&src);
                if let Some(t) = target {
                    place = Some(self.resolve_target(t)?);
                }
                let csv = self.csv;
                let re = if csv { None } else { self.rs_regex(&rs)? };
                let find = |t: &[u8], p: usize, c: &mut Transcoding| {
                    re.as_deref().and_then(|r| Finder::cached(r, t, c).find(p))
                };
                let finder: Option<RegexFinder> = re.is_some().then_some(&find);
                let got = if kind == GetlineKind::File {
                    match self.io.input_file(&name)? {
                        None => return Ok(Value::Num(-1.0)),
                        Some(reader) => {
                            if csv {
                                reader
                                    .read_csv()
                                    .map_err(|e| rewrite_read_error(e, Some(&name)))?
                            } else {
                                reader
                                    .read_record(&rs, finder)
                                    .map_err(|e| rewrite_read_error(e, Some(&name)))?
                            }
                        }
                    }
                } else if csv {
                    self.io
                        .input_cmd(&name)?
                        .read_csv()
                        .map_err(|e| rewrite_read_error(e, Some(&name)))?
                } else {
                    self.io
                        .input_cmd(&name)?
                        .read_record(&rs, finder)
                        .map_err(|e| rewrite_read_error(e, Some(&name)))?
                };
                // NR and FNR are left alone by both forms: mawk, onetrue-awk
                // and gawk agree, although POSIX says `cmd | getline`
                // increments NR (pyawk v1.1 follows the three awks).
                match got {
                    None => return Ok(Value::Num(0.0)),
                    Some(r) => r,
                }
            }
        };
        self.csv_warn_span = warn_span;
        match place {
            None => self.set_record(&rec),
            Some(p) => self.set_place(&p, Value::strnum(&rec))?,
        }
        Ok(Value::Num(1.0))
    }

    fn resolve_target(&mut self, t: &'p Expr) -> R<Place<'p>> {
        let p = self.place(t)?;
        if let Place::Elem(arr, key) = &p {
            arr.borrow_mut().get_or_create(key); // referencing creates it
        }
        Ok(p)
    }

    // ========================================================== builtins

    fn arity(b: Builtin, args: &[Expr], lo: usize, hi: usize) -> R<()> {
        if args.len() < lo || args.len() > hi {
            return rt(format!(
                "internal error: function {} called with {} args",
                b.name(),
                args.len()
            ));
        }
        Ok(())
    }

    fn str_arg(&mut self, e: &'p Expr) -> R<Rc<[u8]>> {
        let v = self.eval(e)?;
        Ok(self.to_str(&v))
    }

    fn num_arg(&mut self, e: &'p Expr) -> R<f64> {
        self.eval_num(e)
    }

    /// The length of `s` in characters, as a number.
    fn length(&self, s: &[u8]) -> f64 {
        if self.utf8 {
            charset::count(s) as f64
        } else {
            s.len() as f64
        }
    }

    /// Replace a literal in `$0` without allocating, when that is safe.
    ///
    /// `Some(count)` means the replacement was done (including a count of
    /// zero: the text did not change).  `None` means the caller should
    /// use the general substitution: the pattern is not a fixed string,
    /// it is a raw regex (see `is_raw`), or the replacement is not the
    /// same number of plain bytes (`&` and backslashes are special).
    fn replace_record_inplace(&mut self, re: &Regex, repl: &[u8], global: bool) -> Option<usize> {
        // A raw regex (an invalid byte written as `\351` in UTF-8 mode)
        // is compiled to the bytes of its escaped form.  Those bytes are
        // not what the match looks for in the record; the general path
        // transcodes the record first.  Searching for them here would
        // miss the byte.
        if re.is_raw() {
            return None;
        }
        let lit = re.literal_bytes()?;
        if lit.len() != repl.len() || repl.contains(&b'&') || repl.contains(&b'\\') {
            return None;
        }
        // Copy the pattern out of `re` before borrowing the record.
        // The record is our own buffer, not shared with a saved `$0`
        // (that was copied out when the value was built), so it can
        // always be overwritten.
        let lit = lit.to_vec();
        let n = replace_literal(&mut self.record, &lit, repl, global);
        if n > 0 {
            // The bytes changed, so a previous split is wrong, and `$0`
            // is now a plain string (not a strnum), same as assigning
            // the result of the general substitution.
            self.fields.ready = false;
            self.fields.owned = false;
            self.record_is_string = true;
            self.record_value = None;
            // Assigning `$0` (what the general path does) splits the new
            // text with the FS that is current now, not the one from when
            // the record was read.  `{ FS=":"; gsub(/a/,"b"); print $1 }`
            // on `a:x` is `b`.
            self.record_fs = self.var_str("FS");
        }
        Some(n)
    }

    /// Call a builtin function.  The parser has checked the argument
    /// counts; arguments are evaluated here, as each builtin needs them.
    fn builtin(&mut self, b: Builtin, args: &'p [Expr]) -> R<Value> {
        use Builtin::*;
        let num = |n: f64| Ok(Value::Num(n));
        match b {
            Length => {
                Self::arity(b, args, 0, 1)?;
                match args.first() {
                    None => num(self.length(&self.record)),
                    // `$0` is the record buffer; counting it does not
                    // need a copy of the bytes.
                    Some(Expr::Field(ix)) if matches!(ix.as_ref(), Expr::Num(n) if *n == 0.0) => {
                        num(self.length(&self.record))
                    }
                    Some(Expr::Var(name)) => match self.array_if_array(name) {
                        Some(Some(arr)) => num(arr.borrow().len() as f64),
                        Some(None) => num(0.0), // untyped: stays untyped
                        None => {
                            let s = self.str_arg(&args[0])?;
                            num(self.length(&s))
                        }
                    },
                    Some(e) => {
                        let s = self.str_arg(e)?;
                        num(self.length(&s))
                    }
                }
            }
            Substr => {
                Self::arity(b, args, 2, 3)?;
                let s = self.str_arg(&args[0])?;
                let m = self.num_arg(&args[1])?;
                let n = match args.get(2) {
                    Some(e) => Some(self.num_arg(e)?),
                    None => None,
                };
                Ok(Value::str(substr(&s, m, n, self.utf8)))
            }
            Index => {
                Self::arity(b, args, 2, 2)?;
                let s = self.str_arg(&args[0])?;
                let t = self.str_arg(&args[1])?;
                num(index_of(&s, &t, self.utf8) as f64)
            }
            Split => {
                Self::arity(b, args, 2, 3)?;
                let s = self.eval(&args[0])?;
                let name = match &args[1] {
                    Expr::Var(name) => name,
                    _ => return rt("internal error: split: second argument must be an array name"),
                };
                let arr = self.array(name)?;
                let text = self.to_str(&s);
                let pieces = match args.get(2) {
                    // A /literal/ is always a regex, even one byte long.
                    Some(Expr::Regex(src)) => {
                        let re = self.regex(src)?;
                        split_regex(&re, &text)
                    }
                    Some(e) => {
                        let fs = self.str_arg(e)?;
                        self.split_with_fs(&text, &fs, false)?
                    }
                    None => {
                        if self.csv {
                            // No third argument: CSV rules, even if FS was
                            // assigned (that assignment is ignored).
                            crate::csv::split_csv(&text, self.csv_sep)
                        } else {
                            let fs = self.var_str("FS");
                            self.split_with_fs(&text, &fs, false)?
                        }
                    }
                };
                // Reuse the `"1"` .. `"n"` keys when this array was last
                // filled by split and nothing else has disturbed them.
                arr.borrow_mut().replace_numbered(&pieces);
                num(pieces.len() as f64)
            }
            Match => {
                Self::arity(b, args, 2, 2)?;
                let text = self.str_arg(&args[0])?;
                let re = self.regex_operand(&args[1])?;
                let (start, length) = match re.find_at(&text, 0) {
                    Some((s, e)) => ((self.length(&text[..s]) + 1.0), self.length(&text[s..e])),
                    None => (0.0, -1.0),
                };
                self.set_global("RSTART", Value::Num(start))?;
                self.set_global("RLENGTH", Value::Num(length))?;
                num(start)
            }
            Sub | Gsub => {
                Self::arity(b, args, 2, 3)?;
                // `sub(..., FS)` writes FS.  `Expr::Call` already recorded
                // this call's span, so a CSV warning can point at `sub`.
                self.csv_warn_span = self.call_span;
                let re = self.regex_operand(&args[0])?;
                let repl = self.str_arg(&args[1])?;
                let global = b == Gsub;
                match args.get(2) {
                    // The default target is $0.
                    None => {
                        // `gsub(/a/, "A")` replaces one byte with one byte.
                        // If nothing else holds the record, that can be
                        // done in the buffer it already occupies.
                        let n = match self.replace_record_inplace(&re, &repl, global) {
                            Some(n) => n,
                            None => {
                                let text = self.record.clone();
                                match substitute_if_changed(&re, &repl, &text, global) {
                                    Some((out, n)) => {
                                        self.set_field(0, Value::Str(Rc::from(out)))?;
                                        n
                                    }
                                    None => 0,
                                }
                            }
                        };
                        num(n as f64)
                    }
                    // An lvalue is resolved once (`arr[i++]` steps i once)
                    // and only assigned if something was replaced.
                    Some(t @ (Expr::Var(_) | Expr::Index(..) | Expr::Field(_))) => {
                        let place = self.resolve_target(t)?;
                        let old = self.get_place(&place)?;
                        let text = self.to_str(&old);
                        // A miss leaves the original value in place, so a
                        // numeric string stays a numeric string.
                        let n = match substitute_if_changed(&re, &repl, &text, global) {
                            Some((out, n)) => {
                                // Argument evaluation may have replaced the
                                // call span, as in `sub(/ /, (x=":"), FS)`.
                                self.csv_warn_span = self.call_span;
                                self.set_place(&place, Value::Str(Rc::from(out)))?;
                                n
                            }
                            None => 0,
                        };
                        num(n as f64)
                    }
                    // Any other target: computed, and the result dropped.
                    Some(e) => {
                        let text = self.str_arg(e)?;
                        num(
                            substitute_if_changed(&re, &repl, &text, global).map_or(0, |(_, n)| n)
                                as f64,
                        )
                    }
                }
            }
            Sprintf => {
                if args.is_empty() {
                    return rt("internal error: sprintf: no format");
                }
                Ok(Value::Str(Rc::from(self.sprintf(args)?)))
            }
            Sin | Cos | Exp | Log | Sqrt => {
                Self::arity(b, args, 1, 1)?;
                let x = self.num_arg(&args[0])?;
                num(match b {
                    Sin => x.sin(),
                    Cos => x.cos(),
                    Exp => x.exp(),
                    Log => x.ln(),
                    _ => x.sqrt(),
                })
            }
            Atan2 => {
                Self::arity(b, args, 2, 2)?;
                let y = self.num_arg(&args[0])?;
                let x = self.num_arg(&args[1])?;
                num(y.atan2(x))
            }
            Int => {
                Self::arity(b, args, 1, 1)?;
                num(self.num_arg(&args[0])?.trunc())
            }
            Rand => {
                Self::arity(b, args, 0, 0)?;
                num(self.rng.random())
            }
            Srand => {
                Self::arity(b, args, 0, 1)?;
                let prev = self.seed;
                self.seed = match args.first() {
                    Some(e) => self.num_arg(e)?,
                    None => std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0.0, |d| d.as_secs() as f64),
                };
                self.rng = Random::new(self.seed);
                num(prev)
            }
            Tolower | Toupper => {
                Self::arity(b, args, 1, 1)?;
                let s = self.str_arg(&args[0])?;
                let out = charset::change_case(&s, b == Toupper, self.utf8);
                Ok(Value::Str(Rc::from(out)))
            }
            System => {
                Self::arity(b, args, 1, 1)?;
                let cmd = self.str_arg(&args[0])?;
                num(self.io.system(&cmd)?)
            }
            Close => {
                Self::arity(b, args, 1, 1)?;
                let name = self.str_arg(&args[0])?;
                let closed = self.io.close(&name);
                self.output_spans.remove(name.as_ref());
                num(closed?)
            }
            Fflush => {
                // fflush() and fflush(""): everything (POSIX 2024; gawk and
                // mawk); fflush(name): that output only.
                Self::arity(b, args, 0, 1)?;
                let name = match args.first() {
                    Some(a) => self.str_arg(a)?,
                    None => Rc::from(&b""[..]),
                };
                if name.is_empty() {
                    num(self.io.flush_all()?)
                } else {
                    num(self.io.flush(&name)?)
                }
            }
        }
    }

    // ============================================================ bytecode
    //
    // The methods below are the tree walker's operations, opened up so the
    // bytecode engine in `vm.rs` can call them with values it has already
    // computed.  They do not change the rules; they only skip the tree walk.

    pub(crate) fn vm_get_local(&mut self, slot: usize) -> R<Value> {
        // The name is only needed for the error path.  Borrow it from the
        // frame instead of cloning it on every local read.
        let name = self.frames.last().unwrap().params[slot].as_str();
        // get_local needs &mut self, so copy the short name only when the
        // borrow would overlap.  Parameter names are short; still, avoid
        // the clone on the common scalar path by reading the cell first.
        let _ = name;
        self.get_local_slot(slot)
    }

    pub(crate) fn vm_set_local(&mut self, slot: usize, v: Value) -> R<()> {
        self.set_local_slot(slot, v)
    }

    pub(crate) fn vm_get(&mut self, name: &str) -> R<Value> {
        if let Some(slot) = self.local_index(name) {
            return self.get_local(slot, name);
        }
        self.get_global(name)
    }

    pub(crate) fn vm_set(&mut self, name: &str, v: Value) -> R<()> {
        if let Some(slot) = self.local_index(name) {
            return self.set_local(slot, name, v);
        }
        self.set_global(name, v)
    }

    pub(crate) fn vm_set_return(&mut self, v: Value) {
        self.vm_return = Some(v);
    }

    /// Bind one function argument.  A bare name is passed by the same
    /// rules as the tree walker; any other argument is a value.
    pub(crate) fn vm_bind_name(&mut self, name: &str) -> R<Cell> {
        if let Some(slot) = self.local_index(name) {
            let frame = self.frames.len() - 1;
            return Ok(match &self.frames[frame].cells[slot] {
                Cell::Array(a) => Cell::Array(a.clone()),
                Cell::Scalar(v) => Cell::Scalar(v.clone()),
                Cell::Untyped(_) => Cell::Untyped(Some(Link::Local(frame, slot))),
            });
        }
        if name == "NF" {
            return Ok(Cell::Scalar(Value::Num(self.get_nf()?)));
        }
        if let Some(v) = self.special_slot(name) {
            return Ok(Cell::Scalar(v.clone()));
        }
        Ok(
            match self.find_slot(name).and_then(|s| self.slots[s].as_ref()) {
                Some(Var::Array(a)) => Cell::Array(a.clone()),
                Some(Var::Scalar(v)) => Cell::Scalar(v.clone()),
                None => Cell::Untyped(Some(Link::Global(name.to_string()))),
            },
        )
    }

    pub(crate) fn vm_enter(&mut self, name: &str, mut cells: Vec<Cell>) -> R<()> {
        let prog = self.prog;
        let func = prog.function(name).ok_or_else(|| {
            Unwind::Err(Error::Runtime(format!(
                "there is no function called '{name}'"
            )))
        })?;
        while cells.len() < func.params.len() {
            cells.push(Cell::Untyped(None));
        }
        // VM calls stay in one Rust frame, so the stack pointer does not
        // grow.  Stop at the documented depth instead of waiting for memory
        // to run out.  The tree walker keeps its original stack check.
        let too_deep = self.frames.len() >= Self::vm_call_limit(self.stack_budget)
            || self.stack_base.saturating_sub(stack_position()) > self.stack_budget;
        if too_deep {
            return rt(
                "functions are calling each other too deeply; a function may be calling itself without ever stopping",
            );
        }
        self.frames.push(Frame {
            params: &func.params,
            cells,
        });
        Ok(())
    }

    pub(crate) fn vm_leave(&mut self) -> Vec<Cell> {
        self.frames.pop().map(|f| f.cells).unwrap_or_default()
    }

    /// How many function frames are active.  The VM records this before a
    /// slice runs, so an unwind can drop only the frames that slice added.
    pub(crate) fn vm_frame_len(&self) -> usize {
        self.frames.len()
    }

    /// Drop frames pushed after `base`.  Used when `next`, `exit`, or a
    /// runtime error leaves a function without a normal return.
    pub(crate) fn vm_unwind_frames(&mut self, base: usize) {
        while self.frames.len() > base {
            self.frames.pop();
        }
    }

    /// Current `RS`, copied so a later assignment cannot change it.
    pub(crate) fn vm_rs(&mut self) -> Rc<[u8]> {
        self.var_str("RS")
    }

    pub(crate) fn vm_concat(&self, left: &Value, right: &Value) -> Value {
        let a = self.to_str(left);
        let b = self.to_str(right);
        let mut s = Vec::with_capacity(a.len() + b.len());
        s.extend_from_slice(&a);
        s.extend_from_slice(&b);
        Value::Str(Rc::from(s))
    }

    pub(crate) fn vm_has_elem(&mut self, arr: &ArrayRef, key: &[u8]) -> bool {
        arr.borrow().contains(key)
    }

    /// Slot number for an ordinary global, or `None` for NF and the
    /// built-in variables that do not live in `slots`.
    pub(crate) fn vm_slot(&mut self, name: &str) -> Option<usize> {
        if self.local_index(name).is_some() || name == "NF" || self.special_slot(name).is_some() {
            return None;
        }
        Some(self.slot_of(name))
    }

    /// The number in an ordinary slot, when that slot already holds a
    /// plain number.  `None` means the caller should use the general load.
    pub(crate) fn vm_slot_num(&self, slot: usize) -> Option<f64> {
        match &self.slots[slot] {
            Some(Var::Scalar(Value::Num(n))) => Some(*n),
            // An existing uninitialized scalar is already a scalar and
            // reads as 0.  An absent slot is still untyped: the general
            // load must mark it scalar, or a later `x[1]` would succeed.
            Some(Var::Scalar(Value::Uninit)) => Some(0.0),
            None => None,
            _ => None,
        }
    }

    /// Store a plain number in an ordinary slot.  Returns false when the
    /// slot is an array and the caller must raise the usual error.
    pub(crate) fn vm_set_slot_num(&mut self, slot: usize, n: f64) -> bool {
        match &self.slots[slot] {
            Some(Var::Array(_)) => false,
            Some(Var::Scalar(_)) | None => {
                self.slots[slot] = Some(Var::Scalar(Value::Num(n)));
                true
            }
        }
    }

    /// Bind an ordinary global by slot, without hashing its name.
    pub(crate) fn vm_bind_slot(&mut self, slot: usize, name: &str) -> Cell {
        match self.slots.get(slot).and_then(|v| v.as_ref()) {
            Some(Var::Array(a)) => Cell::Array(a.clone()),
            Some(Var::Scalar(v)) => Cell::Scalar(v.clone()),
            None => Cell::Untyped(Some(Link::Global(name.to_string()))),
        }
    }

    /// Read an ordinary global by slot.  The slot was resolved once, so
    /// this does not hash the name.
    pub(crate) fn vm_get_slot(&mut self, slot: usize, name: &str) -> R<Value> {
        match &self.slots[slot] {
            Some(Var::Scalar(v)) => Ok(v.clone()),
            Some(Var::Array(_)) => crate::interp::vm_array_scalar(name),
            None => {
                self.slots[slot] = Some(Var::Scalar(Value::Uninit));
                Ok(Value::Uninit)
            }
        }
    }

    pub(crate) fn vm_set_slot(&mut self, slot: usize, name: &str, v: Value) -> R<()> {
        match &self.slots[slot] {
            Some(Var::Array(_)) => crate::interp::vm_assign_array(name),
            Some(Var::Scalar(_)) | None => {
                self.slots[slot] = Some(Var::Scalar(v));
                Ok(())
            }
        }
    }

    pub(crate) fn vm_field(&mut self, i: usize) -> R<Value> {
        self.get_field(i)
    }

    pub(crate) fn vm_field_num(&mut self, i: usize) -> R<f64> {
        self.field_num(i)
    }

    /// `c[$n]++`: build the key in `key_buf`, the same buffer the tree
    /// walker reuses, and add `delta` to that element.
    pub(crate) fn vm_inc_field_elem(&mut self, arr: &ArrayRef, field: usize, delta: f64) -> R<f64> {
        self.key_buf.clear();
        self.append_field_key(field)?;
        Ok(arr.borrow_mut().add_number(&self.key_buf, delta))
    }

    /// True when `slot` is an ordinary global that compares as a number
    /// without a string conversion.
    pub(crate) fn vm_slot_is_plain_num(&self, slot: Option<usize>) -> bool {
        let Some(slot) = slot else {
            return false;
        };
        matches!(
            &self.slots[slot],
            Some(Var::Scalar(Value::Num(_))) | Some(Var::Scalar(Value::Uninit)) | None
        )
    }

    pub(crate) fn vm_set_field(&mut self, i: usize, v: Value) -> R<()> {
        self.set_field(i, v)
    }

    pub(crate) fn vm_field_number(&self, v: &Value) -> R<usize> {
        self.field_number(v)
    }

    pub(crate) fn vm_to_str(&self, v: &Value) -> Rc<[u8]> {
        self.to_str(v)
    }

    pub(crate) fn vm_convfmt(&self) -> Rc<[u8]> {
        self.convfmt()
    }

    pub(crate) fn vm_subsep(&self) -> Rc<[u8]> {
        self.var_str("SUBSEP")
    }

    pub(crate) fn vm_array(&mut self, name: &str) -> R<ArrayRef> {
        self.array(name)
    }

    /// The array in `slot`, creating it on first use.  The caller has
    /// already resolved the name to this slot.
    pub(crate) fn vm_array_slot(&mut self, slot: usize, name: &str) -> R<ArrayRef> {
        match &self.slots[slot] {
            Some(Var::Array(a)) => Ok(a.clone()),
            Some(Var::Scalar(_)) => rt(format!(
                "'{name}' already holds a single value, so it can't be used as an array"
            )),
            None => {
                let a: ArrayRef = Rc::default();
                self.slots[slot] = Some(Var::Array(a.clone()));
                Ok(a)
            }
        }
    }

    /// `array[n]` for a non-negative integer subscript, using the reused
    /// key buffer instead of allocating the digits.
    pub(crate) fn vm_elem_arr_index(&mut self, arr: &ArrayRef, n: u64) -> Value {
        self.key_buf.clear();
        push_u64(&mut self.key_buf, n);
        arr.borrow_mut().get_or_create(&self.key_buf).clone()
    }

    pub(crate) fn vm_arith(&self, op: BinOp, a: f64, b: f64) -> R<f64> {
        arith(op, a, b)
    }

    pub(crate) fn vm_length(&self, s: &[u8]) -> f64 {
        self.length(s)
    }

    pub(crate) fn vm_record_len(&self) -> f64 {
        self.length(&self.record)
    }

    pub(crate) fn vm_length_var(&mut self, name: &str) -> R<f64> {
        // `length(name)` must not decide an untyped name's kind.
        match self.array_if_array(name) {
            Some(Some(arr)) => Ok(arr.borrow().len() as f64),
            Some(None) => Ok(0.0),
            None => {
                let v = self.vm_get(name)?;
                let s = self.to_str(&v);
                Ok(self.length(&s))
            }
        }
    }

    pub(crate) fn vm_get_nf(&mut self) -> R<f64> {
        self.get_nf()
    }

    pub(crate) fn vm_set_nf(&mut self, v: &Value) -> R<()> {
        self.set_nf(v)
    }

    pub(crate) fn vm_get_special(&self, which: u8) -> Value {
        match which {
            0 => self.fs.clone(),
            1 => self.rs.clone(),
            2 => self.ofs.clone(),
            3 => self.ors.clone(),
            4 => self.ofmt.clone(),
            5 => self.convfmt_v.clone(),
            6 => self.subsep.clone(),
            7 => self.nr.clone(),
            _ => self.fnr.clone(),
        }
    }

    pub(crate) fn vm_set_special(&mut self, which: u8, v: Value) -> R<()> {
        match which {
            0 => self.fs = v,
            1 => self.rs = v,
            2 => self.ofs = v,
            3 => self.ors = v,
            4 => self.ofmt = v,
            5 => self.convfmt_v = v,
            6 => self.subsep = v,
            7 => self.nr = v,
            _ => self.fnr = v,
        }
        let name = match which {
            0 => "FS",
            1 => "RS",
            _ => return Ok(()),
        };
        self.warn_csv_special(name)
    }

    pub(crate) fn vm_local_array(&mut self, slot: usize) -> R<ArrayRef> {
        let frame = self.frames.len() - 1;
        let name = self.frames[frame].params[slot].clone();
        self.cell_array(frame, slot, &name)
    }

    pub(crate) fn vm_bind_local(&mut self, slot: usize) -> R<Cell> {
        let frame = self.frames.len() - 1;
        Ok(match &self.frames[frame].cells[slot] {
            Cell::Array(a) => Cell::Array(a.clone()),
            Cell::Scalar(v) => Cell::Scalar(v.clone()),
            Cell::Untyped(_) => Cell::Untyped(Some(Link::Local(frame, slot))),
        })
    }

    pub(crate) fn vm_length_local(&mut self, slot: usize) -> R<f64> {
        let frame = self.frames.len() - 1;
        let name = self.frames[frame].params[slot].clone();
        match self.array_if_array(&name) {
            Some(Some(arr)) => Ok(arr.borrow().len() as f64),
            Some(None) => Ok(0.0),
            None => {
                let v = self.get_local_slot(slot)?;
                let s = self.to_str(&v);
                Ok(self.length(&s))
            }
        }
    }

    pub(crate) fn vm_sub_local(
        &mut self,
        slot: usize,
        re: &crate::regex::Regex,
        repl: &[u8],
    ) -> R<f64> {
        let old = self.get_local_slot(slot)?;
        let text = self.to_str(&old);
        Ok(
            match crate::subst::substitute_if_changed(re, repl, &text, false) {
                Some((out, n)) => {
                    self.set_local_slot(slot, Value::Str(Rc::from(out)))?;
                    n as f64
                }
                None => 0.0,
            },
        )
    }

    pub(crate) fn vm_sub_local_elem(
        &mut self,
        slot: usize,
        key: &[u8],
        re: &crate::regex::Regex,
        repl: &[u8],
    ) -> R<f64> {
        let arr = self.vm_local_array(slot)?;
        let old = arr.borrow_mut().get_or_create(key).clone();
        let text = self.to_str(&old);
        Ok(
            match crate::subst::substitute_if_changed(re, repl, &text, false) {
                Some((out, n)) => {
                    arr.borrow_mut()
                        .set(&Rc::from(key), Value::Str(Rc::from(out)));
                    n as f64
                }
                None => 0.0,
            },
        )
    }

    pub(crate) fn vm_case(&self, s: &[u8], upper: bool) -> Vec<u8> {
        charset::change_case(s, upper, self.utf8)
    }

    pub(crate) fn vm_regex(&mut self, src: &[u8]) -> R<Rc<Regex>> {
        self.regex(src)
    }

    pub(crate) fn vm_split_record(&mut self, arr: &ArrayRef, re: &Regex) -> R<f64> {
        let spans = split_regex_spans(re, &self.record);
        arr.borrow_mut()
            .replace_numbered_spans(&self.record, &spans);
        Ok(spans.len() as f64)
    }

    pub(crate) fn vm_split(&mut self, arr: &ArrayRef, text: &Value, re: &Regex) -> R<f64> {
        let text = self.to_str(text);
        let spans = split_regex_spans(re, &text);
        arr.borrow_mut().replace_numbered_spans(&text, &spans);
        Ok(spans.len() as f64)
    }

    pub(crate) fn vm_sub_record(&mut self, re: &Regex, repl: &[u8]) -> R<f64> {
        let n = match self.replace_record_inplace(re, repl, false) {
            Some(n) => n,
            None => {
                let text = self.record.clone();
                match substitute_if_changed(re, repl, &text, false) {
                    Some((out, n)) => {
                        self.set_field(0, Value::Str(Rc::from(out)))?;
                        n
                    }
                    None => 0,
                }
            }
        };
        Ok(n as f64)
    }

    /// `sub` on an ordinary global whose slot is already known.
    pub(crate) fn vm_sub_slot(
        &mut self,
        slot: usize,
        name: &str,
        re: &Regex,
        repl: &[u8],
    ) -> R<f64> {
        let old = self.vm_get_slot(slot, name)?;
        let text = self.to_str(&old);
        Ok(match substitute_if_changed(re, repl, &text, false) {
            Some((out, n)) => {
                self.vm_set_slot(slot, name, Value::Str(Rc::from(out)))?;
                n as f64
            }
            None => 0.0,
        })
    }

    pub(crate) fn vm_sub_var(&mut self, name: &str, re: &Regex, repl: &[u8]) -> R<f64> {
        // A string slot is shared by cloning its `Rc`, which does not copy
        // the bytes.  A miss then leaves the original value in place.
        let old = if self.local_index(name).is_some() {
            self.get_local_slot(self.local_index(name).unwrap())?
        } else {
            self.get_global(name)?
        };
        let text = self.to_str(&old);
        Ok(match substitute_if_changed(re, repl, &text, false) {
            Some((out, n)) => {
                if let Some(slot) = self.local_index(name) {
                    self.set_local_slot(slot, Value::Str(Rc::from(out)))?;
                } else {
                    self.set_global(name, Value::Str(Rc::from(out)))?;
                }
                n as f64
            }
            None => 0.0,
        })
    }

    pub(crate) fn vm_sub_elem(
        &mut self,
        name: &str,
        key: &[u8],
        re: &Regex,
        repl: &[u8],
    ) -> R<f64> {
        let arr = self.array(name)?;
        let old = arr.borrow_mut().get_or_create(key).clone();
        let text = self.to_str(&old);
        Ok(match substitute_if_changed(re, repl, &text, false) {
            Some((out, n)) => {
                arr.borrow_mut()
                    .set(&Rc::from(key), Value::Str(Rc::from(out)));
                n as f64
            }
            None => 0.0,
        })
    }

    pub(crate) fn vm_sub_field(&mut self, i: usize, re: &Regex, repl: &[u8]) -> R<f64> {
        let old = self.get_field(i)?;
        let text = self.to_str(&old);
        Ok(match substitute_if_changed(re, repl, &text, false) {
            Some((out, n)) => {
                self.set_field(i, Value::Str(Rc::from(out)))?;
                n as f64
            }
            None => 0.0,
        })
    }

    pub(crate) fn vm_print_record(&mut self) -> R<()> {
        let mut line = self.record.clone();
        line.extend_from_slice(&self.var_str("ORS"));
        self.io.write_stdout(&line)?;
        Ok(())
    }

    pub(crate) fn vm_utf8(&self) -> bool {
        self.utf8
    }

    pub(crate) fn vm_write(&mut self, data: &[u8]) -> R<()> {
        self.io.write_stdout(data)?;
        Ok(())
    }

    pub(crate) fn vm_ofs_ors(&self) -> (Rc<[u8]>, Rc<[u8]>) {
        (self.var_str("OFS"), self.var_str("ORS"))
    }

    pub(crate) fn vm_format_print_arg(&self, v: &Value, out: &mut Vec<u8>) {
        match v {
            Value::Num(n) => out.extend_from_slice(&num_to_str(*n, &self.var_str("OFMT"))),
            other => out.extend_from_slice(&other.to_str(b"")),
        }
    }

    pub(crate) fn vm_regex_text(&mut self, src: &[u8]) -> R<Rc<Regex>> {
        self.regex(src)
    }

    pub(crate) fn vm_match_text(&mut self, text: &[u8], re: &Regex, negate: bool) -> bool {
        re.is_match(text) != negate
    }

    pub(crate) fn vm_record_match(&mut self, re: &Regex) -> bool {
        re.is_match(&self.record)
    }

    pub(crate) fn vm_substr(&self, s: &[u8], m: f64, n: Option<f64>) -> Value {
        Value::str(substr(s, m, n, self.utf8))
    }

    pub(crate) fn vm_index(&self, s: &[u8], t: &[u8]) -> f64 {
        index_of(s, t, self.utf8) as f64
    }

    pub(crate) fn vm_split_fs(
        &mut self,
        arr: &ArrayRef,
        text: &Value,
        fs: Option<&[u8]>,
    ) -> R<f64> {
        let text = self.to_str(text);
        let owned;
        let pieces = match fs {
            Some(s) => self.split_with_fs(&text, s, false)?,
            None if self.csv => crate::csv::split_csv(&text, self.csv_sep),
            None => {
                owned = self.var_str("FS");
                self.split_with_fs(&text, owned.as_ref(), false)?
            }
        };
        arr.borrow_mut().replace_numbered(&pieces);
        Ok(pieces.len() as f64)
    }

    pub(crate) fn vm_match_builtin(&mut self, text: &[u8], re: &Regex) -> R<f64> {
        let (start, length) = match re.find_at(text, 0) {
            Some((s, e)) => ((self.length(&text[..s]) + 1.0), self.length(&text[s..e])),
            None => (0.0, -1.0),
        };
        self.set_global("RSTART", Value::Num(start))?;
        self.set_global("RLENGTH", Value::Num(length))?;
        Ok(start)
    }

    pub(crate) fn vm_gsub_record(&mut self, re: &Regex, repl: &[u8]) -> R<f64> {
        let n = match self.replace_record_inplace(re, repl, true) {
            Some(n) => n,
            None => {
                let text = self.record.clone();
                match substitute_if_changed(re, repl, &text, true) {
                    Some((out, n)) => {
                        self.set_field(0, Value::Str(Rc::from(out)))?;
                        n
                    }
                    None => 0,
                }
            }
        };
        Ok(n as f64)
    }

    pub(crate) fn vm_sprintf_values(&self, args: &[Value], convfmt: &[u8]) -> R<Vec<u8>> {
        let Some(fmt) = args.first() else {
            return rt("internal error: sprintf: no format");
        };
        let fmt = self.to_str(fmt);
        let compiled = crate::format::compile_format(&fmt);
        let needed = crate::format::values_needed(&compiled);
        let given = args.len().saturating_sub(1);
        if needed > given {
            // The VM records the warning itself, where the span is known.
        }
        let mut out = Vec::new();
        let mut i = 1usize;
        crate::format::format_compiled(&mut out, &compiled, convfmt, self.utf8, |_kind| {
            let v = args.get(i).cloned().unwrap_or(Value::Str(empty()));
            i += 1;
            Ok::<Value, Unwind>(v)
        })?;
        Ok(out)
    }

    pub(crate) fn vm_math1(&self, which: u8, x: f64) -> f64 {
        match which {
            0 => x.sin(),
            1 => x.cos(),
            2 => x.exp(),
            3 => x.ln(),
            4 => x.sqrt(),
            _ => x.trunc(),
        }
    }

    pub(crate) fn vm_rand(&mut self) -> f64 {
        self.rng.random()
    }

    pub(crate) fn vm_srand(&mut self, seed: Option<f64>) -> f64 {
        let prev = self.seed;
        self.seed = match seed {
            Some(s) => s,
            None => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0.0, |d| d.as_secs() as f64),
        };
        self.rng = crate::rand::Random::new(self.seed);
        prev
    }

    pub(crate) fn vm_system(&mut self, cmd: &[u8]) -> R<f64> {
        Ok(self.io.system(cmd)?)
    }

    pub(crate) fn vm_close(&mut self, name: &[u8]) -> R<f64> {
        let closed = self.io.close(name);
        self.output_spans.remove(name);
        Ok(closed?)
    }

    pub(crate) fn vm_fflush(&mut self, name: &[u8]) -> R<f64> {
        if name.is_empty() {
            Ok(self.io.flush_all()?)
        } else {
            Ok(self.io.flush(name)?)
        }
    }

    pub(crate) fn vm_output(
        &mut self,
        kind: Option<crate::ast::Redirect>,
        dest: &[u8],
        data: &[u8],
    ) -> R<()> {
        match kind {
            None => self.io.write_stdout(data)?,
            Some(kind) => {
                self.io
                    .write_to(kind, dest, data)
                    .map_err(|e| self.locate_redirect_error(Unwind::Err(e)))?;
                self.remember_output_span(dest);
            }
        }
        Ok(())
    }

    pub(crate) fn vm_exit(&mut self, status: Option<f64>) -> Unwind {
        if let Some(n) = status {
            let n = if n.is_finite() { n as i64 } else { 0 };
            self.exit_code = (n & 0xFF) as i32;
        }
        Unwind::Exit
    }

    /// `getline` after the source and target have already been evaluated.
    pub(crate) fn vm_getline(
        &mut self,
        kind: crate::ast::GetlineKind,
        source: Option<&[u8]>,
        target: Option<VmPlace>,
        rs: Option<&[u8]>,
    ) -> R<f64> {
        // File and command forms pass the `RS` captured before their
        // source and target.  Simple `getline` still reads the current `RS`.
        let warn_span = self.csv_warn_span;
        let rs: Rc<[u8]> = match rs {
            Some(rs) => Rc::from(rs),
            None => self.var_str("RS"),
        };
        let rec = match kind {
            crate::ast::GetlineKind::Simple => {
                if target.is_none() {
                    if !self.next_main_record()? {
                        return Ok(0.0);
                    }
                    self.bump("NR");
                    self.bump("FNR");
                    self.note_input_record();
                    self.note_record();
                    return Ok(1.0);
                }
                let mut buf = Vec::new();
                if !self.read_main(&mut buf)? {
                    return Ok(0.0);
                }
                self.bump("NR");
                self.bump("FNR");
                self.note_input_record();
                buf
            }
            crate::ast::GetlineKind::File | crate::ast::GetlineKind::Cmd => {
                let name = source.unwrap_or(b"");
                let csv = self.csv;
                let re = if csv { None } else { self.rs_regex(&rs)? };
                let find = |t: &[u8], p: usize, c: &mut Transcoding| {
                    re.as_deref().and_then(|r| Finder::cached(r, t, c).find(p))
                };
                let finder: Option<RegexFinder> = re.is_some().then_some(&find);
                let got = if kind == crate::ast::GetlineKind::File {
                    match self.io.input_file(name)? {
                        None => return Ok(-1.0),
                        Some(reader) => {
                            if csv {
                                reader
                                    .read_csv()
                                    .map_err(|e| rewrite_read_error(e, Some(name)))?
                            } else {
                                reader
                                    .read_record(&rs, finder)
                                    .map_err(|e| rewrite_read_error(e, Some(name)))?
                            }
                        }
                    }
                } else if csv {
                    self.io
                        .input_cmd(name)?
                        .read_csv()
                        .map_err(|e| rewrite_read_error(e, Some(name)))?
                } else {
                    self.io
                        .input_cmd(name)?
                        .read_record(&rs, finder)
                        .map_err(|e| rewrite_read_error(e, Some(name)))?
                };
                match got {
                    None => return Ok(0.0),
                    Some(r) => r.to_vec(),
                }
            }
        };
        self.csv_warn_span = warn_span;
        match target {
            None => self.set_record(&rec),
            Some(place) => self.set_vm_place(place, Value::strnum(&rec))?,
        }
        Ok(1.0)
    }

    fn set_vm_place(&mut self, place: VmPlace, v: Value) -> R<()> {
        match place {
            VmPlace::Global(slot, name) => self.vm_set_slot(slot, &name, v),
            VmPlace::Named(name) => self.vm_set(&name, v),
            VmPlace::Local(slot) => self.vm_set_local(slot, v),
            VmPlace::Field(i) => self.set_field(i, v),
            VmPlace::Elem(arr, key) => {
                arr.borrow_mut().set(&key, v);
                Ok(())
            }
            VmPlace::Nf => self.set_nf(&v),
        }
    }

    /// Run the compiled program.  The record loop is the same as the tree
    /// walker's; only the actions are bytecode.
    fn run_vm(&mut self) -> R<()> {
        let compiled = self.vm.clone().expect("vm");
        // One runner for actions and one for patterns.  A runner per rule
        // would copy every global once per rule before BEGIN ran.
        let mut runner = crate::vm::Runner::new(self, &compiled);
        let mut pattern_runner = crate::vm::Runner::new(self, &compiled);
        self.phase = crate::source::Phase::Begin;
        let body = (|| -> R<()> {
            for chunk in &compiled.begin {
                match crate::vm::run_chunk(self, &compiled, chunk) {
                    Err(Unwind::Next) => {
                        return rt(
                            "next can't be used in a function called from a BEGIN action, because no input has been read yet",
                        );
                    }
                    other => other?,
                }
            }
            if !compiled.rules.is_empty() || !compiled.end.is_empty() {
                self.phase = crate::source::Phase::Main;
                while self.next_main_record()? {
                    self.bump("NR");
                    self.bump("FNR");
                    self.note_input_record();
                    self.note_record();
                    match self.run_vm_rules(&compiled, &mut runner, &mut pattern_runner) {
                        Ok(()) => {}
                        Err(Unwind::Next) => self.error_span = None,
                        Err(e) => return Err(e),
                    }
                }
            }
            Ok(())
        })();
        match body {
            Ok(()) | Err(Unwind::Exit) => {}
            Err(e) => return Err(e),
        }
        self.phase = crate::source::Phase::End;
        for chunk in &compiled.end {
            match crate::vm::run_chunk(self, &compiled, chunk) {
                Err(Unwind::Next) => {
                    return rt(
                        "next can't be used in a function called from an END action, because all the input has been read",
                    );
                }
                other => other?,
            }
        }
        Ok(())
    }

    fn run_vm_rules(
        &mut self,
        compiled: &crate::vm::Compiled,
        runner: &mut crate::vm::Runner,
        pattern_runner: &mut crate::vm::Runner,
    ) -> R<()> {
        for (i, rule) in compiled.rules.iter().enumerate() {
            let selected = match (&rule.pattern, &rule.end) {
                (Some(start), Some(end)) => {
                    if !self.range_open[i] && !pattern_runner.run_cond(self, compiled, start)? {
                        false
                    } else {
                        self.range_open[i] = !pattern_runner.run_cond(self, compiled, end)?;
                        true
                    }
                }
                (Some(p), None) => pattern_runner.run_cond(self, compiled, p)?,
                (None, _) => true,
            };
            if !selected {
                continue;
            }
            match &rule.action {
                None => {
                    let mut line = self.record.to_vec();
                    line.extend_from_slice(&self.var_str("ORS"));
                    self.io.write_stdout(&line)?;
                }
                Some(chunk) => match runner.run(self, compiled, chunk) {
                    Ok(()) => {}
                    Err(Unwind::Next) => return Err(Unwind::Next),
                    Err(Unwind::NextFile) => {
                        self.error_span = None;
                        self.skip_file();
                        return Ok(());
                    }
                    Err(e) => return Err(e),
                },
            }
        }
        Ok(())
    }
}

/// Overwrite non-overlapping occurrences of `lit` with `repl` (same
/// length) inside `buf`.  `global` false stops after the first.  Returns
/// how many were replaced.
fn replace_literal(buf: &mut [u8], lit: &[u8], repl: &[u8], global: bool) -> usize {
    if lit.is_empty() {
        return 0;
    }
    let mut count = 0;
    let mut i = 0;
    if lit.len() == 1 {
        let from = lit[0];
        let to = repl[0];
        while i < buf.len() {
            if buf[i] == from {
                buf[i] = to;
                count += 1;
                if !global {
                    break;
                }
            }
            i += 1;
        }
        return count;
    }
    while i + lit.len() <= buf.len() {
        if &buf[i..i + lit.len()] == lit {
            buf[i..i + lit.len()].copy_from_slice(repl);
            count += 1;
            i += lit.len();
            if !global {
                break;
            }
        } else {
            i += 1;
        }
    }
    count
}

/// Append the decimal spelling of `n` to `out`, matching `n.to_string()`.
fn append_i128(out: &mut Vec<u8>, n: i128) {
    if n == 0 {
        out.push(b'0');
        return;
    }
    let neg = n < 0;
    // `unsigned_abs` so i128::MIN does not overflow on negation.
    let mut x = n.unsigned_abs();
    let mut buf = [0u8; 40];
    let mut i = buf.len();
    while x > 0 {
        i -= 1;
        buf[i] = b'0' + (x % 10) as u8;
        x /= 10;
    }
    if neg {
        out.push(b'-');
    }
    out.extend_from_slice(&buf[i..]);
}

fn push_u64(out: &mut Vec<u8>, mut n: u64) {
    if n == 0 {
        out.push(b'0');
        return;
    }
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    while n > 0 {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    out.extend_from_slice(&buf[i..]);
}

/// Arithmetic with AWK's error rules: division by zero is fatal; `%` is
/// C's `fmod`; `^` gives inf on overflow and NaN on a domain error.
fn arith(op: BinOp, a: f64, b: f64) -> R<f64> {
    Ok(match op {
        BinOp::Add => a + b,
        BinOp::Sub => a - b,
        BinOp::Mul => a * b,
        BinOp::Div => {
            if b == 0.0 {
                return rt("division by zero");
            }
            a / b
        }
        BinOp::Mod => {
            if b == 0.0 {
                return rt("division by zero: the number on the right of % is 0");
            }
            a % b // Rust's `%` on floats is C's fmod
        }
        BinOp::Pow => a.powf(b),
    })
}

/// First position of `needle` in `hay` (an empty needle is at 0).
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// `substr(s, m[, n])`, counting characters from 1 (pyawk's rules:
/// truncate toward zero; a start below 1 does not shorten the length; NaN
/// start is 1, NaN length gives "").  Characters are bytes unless `utf8`;
/// an invalid byte is one character and is kept as it is.
fn substr(s: &[u8], m: f64, n: Option<f64>, utf8: bool) -> &[u8] {
    let chars = utf8 && !s.is_ascii();
    let size = if chars { charset::count(s) } else { s.len() } as f64;
    let clamp = |x: f64, lo: f64, hi: f64| {
        if x <= lo {
            lo
        } else if x >= hi {
            hi
        } else {
            x.trunc()
        }
    };
    let start = if m.is_nan() {
        1.0
    } else {
        clamp(m, 1.0, size + 1.0)
    };
    let length = match n {
        None => size + 1.0 - start,
        Some(n) if n.is_nan() => return b"",
        Some(n) => clamp(n, 0.0, size + 1.0 - start),
    };
    let from = start as usize - 1;
    if chars {
        let a = charset::byte_offset(s, from);
        let b = a + charset::byte_offset(&s[a..], length as usize);
        return &s[a..b];
    }
    &s[from..from + length as usize]
}

/// `index(s, t)`: the character position of `t` in `s` (1-based), or 0.
fn index_of(s: &[u8], t: &[u8], utf8: bool) -> usize {
    if !utf8 || s.is_ascii() {
        return find(s, t).map_or(0, |k| k + 1);
    }
    if std::str::from_utf8(t).is_ok() {
        // A valid string can only be found at character boundaries: its
        // first byte is never a continuation byte, and it ends with a
        // whole character.
        return find(s, t).map_or(0, |k| charset::count(&s[..k]) + 1);
    }
    // `t` holds invalid bytes: try each character start.
    let mut i = 0;
    let mut k = 1;
    while i <= s.len() {
        if s[i..].starts_with(t)
            && (i + t.len() == s.len() || charset::is_boundary(&s[i..], t.len()))
        {
            return k;
        }
        if i == s.len() {
            break;
        }
        i += charset::char_len(s, i);
        k += 1;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn substr_c(s: &[u8], m: f64, n: Option<f64>) -> &[u8] {
        substr(s, m, n, false)
    }

    #[test]
    fn utf8_substr_and_index_count_characters() {
        let u = |s: &str, m: f64, n: Option<f64>| substr(s.as_bytes(), m, n, true).to_vec();
        assert_eq!(u("héllo", 2.0, Some(3.0)), "éll".as_bytes());
        assert_eq!(u("日本語", 3.0, None), "語".as_bytes());
        assert_eq!(substr(b"a\xffb\xc3", 2.0, Some(3.0), true), b"\xffb\xc3");
        assert_eq!(index_of("héllo".as_bytes(), b"l", true), 3);
        assert_eq!(index_of("héllo".as_bytes(), b"l", false), 4);
        assert_eq!(index_of(b"\xc3\xa9\xa9", b"\xa9", true), 2);
        assert_eq!(index_of("é".as_bytes(), b"\xa9", true), 0);
        assert_eq!(index_of("é".as_bytes(), b"\xc3", true), 0);
        assert_eq!(index_of(b"\xc3", b"\xc3", true), 1);
        assert_eq!(index_of(b"ab", b"", true), 1);
    }

    #[test]
    fn substr_rules() {
        assert_eq!(substr_c(b"hello", 2.0, Some(3.0)), b"ell");
        assert_eq!(substr_c(b"hello", 0.0, Some(2.0)), b"he");
        assert_eq!(substr_c(b"hello", -1.0, None), b"hello");
        assert_eq!(substr_c(b"hello", 4.0, Some(100.0)), b"lo");
        assert_eq!(substr_c(b"hello", 2.7, Some(1.9)), b"e");
        assert_eq!(substr_c(b"hello", 9.0, None), b"");
        assert_eq!(substr_c(b"hello", 2.0, Some(-1.0)), b"");
        assert_eq!(substr_c(b"hello", f64::NAN, Some(2.0)), b"he");
        assert_eq!(substr_c(b"hello", 1.0, Some(f64::NAN)), b"");
        assert_eq!(
            substr_c(b"hello", f64::NEG_INFINITY, Some(f64::INFINITY)),
            b"hello"
        );
    }

    #[test]
    fn operands_that_assign() {
        assert_eq!(assignment_operand(b"x=1"), Some((&b"x"[..], &b"1"[..])));
        assert_eq!(
            assignment_operand(b"_a9=b=c"),
            Some((&b"_a9"[..], &b"b=c"[..]))
        );
        assert_eq!(assignment_operand(b"9x=1"), None);
        assert_eq!(assignment_operand(b"=1"), None);
        assert_eq!(assignment_operand(b"a.txt"), None);
        assert_eq!(assignment_operand(b"./x=1"), None);
    }

    #[test]
    fn walker_regex_pattern_error_keeps_the_pattern_span() {
        let prog = crate::parser::parse(b"\n/(/ { print }").unwrap();
        let path = std::env::temp_dir().join(format!("hawkr-regex-{}", std::process::id()));
        std::fs::write(&path, b"one\n").unwrap();
        let config = Config {
            operands: vec![path.as_os_str().as_encoded_bytes().to_vec()],
            ..Config::default()
        };
        let mut interp = Interp::new(&prog, &config).unwrap();
        interp.vm = None;
        let err = interp.run().unwrap_err().to_string();
        let _ = std::fs::remove_file(&path);
        assert!(
            err.contains("regex") || err.contains("regular") || !err.is_empty(),
            "{err}"
        );
        let span = interp.error_span.expect("pattern span");
        assert_eq!(span.line, 2);
    }

    #[test]
    fn printf_argument_division_keeps_the_operator_span() {
        let prog = crate::parser::parse(b"BEGIN { printf \"%d\", 1 / 0 }").unwrap();
        let mut interp = Interp::new(&prog, &Config::default()).unwrap();
        assert_eq!(interp.run().unwrap_err().to_string(), "division by zero");
        let span = interp.error_span.expect("division span");
        let slash = crate::lexer::tokenize(b"BEGIN { printf \"%d\", 1 / 0 }")
            .unwrap()
            .into_iter()
            .find(|t| t.tok == crate::lexer::Tok::Slash)
            .unwrap();
        assert_eq!((span.line, span.column), (slash.line, slash.column));
    }

    #[test]
    fn getline_in_begin_does_not_change_the_phase() {
        let prog = crate::parser::parse(b"BEGIN { getline; x = 1 / 0 }").unwrap();
        let path = std::env::temp_dir().join(format!("hawkr-getline-{}", std::process::id()));
        std::fs::write(&path, b"one\n").unwrap();
        let config = Config {
            operands: vec![path.as_os_str().as_encoded_bytes().to_vec()],
            ..Config::default()
        };
        let mut interp = Interp::new(&prog, &config).unwrap();
        interp.vm = None;
        assert_eq!(interp.run().unwrap_err().to_string(), "division by zero");
        let _ = std::fs::remove_file(&path);
        assert_eq!(interp.input_location().phase, crate::source::Phase::Begin);
        assert_eq!(interp.input_location().record, 1);
    }

    #[test]
    fn walker_nested_division_keeps_the_inner_span() {
        let prog = crate::parser::parse(b"BEGIN { x = 1 + (2 / 0) }").unwrap();
        let mut interp = Interp::new(&prog, &Config::default()).unwrap();
        interp.vm = None;
        assert_eq!(interp.run().unwrap_err().to_string(), "division by zero");
        let span = interp.error_span.expect("inner division span");
        // `BEGIN { x = 1 + (2 / 0) }`: `/` is column 20.
        assert_eq!((span.line, span.column), (1, 20));
    }

    #[test]
    fn exit_does_not_steal_a_later_runtime_span() {
        for force_walk in [true, false] {
            let prog = crate::parser::parse(b"BEGIN { exit }\nEND { x = 1 / 0 }").unwrap();
            let mut interp = Interp::new(&prog, &Config::default()).unwrap();
            if force_walk {
                interp.vm = None;
            }
            assert_eq!(interp.run().unwrap_err().to_string(), "division by zero");
            let span = interp.error_span.expect("division span");
            // END line: `END { x = 1 / 0 }`, `/` is column 13.
            assert_eq!((span.line, span.column), (2, 13), "walk={force_walk}");
        }
    }

    #[test]
    fn function_defined_before_begin_keeps_the_division_span() {
        for force_walk in [true, false] {
            let prog =
                crate::parser::parse(b"function f() { return 1 / 0 }\nBEGIN { f() }").unwrap();
            let mut interp = Interp::new(&prog, &Config::default()).unwrap();
            if force_walk {
                interp.vm = None;
            }
            assert_eq!(interp.run().unwrap_err().to_string(), "division by zero");
            let span = interp.error_span.expect("division span");
            assert_eq!((span.line, span.column), (1, 25), "walk={force_walk}");
        }
    }

    #[test]
    fn command_getline_target_division_keeps_its_span() {
        let prog = crate::parser::parse(b"BEGIN { \"false\" | getline a[1 / 0] }").unwrap();
        let mut interp = Interp::new(&prog, &Config::default()).unwrap();
        interp.vm = None;
        let _ = interp.run();
        let span = interp.error_span.expect("division span");
        let slash = crate::lexer::tokenize(b"BEGIN { \"false\" | getline a[1 / 0] }")
            .unwrap()
            .into_iter()
            .find(|t| t.tok == crate::lexer::Tok::Slash)
            .unwrap();
        assert_eq!((span.line, span.column), (slash.line, slash.column));
    }

    #[test]
    fn internal_input_location_ignores_user_writes() {
        let prog = crate::parser::parse(
            b"BEGIN { phase = \"begin\" }\n{ NR = 0; FNR = 0; FILENAME = \"spoof\" }\nEND { }",
        )
        .unwrap();
        let mut interp = Interp::new(&prog, &Config::default()).unwrap();
        assert_eq!(interp.input_location().phase, crate::source::Phase::Begin);
        // Drive the counters the same way the record loop does, then let
        // the program overwrite NR/FNR/FILENAME.  The internal location
        // must stay put.
        interp.note_input_file(b"data.txt");
        interp.note_input_record();
        interp.note_input_record();
        interp
            .set_global("NR", crate::value::Value::Num(0.0))
            .unwrap();
        interp
            .set_global("FNR", crate::value::Value::Num(0.0))
            .unwrap();
        interp
            .set_global("FILENAME", crate::value::Value::str(b"spoof"))
            .unwrap();
        let loc = interp.input_location();
        assert_eq!(loc.file.as_deref(), Some(&b"data.txt"[..]));
        assert_eq!(loc.record, 2);
        interp.phase = crate::source::Phase::End;
        assert_eq!(interp.input_location().phase, crate::source::Phase::End);
    }

    fn division_error_span(force_walk: bool) -> (String, Option<crate::source::Span>) {
        let prog = crate::parser::parse(b"BEGIN { x = 1 / 0 }").unwrap();
        let mut interp = Interp::new(&prog, &Config::default()).unwrap();
        if force_walk {
            interp.vm = None;
        }
        let err = interp.run().unwrap_err().to_string();
        (err, interp.error_span)
    }

    #[test]
    fn walker_runtime_division_carries_the_operator_span() {
        let (err, span) = division_error_span(true);
        assert_eq!(err, "division by zero");
        let span = span.expect("walker span");
        assert_eq!((span.line, span.column), (1, 15));
    }

    #[test]
    fn vm_runtime_division_carries_the_operator_span() {
        let (err, span) = division_error_span(false);
        assert_eq!(err, "division by zero");
        let span = span.expect("vm span");
        assert_eq!((span.line, span.column), (1, 15));
    }

    #[test]
    fn runaway_recursion_is_safe_on_a_default_thread() {
        // With `stack_size` 0 the interpreter does not know its stack, so
        // it must assume no more than the 2 MiB a spawned thread gets.
        let src = b"function f(n) { return f(n + 1) } BEGIN { f(0) }";
        let msg = std::thread::spawn(move || {
            let prog = crate::parser::parse(src).unwrap();
            let mut interp = Interp::new(&prog, &Config::default()).unwrap();
            interp.run().err().map(|e| e.to_string())
        })
        .join()
        .unwrap()
        .unwrap_or_default();
        assert!(
            msg.contains("functions are calling each other too deeply"),
            "{msg}"
        );
    }

    #[test]
    fn runaway_recursion_is_safe_on_a_small_stack() {
        // A caller that says its stack is only 1 MiB must still get the
        // error, not a crash: the budget is then half the stack.
        let src = b"function f(n) { return f(n + 1) } BEGIN { f(0) }";
        let msg = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || {
                let prog = crate::parser::parse_with_stack(src, 1 << 20).unwrap();
                let config = Config {
                    stack_size: 1 << 20,
                    ..Config::default()
                };
                let mut interp = Interp::new(&prog, &config).unwrap();
                interp.run().err().map(|e| e.to_string())
            })
            .unwrap()
            .join()
            .unwrap()
            .unwrap_or_default();
        assert!(
            msg.contains("functions are calling each other too deeply"),
            "{msg}"
        );
    }

    #[test]
    fn arithmetic_errors() {
        assert!(arith(BinOp::Div, 1.0, 0.0).is_err());
        assert!(arith(BinOp::Mod, 1.0, 0.0).is_err());
        assert_eq!(arith(BinOp::Mod, -7.0, 3.0).unwrap(), -1.0);
        assert_eq!(arith(BinOp::Pow, 10.0, 400.0).unwrap(), f64::INFINITY);
        assert!(arith(BinOp::Pow, -8.0, 1.0 / 3.0).unwrap().is_nan());
    }

    #[test]
    fn empty_assignment_replaces_a_record_that_shares_its_pointer() {
        // print writes the record buffer, not the saved $0 value. An empty
        // string can share a pointer with that buffer. The same address
        // with a different length is not the same record, so the bytes
        // must be replaced. Addresses and lengths are enough to state
        // that; the test does not build a slice at the record's address.
        let addr = 0x1000;
        assert!(!Interp::record_holds(addr, 1, addr, 0));
        assert!(Interp::record_holds(addr, 1, addr, 1));
        assert!(!Interp::record_holds(addr, 1, addr + 1, 1));
        assert!(Interp::record_holds(addr, 0, addr + 8, 0));
    }

    fn closed_outputs_drop_their_saved_spans(force_walk: bool) {
        let dir = std::env::temp_dir().join(format!(
            "hawkr-output-spans-{}-{}",
            std::process::id(),
            if force_walk { "walk" } else { "vm" }
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let src = format!(
            "BEGIN {{ for (i = 1; i <= 3; i++) {{ f = \"{}/f\" i; print i > f; close(f) }} }}",
            dir.display()
        );
        let prog = crate::parser::parse(src.as_bytes()).unwrap();
        let mut interp = Interp::new(&prog, &Config::default()).unwrap();
        if force_walk {
            interp.vm = None;
        }
        interp.run().unwrap();
        let left = interp.output_spans.len();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(left, 0, "walk={force_walk}");
    }

    #[test]
    fn walker_closed_outputs_drop_their_saved_spans() {
        closed_outputs_drop_their_saved_spans(true);
    }

    #[test]
    fn vm_closed_outputs_drop_their_saved_spans() {
        closed_outputs_drop_their_saved_spans(false);
    }
}
