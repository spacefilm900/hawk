//! Printed error messages.
//!
//! [`describe`] turns an error and a span into the pieces of a diagnostic.
//! [`render`] turns those pieces into the bytes written to stderr.
//! The source line is indented by 4 spaces, and the `^` sits under the
//! character column.  A missing span prints the first line without a
//! column and without the source or caret lines.

use crate::error::Error;
use crate::source::{InputLocation, Phase, SourceMap, Span};

/// Whether the problem was found while reading the program or while
/// running it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Syntax,
    Runtime,
}

/// The pieces a diagnostic prints.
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
    /// False when there was no span: the first line then has no column,
    /// and the source and caret lines are left out.
    pub placed: bool,
}

/// Build a structured view of `error` at `span`.
///
/// A missing span keeps a syntax error's stored line when there is one,
/// and otherwise leaves the location unset rather than inventing line 1.
pub fn describe(
    error: &Error,
    span: Option<Span>,
    map: &SourceMap,
    input: Option<InputLocation>,
) -> Diagnostic {
    let kind = match error {
        Error::Syntax { .. } => Kind::Syntax,
        Error::Runtime(_) | Error::RuntimeBytes(_) | Error::BrokenPipe => Kind::Runtime,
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
            placed: true,
        };
    }
    let line = match error {
        Error::Syntax { line: Some(n), .. } => *n,
        _ => 0,
    };
    Diagnostic {
        kind,
        file: None,
        line,
        column: 0,
        line_text: Vec::new(),
        input: match kind {
            Kind::Runtime => input,
            Kind::Syntax => None,
        },
        placed: false,
    }
}

/// How a message should be printed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// `hawkr: syntax error ...` plus source and caret when placed.
    Syntax,
    /// `hawkr: error ...` plus the input line, source and caret.
    Runtime,
    /// `hawkr: warning ...` plus source and caret when placed.
    Warning,
    /// One line, already complete after `hawkr: `.
    Plain,
    /// The internal-error form, with the report request on the next line.
    Internal,
}

/// Classify a runtime message.  Main-input and standard-output failures
/// have no program location.  Internal checks name themselves.
pub fn runtime_shape(msg: &str) -> Shape {
    if msg.starts_with("internal error:") {
        Shape::Internal
    } else if msg.starts_with("can't read ") || msg.starts_with("can't write to standard output:") {
        Shape::Plain
    } else {
        Shape::Runtime
    }
}

/// The approved hint for a message, if that message has one.
pub fn hint_for(msg: &str) -> Option<String> {
    if msg == "this string has no closing \"" {
        Some("a string must end on the line where it starts; use \\n for a line break".into())
    } else if msg == "this regular expression has no closing /" {
        Some("to match a / inside it, write \\/".into())
    } else if msg.starts_with("the program ended before the '{'") {
        Some("add a '}' to close it".into())
    } else if msg == "the program is nested too deeply to read" {
        Some("move some of the inner parts into functions".into())
    } else if msg.contains("is an array, so it can't be used as a single value") {
        Some("use an element such as a[\"key\"], or loop over it with for (k in a)".into())
    } else if msg.contains("is an array, so it can't be given a single value") {
        Some("assign to an element instead, such as a[\"key\"] = 2".into())
    } else if msg.contains("already holds a single value, so it can't be used as an array") {
        Some("use a different name for the array".into())
    } else if msg == "this expression is nested too deeply to work out" {
        Some("split it into smaller steps using variables".into())
    } else if msg.ends_with("there is a ')' with no '(' before it") {
        Some("to match a ) itself, write \\)".into())
    } else if msg.ends_with("there is nothing on one side of a '|'") {
        Some("to match a | itself, write \\|".into())
    } else if msg.ends_with("'*' has nothing before it to repeat") {
        Some("to match a * itself, write \\*".into())
    } else if msg.ends_with("'+' has nothing before it to repeat") {
        Some("to match a + itself, write \\+".into())
    } else if msg.ends_with("'?' has nothing before it to repeat") {
        Some("to match a ? itself, write \\?".into())
    } else if msg.ends_with("'{' has nothing before it to repeat") {
        Some("to match a { itself, write \\{".into())
    } else if msg.ends_with("a '(' is never closed") {
        Some("add a ')', or write \\( to match a ( itself".into())
    } else if msg.contains("the second number is smaller than the first") {
        Some("write {2,3}".into())
    } else if msg.ends_with("a range can't end with a class such as [:digit:]") {
        Some("list them separately, as in [a[:digit:]]".into())
    } else if msg.contains("runs backwards") {
        Some(reversed_range_hint(msg))
    } else if msg.ends_with("it is too big for hawkr to handle") {
        Some("use smaller repeat counts".into())
    } else if msg == "this output redirection has an empty file name"
        || msg == "this getline has an empty file name"
    {
        Some("check that the variable holding the file name has a value".into())
    } else {
        None
    }
}

