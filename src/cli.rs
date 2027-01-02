//! Command line: `hawkr [-F fs] [-v var=val]... ('prog' | -f file...) [operand...]`.
//!
//! Options come first; the first argument that is not an option is the
//! program text (unless `-f` gave program files) and everything after it is
//! an operand (an input file or `var=value`), passed on as ARGV.  Errors are
//! reported as "hawkr: message" with exit status 2, as pyawk does.
//! `--help` and `-h` print a fuller help text on standard output and exit 0;
//! `--version` and `-V` do the same for the version.  Error reports still
//! end with the original one-line usage.
//!
//! Arguments are bytes (`Vec<u8>`), not `String`s: on Unix a file name or
//! an argument need not be valid UTF-8, and AWK passes them through as-is.

use std::io::{Read, Write};

use crate::error::Error;
use crate::interp::{Config, Interp};

/// The version string printed by `hawkr --version`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const USAGE: &str = "usage: hawkr [-F fs][-v var=value][-f progfile | 'prog'][file ...]\n";

/// Fuller text for `hawkr --help` and `hawkr -h`.  Errors still print the
/// one-line `USAGE` above, unchanged.  `-h` is not a POSIX awk option;
/// hawkr already treated it as help, the same as `--help`.
const HELP: &str = "\
hawkr: Haviland Awk, a POSIX AWK interpreter

usage: hawkr [-F fs]... [-v var=value]... [--csv | --csv-sep c]
             [--unbuffered] [--] ('prog' | -f progfile...) [file ...]
       hawkr --dump-bytecode ('prog' | -f progfile...)
       hawkr -h | --help
       hawkr -V | --version

Options come first.  Unless -f names a program file, the first argument
after the options is the AWK program itself, given as a single argument,
usually in single quotes, for example '{ print $1 }'.  Any later
arguments are input files, or assignments written name=value, such as
FS=:.  An assignment takes effect when hawkr reaches it in the list, just
before the next file is read, or before END if no file follows.  Unlike
-v, it is not seen by BEGIN.

Options:
  -F fs           set FS, the field separator, before the program starts
  -v var=value    set a variable before the program starts (repeatable)
  -f progfile     read the program from progfile (repeatable; -f - reads
                  standard input)
  --csv           read the input as CSV (comma-separated values): fields
                  are split at commas, and a field in double quotes can
                  hold commas, line breaks and \"\" for a quote; FS and -F
                  have no effect
  --csv-sep c     like --csv, but split fields at the character c, for
                  example --csv-sep ';', or --csv-sep '\\t' for a tab
                  (c must be one byte, such as a plain ASCII character)
  --              end of options; the next argument is the program or an
                  input file
  --unbuffered    send output on as soon as it is written, rather than
                  collecting it first; output to files is unaffected
  --dump-bytecode list the instructions the program is turned into, then
                  exit without running it
  -h, --help      print this help and exit
  -V, --version   print the version and exit

Environment:
  HAWKR_VM         hawkr normally runs programs on its faster bytecode
                   engine.  Set HAWKR_VM=0 to use the older tree-walking
                   engine instead, mainly for testing.  Any other value,
                   or leaving it unset, keeps the bytecode engine.
  HAWKR_VM_STATS   set to a file name to record which engine ran each
                   program.  For each program hawkr adds one line to the
                   file: \"vm\" if the bytecode engine ran it, or \"walk\"
                   and the reason if it fell back to the older engine.
                   Nothing is recorded when HAWKR_VM=0.  Mainly for
                   testing.
  HAWK_VM, HAWK_VM_STATS
                   older names from when the project was called hawk;
                   still accepted.  If both the old and the new name are
                   set, the HAWKR_* name wins.

Errors and warnings:
  Messages go to standard error. They give the line and column, show
  the line of the program with ^ under the problem, and sometimes end
  with a hint. Warnings start \"hawkr: warning\" and don't stop the
  program. See DIAGNOSTICS in man hawkr for more.

Exit status:
  0     success, including --help and --version
  n     the value given to `exit n` in the program, from 0 to 255;
        larger values wrap around, so `exit 256` gives 0.  Negative
        values wrap the same way, so `exit -1` gives 255.  A bare
        `exit` keeps an earlier status, or 0 if none was set
  2     an error stopped hawkr: a mistake on the command line, in the
        program or while it was running, or a program that
        --dump-bytecode can't list
  141   the program reading hawkr's output stopped early, as in
        hawkr ... | head -1; this isn't an error

