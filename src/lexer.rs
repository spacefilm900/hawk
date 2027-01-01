//! The lexer (tokenizer): program text in, a flat list of tokens out.
//!
//! Pipeline: cli -> **lexer** -> parser -> AST -> runtime.  This is a port
//! of pyawk's `lexer.py` (v1.0).  The program text is handled as bytes
//! (`&[u8]`), never as a Rust `String`, so string and regex literals can
//! hold any bytes at all (see DESIGN.md, "Bytes everywhere").
//!
//! Entry points: [`tokenize`] and [`process_escapes`].

/// Interpret AWK string escapes: `\n`, `\t`, `\"`, `\\`, `\/`, `\a \b \f
/// \r \v`, and up to three octal digits.
///
/// Used for string literals and also for `-v` assignments, operand
/// assignments and `-F`.  An undefined escape such as `\q` or `\&` loses its
/// backslash (`"\q"` is `q`), which is what onetrue-awk and gawk do (mawk
/// keeps it).  pyawk follows the majority, and so does hawkr; see
/// docs/pyawk-v1.0-DESIGN.md, "Undefined escapes in strings".  A lone
/// backslash at the very end is kept.
///
/// Octal values above `\377` wrap to 8 bits (`"\501"` is `A`), as all three
/// reference awks do.
pub fn process_escapes(s: &[u8]) -> Vec<u8> {
    // Fast path: nothing to do.  `to_vec()` copies the borrowed bytes into
    // a new, owned `Vec<u8>`.
    if !s.contains(&b'\\') {
        return s.to_vec();
    }
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        // A plain byte, or a backslash that is the very last byte: keep it.
        if c != b'\\' || i + 1 == s.len() {
            out.push(c);
            i += 1;
            continue;
        }
        let d = s[i + 1];
        // `if let Some(x) = ...` runs the block only when the Option holds
        // a value, and names that value `x`.
        if let Some(byte) = simple_escape(d) {
            out.push(byte);
            i += 2;
        } else if is_octal(d) {
            // Up to three octal digits after the backslash.
            let mut j = i + 1;
            let mut value: u32 = 0;
            while j < s.len() && j < i + 4 && is_octal(s[j]) {
                value = value * 8 + u32::from(s[j] - b'0');
                j += 1;
            }
            // `as u8` keeps the low 8 bits: the wrap described above.
            out.push(value as u8);
            i = j;
        } else {
            // Undefined escape: drop the backslash, keep the byte.
            out.push(d);
            i += 2;
        }
    }
    out
}

/// The byte a one-letter escape stands for, or `None` if it is not one.
fn simple_escape(d: u8) -> Option<u8> {
    // `match` compares against each pattern in turn; `_` matches anything.
    Some(match d {
        b'"' => b'"',
        b'\\' => b'\\',
        b'/' => b'/',
        b'a' => 0x07,
        b'b' => 0x08,
        b'f' => 0x0c,
        b'n' => b'\n',
        b'r' => b'\r',
        b't' => b'\t',
        b'v' => 0x0b,
        _ => return None,
    })
}

fn is_octal(c: u8) -> bool {
    // `b'0'..=b'7'` is an inclusive range pattern.
    matches!(c, b'0'..=b'7')
}

use crate::error::Error;

/// The builtin functions.  They are tokens of their own because the parser
/// treats them differently from user functions: `length` may appear
/// without parentheses, and a space before `(` is allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    Length,
    Substr,
    Index,
    Split,
    Sub,
    Gsub,
    Match,
    Sprintf,
    Sin,
    Cos,
    Atan2,
    Exp,
    Log,
    Sqrt,
    Int,
    Rand,
    Srand,
    Tolower,
    Toupper,
    System,
    Close,
    Fflush,
}

impl Builtin {
    /// How many arguments the builtin takes: `(fewest, most)`.  `sprintf`
    /// has no upper limit, written as `usize::MAX` (the largest number a
    /// `usize` can hold).  The parser rejects any other count (pyawk v1.1,
    /// mawk, gawk).
    pub fn arity(self) -> (usize, usize) {
        use Builtin::*;
        match self {
            Length | Srand | Fflush => (0, 1),
            Rand => (0, 0),
            Substr | Split | Sub | Gsub => (2, 3),
            Index | Match | Atan2 => (2, 2),
            Sprintf => (1, usize::MAX),
            Sin | Cos | Exp | Log | Sqrt | Int | Tolower | Toupper | System | Close => (1, 1),
        }
    }

    /// The builtin's AWK name.
    pub fn name(self) -> &'static str {
        use Builtin::*;
        match self {
            Length => "length",
            Substr => "substr",
            Index => "index",
            Split => "split",
            Sub => "sub",
            Gsub => "gsub",
            Match => "match",
            Sprintf => "sprintf",
            Sin => "sin",
            Cos => "cos",
            Atan2 => "atan2",
            Exp => "exp",
            Log => "log",
            Sqrt => "sqrt",
            Int => "int",
            Rand => "rand",
            Srand => "srand",
            Tolower => "tolower",
            Toupper => "toupper",
            System => "system",
            Close => "close",
            Fflush => "fflush",
        }
    }

    /// A valid example call, used when the builtin is written without brackets.
    pub fn bracket_example(self) -> &'static str {
        use Builtin::*;
        match self {
            Length => "length(s)",
            Substr => "substr(s, 2, 3)",
            Index => "index(s, \"x\")",
            Split => "split(s, parts)",
            Sub => "sub(/a/, \"b\")",
            Gsub => "gsub(/a/, \"b\")",
            Match => "match(s, /re/)",
            Sprintf => "sprintf(\"%d\", n)",
            Sin => "sin(1)",
            Cos => "cos(1)",
            Atan2 => "atan2(1, 2)",
            Exp => "exp(1)",
            Log => "log(1)",
            Sqrt => "sqrt(4)",
            Int => "int(1.5)",
            Rand => "rand()",
            Srand => "srand()",
            Tolower => "tolower(s)",
            Toupper => "toupper(s)",
            System => "system(\"date\")",
            Close => "close(\"file\")",
            Fflush => "fflush()",
        }
    }

    /// The builtin called `name`, if there is one.
    pub fn from_name(name: &str) -> Option<Builtin> {
        use Builtin::*;
        Some(match name {
            "length" => Length,
            "substr" => Substr,
            "index" => Index,
            "split" => Split,
            "sub" => Sub,
            "gsub" => Gsub,
            "match" => Match,
            "sprintf" => Sprintf,
            "sin" => Sin,
            "cos" => Cos,
            "atan2" => Atan2,
            "exp" => Exp,
            "log" => Log,
            "sqrt" => Sqrt,
            "int" => Int,
            "rand" => Rand,
            "srand" => Srand,
            "tolower" => Tolower,
            "toupper" => Toupper,
            "system" => System,
            "close" => Close,
            "fflush" => Fflush,
            _ => return None,
        })
    }
}

