//! Output and input streams by name: `print > "file"`, `print | "cmd"`,
//! `getline < "file"`, `"cmd" | getline`, `close()`, `system()`.
//!
//! In AWK the file name or the command text *is* the handle: `print > "f"`
//! opens f once and keeps writing to it until `close("f")`.  So the streams
//! are kept in maps from name to open stream (pyawk's `IOManager`).
//!
//! Commands run through `/bin/sh -c`, as `system(3)` and `popen(3)` do.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, IsTerminal, Write};
use std::os::unix::ffi::OsStrExt; // `OsStr::from_bytes`: Unix names are bytes
use std::os::unix::process::ExitStatusExt; // `.signal()` on exit statuses
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};

use crate::ast::Redirect;
use crate::error::Error;
use crate::input::RecordReader;

/// The operating system's message for an I/O error, without the
/// " (os error 2)" that Rust appends: "No such file or directory".
pub fn strerror(e: &io::Error) -> String {
    let text = e.to_string();
    match text.find(" (os error") {
        Some(k) => text[..k].to_string(),
        None => text,
    }
}

/// A command's exit status the way awk reports it: the exit code, or
/// 256 + the signal number if a signal killed it (pyawk and gawk).
pub fn wait_status(status: ExitStatus) -> f64 {
    match (status.code(), status.signal()) {
        (Some(code), _) => code as f64,
        (None, Some(sig)) => (256 + sig) as f64,
        _ => 0.0,
    }
}

/// A shell command for `text` (`sh -c text`).
fn shell(text: &[u8]) -> Command {
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c").arg(OsStr::from_bytes(text));
    cmd
}

/// An open output: a file, or the input side of a command's pipe.
enum Output {
    File(BufWriter<File>),
    Pipe(Child, BufWriter<ChildStdin>),
}

impl Output {
    fn writer(&mut self) -> &mut dyn Write {
        match self {
            Output::File(w) => w,
            Output::Pipe(_, w) => w,
        }
    }
}

/// An open input for getline: a file, or a command's output.
struct Input {
    reader: RecordReader,
    child: Option<Child>,
}

/// Everything the program reads or writes besides the main input.
pub struct Io {
    /// Standard output, buffered: AWK programs print a lot, and one system
    /// call per line would be slow.  It is flushed before running a command
    /// and at the end.
    pub stdout: BufWriter<io::Stdout>,
    /// Standard output is a terminal: flush every write so that output
    /// appears as soon as it is printed (as C stdio's line buffering does).
    interactive: bool,
    /// `--unbuffered`: flush standard output after each print or printf,
    /// and flush a `|` pipe after each write.  File redirects stay buffered.
    unbuffered: bool,
    /// The one reader for standard input, shared by the main input and
    /// `getline < "-"` so that neither loses data the other buffered.
    pub stdin: Option<RecordReader>,
    outputs: HashMap<Vec<u8>, Output>,
    inputs: HashMap<Vec<u8>, Input>,
    /// The special names "/dev/stdout" and "/dev/stderr" (for output) and
    /// "-" and "/dev/stdin" (for getline) that the program has used since
    /// it last closed them.  They are never really opened, so they are not
    /// in `outputs` or `inputs`; this set lets `close()` tell "open"
    /// (returns 0) from "never opened" (returns -1), as pyawk does.
    specials_used: HashSet<Vec<u8>>,
    /// Name of the output whose close failed first in `close_all`, if any.
    /// The interpreter uses it to point a deferred write error at the print
    /// that last wrote that output.
    close_fail_name: Option<Vec<u8>>,
}

/// An empty file or command name is a fatal error, as in onetrue-awk, gawk
/// and pyawk (mawk quietly fails instead).  `what` is "print" or "getline".
fn check_name(name: &[u8], what: &str) -> Result<(), Error> {
    if name.is_empty() {
        let msg = if what == "getline" {
            "this getline has an empty file name"
        } else {
            "this output redirection has an empty file name"
        };
        return Err(Error::Runtime(msg.into()));
    }
    Ok(())
}

/// Error type for writes: a broken pipe (the reader went away) ends the
/// run quietly by SIGPIPE (`head` closing its input is not a mistake
/// worth reporting); anything else is "write error on NAME (reason)".
pub fn write_error(e: io::Error, name: &[u8]) -> Error {
    if e.kind() == io::ErrorKind::BrokenPipe {
        Error::BrokenPipe
    } else {
        {
            let mut text = b"can't write to ".to_vec();
            text.extend_from_slice(name);
            text.extend_from_slice(b": ");
            text.extend_from_slice(strerror(&e).as_bytes());
            Error::RuntimeBytes(text)
        }
    }
}