More information:
  man hawkr      the full manual, if it is installed
  https://github.com/spacefilm900/hawkr
                 the README, changelog and source code
";

/// The stack size of the interpreter thread.  Deeply recursive AWK
/// functions recurse in the interpreter too; the main thread's default
/// (often 8 MiB) would overflow long before AWK's own depth limit.  The
/// memory is only reserved, not used, until the recursion needs it.
/// If even reserving it fails (under `ulimit -v`, say), smaller sizes are
/// tried in turn, and the interpreter's recursion limit shrinks to match.
const STACK_SIZES: [usize; 4] = [1 << 30, 256 << 20, 64 << 20, 16 << 20];

/// What the options asked for.
struct Parsed {
    units: crate::source::SourceMap,
    config: Config,
}

/// `Err(Some(msg))` is a usage error; `Err(None)` means "done, exit 0"
/// (after --version or --help).
fn parse_args(args: &[Vec<u8>]) -> Result<Parsed, Option<String>> {
    let mut config = Config {
        utf8: crate::charset::utf8_from_env(),
        csv_sep: b',',
        ..Config::default()
    };
    let mut progfiles: Vec<Vec<u8>> = Vec::new();
    // Set only when `--csv-sep` named a separator, so `--csv --csv-sep ';'`
    // is allowed and two different `--csv-sep` values are not.
    let mut csv_sep_chosen: Option<u8> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i][..];
        if arg == b"--" {
            i += 1;
            break;
        }
        if arg == b"--version" || arg == b"-V" {
            write_stdout(format!("hawkr {VERSION}\n").as_bytes())?;
            return Err(None);
        }
        if arg == b"-h" || arg == b"--help" {
            write_stdout(HELP.as_bytes())?;
            return Err(None);
        }
        if arg == b"--unbuffered" {
            config.unbuffered = true;
            i += 1;
            continue;
        }
        if arg == b"--csv" {
            // `--csv` twice is the same as once.  The separator stays a
            // comma unless `--csv-sep` already chose another byte.
            config.csv = true;
            if config.csv_sep == 0 {
                config.csv_sep = b',';
            }
            i += 1;
            continue;
        }
        if arg == b"--csv-sep" || arg.starts_with(b"--csv-sep=") {
            let raw = if let Some(rest) = arg.strip_prefix(b"--csv-sep=") {
                rest.to_vec()
            } else {
                i += 1;
                match args.get(i) {
                    Some(v) => v.clone(),
                    None => {
                        return Err(Some(
                            "--csv-sep needs a separator after it, for example --csv-sep ';'"
                                .into(),
                        ));
                    }
                }
            };
            let sep = parse_csv_sep(&raw)?;
            if let Some(prev) = csv_sep_chosen
                && prev != sep
            {
                return Err(Some(
                    "--csv-sep was given twice, with different separators; give it once".into(),
                ));
            }
            csv_sep_chosen = Some(sep);
            config.csv = true;
            config.csv_sep = sep;
            i += 1;
            continue;
        }
        if !arg.starts_with(b"-") || arg == b"-" {
            break;
        }
        let flag = &arg[..2];
        // The option's value: the rest of this argument ("-F:") or the
        // next argument ("-F :").
        let mut value = || -> Result<Vec<u8>, Option<String>> {
            if arg.len() > 2 {
                return Ok(arg[2..].to_vec());
            }
            i += 1;
            match args.get(i) {
                Some(v) => Ok(v.clone()),
                None => Err(Some(match flag {
                    b"-v" => "-v needs a value after it, for example -v limit=10".into(),
                    b"-F" => "-F needs a value after it, for example -F ':'".into(),
                    b"-f" => "-f needs a file name after it, for example -f prog.awk".into(),
                    _ => format!(
                        "option {} requires an argument",
                        String::from_utf8_lossy(flag)
                    ),
                })),
            }
        };
        match flag {
            b"-F" => {
                let fs = value()?;
                config.assignments.push((b"FS".to_vec(), fs));
            }
            b"-v" => {
                let spec = value()?;
                let ok = spec.iter().position(|&b| b == b'=').filter(|&eq| {
                    let name = &spec[..eq];
                    name.first()
                        .is_some_and(|&b| b.is_ascii_alphabetic() || b == b'_')
                        && name.iter().all(|&b| b.is_ascii_alphanumeric() || b == b'_')
                });
                match ok {
                    Some(eq) => config
                        .assignments
                        .push((spec[..eq].to_vec(), spec[eq + 1..].to_vec())),
                    None => {
                        return Err(Some(format!(
                            "-v needs name=value, for example -v limit=10, but got '{}'",
                            String::from_utf8_lossy(&spec)
                        )));
                    }
                }
            }
            b"-f" => progfiles.push(value()?),
            _ => {
                return Err(Some(format!(
                    "unknown option {}; run hawkr --help to see the options",
                    String::from_utf8_lossy(arg)
                )));
            }
        }
        i += 1;
    }
    let units = if !progfiles.is_empty() {
        let mut units = Vec::new();
        for path in &progfiles {
            let text = if path == b"-" {
                let mut buf = Vec::new();
                std::io::stdin().read_to_end(&mut buf).map(|_| buf)
            } else {
                use std::os::unix::ffi::OsStrExt;
                std::fs::read(std::ffi::OsStr::from_bytes(path))
            };
            match text {
                Ok(t) => units.push(crate::source::SourceUnit {
                    name: Some(path.clone()),
                    text: t,
                }),
                Err(e) => {
                    return Err(Some(format!(
                        "can't read program file {}: {}",
                        String::from_utf8_lossy(path),
                        crate::io::strerror(&e)
                    )));
                }
            }
        }
        crate::source::SourceMap::from_units(units)
    } else {
        match args.get(i) {
            Some(text) => {
                i += 1;
                crate::source::SourceMap::command_line(text)
            }
            None => return Err(Some("no program given".into())),
        }
    };
    config.operands = args[i..].to_vec();
    Ok(Parsed { units, config })
}

