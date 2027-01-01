//! Source positions and the map of program units.
//!
//! A program comes from the command line or from one or more `-f` files.
//! The parser sees those files joined with newlines, as other awks do.
//! This module keeps each original unit, so an error message can name the
//! file, the line within that file and the column, and show the text of
//! that line.
//!
//! Columns follow the same rule as [`crate::lexer::Token`]: they count
//! characters from 1, and a tab counts as one.

/// One piece of program text: the command-line program, or one `-f` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceUnit {
    /// File name for a `-f` file (`-` when the program is read from
    /// standard input).  `None` for a command-line program.
    pub name: Option<Vec<u8>>,
    /// The unit's own bytes, before joining.
    pub text: Vec<u8>,
}

/// Where the interpreter is in the BEGIN / main / END cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// BEGIN actions, before any input record.
    Begin,
    /// Pattern-action rules, while input is being read.
    Main,
    /// END actions, after input is finished.
    End,
}

/// Input position the user cannot overwrite by assigning NR, FNR or FILENAME.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputLocation {
    /// Current input file name, or `None` for standard input.
    pub file: Option<Vec<u8>>,
    /// Record number within the current file (internal FNR).
    pub record: u64,
    pub phase: Phase,
}

/// A position in the joined program text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    /// Index into [`SourceMap::units`].
    pub unit: u32,
    /// 1-based line in the *joined* text (the number existing messages use).
    pub line: u32,
    /// 1-based character column on that line.
    pub column: u32,
}

/// Where a span sits once the joined line is turned back into a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPos {
    /// `-f` file name, or `None` for a command-line program.
    pub file: Option<Vec<u8>>,
    /// 1-based line inside that unit.
    pub line: u32,
    pub column: u32,
    /// The text of that source line, without the trailing newline.
    pub line_text: Vec<u8>,
}

/// Spans of AST nodes, looked up by the node's address.
///
/// The expression and statement enums cannot grow a span field: existing
/// tests build those nodes by hand and compare them.  The parser therefore
/// records a span for each node it creates, and after the tree is finished
/// this table maps each node's address to that span.  The addresses stay
/// valid for as long as the `Program` is alive and is not moved out of.
#[derive(Debug, Clone, Default)]
pub struct SpanIndex {
    exprs: std::collections::HashMap<usize, Span>,
    stmts: std::collections::HashMap<usize, Span>,
    /// Span of `>`, `>>` or `|` on a print or printf.
    redirects: std::collections::HashMap<usize, Span>,
    /// Span of `<` or `|` on a getline.
    getlines: std::collections::HashMap<usize, Span>,
}

impl SpanIndex {
    pub fn insert_expr(&mut self, expr: &crate::ast::Expr, span: Span) {
        self.exprs
            .insert(expr as *const crate::ast::Expr as usize, span);
    }

    pub fn insert_stmt(&mut self, stmt: &crate::ast::Stmt, span: Span) {
        self.stmts
            .insert(stmt as *const crate::ast::Stmt as usize, span);
    }

    pub fn expr(&self, expr: &crate::ast::Expr) -> Option<Span> {
        self.exprs
            .get(&(expr as *const crate::ast::Expr as usize))
            .copied()
    }

    pub fn stmt(&self, stmt: &crate::ast::Stmt) -> Option<Span> {
        self.stmts
            .get(&(stmt as *const crate::ast::Stmt as usize))
            .copied()
    }

    pub fn insert_redirect(&mut self, stmt: &crate::ast::Stmt, span: Span) {
        self.redirects
            .insert(stmt as *const crate::ast::Stmt as usize, span);
    }

    pub fn redirect(&self, stmt: &crate::ast::Stmt) -> Option<Span> {
        self.redirects
            .get(&(stmt as *const crate::ast::Stmt as usize))
            .copied()
    }

    pub fn insert_getline(&mut self, expr: &crate::ast::Expr, span: Span) {
        self.getlines
            .insert(expr as *const crate::ast::Expr as usize, span);
    }

    pub fn getline(&self, expr: &crate::ast::Expr) -> Option<Span> {
        self.getlines
            .get(&(expr as *const crate::ast::Expr as usize))
            .copied()
    }
}

/// Copy spans from `original` onto the cloned tree, whose nodes have new
/// addresses.  Both trees are walked in the same order.
pub fn reindex_clone(original: &crate::ast::Program, cloned: &crate::ast::Program) -> SpanIndex {
    let mut index = SpanIndex::default();
    for (a, b) in original.begin.iter().zip(cloned.begin.iter()) {
        copy_stmts(original, a, b, &mut index);
    }
    for (a, b) in original.rules.iter().zip(cloned.rules.iter()) {
        if let (Some(x), Some(y)) = (&a.pattern, &b.pattern) {
            copy_expr(original, x, y, &mut index);
        }
        if let (Some(x), Some(y)) = (&a.end, &b.end) {
            copy_expr(original, x, y, &mut index);
        }
        if let (Some(x), Some(y)) = (&a.action, &b.action) {
            copy_stmts(original, x, y, &mut index);
        }
    }
    for (a, b) in original.end.iter().zip(cloned.end.iter()) {
        copy_stmts(original, a, b, &mut index);
    }
    for (a, b) in original.functions.iter().zip(cloned.functions.iter()) {
        copy_stmts(original, &a.body, &b.body, &mut index);
    }
    index
}