impl Default for Io {
    fn default() -> Self {
        Self::new()
    }
}

impl Io {
    pub fn new() -> Io {
        Io {
            stdout: BufWriter::with_capacity(64 * 1024, io::stdout()),
            interactive: io::stdout().is_terminal(),
            unbuffered: false,
            stdin: None,
            outputs: HashMap::new(),
            inputs: HashMap::new(),
            specials_used: HashSet::new(),
            close_fail_name: None,
        }
    }

    /// The shared standard-input reader, created on first use.
    pub fn stdin_reader(&mut self) -> &mut RecordReader {
        // `get_or_insert_with` fills the `Option` the first time only.
        self.stdin
            .get_or_insert_with(|| RecordReader::new(Box::new(io::stdin())))
    }

    /// Turn `--unbuffered` on or off.  The default is off.
    pub fn set_unbuffered(&mut self, on: bool) {
        self.unbuffered = on;
    }

    /// Write `data` to standard output.
    pub fn write_stdout(&mut self, data: &[u8]) -> Result<(), Error> {
        let mut result = self.stdout.write_all(data);
        // A terminal already flushes every write.  `--unbuffered` does the
        // same when stdout is a pipe or a file.
        if (self.interactive || self.unbuffered) && result.is_ok() {
            result = self.stdout.flush();
        }
        result.map_err(|e| write_error(e, b"standard output"))
    }

    /// Write `data` to the redirection `kind name`, opening it the first
    /// time.  "/dev/stdout" means standard output and "/dev/stderr"
    /// standard error.  "-" is an ordinary file name here, as in mawk and
    /// onetrue-awk (only gawk treats it as standard output); for getline it
    /// does mean standard input.
    pub fn write_to(&mut self, kind: Redirect, name: &[u8], data: &[u8]) -> Result<(), Error> {
        if !self.outputs.contains_key(name) {
            check_name(name, "print")?;
            match name {
                b"/dev/stdout" => {
                    self.specials_used.insert(name.to_vec());
                    return self.write_stdout(data);
                }
                b"/dev/stderr" => {
                    self.specials_used.insert(name.to_vec());
                    return self.write_stderr(data);
                }
                _ => {}
            }
            let out = self.open_output(kind, name)?;
            self.outputs.insert(name.to_vec(), out);
        }
        // `unwrap` is safe: the entry was just checked or inserted.
        let unbuffered = self.unbuffered;
        let out = self.outputs.get_mut(name).unwrap();
        out.writer()
            .write_all(data)
            .map_err(|e| write_error(e, name))?;
        // `--unbuffered` sends each `|` write on at once.  File redirects
        // stay buffered, as they are without the option.
        if unbuffered && matches!(out, Output::Pipe(_, _)) {
            out.writer().flush().map_err(|e| write_error(e, name))?;
        }
        Ok(())
    }

    /// Write `data` to standard error, which is not buffered.  Our own
    /// standard output is flushed first, to keep the two in a sensible
    /// order.  A failure (`2>/dev/full`) stops the program with status 2,
    /// as in mawk, onetrue-awk and gawk; the message itself is lost.
    pub(crate) fn write_stderr(&mut self, data: &[u8]) -> Result<(), Error> {
        let _ = self.stdout.flush();
        io::stderr()
            .write_all(data)
            .map_err(|e| write_error(e, b"/dev/stderr"))
    }

    /// Open the output `name` for `>` (truncate), `>>` (append) or `|`
    /// (a command run by the shell).  The special names are handled by
    /// the caller before this.
    fn open_output(&mut self, kind: Redirect, name: &[u8]) -> Result<Output, Error> {
        let fail = |e: io::Error| {
            let mut text = Vec::new();
            if matches!(kind, Redirect::Pipe) {
                text.extend_from_slice(b"can't start the command '");
                text.extend_from_slice(name);
                text.extend_from_slice(b"': ");
            } else {
                text.extend_from_slice(b"can't open ");
                text.extend_from_slice(name);
                text.extend_from_slice(b" for writing: ");
            }
            text.extend_from_slice(strerror(&e).as_bytes());
            Error::RuntimeBytes(text)
        };
        let path = OsStr::from_bytes(name);
        match kind {
            Redirect::Pipe => {
                self.flush_all()?;
                let mut child = shell(name).stdin(Stdio::piped()).spawn().map_err(fail)?;
                // `take()` moves the pipe out of the child, leaving `None`.
                let pipe = child.stdin.take().unwrap();
                Ok(Output::Pipe(child, BufWriter::new(pipe)))
            }
            Redirect::Append => {
                let f = OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(path)
                    .map_err(fail)?;
                Ok(Output::File(BufWriter::new(f)))
            }
            Redirect::Write => Ok(Output::File(BufWriter::new(
                File::create(path).map_err(fail)?,
            ))),
        }
    }