/// One kind of token.  This is an *enum with data*: most variants are
/// just a name (`Tok::Comma`), but some carry a value, e.g. `Tok::Number(2.5)`
/// or `Tok::Str(bytes)`.  The parser `match`es on these.
///
/// Keywords and operators each get their own variant.  `func` is not a
/// keyword: like `gawk --posix` and mawk, hawkr treats it as an ordinary name.
#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    // ---- values and names
    /// A numeric literal, already converted (`1e3` is 1000).
    Number(f64),
    /// A string literal with its escapes already processed.
    Str(Vec<u8>),
    /// A regex literal `/.../`: the text between the slashes, with `\/`
    /// turned into `/`; everything else is left for the regex module.
    Ere(Vec<u8>),
    /// A variable name (or a function name followed by a space).
    Name(String),
    /// A name immediately followed by `(`: a user function call.
    FuncName(String),
    Builtin(Builtin),
    // ---- layout
    /// A significant newline (statement terminator); runs collapse to one.
    Newline,
    /// End of the program text; always the last token.
    Eof,
    // ---- keywords
    Begin,
    End,
    Function,
    If,
    Else,
    While,
    For,
    Do,
    Break,
    Continue,
    Next,
    Nextfile,
    Exit,
    Return,
    Delete,
    In,
    Getline,
    Print,
    Printf,
    // ---- operators and punctuation
    AddAssign, // +=
    SubAssign, // -=
    MulAssign, // *=
    DivAssign, // /=
    ModAssign, // %=
    PowAssign, // ^= (also spelled **=)
    Eq,        // ==
    Le,        // <=
    Ge,        // >=
    Ne,        // !=
    Incr,      // ++
    Decr,      // --
    And,       // &&
    Or,        // ||
    Append,    // >>
    NoMatch,   // !~
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Semicolon,
    Comma,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret, // ^ (also spelled **)
    Not,
    Gt,
    Lt,
    Pipe,
    Question,
    Colon,
    Tilde,
    Dollar,
    Assign, // =
}

impl Tok {
    /// pyawk's name for this kind of token, used in "expected ..." messages:
    /// `NAME`, `NUMBER`, a keyword itself, an operator's spelling.
    pub fn type_name(&self) -> &'static str {
        match self {
            Tok::Number(_) => "NUMBER",
            Tok::Str(_) => "STRING",
            Tok::Ere(_) => "ERE",
            Tok::Name(_) => "NAME",
            Tok::FuncName(_) => "FUNC_NAME",
            Tok::Builtin(_) => "BUILTIN",
            Tok::Newline => "NEWLINE",
            Tok::Eof => "EOF",
            Tok::Begin => "BEGIN",
            Tok::End => "END",
            Tok::Function => "function",
            Tok::If => "if",
            Tok::Else => "else",
            Tok::While => "while",
            Tok::For => "for",
            Tok::Do => "do",
            Tok::Break => "break",
            Tok::Continue => "continue",
            Tok::Next => "next",
            Tok::Nextfile => "nextfile",
            Tok::Exit => "exit",
            Tok::Return => "return",
            Tok::Delete => "delete",
            Tok::In => "in",
            Tok::Getline => "getline",
            Tok::Print => "print",
            Tok::Printf => "printf",
            Tok::AddAssign => "+=",
            Tok::SubAssign => "-=",
            Tok::MulAssign => "*=",
            Tok::DivAssign => "/=",
            Tok::ModAssign => "%=",
            Tok::PowAssign => "^=",
            Tok::Eq => "==",
            Tok::Le => "<=",
            Tok::Ge => ">=",
            Tok::Ne => "!=",
            Tok::Incr => "++",
            Tok::Decr => "--",
            Tok::And => "&&",
            Tok::Or => "||",
            Tok::Append => ">>",
            Tok::NoMatch => "!~",
            Tok::LBrace => "{",
            Tok::RBrace => "}",
            Tok::LParen => "(",
            Tok::RParen => ")",
            Tok::LBracket => "[",
            Tok::RBracket => "]",
            Tok::Semicolon => ";",
            Tok::Comma => ",",
            Tok::Plus => "+",
            Tok::Minus => "-",
            Tok::Star => "*",
            Tok::Slash => "/",
            Tok::Percent => "%",
            Tok::Caret => "^",
            Tok::Not => "!",
            Tok::Gt => ">",
            Tok::Lt => "<",
            Tok::Pipe => "|",
            Tok::Question => "?",
            Tok::Colon => ":",
            Tok::Tilde => "~",
            Tok::Dollar => "$",
            Tok::Assign => "=",
        }
    }

    /// The token's text as an error message shows it ("found ..."):
    /// a name, a string's value, `newline`, an operator's spelling.
    pub fn shown(&self) -> Vec<u8> {
        match self {
            Tok::Number(v) => format!("{v}").into_bytes(),
            Tok::Str(s) | Tok::Ere(s) => s.clone(),
            Tok::Name(n) | Tok::FuncName(n) => n.clone().into_bytes(),
            Tok::Builtin(b) => b.name().as_bytes().to_vec(),
            Tok::Newline => b"newline".to_vec(),
            other => other.type_name().as_bytes().to_vec(),
        }
    }
}

