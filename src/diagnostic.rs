//! Structured error locations, not yet wired to stderr.
//!
//! [`describe`] turns an [`Error`] and an optional [`Span`] into the
//! pieces a later message will print: kind, file, line, column, the
//! source line, and the input location.  The user-facing wording of
//! `Error` itself is unchanged.

use crate::error::Error;
use crate::source::{InputLocation, SourceMap, Span};

/// Whether the problem was found while reading the program or while
/// running it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Syntax,
    Runtime,
}

/// The pieces a later diagnostic can print.  Nothing here is shown to
/// the user yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub kind: Kind,
    /// `-f` file name, or `None` for a command-line program.
    pub file: Option<Vec<u8>>,
    /// 1-based line inside that file (or inside the command-line text).
    pub line: u32,
    pub column: u32,
    pub line_text: Vec<u8>,
    /// Present for a runtime error once input tracking has started.
    pub input: Option<InputLocation>,
}

/// Build a structured view of `error` at `span`.
///
/// A missing span still reports the kind and, for a syntax error, the
/// joined line number already stored on the error.  Column is then 1
/// and the source line is empty.
pub fn describe(
    error: &Error,
    span: Option<Span>,
    map: &SourceMap,
    input: Option<InputLocation>,
) -> Diagnostic {
    let kind = match error {
        Error::Syntax { .. } => Kind::Syntax,
        Error::Runtime(_) | Error::BrokenPipe => Kind::Runtime,
    };
    if let Some(span) = span {
        let pos = map.resolve(span);
        return Diagnostic {
            kind,
            file: pos.file,
            line: pos.line,
            column: pos.column,
            line_text: pos.line_text,
            input: match kind {
                Kind::Runtime => input,
                Kind::Syntax => None,
            },
        };
    }
    let line = match error {
        Error::Syntax { line: Some(n), .. } => *n,
        _ => 1,
    };
    Diagnostic {
        kind,
        file: None,
        line,
        column: 1,
        line_text: Vec::new(),
        input: match kind {
            Kind::Runtime => input,
            Kind::Syntax => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_span_keeps_the_syntax_line_from_the_error() {
        let err = Error::syntax("unterminated string", 3);
        let diag = describe(&err, None, &SourceMap::command_line(b"x"), None);
        assert_eq!(diag.kind, Kind::Syntax);
        assert_eq!(diag.line, 3);
        assert_eq!(diag.column, 1);
        assert!(diag.line_text.is_empty());
    }
}