    /// The reader for `getline < name`; `None` if the file cannot be opened.
    /// "-" and "/dev/stdin" read standard input, through the reader the
    /// main input and plain getline use too, so the three see consecutive
    /// records (onetrue-awk; in mawk and gawk each name gets its own
    /// buffer and the first can swallow the whole pipe).
    pub fn input_file(&mut self, name: &[u8]) -> Result<Option<&mut RecordReader>, Error> {
        check_name(name, "getline")?;
        if name == b"-" || name == b"/dev/stdin" {
            self.specials_used.insert(name.to_vec());
            return Ok(Some(self.stdin_reader()));
        }
        if !self.inputs.contains_key(name) {
            let Ok(f) = File::open(OsStr::from_bytes(name)) else {
                return Ok(None);
            };
            // A directory opens, but reading it fails: treat it as a file
            // that cannot be read, so getline returns -1 (pyawk, whose
            // open() refuses directories; gawk and mawk also give -1).
            if f.metadata().is_ok_and(|m| m.is_dir()) {
                return Ok(None);
            }
            let input = Input {
                reader: RecordReader::new(Box::new(f)),
                child: None,
            };
            self.inputs.insert(name.to_vec(), input);
        }
        Ok(self.inputs.get_mut(name).map(|i| &mut i.reader))
    }

    /// The reader for `cmd | getline`, starting the command the first time.
    pub fn input_cmd(&mut self, cmd: &[u8]) -> Result<&mut RecordReader, Error> {
        if !self.inputs.contains_key(cmd) {
            check_name(cmd, "getline")?;
            self.flush_all()?;
            let mut child = shell(cmd).stdout(Stdio::piped()).spawn().map_err(|e| {
                let mut text = b"can't start the command '".to_vec();
                text.extend_from_slice(cmd);
                text.extend_from_slice(b"': ");
                text.extend_from_slice(strerror(&e).as_bytes());
                Error::RuntimeBytes(text)
            })?;
            let pipe = child.stdout.take().unwrap();
            let input = Input {
                reader: RecordReader::new(Box::new(pipe)),
                child: Some(child),
            };
            self.inputs.insert(cmd.to_vec(), input);
        }
        Ok(&mut self.inputs.get_mut(cmd).unwrap().reader)
    }

    /// `close(name)`: the command's exit status, 0 for a file, -1 if
    /// nothing by that name is open.
    ///
    /// Our own pending standard output is *not* flushed first (mawk and
    /// onetrue-awk don't either; gawk does), so a command's output can come
    /// before lines printed after starting it.  Starting a command does
    /// flush everything, so lines printed before it always come first.
    ///
    /// Output still in a file's buffer is written now; if that fails (a
    /// full disk, say) the data is lost, so it is an error, "write error on
    /// NAME", as in gawk, mawk and onetrue-awk.  A command that stopped
    /// reading is not an error: its exit status is the answer.
    ///
    /// The special names are never really opened (see `specials_used`).
    /// Closing one the program used returns 0, as in all three reference
    /// awks: "/dev/stdout" and "/dev/stderr" are flushed but stay usable
    /// (gawk; mawk and onetrue-awk really close the descriptor and lose
    /// later output); "-" and "/dev/stdin" use up standard input, which
    /// cannot be reopened, so later reads of it find nothing.  A special
    /// name never used returns -1 like any other name not open (gawk).
    pub fn close(&mut self, name: &[u8]) -> Result<f64, Error> {
        if self.specials_used.remove(name) {
            match name {
                b"/dev/stdout" => self.stdout.flush().map_err(|e| write_error(e, name))?,
                b"/dev/stderr" => io::stderr().flush().map_err(|e| write_error(e, name))?,
                _ => self.stdin_reader().use_up(),
            }
            return Ok(0.0);
        }
        let mut status = -1.0;
        if let Some(out) = self.outputs.remove(name) {
            status = match out {
                Output::File(mut w) => {
                    w.flush().map_err(|e| write_error(e, name))?;
                    0.0
                }
                Output::Pipe(mut child, mut w) => {
                    let _ = w.flush();
                    drop(w); // closing the pipe lets the command see end of input
                    child.wait().map(wait_status).unwrap_or(-1.0)
                }
            };
        }
        if let Some(input) = self.inputs.remove(name) {
            drop(input.reader);
            status = match input.child {
                Some(mut child) => child.wait().map(wait_status).unwrap_or(-1.0),
                None => 0.0,
            };
        }
        Ok(status)
    }