/// A token plus where it started in the program text.
///
/// `line` is the 1-based source line (the number today's error messages
/// already print).  `column` is the 1-based character column of the first
/// character of the token.  Columns count characters, not bytes: a tab is
/// one column (it is not expanded to a tab stop), a valid UTF-8 sequence
/// is one column, and any other byte is one column of its own.  That
/// choice is independent of the locale used for AWK string functions, so
/// a caret under a UTF-8 string still lands on the right character.
/// `unit` is the source-unit index: 0 for a command-line program, or the
/// 0-based `-f` file when several program files are joined.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub line: u32,
    pub column: u32,
    pub unit: u32,
}

/// Split AWK program text into tokens, ending with `Tok::Eof`.
///
/// `Result<Vec<Token>, Error>`: either the token list or a syntax error.
/// The tokens belong to source unit 0 (a command-line program, or a
/// single joined text).
pub fn tokenize(src: &[u8]) -> Result<Vec<Token>, Error> {
    tokenize_unit(src, 0)
}

/// `tokenize`, tagging every token with source-unit index `unit`.
pub fn tokenize_unit(src: &[u8], unit: u32) -> Result<Vec<Token>, Error> {
    tokenize_located(src).map_err(|(e, _)| e).map(|mut tokens| {
        for t in &mut tokens {
            t.unit = unit;
        }
        tokens
    })
}

/// `tokenize`, and on failure the span of the byte where lexing stopped.
pub fn tokenize_located(src: &[u8]) -> Result<Vec<Token>, (Error, crate::source::Span)> {
    tokenize_located_raw(src).map_err(|(error, span, _)| (error, span))
}

/// A lex failure: the text error, its span, and raw message bytes when the
/// text form would replace an invalid byte.
pub type LexerFailure = (Error, crate::source::Span, Option<Vec<u8>>);

/// Like `tokenize_located`, and on an unexpected byte also the raw message.
pub fn tokenize_located_raw(src: &[u8]) -> Result<Vec<Token>, LexerFailure> {
    let mut lx = Lexer {
        src,
        pos: 0,
        line: 1,
        line_start: 0,
        col: 1,
        unit: 0,
        tokens: Vec::new(),
        error_span: None,
        error_bytes: None,
    };
    match lx.run() {
        Ok(()) => Ok(lx.tokens),
        Err(error) => Err((
            error,
            lx.error_span.unwrap_or(crate::source::Span {
                unit: 0,
                line: lx.line,
                column: lx.col,
            }),
            lx.error_bytes,
        )),
    }
}

/// Operators, longest first so that `**=` wins over `**` and `*`.
/// A `&[(&[u8], Tok)]` is a borrowed slice of (spelling, token) pairs; `b"..."`
/// is a byte-string literal.  `const` items are built at compile time.
const OPERATORS: &[(&[u8], Tok)] = &[
    (b"**=", Tok::PowAssign),
    (b"+=", Tok::AddAssign),
    (b"-=", Tok::SubAssign),
    (b"*=", Tok::MulAssign),
    (b"/=", Tok::DivAssign),
    (b"%=", Tok::ModAssign),
    (b"^=", Tok::PowAssign),
    (b"==", Tok::Eq),
    (b"<=", Tok::Le),
    (b">=", Tok::Ge),
    (b"!=", Tok::Ne),
    (b"++", Tok::Incr),
    (b"--", Tok::Decr),
    (b"&&", Tok::And),
    (b"||", Tok::Or),
    (b">>", Tok::Append),
    (b"!~", Tok::NoMatch),
    (b"**", Tok::Caret),
    (b"{", Tok::LBrace),
    (b"}", Tok::RBrace),
    (b"(", Tok::LParen),
    (b")", Tok::RParen),
    (b"[", Tok::LBracket),
    (b"]", Tok::RBracket),
    (b";", Tok::Semicolon),
    (b",", Tok::Comma),
    (b"+", Tok::Plus),
    (b"-", Tok::Minus),
    (b"*", Tok::Star),
    (b"/", Tok::Slash),
    (b"%", Tok::Percent),
    (b"^", Tok::Caret),
    (b"!", Tok::Not),
    (b">", Tok::Gt),
    (b"<", Tok::Lt),
    (b"|", Tok::Pipe),
    (b"?", Tok::Question),
    (b":", Tok::Colon),
    (b"~", Tok::Tilde),
    (b"$", Tok::Dollar),
    (b"=", Tok::Assign),
];

fn keyword(word: &str) -> Option<Tok> {
    Some(match word {
        "BEGIN" => Tok::Begin,
        "END" => Tok::End,
        "function" => Tok::Function,
        "if" => Tok::If,
        "else" => Tok::Else,
        "while" => Tok::While,
        "for" => Tok::For,
        "do" => Tok::Do,
        "break" => Tok::Break,
        "continue" => Tok::Continue,
        "next" => Tok::Next,
        "nextfile" => Tok::Nextfile,
        "exit" => Tok::Exit,
        "return" => Tok::Return,
        "delete" => Tok::Delete,
        "in" => Tok::In,
        "getline" => Tok::Getline,
        "print" => Tok::Print,
        "printf" => Tok::Printf,
        _ => return None,
    })
}

/// After one of these tokens a newline is not significant: the statement
/// obviously continues (`a,` / `{` / `a &&` / `do` / `else`).
fn eats_newline(t: &Tok) -> bool {
    matches!(
        t,
        Tok::Comma | Tok::LBrace | Tok::And | Tok::Or | Tok::Do | Tok::Else
    )
}

/// After one of these tokens an operand has just ended, so `/` means
/// division; anywhere else it starts a regex literal.
fn ends_operand(t: &Tok) -> bool {
    matches!(
        t,
        Tok::Name(_)
            | Tok::Number(_)
            | Tok::Str(_)
            | Tok::Ere(_)
            | Tok::Builtin(_)
            | Tok::RParen
            | Tok::RBracket
            | Tok::Incr
            | Tok::Decr
            | Tok::Dollar
    )
}

/// The lexer's working state.  `'a` is a *lifetime*: it says the lexer
/// borrows `src` and must not outlive it.  No copy of the source is made.
struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
    line: u32,
    /// Byte offset of the first character of the current line.  Column is
    /// counted from here, so a token's column does not depend on earlier
    /// lines.
    line_start: usize,
    /// 1-based character column of `pos`.  Kept up to date as the lexer
    /// advances, so a long line is not recounted from its start for every
    /// token (that would make tokenizing quadratic).
    col: u32,
    unit: u32,
    tokens: Vec<Token>,
    /// Where a lexer error should point.  Unterminated strings and
    /// regular expressions point at the opening quote or slash, not at
    /// the place the scan gave up.
    error_span: Option<crate::source::Span>,
    /// Raw bytes of an unexpected-character message, so an invalid byte
    /// such as 0xff is not replaced with U+FFFD.
    error_bytes: Option<Vec<u8>>,
}