/// Turn a `--csv-sep` value into one separator byte.
///
/// `\t` means a tab, because a literal tab is awkward to type.  A literal
/// tab is accepted too.  Empty, multi-character, quote, line feed and
/// carriage return are errors.
fn parse_csv_sep(raw: &[u8]) -> Result<u8, Option<String>> {
    if raw.is_empty() {
        return Err(Some(
            "--csv-sep needs a separator, but the value given is empty".into(),
        ));
    }
    if raw == b"\\t" {
        return Ok(b'\t');
    }
    if raw.len() != 1 {
        return Err(Some(
            "--csv-sep takes one single-byte character, such as ';', or '\\t' for a tab".into(),
        ));
    }
    match raw[0] {
        b'"' => Err(Some(
            "--csv-sep can't be a double quote, because quotes mark quoted fields".into(),
        )),
        b'\n' => Err(Some(
            "--csv-sep can't be a line break, because line breaks end records".into(),
        )),
        b'\r' => Err(Some(
            "--csv-sep can't be a carriage return, because it's part of a Windows line ending"
                .into(),
        )),
        c => Ok(c),
    }
}

/// Write bytes to standard output.  A closed pipe ends quietly; any other
/// failure is the same one-line error as a failed program write.
fn write_stdout(bytes: &[u8]) -> Result<(), Option<String>> {
    use std::io::Write;
    let mut out = std::io::stdout();
    match out.write_all(bytes).and_then(|()| out.flush()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {
            die_of_sigpipe();
            Ok(())
        }
        Err(e) => Err(Some(format!(
            "can't write to standard output: {}",
            crate::io::strerror(&e)
        ))),
    }
}

/// Run hawkr with `args` (the command line without the program name) and
/// return the process exit status.
pub fn main(args: Vec<Vec<u8>>) -> i32 {
    if args.first().map(|a| &a[..]) == Some(b"--dump-ast") {
        return dump_ast(&args[1..]);
    }
    if args.first().map(|a| &a[..]) == Some(b"--dump-bytecode") {
        return dump_bytecode(&args[1..]);
    }
    let parsed = match parse_args(&args) {
        Ok(p) => p,
        Err(None) => return 0,
        Err(Some(msg)) => {
            if msg.starts_with("can't write to standard output:") {
                report(&format!("hawkr: {msg}\n"));
            } else {
                report(&format!("hawkr: {msg}\n{USAGE}"));
            }
            return 2;
        }
    };
    on_big_stack(move |stack_size| {
        let mut parsed = parsed;
        parsed.config.stack_size = stack_size;
        run(parsed)
    })
}