fn copy_stmts(
    original: &crate::ast::Program,
    a: &[crate::ast::Stmt],
    b: &[crate::ast::Stmt],
    index: &mut SpanIndex,
) {
    for (x, y) in a.iter().zip(b.iter()) {
        copy_stmt(original, x, y, index);
    }
}

fn copy_stmt(
    original: &crate::ast::Program,
    a: &crate::ast::Stmt,
    b: &crate::ast::Stmt,
    index: &mut SpanIndex,
) {
    use crate::ast::Stmt;
    match (a, b) {
        (Stmt::Block(x), Stmt::Block(y)) => copy_stmts(original, x, y, index),
        (Stmt::Expr(x), Stmt::Expr(y)) => copy_expr(original, x, y, index),
        (
            Stmt::Print {
                args: xa,
                redirect: xr,
            }
            | Stmt::Printf {
                args: xa,
                redirect: xr,
            },
            Stmt::Print {
                args: ya,
                redirect: yr,
            }
            | Stmt::Printf {
                args: ya,
                redirect: yr,
            },
        ) => {
            for (x, y) in xa.iter().zip(ya.iter()) {
                copy_expr(original, x, y, index);
            }
            if let (Some((_, x)), Some((_, y))) = (xr, yr) {
                copy_expr(original, x, y, index);
            }
            if let Some(span) = original.redirect_span(a) {
                index.insert_redirect(b, span);
            }
        }
        (
            Stmt::If {
                test: xt,
                then: xa,
                orelse: xo,
            },
            Stmt::If {
                test: yt,
                then: ya,
                orelse: yo,
            },
        ) => {
            copy_expr(original, xt, yt, index);
            copy_stmt(original, xa, ya, index);
            if let (Some(x), Some(y)) = (xo, yo) {
                copy_stmt(original, x, y, index);
            }
        }
        (Stmt::While { test: xt, body: xb }, Stmt::While { test: yt, body: yb }) => {
            copy_expr(original, xt, yt, index);
            copy_stmt(original, xb, yb, index);
        }
        (Stmt::DoWhile { body: xb, test: xt }, Stmt::DoWhile { body: yb, test: yt }) => {
            copy_stmt(original, xb, yb, index);
            copy_expr(original, xt, yt, index);
        }
        (
            Stmt::For {
                init: xi,
                test: xt,
                step: xs,
                body: xb,
            },
            Stmt::For {
                init: yi,
                test: yt,
                step: ys,
                body: yb,
            },
        ) => {
            if let (Some(x), Some(y)) = (xi, yi) {
                copy_stmt(original, x, y, index);
            }
            if let (Some(x), Some(y)) = (xt, yt) {
                copy_expr(original, x, y, index);
            }
            if let (Some(x), Some(y)) = (xs, ys) {
                copy_stmt(original, x, y, index);
            }
            copy_stmt(original, xb, yb, index);
        }
        (Stmt::ForIn { body: xb, .. }, Stmt::ForIn { body: yb, .. }) => {
            copy_stmt(original, xb, yb, index);
        }
        (Stmt::Exit(x) | Stmt::Return(x), Stmt::Exit(y) | Stmt::Return(y)) => {
            if let (Some(x), Some(y)) = (x, y) {
                copy_expr(original, x, y, index);
            }
        }
        (Stmt::Delete { subs: xs, .. }, Stmt::Delete { subs: ys, .. }) => {
            if let (Some(x), Some(y)) = (xs, ys) {
                for (a, b) in x.iter().zip(y.iter()) {
                    copy_expr(original, a, b, index);
                }
            }
        }
        _ => {}
    }
    if let Some(span) = original.stmt_span(a) {
        index.insert_stmt(b, span);
    }
}