    /// `system(cmd)`: run a command, after flushing our own output so that
    /// the two appear in order.
    pub fn system(&mut self, cmd: &[u8]) -> Result<f64, Error> {
        self.flush_all()?;
        Ok(match shell(cmd).status() {
            Ok(status) => wait_status(status),
            Err(_) => -1.0,
        })
    }

    /// Flush standard output; 0, or -1 if the system refused (a full
    /// disk, say).  The program carries on, as in mawk and onetrue-awk, and
    /// the same failure at exit then ends it with status 2.  A broken pipe
    /// ends the run (SIGPIPE).
    fn flush_stdout(&mut self) -> Result<f64, Error> {
        match self.stdout.flush() {
            Ok(()) => Ok(0.0),
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Err(Error::BrokenPipe),
            Err(_) => Ok(-1.0),
        }
    }

    /// `fflush()` and `fflush("")`, and the flush before starting a
    /// command: flush standard output and every open output file or
    /// command.  The result is standard output's (see `flush_stdout`); an
    /// output file or command that cannot be flushed stops the program
    /// with "write error on NAME", status 2 (onetrue-awk and gawk; mawk
    /// returns -1).
    pub fn flush_all(&mut self) -> Result<f64, Error> {
        let status = self.flush_stdout()?;
        // `iter_mut` gives (name, stream) pairs that can be changed.
        for (name, out) in self.outputs.iter_mut() {
            out.writer().flush().map_err(|e| write_error(e, name))?;
        }
        Ok(status)
    }

    /// `fflush(name)`: 0 if `name` is an open output, flushed; -1 if it is
    /// not open for output (input files and commands included; mawk and
    /// gawk).  If the flush fails, standard output gives -1 and the program
    /// carries on; "/dev/stderr", a file or a command stops the program
    /// with "write error on NAME".
    pub fn flush(&mut self, name: &[u8]) -> Result<f64, Error> {
        match name {
            b"/dev/stdout" => self.flush_stdout(),
            b"/dev/stderr" => {
                io::stderr().flush().map_err(|e| write_error(e, name))?;
                Ok(0.0)
            }
            _ => match self.outputs.get_mut(name) {
                None => Ok(-1.0),
                Some(out) => {
                    out.writer().flush().map_err(|e| write_error(e, name))?;
                    Ok(0.0)
                }
            },
        }
    }

    /// The end of the run: close every stream, then flush standard output.
    /// Commands are closed (and waited for) before our own buffered output
    /// is flushed, so a command's output comes first (mawk and gawk;
    /// onetrue-awk flushes first).  Everything is closed even if one fails;
    /// then the first failure is returned.  A command's exit status is not
    /// a failure.
    pub fn close_all(&mut self) -> Result<(), Error> {
        let mut first_error = None;
        self.close_fail_name = None;
        // Collect the names first: closing changes the maps being walked.
        let mut names: Vec<Vec<u8>> = self.outputs.keys().cloned().collect();
        names.extend(self.inputs.keys().cloned());
        for name in names {
            if let Err(e) = self.close(&name) {
                // Keep the first error, and the output it belongs to.
                if first_error.is_none() {
                    self.close_fail_name = Some(name);
                    first_error = Some(e);
                }
            }
        }
        // Our last output could not be written (a full disk, say):
        // onetrue-awk, gawk and pyawk report it and exit with status 2.
        // That error replaces any earlier file-close failure, so the saved
        // file name must not be used for the stdout message.
        if let Err(e) = self.stdout.flush() {
            self.close_fail_name = None;
            return Err(match e.kind() {
                io::ErrorKind::BrokenPipe => Error::BrokenPipe,
                _ => Error::Runtime(format!("can't write to standard output: {}", strerror(&e))),
            });
        }
        match first_error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// The output whose close failed first in the last `close_all`, if one did.
    pub fn close_fail_name(&self) -> Option<&[u8]> {
        self.close_fail_name.as_deref()
    }
}