/// Run `job` on a thread with the biggest stack in STACK_SIZES that can be
/// reserved, passing it that size; if no thread can be started at all, run
/// it on this thread, passing 0 ("the usual size").
///
/// `F: FnOnce(usize) -> i32 + Send + 'static` says what `job` must be: a
/// function called once with a size, returning the exit status, that may
/// move to another thread (`Send`) and borrows nothing from this one
/// (`'static`).
fn on_big_stack<F: FnOnce(usize) -> i32 + Send + 'static>(job: F) -> i32 {
    // `spawn` consumes the function it is given even when it fails, so the
    // job sits in a shared slot (`Arc` = shared ownership across threads,
    // `Mutex` = safe access from either) that each attempt can take it from.
    let slot = std::sync::Arc::new(std::sync::Mutex::new(Some(job)));
    for size in STACK_SIZES {
        let mine = std::sync::Arc::clone(&slot);
        let worker = std::thread::Builder::new().stack_size(size).spawn(move || {
            // Take the job out first, so the lock is not held while it runs.
            let job = mine.lock().unwrap().take();
            job.map(|job| job(size))
        });
        // If the thread started, `join` waits for it.  `Ok(Some(status))` is
        // its exit status; `Err` means it panicked (the panic message has
        // already been printed).  If it did not start, try a smaller stack.
        if let Ok(handle) = worker {
            return match handle.join() {
                Ok(Some(status)) => status,
                _ => {
                    report_bytes(&crate::diagnostic::render(
                        crate::diagnostic::Shape::Internal,
                        "internal error: the worker thread stopped unexpectedly",
                        None,
                        None,
                    ));
                    2
                }
            };
        }
    }
    match slot.lock().unwrap().take() {
        Some(job) => job(0),
        // Unreachable: a thread that took the job returned above.
        None => 2,
    }
}

/// Parse and run the program the command line gave, report any warning
/// or error on standard error, and return the exit status.
fn run(parsed: Parsed) -> i32 {
    let stack_size = parsed.config.stack_size;
    let program = match crate::parser::parse_units_located(&parsed.units, stack_size) {
        Ok(program) => program,
        Err(located) => {
            report_bytes(&crate::diagnostic::render_located(
                &located.error,
                located.span,
                &parsed.units,
                located.raw_message.as_deref(),
            ));
            return 2;
        }
    };
    for warning in &program.warnings {
        let diag = crate::diagnostic::describe(
            &Error::syntax(&warning.message, warning.span.line),
            Some(warning.span),
            &program.source,
            None,
        );
        report_bytes(&crate::diagnostic::render(
            crate::diagnostic::Shape::Warning,
            &warning.message,
            Some(&diag),
            None,
        ));
    }
    let mut interp = match Interp::new(&program, &parsed.config) {
        Ok(interp) => interp,
        Err(crate::interp::Unwind::Err(e)) => {
            report_runtime(&program, None, None, &e);
            return 2;
        }
        Err(other) => {
            let detail = match other {
                crate::interp::Unwind::Exit => "exit",
                crate::interp::Unwind::Next => "next",
                crate::interp::Unwind::NextFile => "nextfile",
                crate::interp::Unwind::Err(_) => unreachable!(),
            };
            report_runtime(
                &program,
                None,
                None,
                &Error::Runtime(format!("internal error: {detail}")),
            );
            return 2;
        }
    };
    match interp.run() {
        Ok(status) => status,
        Err(Error::BrokenPipe) => die_of_sigpipe(),
        Err(e) => {
            let _ = std::io::stdout().flush();
            report_runtime(
                &program,
                interp.error_span,
                Some(interp.input_location()),
                &e,
            );
            2
        }
    }
}

/// Print a runtime or internal error with whatever location is known.
fn report_runtime(
    program: &crate::ast::Program,
    span: Option<crate::source::Span>,
    input: Option<crate::source::InputLocation>,
    error: &Error,
) {
    report_bytes(&crate::diagnostic::render_error(
        error,
        span,
        &program.source,
        input,
    ));
}

fn report_bytes(bytes: &[u8]) {
    use std::io::Write;
    let _ = std::io::stderr().write_all(bytes);
}

/// Write a message to standard error.  `eprintln!` would panic if standard
/// error cannot be written (`2>/dev/full`); the message is then lost, but
/// the exit status still says what happened.
fn report(msg: &str) {
    let _ = std::io::stderr().write_all(msg.as_bytes());
}