/// `the range 9-0 runs backwards` hints `write 0-9`.
fn reversed_range_hint(msg: &str) -> String {
    let Some(rest) = msg.split("the range ").nth(1) else {
        return "write a-z".into();
    };
    let Some(range) = rest.strip_suffix(" runs backwards") else {
        return "write a-z".into();
    };
    format!("write {}", reverse_range(range))
}

/// Reverse `LO-HI`, including a `-` that is itself one end of the range.
fn reverse_range(range: &str) -> String {
    if let Some(hi) = range.strip_prefix("--") {
        return format!("{hi}--");
    }
    if range.starts_with('-') && range.len() > 1 {
        let hi = &range[2.min(range.len())..];
        return format!("{hi}--");
    }
    if let Some(lo) = range.strip_suffix("--") {
        return format!("--{lo}");
    }
    if let Some((lo, hi)) = range.split_once('-') {
        return format!("{hi}-{lo}");
    }
    range.to_string()
}

/// Render one diagnostic as the bytes written to stderr, including the
/// final newline.  `hint` is printed last, starting at column 1.
pub fn render(shape: Shape, msg: &str, diag: Option<&Diagnostic>, hint: Option<&str>) -> Vec<u8> {
    render_bytes(shape, msg.as_bytes(), diag, hint)
}

/// Render a diagnostic whose message may contain bytes that are not UTF-8.
pub fn render_bytes(
    shape: Shape,
    msg: &[u8],
    diag: Option<&Diagnostic>,
    hint: Option<&str>,
) -> Vec<u8> {
    let mut out = Vec::new();
    match shape {
        Shape::Plain => {
            out.extend_from_slice(b"hawkr: ");
            out.extend_from_slice(msg);
            out.push(b'\n');
        }
        Shape::Internal => {
            out.extend_from_slice(b"hawkr: ");
            out.extend_from_slice(msg);
            out.push(b'\n');
            out.extend_from_slice(
                b"This is a bug in hawkr. Please report it, with the program that caused it, at https://github.com/spacefilm900/hawkr/issues\n",
            );
        }
        Shape::Syntax | Shape::Runtime | Shape::Warning => {
            let word = match shape {
                Shape::Syntax => "syntax error",
                Shape::Warning => "warning",
                _ => "error",
            };
            out.extend_from_slice(b"hawkr: ");
            out.extend_from_slice(word.as_bytes());
            if let Some(d) = diag {
                if let Some(file) = &d.file {
                    out.extend_from_slice(b" in ");
                    out.extend_from_slice(file);
                }
                if d.placed {
                    out.extend_from_slice(
                        format!(" at line {}, column {}: ", d.line, d.column).as_bytes(),
                    );
                } else if d.line > 0 {
                    out.extend_from_slice(format!(" at line {}: ", d.line).as_bytes());
                } else {
                    out.extend_from_slice(b": ");
                }
            } else {
                out.extend_from_slice(b": ");
            }
            out.extend_from_slice(msg);
            out.push(b'\n');
            if shape == Shape::Runtime
                && let Some(d) = diag
                && let Some(input) = &d.input
            {
                out.extend_from_slice(b"    ");
                out.extend_from_slice(&input_line(input));
                out.push(b'\n');
            }
            if let Some(d) = diag
                && d.placed
            {
                out.extend_from_slice(b"    ");
                out.extend_from_slice(&d.line_text);
                out.push(b'\n');
                // Four spaces for the source indent, then one space per
                // character before the column.  A tab counts as one column,
                // the same rule the lexer uses.
                out.extend_from_slice(b"    ");
                // Keep tabs from the source prefix so a terminal expands
                // them the same way on the caret line.  Other characters
                // become one space, matching the lexer's column rule.
                let mut seen = 0u32;
                let mut i = 0usize;
                while seen + 1 < d.column && i < d.line_text.len() {
                    let n = crate::charset::char_len(&d.line_text, i).max(1);
                    if d.line_text[i] == b'\t' {
                        out.push(b'\t');
                    } else {
                        out.push(b' ');
                    }
                    i += n;
                    seen += 1;
                }
                while seen + 1 < d.column {
                    out.push(b' ');
                    seen += 1;
                }
                out.extend_from_slice(b"^\n");
            }
        }
    }
    if let Some(hint) = hint {
        out.extend_from_slice(b"hint: ");
        out.extend_from_slice(hint.as_bytes());
        out.push(b'\n');
    }
    out
}

