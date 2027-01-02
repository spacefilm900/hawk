//! The one error type every stage of hawkr reports problems with.
//!
//! Rust has no exceptions.  A function that can fail returns
//! `Result<T, Error>`, and callers pass errors upwards with the `?` operator
//! (see DESIGN.md, "Errors").  `cli::main` prints the full diagnostic and
//! exits with status 2.

use std::borrow::Cow;
use std::fmt;

/// What went wrong.  `#[derive(...)]` asks the compiler to write the
/// standard `Debug` (developer printing) and `PartialEq` (==) code for us.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// Bad program text, found by the lexer or the parser.  `line` is the
    /// 1-based joined source line, when the error belongs to one.  The
    /// printed diagnostic uses the file-local line and column instead.
    Syntax { msg: String, line: Option<u32> },
    /// A fatal problem while the program runs.  The text is the sentence
    /// after `error at line L, column C:`, or a one-line I/O message.
    Runtime(String),
    /// A runtime message that keeps bytes which are not valid UTF-8, such
    /// as a file name containing `0xff`.
    RuntimeBytes(Vec<u8>),
    /// The reader of our output went away (e.g. `hawkr ... | head`, or
    /// `print | "head -1"`): the run ends quietly by the SIGPIPE signal,
    /// as a C awk's does (see `cli::die_of_sigpipe`).
    BrokenPipe,
}

impl Error {
    /// Shorthand for a syntax error on a known line.
    pub fn syntax(msg: impl Into<String>, line: u32) -> Error {
        // `impl Into<String>` accepts anything convertible to a String
        // (a `&str` literal or an owned `String`), so callers need no `.to_string()`.
        Error::Syntax {
            msg: msg.into(),
            line: Some(line),
        }
    }

    /// A syntax error that belongs to no particular line.
    pub fn syntax_no_line(msg: impl Into<String>) -> Error {
        Error::Syntax {
            msg: msg.into(),
            line: None,
        }
    }

    /// The sentence stored on the error, without the `hawkr:` prefix.
    /// Bytes that are not valid UTF-8 are shown with the replacement character.
    pub fn message(&self) -> Cow<'_, str> {
        match self {
            Error::Syntax { msg, .. } | Error::Runtime(msg) => Cow::Borrowed(msg),
            Error::RuntimeBytes(msg) => String::from_utf8_lossy(msg),
            Error::BrokenPipe => Cow::Borrowed("broken pipe"),
        }
    }

    /// The message bytes written to stderr.  Invalid bytes stay unchanged.
    pub fn message_bytes(&self) -> &[u8] {
        match self {
            Error::Syntax { msg, .. } | Error::Runtime(msg) => msg.as_bytes(),
            Error::RuntimeBytes(msg) => msg,
            Error::BrokenPipe => b"broken pipe",
        }
    }
}

/// `Display` is the trait behind `{}` in format strings.  The command line
/// prints a fuller diagnostic; this is the first line without a column,
/// used when a caller only has the error value.
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Syntax { msg, line: Some(n) } => {
                write!(f, "syntax error at line {n}: {msg}")
            }
            Error::Syntax { msg, line: None } => write!(f, "syntax error: {msg}"),
            Error::Runtime(msg) => write!(f, "{msg}"),
            Error::RuntimeBytes(msg) => write!(f, "{}", String::from_utf8_lossy(msg)),
            Error::BrokenPipe => write!(f, "broken pipe"),
        }
    }
}

/// Makes `Error` a standard Rust error (the trait's methods all have
/// defaults), so library callers can box it as `Box<dyn std::error::Error>`
/// or wrap it as the source of their own errors.
impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_match_pyawk() {
        assert_eq!(
            Error::syntax("unterminated string", 3).to_string(),
            "syntax error at line 3: unterminated string"
        );
        assert_eq!(
            Error::Syntax {
                msg: "x".into(),
                line: None
            }
            .to_string(),
            "syntax error: x"
        );
        assert_eq!(
            Error::Runtime("division by zero".into()).to_string(),
            "division by zero"
        );
    }

    #[test]
    fn runtime_bytes_message_returns_the_stored_text() {
        let err = Error::RuntimeBytes(b"can't write to out: disk full".to_vec());
        assert_eq!(err.message(), "can't write to out: disk full");
        assert_eq!(err.message_bytes(), b"can't write to out: disk full");

        let raw = Error::RuntimeBytes(b"can't read input file caf\xff: Is a directory".to_vec());
        assert_eq!(
            raw.message(),
            "can't read input file caf\u{FFFD}: Is a directory"
        );
        assert_eq!(
            raw.message_bytes(),
            b"can't read input file caf\xff: Is a directory"
        );
    }

    #[test]
    fn is_a_standard_error() {
        // `Box<dyn std::error::Error>` is Rust's "any error" type; `?`
        // converts into it only for types that implement the trait.
        fn fails() -> Result<(), Box<dyn std::error::Error>> {
            Err(Error::Runtime("boom".into()))?
        }
        assert_eq!(fails().unwrap_err().to_string(), "boom");
    }
}
