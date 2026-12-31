//! The structured error view is internal: it must not change stderr.
//! These tests call the library API directly.

use hawkr::error::Error;
use hawkr::source::{InputLocation, Phase, SourceMap, SourceUnit, Span};

#[test]
fn syntax_diagnostic_names_the_f_file_and_the_source_line() {
    let map = SourceMap::from_units(vec![
        SourceUnit {
            name: Some(b"a.awk".to_vec()),
            text: b"BEGIN { x = 1 }".to_vec(),
        },
        SourceUnit {
            name: Some(b"b.awk".to_vec()),
            text: b"BEGIN { x = }".to_vec(),
        },
    ]);
    let err = Error::syntax("unexpected token, found '}'", 2);
    let diag = hawkr::diagnostic::describe(
        &err,
        Some(Span {
            unit: 1,
            line: 2,
            column: 13,
        }),
        &map,
        None,
    );
    assert_eq!(diag.kind, hawkr::diagnostic::Kind::Syntax);
    assert_eq!(diag.file.as_deref(), Some(&b"b.awk"[..]));
    assert_eq!(diag.line, 1);
    assert_eq!(diag.column, 13);
    assert_eq!(diag.line_text, b"BEGIN { x = }");
    assert!(diag.input.is_none());
    // The existing message text is unchanged.
    assert_eq!(
        err.to_string(),
        "syntax error at source line 2: unexpected token, found '}'"
    );
}

#[test]
fn runtime_diagnostic_includes_the_input_location() {
    let map = SourceMap::command_line(b"{ print 1 / 0 }");
    let err = Error::Runtime("division by zero".into());
    let input = InputLocation {
        file: Some(b"data.txt".to_vec()),
        record: 4,
        phase: Phase::Main,
    };
    let diag = hawkr::diagnostic::describe(
        &err,
        Some(Span {
            unit: 0,
            line: 1,
            column: 11,
        }),
        &map,
        Some(input.clone()),
    );
    assert_eq!(diag.kind, hawkr::diagnostic::Kind::Runtime);
    assert_eq!(diag.file, None);
    assert_eq!(diag.line, 1);
    assert_eq!(diag.column, 11);
    assert_eq!(diag.line_text, b"{ print 1 / 0 }");
    assert_eq!(diag.input, Some(input));
    assert_eq!(err.to_string(), "division by zero");
}