fn input_line(input: &InputLocation) -> Vec<u8> {
    match input.phase {
        Phase::Begin => b"before reading any input".to_vec(),
        Phase::End => b"after reading all the input".to_vec(),
        Phase::Main => {
            let mut line = format!("while reading record {} of ", input.record).into_bytes();
            match &input.file {
                Some(name) => line.extend_from_slice(name),
                None => line.extend_from_slice(b"standard input"),
            }
            line
        }
    }
}

/// Render a syntax or runtime error, choosing the shape from the error.
pub fn render_error(
    error: &Error,
    span: Option<Span>,
    map: &SourceMap,
    input: Option<InputLocation>,
) -> Vec<u8> {
    let msg = error.message_bytes();
    let text = String::from_utf8_lossy(msg);
    let shape = match error {
        Error::Syntax { .. } => Shape::Syntax,
        Error::BrokenPipe => Shape::Plain,
        Error::Runtime(_) | Error::RuntimeBytes(_) => {
            let shape = runtime_shape(&text);
            // A getline read failure uses the same words as a main-input
            // failure, but it has a program location.  Keep that location.
            if shape == Shape::Plain && span.is_some() && text.starts_with("can't read input file ")
            {
                Shape::Runtime
            } else {
                shape
            }
        }
    };
    let diag = match shape {
        Shape::Syntax | Shape::Runtime | Shape::Warning => Some(describe(error, span, map, input)),
        Shape::Plain | Shape::Internal => None,
    };
    let hint = hint_for(&text);
    render_bytes(shape, msg, diag.as_ref(), hint.as_deref())
}

/// Render a located syntax error, preferring raw message bytes when present.
pub fn render_located(
    error: &Error,
    span: Option<Span>,
    map: &SourceMap,
    raw_message: Option<&[u8]>,
) -> Vec<u8> {
    let Some(raw) = raw_message else {
        return render_error(error, span, map, None);
    };
    let diag = describe(error, span, map, None);
    render_bytes(Shape::Syntax, raw, Some(&diag), None)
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
        assert!(!diag.placed);
        assert!(diag.line_text.is_empty());
    }

    #[test]
    fn caret_sits_under_the_column() {
        let err = Error::syntax("unexpected ')'", 1);
        let map = SourceMap::command_line(b"BEGIN { print ) }");
        let text = render_error(
            &err,
            Some(Span {
                unit: 0,
                line: 1,
                column: 15,
            }),
            &map,
            None,
        );
        assert_eq!(
            String::from_utf8(text).unwrap(),
            "hawkr: syntax error at line 1, column 15: unexpected ')'\n    BEGIN { print ) }\n                  ^\n"
        );
    }
}