// `impl` blocks hold the methods of a type.  `&mut self` means the method
// may modify the lexer.
impl Lexer<'_> {
    fn error(&mut self, msg: &str) -> Error {
        if self.error_span.is_none() {
            self.error_span = Some(crate::source::Span {
                unit: self.unit,
                line: self.line,
                column: self.col,
            });
        }
        Error::syntax(msg, self.line)
    }

    /// Point a later lexer error at this line and column.
    fn mark_error_at(&mut self, line: u32, column: u32) {
        self.error_span = Some(crate::source::Span {
            unit: self.unit,
            line,
            column,
        });
    }

    /// The previous token, if any.  `Option<&Tok>` is either `None` or a
    /// borrowed reference to the token.
    fn prev(&self) -> Option<&Tok> {
        self.tokens.last().map(|t| &t.tok)
    }

    fn emit(&mut self, tok: Tok, line: u32, column: u32) {
        self.tokens.push(Token {
            tok,
            line,
            column,
            unit: self.unit,
        });
    }

    /// Move `pos` forward on the current line, adding the characters in
    /// the skipped bytes to `col`.  Each byte of the program is counted
    /// once this way.
    fn advance_pos(&mut self, new_pos: usize) {
        debug_assert!(new_pos >= self.pos);
        let to = new_pos.min(self.src.len());
        if to > self.pos {
            self.col += crate::charset::count(&self.src[self.pos..to]) as u32;
        }
        self.pos = to;
    }

    /// A new line has started at `self.pos` (the byte after the newline).
    fn start_line(&mut self) {
        self.line += 1;
        self.line_start = self.pos;
        self.col = 1;
    }

    /// After a string or regex, bring `col` up to `pos`.  A literal that
    /// stayed on one line only adds the characters it consumed.  A
    /// continuation recounts from the new line start, which is short.
    fn sync_col_after_jump(&mut self, start_line: u32, start_pos: usize, start_col: u32) {
        if self.line == start_line {
            let to = self.pos.min(self.src.len());
            let from = start_pos.min(to);
            self.col = start_col + crate::charset::count(&self.src[from..to]) as u32;
        } else {
            let from = self.line_start.min(self.pos).min(self.src.len());
            self.col = (crate::charset::count(&self.src[from..self.pos]) as u32) + 1;
        }
    }

    /// Point the error span at the scan position `at` on the current line.
    fn sync_error_col(&mut self, at: usize) {
        self.pos = at.min(self.src.len());
        let from = self.line_start.min(self.pos);
        self.col = (crate::charset::count(&self.src[from..self.pos]) as u32) + 1;
    }

    /// The byte at `i`, or `None` past the end (so no bounds panics).
    fn at(&self, i: usize) -> Option<u8> {
        self.src.get(i).copied()
    }

    fn run(&mut self) -> Result<(), Error> {
        while let Some(c) = self.at(self.pos) {
            match c {
                b' ' | b'\t' | b'\r' => self.advance_pos(self.pos + 1),
                // Backslash-newline (or backslash-CRLF): a line continuation,
                // which produces no token at all.
                b'\\' if self.at(self.pos + 1) == Some(b'\n') => {
                    self.pos += 2;
                    self.start_line();
                }
                b'\\' if self.src[self.pos + 1..].starts_with(b"\r\n") => {
                    self.pos += 3;
                    self.start_line();
                }
                b'#' => {
                    let start = self.pos;
                    while self.at(self.pos).is_some_and(|c| c != b'\n') {
                        self.pos += 1;
                    }
                    // Comments may hold UTF-8; count the whole slice once.
                    self.col += crate::charset::count(&self.src[start..self.pos]) as u32;
                }
                b'\n' => {
                    // One Newline for a run of blank lines, and none at all
                    // after a token that cannot end a statement.
                    let skip = self
                        .prev()
                        .is_some_and(|t| eats_newline(t) || *t == Tok::Newline);
                    if !skip {
                        self.emit(Tok::Newline, self.line, self.col);
                    }
                    self.pos += 1;
                    self.start_line();
                }
                b'"' => self.string()?,
                b'/' if !self.prev().is_some_and(ends_operand) => self.regex()?,
                b'0'..=b'9' => self.number(),
                b'.' if self.at(self.pos + 1).is_some_and(|d| d.is_ascii_digit()) => self.number(),
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => self.word(),
                _ => self.operator()?,
            }
        }
        self.emit(Tok::Eof, self.line, self.col);
        Ok(())
    }

    /// A `"..."` literal.  Escapes are collected raw, then decoded once.
    fn string(&mut self) -> Result<(), Error> {
        let start_line = self.line;
        let start_col = self.col;
        let start_pos = self.pos;
        let mut i = self.pos + 1;
        let mut raw = Vec::new();
        loop {
            let c = match self.at(i) {
                None | Some(b'\n') => {
                    self.sync_error_col(i);
                    // The approved message points at the opening quote.
                    self.mark_error_at(start_line, start_col);
                    return Err(self.error("this string has no closing \""));
                }
                Some(c) => c,
            };
            if c == b'"' {
                break;
            }
            if c == b'\\' {
                match self.at(i + 1) {
                    // Continuation inside a string.
                    Some(b'\n') => {
                        i += 2;
                        self.line += 1;
                        self.line_start = i;
                        continue;
                    }
                    Some(d) => {
                        raw.extend_from_slice(&[c, d]);
                        i += 2;
                        continue;
                    }
                    None => {}
                }
            }
            raw.push(c);
            i += 1;
        }
        self.pos = i + 1;
        self.sync_col_after_jump(start_line, start_pos, start_col);
        self.emit(Tok::Str(process_escapes(&raw)), start_line, start_col);
        Ok(())
    }

    /// A `/.../` literal.  The text is kept as-is for the regex module,
    /// except that `\/` becomes `/`.  A `/` inside a bracket expression such
    /// as `[/]` does not end the regex, so we track whether we are in one.
    fn regex(&mut self) -> Result<(), Error> {
        // The token belongs to the line the regex starts on, even if a
        // backslash-newline continues it onto the next.
        let start_line = self.line;
        let start_col = self.col;
        let start_pos = self.pos;
        let src = self.src;
        let mut i = self.pos + 1;
        let mut buf = Vec::new();
        let mut in_bracket = false;
        // A regex cannot span lines, so a class's closing `:]` must be found
        // before the end of this line.
        // (A closure, as a backslash-newline continues the regex on the
        // next line and the end has to be found again.)
        let find_line_end = |from: usize| {
            src[from.min(src.len())..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(src.len(), |n| from + n)
        };
        let mut line_end = find_line_end(i);
        // Where the next `:]`, `.]` and `=]` are, found once and reused:
        // searching afresh for every `[:` would take time proportional to
        // the square of the line length on input such as `[[:[:[:[:...`.
        // `None` means not searched yet; `Some(None)` means there is none.
        let mut next_close: [Option<Option<usize>>; 3] = [None; 3];
        loop {
            let c = match self.at(i) {
                None | Some(b'\n') => {
                    self.sync_error_col(i);
                    // The approved message points at the opening slash.
                    self.mark_error_at(start_line, start_col);
                    return Err(self.error("this regular expression has no closing /"));
                }
                Some(c) => c,
            };
            if c == b'\\'
                && let Some(d) = self.at(i + 1)
            {
                if d == b'/' {
                    buf.push(b'/');
                } else if d == b'\n' {
                    buf.extend_from_slice(&[c, d]);
                    self.line += 1;
                    self.line_start = i + 2;
                    line_end = find_line_end(i + 2);
                    next_close = [None; 3];
                } else {
                    buf.extend_from_slice(&[c, d]);
                }
                i += 2;
                continue;
            }
            if in_bracket {
                if c == b']' {
                    in_bracket = false;
                } else if c == b'['
                    && let Some(kind @ (b':' | b'.' | b'=')) = self.at(i + 1)
                {
                    // Copy a class such as [:alpha:] whole, so its ']' does
                    // not look like the end of the bracket expression.
                    // `kind @ pattern` binds the matched byte to `kind`.
                    let slot = &mut next_close[match kind {
                        b':' => 0,
                        b'.' => 1,
                        _ => 2,
                    }];
                    // Search again only if the remembered one is behind us.
                    let stale = match *slot {
                        None => true,
                        Some(Some(at)) => at < i + 2,
                        Some(None) => false,
                    };
                    if stale {
                        let from = (i + 2).min(line_end);
                        *slot = Some(find(&src[from..line_end], &[kind, b']']).map(|n| from + n));
                    }
                    if let Some(Some(at)) = *slot {
                        let end = at + 2;
                        buf.extend_from_slice(&src[i..end]);
                        i = end;
                        continue;
                    }
                }
            } else if c == b'[' {
                in_bracket = true;
                buf.push(c);
                i += 1;
                // A ']' right after '[' or '[^' is a literal member.
                if self.at(i) == Some(b'^') {
                    buf.push(b'^');
                    i += 1;
                }
                if self.at(i) == Some(b']') {
                    buf.push(b']');
                    i += 1;
                }
                continue;
            } else if c == b'/' {
                break;
            }
            buf.push(c);
            i += 1;
        }
        self.pos = i + 1;
        self.sync_col_after_jump(start_line, start_pos, start_col);
        self.emit(Tok::Ere(buf), start_line, start_col);
        Ok(())
    }

    /// 12, 1.5, .5, 1e3, 2E-4.  `1e` is the number 1 then the name e.
    fn number(&mut self) {
        let digits = |lx: &Self, mut i: usize| {
            while lx.at(i).is_some_and(|c| c.is_ascii_digit()) {
                i += 1;
            }
            i
        };
        let mut i = digits(self, self.pos);
        if self.at(i) == Some(b'.') {
            i = digits(self, i + 1);
        }
        if matches!(self.at(i), Some(b'e' | b'E')) {
            let mut j = i + 1;
            if matches!(self.at(j), Some(b'+' | b'-')) {
                j += 1;
            }
            if self.at(j).is_some_and(|c| c.is_ascii_digit()) {
                i = digits(self, j);
            }
        }
        // The slice is all ASCII, so the UTF-8 conversion cannot fail, and
        // Rust's float parser accepts every shape matched above (`1.`, `.5`,
        // `1.e2`) and gives `inf` for huge exponents.
        let text = std::str::from_utf8(&self.src[self.pos..i]).expect("ASCII");
        let value: f64 = text.parse().expect("valid float");
        let column = self.col;
        self.advance_pos(i);
        self.emit(Tok::Number(value), self.line, column);
    }

    /// A name, classified as keyword, builtin, function call or variable.
    fn word(&mut self) {
        let start = self.pos;
        let column = self.col;
        while self
            .at(self.pos)
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            self.pos += 1;
        }
        // Names are ASCII, so each byte is one column.
        self.col += (self.pos - start) as u32;
        // ASCII only, so this conversion cannot fail.
        let word = String::from_utf8(self.src[start..self.pos].to_vec()).expect("ASCII");
        let tok = if let Some(k) = keyword(&word) {
            k
        } else if let Some(b) = Builtin::from_name(&word) {
            Tok::Builtin(b)
        } else if self.at(self.pos) == Some(b'(') {
            // AWK tells `f(x)` (a call: no space allowed) from `f (x)`
            // (variable f concatenated with x).
            Tok::FuncName(word)
        } else {
            Tok::Name(word)
        };
        self.emit(tok, self.line, column);
    }

    fn operator(&mut self) -> Result<(), Error> {
        let rest = &self.src[self.pos..];
        // `.iter().find(...)` returns the first matching entry, if any.
        match OPERATORS.iter().find(|(op, _)| rest.starts_with(op)) {
            Some((op, tok)) => {
                let column = self.col;
                self.advance_pos(self.pos + op.len());
                self.emit(tok.clone(), self.line, column);
                Ok(())
            }
            None => {
                // Show the character itself, including a non-ASCII letter
                // such as é.  A byte that is not part of a UTF-8 character
                // is shown as that one byte.
                let shown = show_unexpected(rest);
                self.mark_error_at(self.line, self.col);
                let mut msg = Vec::from(&b"'"[..]);
                msg.extend_from_slice(&shown);
                msg.extend_from_slice(b"' isn't part of the AWK language");
                self.error_bytes = Some(msg.clone());
                Err(self.error(&String::from_utf8_lossy(&msg)))
            }
        }
    }
}