fn copy_expr(
    original: &crate::ast::Program,
    a: &crate::ast::Expr,
    b: &crate::ast::Expr,
    index: &mut SpanIndex,
) {
    use crate::ast::Expr;
    match (a, b) {
        (Expr::Index(_, xs), Expr::Index(_, ys))
        | (Expr::Group(xs), Expr::Group(ys))
        | (Expr::Call(_, xs), Expr::Call(_, ys))
        | (Expr::UserCall(_, xs), Expr::UserCall(_, ys))
        | (Expr::In(xs, _), Expr::In(ys, _)) => {
            for (x, y) in xs.iter().zip(ys.iter()) {
                copy_expr(original, x, y, index);
            }
        }
        (Expr::Field(x), Expr::Field(y))
        | (Expr::Unary(_, x), Expr::Unary(_, y))
        | (Expr::IncDec { target: x, .. }, Expr::IncDec { target: y, .. }) => {
            copy_expr(original, x, y, index);
        }
        (Expr::Assign(_, x1, x2), Expr::Assign(_, y1, y2))
        | (Expr::Or(x1, x2), Expr::Or(y1, y2))
        | (Expr::And(x1, x2), Expr::And(y1, y2))
        | (Expr::Compare(_, x1, x2), Expr::Compare(_, y1, y2))
        | (Expr::Concat(x1, x2), Expr::Concat(y1, y2))
        | (Expr::Binary(_, x1, x2), Expr::Binary(_, y1, y2))
        | (
            Expr::Match {
                left: x1,
                regex: x2,
                ..
            },
            Expr::Match {
                left: y1,
                regex: y2,
                ..
            },
        ) => {
            copy_expr(original, x1, y1, index);
            copy_expr(original, x2, y2, index);
        }
        (Expr::Cond(x1, x2, x3), Expr::Cond(y1, y2, y3)) => {
            copy_expr(original, x1, y1, index);
            copy_expr(original, x2, y2, index);
            copy_expr(original, x3, y3, index);
        }
        (
            Expr::Getline {
                target: xt,
                source: xs,
                ..
            },
            Expr::Getline {
                target: yt,
                source: ys,
                ..
            },
        ) => {
            if let (Some(x), Some(y)) = (xt, yt) {
                copy_expr(original, x, y, index);
            }
            if let (Some(x), Some(y)) = (xs, ys) {
                copy_expr(original, x, y, index);
            }
            if let Some(span) = original.getline_op_span(a) {
                index.insert_getline(b, span);
            }
        }
        _ => {}
    }
    if let Some(span) = original.expr_span(a) {
        index.insert_expr(b, span);
    }
}

impl PartialEq for SpanIndex {
    fn eq(&self, other: &Self) -> bool {
        // Two programs parsed from the same text have the same spans even
        // though the node addresses differ.  Compare the collected spans
        // in address order so equality stays deterministic.
        fn sorted(map: &std::collections::HashMap<usize, Span>) -> Vec<(u32, u32, u32)> {
            let mut items: Vec<(u32, u32, u32)> =
                map.values().map(|s| (s.unit, s.line, s.column)).collect();
            items.sort();
            items
        }
        sorted(&self.exprs) == sorted(&other.exprs) && sorted(&self.stmts) == sorted(&other.stmts)
    }
}

impl Eq for SpanIndex {}

/// The program units, in command-line order, plus the joined line at
/// which each unit starts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceMap {
    pub units: Vec<SourceUnit>,
    /// `starts[i]` is the joined 1-based line of the first line of unit `i`.
    starts: Vec<u32>,
}

impl SourceMap {
    /// A command-line program: one unit, no file name, starting at line 1.
    pub fn command_line(text: &[u8]) -> SourceMap {
        SourceMap::from_units(vec![SourceUnit {
            name: None,
            text: text.to_vec(),
        }])
    }

    /// Build a map from units in the order they were given.  Joining with
    /// a newline between units matches `cli.rs`: the next unit starts on
    /// the line after the previous unit's last line.
    pub fn from_units(units: Vec<SourceUnit>) -> SourceMap {
        let mut starts = Vec::with_capacity(units.len());
        let mut line = 1u32;
        for unit in &units {
            starts.push(line);
            line = line.saturating_add(lines_occupied(&unit.text));
        }
        SourceMap { units, starts }
    }

    /// The joined program text, identical to `chunks.join(&b'\n')`.
    pub fn joined_text(&self) -> Vec<u8> {
        let chunks: Vec<&[u8]> = self.units.iter().map(|u| u.text.as_slice()).collect();
        chunks.join(&b'\n')
    }

    /// Which unit a joined line belongs to.  A line past the last unit
    /// (the EOF line of a file that ended with a newline) stays with the
    /// last unit.
    pub fn unit_for_joined_line(&self, joined_line: u32) -> u32 {
        if self.units.is_empty() {
            return 0;
        }
        let mut unit = 0u32;
        for (i, &start) in self.starts.iter().enumerate() {
            if joined_line >= start {
                unit = i as u32;
            } else {
                break;
            }
        }
        unit
    }