/// The reader of our output has gone away (`hawkr ... | head -1`, or
/// `print | "head -1"`).  A C awk is simply killed by the SIGPIPE signal at
/// that point, silently, and the shell reports status 141; mawk, onetrue-awk,
/// gawk and pyawk all end that way.  Rust programs ignore SIGPIPE (so a
/// write fails with an error instead), so to end the same way we restore
/// the default action and send the signal to ourselves.
///
/// That needs two C library functions, which Rust's standard library does
/// not wrap.  `extern "C"` declares them; the C library is linked into
/// every Rust program already, so this adds no dependency.  Calling a
/// foreign function is `unsafe` in Rust (the compiler cannot check it);
/// these two take plain integers and are safe to call at any time.
fn die_of_sigpipe() -> i32 {
    const SIGPIPE: i32 = 13; // the same number on Linux, the BSDs and macOS
    const SIG_DFL: usize = 0; // "the default action", a null handler
    unsafe extern "C" {
        /// Set what the process does on a signal (`SIG_DFL`: the default).
        fn signal(signum: i32, handler: usize) -> usize;
        /// Send a signal to this process.
        fn raise(signum: i32) -> i32;
    }
    // SAFETY: both functions only change this process's signal state.
    unsafe {
        signal(SIGPIPE, SIG_DFL);
        raise(SIGPIPE);
    }
    // Not reached: the signal ends the process.  2 in case it did not.
    2
}

/// `hawkr --dump-bytecode ('prog' | -f progfile...)`: compile the program
/// and print a numbered instruction listing.  BEGIN, the main rules and
/// END do not run, and no input is read.  A syntax error, or a program
/// the bytecode engine cannot compile, exits 2.
fn dump_bytecode(args: &[Vec<u8>]) -> i32 {
    let parsed = match parse_args(args) {
        Ok(p) => p,
        Err(None) => return 0,
        Err(Some(msg)) => {
            report(&format!("hawkr: {msg}\n"));
            return 2;
        }
    };
    on_big_stack(move |stack_size| {
        match crate::parser::parse_units_located(&parsed.units, stack_size) {
            Ok(program) => match crate::vm::compile_program(&program) {
                Ok(compiled) => {
                    let listing = crate::vm::dump_compiled(&compiled);
                    let mut out = std::io::stdout().lock();
                    match out.write_all(listing.as_bytes()).and_then(|()| out.flush()) {
                        Ok(()) => 0,
                        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => die_of_sigpipe(),
                        Err(e) => {
                            report(&format!(
                                "hawkr: can't write to standard output: {}\n",
                                crate::io::strerror(&e)
                            ));
                            2
                        }
                    }
                }
                Err(reason) => {
                    // REASON is the same short name HAWKR_VM_STATS records.
                    report(&format!(
                        "hawkr: no bytecode listing: this program uses a feature the bytecode engine does not handle ({}), so hawkr would run it on the older engine\n",
                        reason.as_str()
                    ));
                    2
                }
            },
            Err(located) => {
                report_bytes(&crate::diagnostic::render_located(
                    &located.error,
                    located.span,
                    &parsed.units,
                    located.raw_message.as_deref(),
                ));
                2
            }
        }
    })
}

/// Hidden debugging aid: `hawkr --dump-ast [-f progfile]... | 'program'`
/// parses the program and prints the tree in the canonical dump format
/// (see `ast::dump_program`), which `tools/ast_check.py` compares with
/// pyawk's parse.  Several `-f` files are joined with newlines, as pyawk does.
fn dump_ast(args: &[Vec<u8>]) -> i32 {
    let parsed = match parse_args(args) {
        Ok(p) => p,
        Err(None) => return 0,
        Err(Some(msg)) => {
            report(&format!("hawkr: {msg}\n"));
            return 2;
        }
    };
    // The parser recurses too, so it also gets the big stack.
    on_big_stack(move |stack_size| {
        match crate::parser::parse_units_located(&parsed.units, stack_size) {
            Ok(program) => {
                let text = format!("{}\n", crate::ast::dump_program(&program));
                match write_stdout(text.as_bytes()) {
                    Ok(()) => 0,
                    Err(Some(msg)) => {
                        report(&format!("hawkr: {msg}\n"));
                        2
                    }
                    Err(None) => 0,
                }
            }
            Err(located) => {
                report_bytes(&crate::diagnostic::render_located(
                    &located.error,
                    located.span,
                    &parsed.units,
                    located.raw_message.as_deref(),
                ));
                2
            }
        }
    })
}