/// The character an unexpected-character error names.
///
/// A valid UTF-8 sequence is shown as that character, so `é` is not
/// printed as a byte code.  Any other byte is shown as itself.
fn show_unexpected(rest: &[u8]) -> Vec<u8> {
    let n = crate::charset::char_len(rest, 0).max(1).min(rest.len());
    rest[..n].to_vec()
}

/// Position of `needle` within `hay`, if present.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {

    /// Just the token kinds, which is what most tests compare.
    fn toks(src: &str) -> Vec<Tok> {
        // `.unwrap()` takes the Ok value and panics (fails the test) on Err.
        tokenize(src.as_bytes())
            .unwrap()
            .into_iter()
            .map(|t| t.tok)
            .collect()
    }

    fn name(s: &str) -> Tok {
        Tok::Name(s.to_string())
    }

    fn num(n: f64) -> Tok {
        Tok::Number(n)
    }

    fn ere(s: &str) -> Tok {
        Tok::Ere(s.as_bytes().to_vec())
    }

    // `use Tok::*` would clash with `Builtin`'s names, so tests spell out `Tok::`.

    #[test]
    fn regex_vs_division() {
        assert_eq!(
            toks("a / b / c"),
            [
                name("a"),
                Tok::Slash,
                name("b"),
                Tok::Slash,
                name("c"),
                Tok::Eof
            ]
        );
        assert_eq!(toks("/b/"), [ere("b"), Tok::Eof]);
        assert_eq!(
            toks(r"x ~ /a\/b/"),
            [name("x"), Tok::Tilde, ere("a/b"), Tok::Eof]
        );
        assert_eq!(
            toks("(1) / 2"),
            [
                Tok::LParen,
                num(1.0),
                Tok::RParen,
                Tok::Slash,
                num(2.0),
                Tok::Eof
            ]
        );
        assert_eq!(toks("a[1] / 2")[4], Tok::Slash);
        assert_eq!(toks("NF / 2"), [name("NF"), Tok::Slash, num(2.0), Tok::Eof]);
        assert_eq!(
            toks("length / 2"),
            [
                Tok::Builtin(Builtin::Length),
                Tok::Slash,
                num(2.0),
                Tok::Eof
            ]
        );
        assert_eq!(
            toks("x++ / 2"),
            [name("x"), Tok::Incr, Tok::Slash, num(2.0), Tok::Eof]
        );
        assert_eq!(toks(r#""s" / 2"#)[1], Tok::Slash);
        assert_eq!(toks("/a/ / 2")[1], Tok::Slash);
        assert_eq!(toks("print /x/"), [Tok::Print, ere("x"), Tok::Eof]);
        assert_eq!(
            toks("a /= 2"),
            [name("a"), Tok::DivAssign, num(2.0), Tok::Eof]
        );
        assert_eq!(
            toks("$0 ~ /=/"),
            [Tok::Dollar, num(0.0), Tok::Tilde, ere("="), Tok::Eof]
        );
        assert_eq!(toks("a && /x/")[2], ere("x"));
        assert_eq!(toks("(/x/)")[1], ere("x"));
    }

    #[test]
    fn regex_literal_keeps_its_escapes() {
        // Only "\/" is rewritten; the regex module handles the rest.
        assert_eq!(toks(r"/a\.b\\c\n/")[0], ere(r"a\.b\\c\n"));
    }

    #[test]
    fn slash_inside_brackets_does_not_end_the_regex() {
        assert_eq!(toks("/[/]x/")[0], ere("[/]x"));
        // A ']' right after '[' or '[^' is a literal member.
        assert_eq!(toks("/[]/]x/")[0], ere("[]/]x"));
        assert_eq!(toks("/[^]/]x/")[0], ere("[^]/]x"));
        // A class's own ']' does not close the bracket expression.
        assert_eq!(toks("/[[:alpha:]/]/")[0], ere("[[:alpha:]/]"));
        assert_eq!(
            toks("/[a]/ /b/"),
            [ere("[a]"), Tok::Slash, name("b"), Tok::Slash, Tok::Eof]
        );
    }

    #[test]
    fn newline_handling() {
        assert_eq!(toks("a,\nb"), [name("a"), Tok::Comma, name("b"), Tok::Eof]);
        assert_eq!(
            toks("a &&\n\nb"),
            [name("a"), Tok::And, name("b"), Tok::Eof]
        );
        assert_eq!(toks("a ||\nb")[2], name("b"));
        assert_eq!(
            toks("{\n x }"),
            [Tok::LBrace, name("x"), Tok::RBrace, Tok::Eof]
        );
        assert_eq!(toks("do\nx")[1], name("x"));
        assert_eq!(toks("else\nx")[1], name("x"));
        assert_eq!(
            toks("a\n\n\nb"),
            [name("a"), Tok::Newline, name("b"), Tok::Eof]
        );
        assert_eq!(
            toks("a \\\n + b"),
            [name("a"), Tok::Plus, name("b"), Tok::Eof]
        );
        assert_eq!(
            toks("a \\\r\n + b"),
            [name("a"), Tok::Plus, name("b"), Tok::Eof]
        );
        assert_eq!(
            toks("a # comment\nb"),
            [name("a"), Tok::Newline, name("b"), Tok::Eof]
        );
        assert_eq!(
            toks("a;\nb"),
            [name("a"), Tok::Semicolon, Tok::Newline, name("b"), Tok::Eof]
        );
        assert_eq!(
            toks("a\r\nb"),
            [name("a"), Tok::Newline, name("b"), Tok::Eof]
        );
        // A leading newline is kept (the parser skips it).
        assert_eq!(toks("\n\nx"), [Tok::Newline, name("x"), Tok::Eof]);
    }

    #[test]
    fn line_numbers() {
        let t = tokenize(b"a\n\nb \\\n c\n\"s\\\nt\" d").unwrap();
        let lines: Vec<u32> = t.iter().map(|t| t.line).collect();
        // a NL b c NL "st" d EOF
        assert_eq!(lines, [1, 1, 3, 4, 4, 5, 6, 6]);
        // A regex continued with backslash-newline counts that line too;
        // the regex itself belongs to the line it starts on.
        let t = tokenize(b"a\n/x\\\ny/ d").unwrap();
        let lines: Vec<u32> = t.iter().map(|t| t.line).collect();
        // a NL /x\ny/ d EOF
        assert_eq!(lines, [1, 1, 2, 3, 3]);
        let e = tokenize(b"\n/x\\\ny").unwrap_err().to_string();
        assert!(e.starts_with("syntax error at line 3"), "{e}");
    }

    #[test]
    fn numbers() {
        assert_eq!(
            toks("1 2.5 .5 1e3 1E-2 1.e2 12e+1 007"),
            [
                num(1.0),
                num(2.5),
                num(0.5),
                num(1000.0),
                num(0.01),
                num(100.0),
                num(120.0),
                num(7.0),
                Tok::Eof
            ]
        );
        // "1e" is the number 1 followed by the name e.
        assert_eq!(toks("1e"), [num(1.0), name("e"), Tok::Eof]);
        assert_eq!(toks("1e+"), [num(1.0), name("e"), Tok::Plus, Tok::Eof]);
        // "1.5.3" is 1.5 then .3 (concatenation, as in the references).
        assert_eq!(toks("1.5.3"), [num(1.5), num(0.3), Tok::Eof]);
        // No hex in POSIX awk: 0x1A is 0 then the name x1A.
        assert_eq!(toks("0x1A"), [num(0.0), name("x1A"), Tok::Eof]);
        assert_eq!(toks("1e999"), [num(f64::INFINITY), Tok::Eof]);
    }

    #[test]
    fn strings() {
        let t = toks(r#""a\tb\"c\101" """#);
        assert_eq!(
            t,
            [
                Tok::Str(b"a\tb\"cA".to_vec()),
                Tok::Str(Vec::new()),
                Tok::Eof
            ]
        );
        // Backslash-newline inside a string continues it.
        assert_eq!(toks("\"ab\\\ncd\"")[0], Tok::Str(b"abcd".to_vec()));
        // Non-UTF-8 bytes pass through.
        assert_eq!(
            tokenize(b"\"\xff\xfe\"").unwrap()[0].tok,
            Tok::Str(vec![0xff, 0xfe])
        );
        // An escaped quote does not end the string, an escaped backslash does not escape it.
        assert_eq!(
            toks(r#""\\" x"#),
            [Tok::Str(b"\\".to_vec()), name("x"), Tok::Eof]
        );
    }

    #[test]
    fn keywords_builtins_funcnames() {
        assert_eq!(
            toks("if while getline length substr foo foo( func"),
            [
                Tok::If,
                Tok::While,
                Tok::Getline,
                Tok::Builtin(Builtin::Length),
                Tok::Builtin(Builtin::Substr),
                name("foo"),
                Tok::FuncName("foo".into()),
                Tok::LParen,
                name("func"),
                Tok::Eof
            ]
        );
        assert_eq!(
            toks(
                "BEGIN END function else for do break continue next nextfile exit return delete in print printf"
            ),
            [
                Tok::Begin,
                Tok::End,
                Tok::Function,
                Tok::Else,
                Tok::For,
                Tok::Do,
                Tok::Break,
                Tok::Continue,
                Tok::Next,
                Tok::Nextfile,
                Tok::Exit,
                Tok::Return,
                Tok::Delete,
                Tok::In,
                Tok::Print,
                Tok::Printf,
                Tok::Eof
            ]
        );
        // A builtin keeps its token even when followed by "(".
        assert_eq!(toks("substr(")[0], Tok::Builtin(Builtin::Substr));
        // Names: letters, digits, underscores; case matters.
        assert_eq!(toks("_a1 Begin"), [name("_a1"), name("Begin"), Tok::Eof]);
    }

    #[test]
    fn operators_longest_match() {
        assert_eq!(
            toks("a**=2"),
            [name("a"), Tok::PowAssign, num(2.0), Tok::Eof]
        );
        assert_eq!(toks("a**2"), [name("a"), Tok::Caret, num(2.0), Tok::Eof]);
        assert_eq!(
            toks("a>>b!~c"),
            [
                name("a"),
                Tok::Append,
                name("b"),
                Tok::NoMatch,
                name("c"),
                Tok::Eof
            ]
        );
        assert_eq!(
            toks(
                "+= -= *= %= ^= == <= >= != ++ -- && || { } ( ) [ ] ; , + - * % ^ ! > < | ? : ~ $ ="
            ),
            [
                Tok::AddAssign,
                Tok::SubAssign,
                Tok::MulAssign,
                Tok::ModAssign,
                Tok::PowAssign,
                Tok::Eq,
                Tok::Le,
                Tok::Ge,
                Tok::Ne,
                Tok::Incr,
                Tok::Decr,
                Tok::And,
                Tok::Or,
                Tok::LBrace,
                Tok::RBrace,
                Tok::LParen,
                Tok::RParen,
                Tok::LBracket,
                Tok::RBracket,
                Tok::Semicolon,
                Tok::Comma,
                Tok::Plus,
                Tok::Minus,
                Tok::Star,
                Tok::Percent,
                Tok::Caret,
                Tok::Not,
                Tok::Gt,
                Tok::Lt,
                Tok::Pipe,
                Tok::Question,
                Tok::Colon,
                Tok::Tilde,
                Tok::Dollar,
                Tok::Assign,
                Tok::Eof
            ]
        );
        assert_eq!(
            toks("a+++b"),
            [name("a"), Tok::Incr, Tok::Plus, name("b"), Tok::Eof]
        );
    }

    #[test]
    fn errors() {
        let err = |src: &[u8]| tokenize(src).unwrap_err().to_string();
        assert_eq!(
            err(b"\"unterminated"),
            "syntax error at line 1: this string has no closing \""
        );
        assert_eq!(
            err(b"x\n\"a\nb\""),
            "syntax error at line 2: this string has no closing \""
        );
        assert_eq!(
            err(b"/unterminated"),
            "syntax error at line 1: this regular expression has no closing /"
        );
        assert_eq!(
            err(b"/a\n/"),
            "syntax error at line 1: this regular expression has no closing /"
        );
        // A character class such as [:alpha:] must close on its own line;
        // the regex may not run on to a `:]` further down the program.
        assert_eq!(
            err(b"/[[:a/\n:]]/"),
            "syntax error at line 1: this regular expression has no closing /"
        );
        // ... but a backslash-newline continues the regex on the next line.
        assert_eq!(
            toks("/a\\\n[[:alpha:]]/"),
            [ere("a\\\n[[:alpha:]]"), Tok::Eof]
        );
        assert_eq!(
            err(b"a @ b"),
            "syntax error at line 1: '@' isn't part of the AWK language"
        );
        assert_eq!(
            err(b"a \xc3\xa9"),
            "syntax error at line 1: 'é' isn't part of the AWK language"
        );
    }

    /// Columns are 1-based and count characters, not bytes.  A tab is one
    /// column (not expanded to a tab stop).  A valid UTF-8 sequence is one
    /// column; any other byte is one column of its own.
    #[test]
    fn token_columns_count_characters_and_tabs_as_one() {
        let t = tokenize(b"  ab\t+1").unwrap();
        // Two spaces, then `ab` at column 3, tab at 5, `+` at 6, `1` at 7.
        assert_eq!(t[0].tok, name("ab"));
        assert_eq!((t[0].line, t[0].column, t[0].unit), (1, 3, 0));
        assert_eq!(t[1].tok, Tok::Plus);
        assert_eq!((t[1].line, t[1].column), (1, 6));
        assert_eq!(t[2].tok, num(1.0));
        assert_eq!((t[2].line, t[2].column), (1, 7));
        assert_eq!(t[3].tok, Tok::Eof);
        assert_eq!((t[3].line, t[3].column), (1, 8));
    }

    #[test]
    fn token_columns_reset_on_each_line() {
        let t = tokenize(b"a\n  b").unwrap();
        assert_eq!((t[0].line, t[0].column), (1, 1)); // a
        assert_eq!(t[1].tok, Tok::Newline);
        assert_eq!((t[1].line, t[1].column), (1, 2));
        assert_eq!(t[2].tok, name("b"));
        assert_eq!((t[2].line, t[2].column), (2, 3));
    }

    #[test]
    fn token_columns_count_utf8_as_characters() {
        // `BEGIN { x = "é" + 1 }`: `é` is two bytes but one character, so
        // `+` sits at column 17.  Counting bytes would put it at 18.
        let t = tokenize("BEGIN { x = \"é\" + 1 }".as_bytes()).unwrap();
        let plus = t.iter().find(|tok| tok.tok == Tok::Plus).unwrap();
        assert_eq!(plus.column, 17);
        assert_eq!(plus.line, 1);
    }

    #[test]
    fn continued_unterminated_string_error_column_matches_its_line() {
        let (_err, span) = tokenize_located(b"    \"a\\\nb").unwrap_err();
        // The message points at the opening quote, which is on line 1.
        assert_eq!(span.line, 1);
        assert_eq!(span.column, 5);
    }

    #[test]
    fn many_string_literals_on_one_line_keep_their_columns() {
        let mut src = String::from("BEGIN {");
        for _ in 0..200 {
            src.push_str(" x=\"\";");
        }
        src.push_str(" }");
        let tokens = tokenize(src.as_bytes()).unwrap();
        let last_str = tokens
            .iter()
            .rev()
            .find(|t| matches!(t.tok, Tok::Str(_)))
            .unwrap();
        let quote = src.rfind('"').unwrap();
        let open = src[..quote].rfind('"').unwrap();
        assert_eq!(last_str.column as usize, open + 1);
    }

    #[test]
    fn tokens_carry_the_source_unit_index() {
        let t = tokenize_unit(b"x+1", 2).unwrap();
        assert!(t.iter().all(|tok| tok.unit == 2));
        let t0 = tokenize(b"x").unwrap();
        assert_eq!(t0[0].unit, 0);
    }
    use super::*;

    /// `b"..."` is a byte-string literal: a `&[u8]`, not a `&str`.
    fn esc(s: &[u8]) -> Vec<u8> {
        process_escapes(s)
    }

    #[test]
    fn defined_escapes() {
        assert_eq!(esc(br"a\nb"), b"a\nb");
        assert_eq!(esc(br"\t"), b"\t");
        assert_eq!(esc(br#"\"\\\/"#), br#""\/"#);
        assert_eq!(esc(br"\a\b\f\r\v"), b"\x07\x08\x0c\r\x0b");
    }

    #[test]
    fn undefined_escapes_drop_the_backslash() {
        // onetrue-awk and gawk; mawk keeps it.  See the pyawk design notes.
        assert_eq!(esc(br"\q"), b"q");
        assert_eq!(esc(br"\&"), b"&");
        assert_eq!(esc(br"\."), b".");
        assert_eq!(esc(br"\8\9"), b"89"); // 8 and 9 are not octal digits
        // "\\" is one backslash, so "\\&" keeps a backslash before the &.
        assert_eq!(esc(br"\\&"), br"\&");
    }

    #[test]
    fn trailing_backslash_is_kept() {
        assert_eq!(esc(b"\\"), b"\\");
        assert_eq!(esc(b"ab\\"), b"ab\\");
    }

    #[test]
    fn octal_takes_at_most_three_digits() {
        assert_eq!(esc(br"\0101"), b"\x081");
        assert_eq!(esc(br"\101\60"), b"A0");
        assert_eq!(esc(br"\0"), b"\0");
        // Above \377 the value wraps to a byte, as in the C awks.
        assert_eq!(esc(br"\501"), b"A");
    }

    #[test]
    fn other_bytes_pass_through() {
        assert_eq!(esc(b"plain"), b"plain");
        assert_eq!(esc(b"\xff\xfe\\n"), b"\xff\xfe\n");
    }
}