    /// Turn a span into a file name (if any), a line inside that file,
    /// the column, and the source line text.
    pub fn resolve(&self, span: Span) -> ResolvedPos {
        let unit_ix = if (span.unit as usize) < self.units.len() {
            span.unit as usize
        } else {
            self.unit_for_joined_line(span.line) as usize
        };
        let unit = self.units.get(unit_ix);
        let start = self.starts.get(unit_ix).copied().unwrap_or(1);
        let local_line = span.line.saturating_sub(start).saturating_add(1).max(1);
        let (file, line_text) = match unit {
            Some(u) => (u.name.clone(), line_in(&u.text, local_line)),
            None => (None, Vec::new()),
        };
        ResolvedPos {
            file,
            line: local_line,
            column: span.column.max(1),
            line_text,
        }
    }
}

/// How many joined lines a unit occupies.  A file that ends with a
/// newline occupies one extra empty line, which is where the lexer puts
/// EOF when nothing follows.
fn lines_occupied(text: &[u8]) -> u32 {
    let newlines = text.iter().filter(|&&b| b == b'\n').count() as u32;
    newlines + 1
}

/// The `n`th line of `text` (1-based), without its newline.  A missing
/// line is empty.
fn line_in(text: &[u8], n: u32) -> Vec<u8> {
    if n == 0 {
        return Vec::new();
    }
    let mut line = 1u32;
    let mut start = 0usize;
    for (i, &b) in text.iter().enumerate() {
        if b == b'\n' {
            if line == n {
                return text[start..i].to_vec();
            }
            line += 1;
            start = i + 1;
        }
    }
    if line == n {
        text[start..].to_vec()
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::tokenize;

    #[test]
    fn command_line_program_has_no_file_name() {
        let map = SourceMap::command_line(b"BEGIN { print 1 }");
        let pos = map.resolve(Span {
            unit: 0,
            line: 1,
            column: 9,
        });
        assert_eq!(pos.file, None);
        assert_eq!(pos.line, 1);
        assert_eq!(pos.column, 9);
        assert_eq!(pos.line_text, b"BEGIN { print 1 }");
    }

    #[test]
    fn two_f_files_keep_their_own_names_and_local_lines() {
        let map = SourceMap::from_units(vec![
            SourceUnit {
                name: Some(b"a.awk".to_vec()),
                text: b"BEGIN { x = 1 }\n".to_vec(),
            },
            SourceUnit {
                name: Some(b"b.awk".to_vec()),
                text: b"BEGIN { print x }\n".to_vec(),
            },
        ]);
        // File a.awk ends with a newline, so it occupies joined lines 1-2.
        // The join adds another newline, and b.awk starts on joined line 3.
        assert_eq!(map.joined_text(), b"BEGIN { x = 1 }\n\nBEGIN { print x }\n");
        let pos = map.resolve(Span {
            unit: 1,
            line: 3,
            column: 9,
        });
        assert_eq!(pos.file.as_deref(), Some(&b"b.awk"[..]));
        assert_eq!(pos.line, 1);
        assert_eq!(pos.column, 9);
        assert_eq!(pos.line_text, b"BEGIN { print x }");
    }

    #[test]
    fn file_without_trailing_newline_still_starts_the_next_on_the_following_line() {
        let map = SourceMap::from_units(vec![
            SourceUnit {
                name: Some(b"a.awk".to_vec()),
                text: b"BEGIN { x = 1 }".to_vec(),
            },
            SourceUnit {
                name: Some(b"b.awk".to_vec()),
                text: b"BEGIN { print x }".to_vec(),
            },
        ]);
        assert_eq!(map.joined_text(), b"BEGIN { x = 1 }\nBEGIN { print x }");
        assert_eq!(map.unit_for_joined_line(1), 0);
        assert_eq!(map.unit_for_joined_line(2), 1);
        let pos = map.resolve(Span {
            unit: 1,
            line: 2,
            column: 1,
        });
        assert_eq!(pos.file.as_deref(), Some(&b"b.awk"[..]));
        assert_eq!(pos.line, 1);
        assert_eq!(pos.line_text, b"BEGIN { print x }");
    }

    #[test]
    fn joined_tokens_can_be_tagged_with_their_unit() {
        let map = SourceMap::from_units(vec![
            SourceUnit {
                name: Some(b"a.awk".to_vec()),
                text: b"x = 1".to_vec(),
            },
            SourceUnit {
                name: Some(b"b.awk".to_vec()),
                text: b"y = 2".to_vec(),
            },
        ]);
        let mut tokens = tokenize(&map.joined_text()).unwrap();
        for t in &mut tokens {
            t.unit = map.unit_for_joined_line(t.line);
        }
        let y = tokens
            .iter()
            .find(|t| matches!(&t.tok, crate::lexer::Tok::Name(n) if n == "y"))
            .unwrap();
        assert_eq!(y.unit, 1);
        assert_eq!(y.line, 2);
        assert_eq!(y.column, 1);
    }
}
