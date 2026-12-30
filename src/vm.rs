//! A bytecode engine for a slice of AWK.
//!
//! The tree walker in `interp.rs` stays the default.  When `HAWK_VM` is
//! set, hawk tries to compile the parsed program into the instructions
//! below.  If any construct is outside this slice, compilation returns
//! nothing and the tree walker runs the program unchanged.
//!
//! The slice covers `volume.awk` and the arithmetic loop: BEGIN and END,
//! unpatterned rules, assignment, `for`, `for in`, `if`, `while`, fields,
//! arrays, comparisons, `&&` and `||`, `print`, `printf`, and the builtins
//! `length`, `split`, `tolower`, `toupper`, and `sub`.
//!
//! Values stay hawk's [`Value`].  When both operands of arithmetic or a
//! comparison are already numbers, the engine uses the `f64`s directly.

use std::cmp::Ordering;
use std::rc::Rc;

use crate::array::Key;
use crate::ast::{AssignOp, BinOp, CmpOp, Expr, Program, Stmt, UnOp};
use crate::interp::{ArrayRef, Interp, R};
use crate::lexer::Builtin;
use crate::regex::Regex;
use crate::value::{Value, compare};

/// One instruction.  The names are meant to be readable in a listing.
#[derive(Clone, Debug)]
pub enum Op {
    ConstNum(f64),
    ConstStr(u16),
    Load(u16),
    Store(u16),
    /// Store, and leave the stored value on the stack.
    StoreKeep(u16),
    StoreLocalKeep(u16),
    Field,
    Field0,
    StoreField,
    /// Pop a value and push its subscript text.
    ToKey,
    /// Convert the top value to a string with the current CONVFMT.
    ToStr,
    /// Resolve an array before a subscript or assignment value runs.
    ResolveArray(u16),
    /// Reject a bad field index before the assignment value runs.
    CheckField,
    /// Bind the top argument into the pending call frame.
    Bind,
    /// Start a call.  Nested calls get their own argument list.
    CallBegin,
    /// Drop the active `for in` state when `break` leaves that loop.
    PopFor,
    /// Pop two keys and push them joined by SUBSEP.
    ConcatKey,
    /// Remember SUBSEP before a multi-subscript key is evaluated.
    CaptureSubsep,
    /// Drop the separator captured for the key that just finished.
    PopSubsep,
    /// Start a print: capture OFS and ORS before the arguments run.
    PrintBegin,
    /// Format the top value with the current OFMT and append it.
    PrintArg {
        first: bool,
    },
    /// Finish the print with the captured ORS.
    PrintEnd,
    /// Pop two values and push their concatenation.
    Concat,
    /// `key in array`.  The key is on the stack.
    In(u16),
    /// Call a user function.  `refs` says which arguments were bare names.
    CallUser {
        func: u16,
        argc: u8,
    },
    /// Push a reference to a variable, for a function argument.
    Ref(u16),
    Return,
    /// Leave the current function with the uninitialized value.
    ReturnNone,
    /// Arguments are already on the stack.  Remember where they start.
    InlineBegin(u8),
    /// Push inline argument `i` without removing it.
    LoadInline(u8),
    /// Drop the inline arguments and leave the result.
    InlineEnd(u8),
    LoadElem(u16),
    StoreElem(u16),
    /// Store an element and leave the stored value on the stack.
    StoreElemKeep(u16),
    Dup,
    Dup2,
    DeleteArray(u16),
    DeleteElem(u16),
    Swap,
    IncElem {
        array: u16,
        incr: bool,
        prefix: bool,
    },
    Arith(BinOp),
    Compare(CmpOp),
    Not,
    Neg,
    /// Unary `+`: convert the value to a number.
    ToNum,
    Jump(u32),
    /// Look at the top value, without popping it, and jump when it is false.
    JumpIfFalse(u32),
    JumpIfTrue(u32),
    Pop,
    Length,
    /// `length(name)` when `name` might be an array.
    LengthVar(u16),
    /// `length($0)` without copying the record.
    LengthRecord,
    /// Compare a numeric slot with a constant.  Pushes 1 or 0.
    SlotCmpConst {
        slot: u16,
        op: CmpOp,
        n: f64,
    },
    /// `dst = dst + src`, both ordinary numeric slots.
    AddSlots {
        dst: u16,
        src: u16,
    },
    /// `slot = slot + 1`.
    IncSlot(u16),
    /// A function parameter or local, by index in the current frame.
    LoadLocal(u16),
    StoreLocal(u16),
    /// `split($0, array, /regex/)`.
    SplitRecord {
        array: u16,
        regex: u16,
    },
    Tolower,
    Toupper,
    Split {
        array: u16,
        regex: u16,
    },
    Sub {
        regex: u16,
        target: SubTarget,
    },
    Print(u8),
    PrintRecord,
    Printf(Vec<Vec<Op>>),
    /// Push the array's keys and store the first live key in `var`.
    /// Jump to `end` when the array has no keys.
    ForIn {
        var: u16,
        array: u16,
        end: u32,
    },
    /// Store the next live key, or jump to `end`.
    ForInNext {
        var: u16,
        end: u32,
    },
}

/// Where `sub` writes.  The target is resolved after the replacement.
#[derive(Clone, Debug)]
pub enum SubTarget {
    Record,
    Var(u16),
    Elem { array: u16, key: Vec<Op> },
    Field(Vec<Op>),
}

/// One compiled block.
#[derive(Clone, Debug, Default)]
pub struct Chunk {
    pub code: Vec<Op>,
    pub names: Vec<String>,
    pub strings: Vec<Rc<[u8]>>,
    pub regexes: Vec<Vec<u8>>,
}

/// A program the slice could compile.
#[derive(Clone, Debug)]
pub struct Compiled {
    pub begin: Vec<Chunk>,
    pub rules: Vec<Chunk>,
    pub end: Vec<Chunk>,
    pub functions: Vec<Rc<FunctionChunk>>,
}

/// One compiled user function.
#[derive(Clone, Debug)]
pub struct FunctionChunk {
    pub name: String,
    pub params: Vec<String>,
    pub chunk: Chunk,
    /// True when the body never uses an array, a reference, or a nested call
    /// that needs the general frame.
    pub scalar_only: bool,
}

/// Compile `prog` when every construct is in the slice.
pub fn compile(prog: &Program) -> Option<Compiled> {
    let inlines: Vec<Option<(Vec<String>, Expr)>> =
        prog.functions.iter().map(inline_body).collect();
    let param_counts: Vec<usize> = prog.functions.iter().map(|f| f.params.len()).collect();
    if prog.functions.len() > u16::MAX as usize
        || param_counts.iter().any(|n| *n > u16::MAX as usize)
    {
        return None;
    }
    let mut begin = Vec::new();
    for block in &prog.begin {
        begin.push(compile_block_with(
            block,
            &prog
                .functions
                .iter()
                .map(|f| f.name.clone())
                .collect::<Vec<_>>(),
            &inlines,
            &param_counts,
        )?);
    }
    let mut rules = Vec::new();
    for rule in &prog.rules {
        if rule.pattern.is_some() || rule.end.is_some() {
            return None;
        }
        let body = rule.action.as_ref()?;
        rules.push(compile_block_with(
            body,
            &prog
                .functions
                .iter()
                .map(|f| f.name.clone())
                .collect::<Vec<_>>(),
            &inlines,
            &param_counts,
        )?);
    }
    let mut end = Vec::new();
    for block in &prog.end {
        end.push(compile_block_with(
            block,
            &prog
                .functions
                .iter()
                .map(|f| f.name.clone())
                .collect::<Vec<_>>(),
            &inlines,
            &param_counts,
        )?);
    }
    let names: Vec<String> = prog.functions.iter().map(|f| f.name.clone()).collect();
    let mut functions = Vec::new();
    for f in &prog.functions {
        let chunk = compile_function(&f.body, &names, &f.params, &inlines, &param_counts)?;
        let scalar_only = chunk.names.is_empty() && chunk.code.iter().all(scalar_op);
        functions.push(Rc::new(FunctionChunk {
            name: f.name.clone(),
            params: f.params.clone(),
            chunk,
            scalar_only,
        }));
    }
    Some(Compiled {
        begin,
        rules,
        end,
        functions,
    })
}

fn chunk_needs_refs(chunk: &Chunk) -> bool {
    fn needs(code: &[Op]) -> bool {
        code.iter().any(|op| match op {
            Op::Ref(_) | Op::CallUser { .. } => true,
            Op::Printf(parts) => parts.iter().any(|part| needs(part)),
            Op::Sub { target, .. } => match target {
                SubTarget::Elem { key, .. } => needs(key),
                SubTarget::Field(index) => needs(index),
                _ => false,
            },
            _ => false,
        })
    }
    needs(&chunk.code)
}

fn scalar_op(op: &Op) -> bool {
    matches!(
        op,
        Op::ConstNum(_)
            | Op::ConstStr(_)
            | Op::Load(_)
            | Op::Store(_)
            | Op::StoreKeep(_)
            | Op::StoreLocal(_)
            | Op::StoreLocalKeep(_)
            | Op::LoadLocal(_)
            | Op::Field
            | Op::Field0
            | Op::Arith(_)
            | Op::Compare(_)
            | Op::Not
            | Op::Neg
            | Op::ToNum
            | Op::ToStr
            | Op::Concat
            | Op::Jump(_)
            | Op::JumpIfFalse(_)
            | Op::JumpIfTrue(_)
            | Op::Pop
            | Op::Return
            | Op::ReturnNone
            | Op::IncSlot(_)
            | Op::AddSlots { .. }
            | Op::SlotCmpConst { .. }
    )
}

fn compile_function(
    stmts: &[Stmt],
    functions: &[String],
    locals: &[String],
    inlines: &[Option<(Vec<String>, Expr)>],
    param_counts: &[usize],
) -> Option<Chunk> {
    let mut c = Compiler::fresh();
    c.functions = functions.to_vec();
    c.inlines = inlines.to_vec();
    c.param_counts = param_counts.to_vec();
    c.locals = locals.to_vec();
    for s in stmts {
        c.stmt(s)?;
    }
    c.fuse_return();
    if !c.pools_fit() {
        return None;
    }
    Some(c.chunk)
}

fn pure_expr(e: &Expr, params: &[String]) -> bool {
    match e {
        Expr::Num(_) | Expr::Str(_) => true,
        Expr::Var(name) => params.iter().any(|p| p == name),
        Expr::Unary(_, x) | Expr::Field(x) => pure_expr(x, params),
        Expr::Binary(_, l, r) | Expr::Compare(_, l, r) | Expr::Concat(l, r) => {
            pure_expr(l, params) && pure_expr(r, params)
        }
        Expr::Cond(t, y, n) => pure_expr(t, params) && pure_expr(y, params) && pure_expr(n, params),
        _ => false,
    }
}

fn inline_body(f: &crate::ast::Function) -> Option<(Vec<String>, Expr)> {
    match f.body.as_slice() {
        [Stmt::Return(Some(e))]
            if pure_expr(e, &f.params) && f.params.len() <= u8::MAX as usize =>
        {
            Some((f.params.clone(), e.clone()))
        }
        _ => None,
    }
}

fn compile_block_with(
    stmts: &[Stmt],
    functions: &[String],
    inlines: &[Option<(Vec<String>, Expr)>],
    param_counts: &[usize],
) -> Option<Chunk> {
    let mut c = Compiler::fresh();
    c.functions = functions.to_vec();
    c.inlines = inlines.to_vec();
    c.param_counts = param_counts.to_vec();
    for s in stmts {
        c.stmt(s)?;
    }
    if !c.pools_fit() {
        return None;
    }
    Some(c.chunk)
}

struct Compiler {
    chunk: Chunk,
    functions: Vec<String>,
    /// Parameter names of the function being compiled, if any.
    locals: Vec<String>,
    /// For each open loop: instruction indices of breaks to patch, and
    /// the address `continue` jumps to.
    loops: Vec<Loop>,
    /// Compiler recursion depth.  A chain the parser accepts can be deep
    /// enough to overflow a 2 MiB thread if the compiler recurses freely.
    depth: u32,
    /// Pure `return expr` bodies that a call can inline.
    inlines: Vec<Option<(Vec<String>, Expr)>>,
    /// Parameter index while compiling an inlined body.
    inline_params: Option<Vec<String>>,
    param_counts: Vec<usize>,
}

struct Loop {
    breaks: Vec<usize>,
    continues: Vec<usize>,
    continue_to: u32,
    for_in: bool,
}

impl Compiler {
    fn fresh() -> Self {
        Compiler {
            chunk: Chunk::default(),
            functions: Vec::new(),
            locals: Vec::new(),
            loops: Vec::new(),
            depth: 0,
            inlines: Vec::new(),
            inline_params: None,
            param_counts: Vec::new(),
        }
    }

    fn child(&self) -> Self {
        Compiler {
            chunk: Chunk {
                code: Vec::new(),
                names: self.chunk.names.clone(),
                strings: self.chunk.strings.clone(),
                regexes: self.chunk.regexes.clone(),
            },
            functions: self.functions.clone(),
            locals: self.locals.clone(),
            loops: Vec::new(),
            depth: 0,
            inlines: self.inlines.clone(),
            inline_params: self.inline_params.clone(),
            param_counts: self.param_counts.clone(),
        }
    }

    fn adopt(&mut self, child: &Compiler) {
        self.chunk.names = child.chunk.names.clone();
        self.chunk.strings = child.chunk.strings.clone();
        self.chunk.regexes = child.chunk.regexes.clone();
    }

    fn load_var(&mut self, name: &str) {
        if let Some(i) = self.local(name) {
            self.emit(Op::LoadLocal(i));
        } else {
            let i = self.name(name);
            self.emit(Op::Load(i));
        }
    }

    fn store_var(&mut self, name: &str) {
        if let Some(i) = self.local(name) {
            self.emit(Op::StoreLocal(i));
        } else {
            let i = self.name(name);
            self.emit(Op::Store(i));
        }
    }

    fn local(&self, name: &str) -> Option<u16> {
        self.locals.iter().position(|n| n == name).map(|i| i as u16)
    }

    fn name(&mut self, name: &str) -> u16 {
        if let Some(i) = self.chunk.names.iter().position(|n| n == name) {
            return i as u16;
        }
        self.chunk.names.push(name.to_string());
        (self.chunk.names.len() - 1) as u16
    }

    fn string(&mut self, s: &[u8]) -> u16 {
        self.chunk.strings.push(Rc::from(s));
        (self.chunk.strings.len() - 1) as u16
    }

    fn regex(&mut self, src: &[u8]) -> u16 {
        self.chunk.regexes.push(src.to_vec());
        (self.chunk.regexes.len() - 1) as u16
    }

    fn emit(&mut self, op: Op) -> usize {
        self.chunk.code.push(op);
        self.chunk.code.len() - 1
    }

    fn here(&self) -> u32 {
        self.chunk.code.len() as u32
    }

    fn patch_end(&mut self, at: usize, dest: u32) {
        match &mut self.chunk.code[at] {
            Op::Jump(d) | Op::JumpIfFalse(d) | Op::JumpIfTrue(d) => *d = dest,
            Op::ForIn { end, .. } | Op::ForInNext { end, .. } => *end = dest,
            _ => {}
        }
    }

    fn stmt(&mut self, s: &Stmt) -> Option<()> {
        self.depth += 1;
        if self.depth > 400 {
            self.depth -= 1;
            return None;
        }
        let result = self.stmt_inner(s);
        self.depth -= 1;
        result
    }

    fn param_count(&self, name: &str) -> Option<usize> {
        let i = self.functions.iter().position(|n| n == name)?;
        self.param_counts.get(i).copied()
    }

    fn inline_param(&self, name: &str) -> bool {
        self.inline_params
            .as_ref()
            .is_some_and(|params| params.iter().any(|p| p == name))
    }

    fn pools_fit(&self) -> bool {
        let limit = u16::MAX as usize + 1;
        self.chunk.names.len() <= limit
            && self.chunk.strings.len() <= limit
            && self.chunk.regexes.len() <= limit
    }

    fn fuse_return(&mut self) {
        // `y = expr; return y` can return the value already on the stack.
        let n = self.chunk.code.len();
        let start = n.saturating_sub(3);
        let targeted = self.chunk.code.iter().any(|op| {
            matches!(op, Op::Jump(d) | Op::JumpIfFalse(d) | Op::JumpIfTrue(d) if (*d as usize) >= start && (*d as usize) < n)
        });
        if n >= 3
            && !targeted
            && matches!(self.chunk.code[n - 1], Op::Return)
            && let Op::LoadLocal(a) = self.chunk.code[n - 2]
            && let Op::StoreLocal(b) = self.chunk.code[n - 3]
            && a == b
        {
            self.chunk.code.truncate(n - 3);
            self.emit(Op::Return);
        }
    }

    fn stmt_inner(&mut self, s: &Stmt) -> Option<()> {
        match s {
            Stmt::Block(body) => {
                for s in body {
                    self.stmt(s)?;
                }
            }
            Stmt::Expr(e) => {
                // A statement throws the value away.  Assignment and
                // increment do not need to reload it.
                if !self.effect(e)? {
                    self.expr(e)?;
                    self.emit(Op::Pop);
                }
            }
            Stmt::Print { args, redirect } => {
                if redirect.is_some() {
                    return None;
                }
                if args.is_empty() {
                    self.emit(Op::PrintRecord);
                } else {
                    let args = flatten_print(args)?;
                    // OFS and ORS are read before any argument runs.
                    self.emit(Op::PrintBegin);
                    for (k, a) in args.iter().enumerate() {
                        self.expr(a)?;
                        self.emit(Op::PrintArg { first: k == 0 });
                    }
                    self.emit(Op::PrintEnd);
                }
            }
            Stmt::Printf { args, redirect } => {
                if redirect.is_some() || args.is_empty() {
                    return None;
                }
                let args = flatten_print(args)?;
                let mut parts = Vec::new();
                for a in args {
                    let mut sub = self.child();
                    sub.expr(a)?;
                    self.adopt(&sub);
                    parts.push(sub.chunk.code);
                }
                self.emit(Op::Printf(parts));
            }
            Stmt::If { test, then, orelse } => {
                self.expr(test)?;
                let jump = self.emit(Op::JumpIfFalse(0));
                self.emit(Op::Pop);
                self.stmt(then)?;
                if let Some(other) = orelse {
                    let end = self.emit(Op::Jump(0));
                    self.patch_end(jump, self.here());
                    // The false path still has the test value on the stack.
                    self.emit(Op::Pop);
                    self.stmt(other)?;
                    self.patch_end(end, self.here());
                } else {
                    let end = self.emit(Op::Jump(0));
                    self.patch_end(jump, self.here());
                    self.emit(Op::Pop);
                    self.patch_end(end, self.here());
                }
            }
            Stmt::While { test, body } => {
                let start = self.here();
                self.loops.push(Loop {
                    breaks: Vec::new(),
                    continues: Vec::new(),
                    continue_to: start,
                    for_in: false,
                });
                self.expr(test)?;
                let jump = self.emit(Op::JumpIfFalse(0));
                self.emit(Op::Pop);
                self.stmt(body)?;
                self.emit(Op::Jump(start));
                self.patch_end(jump, self.here());
                self.emit(Op::Pop);
                self.finish_loop();
            }
            Stmt::DoWhile { body, test } => {
                let start = self.here();
                self.loops.push(Loop {
                    breaks: Vec::new(),
                    continues: Vec::new(),
                    continue_to: 0,
                    for_in: false,
                });
                self.stmt(body)?;
                let cont = self.here();
                self.loops.last_mut().unwrap().continue_to = cont;
                self.expr(test)?;
                let jump = self.emit(Op::JumpIfFalse(0));
                self.emit(Op::Pop);
                self.emit(Op::Jump(start));
                self.patch_end(jump, self.here());
                self.emit(Op::Pop);
                self.finish_loop();
            }
            Stmt::Break => {
                if self.loops.last()?.for_in {
                    self.emit(Op::PopFor);
                }
                let at = self.emit(Op::Jump(0));
                self.loops.last_mut()?.breaks.push(at);
            }
            Stmt::Continue => {
                let at = self.emit(Op::Jump(0));
                self.loops.last_mut()?.continues.push(at);
            }
            Stmt::Return(value) => {
                if let Some(e) = value {
                    self.expr(e)?;
                    self.emit(Op::Return);
                } else {
                    self.emit(Op::ReturnNone);
                }
            }
            Stmt::For {
                init,
                test,
                step,
                body,
            } => {
                if let Some(i) = init {
                    self.stmt(i)?;
                }
                let start = self.here();
                self.loops.push(Loop {
                    breaks: Vec::new(),
                    continues: Vec::new(),
                    continue_to: start,
                    for_in: false,
                });
                let jump = if let Some(t) = test {
                    self.expr(t)?;
                    let j = self.emit(Op::JumpIfFalse(0));
                    self.emit(Op::Pop);
                    Some(j)
                } else {
                    None
                };
                self.stmt(body)?;
                let cont = self.here();
                self.loops.last_mut().unwrap().continue_to = cont;
                if let Some(st) = step {
                    self.stmt(st)?;
                }
                self.emit(Op::Jump(start));
                if let Some(j) = jump {
                    self.patch_end(j, self.here());
                    self.emit(Op::Pop);
                }
                self.finish_loop();
            }
            Stmt::ForIn { var, array, body } => {
                let var = self.name(var);
                let array = self.name(array);
                let start = self.emit(Op::ForIn { var, array, end: 0 });
                self.loops.push(Loop {
                    breaks: Vec::new(),
                    continues: Vec::new(),
                    continue_to: 0,
                    for_in: true,
                });
                self.stmt(body)?;
                let cont = self.here();
                self.loops.last_mut().unwrap().continue_to = cont;
                self.emit(Op::ForInNext { var, end: 0 });
                self.emit(Op::Jump(start as u32 + 1));
                let end = self.here();
                self.patch_end(start, end);
                // The ForInNext end is patched to the same place.  Find it:
                // it is the instruction before the Jump just emitted.
                let next = self.chunk.code.len() - 2;
                self.patch_end(next, end);
                self.finish_loop();
            }
            Stmt::Delete { array, subs } => {
                let i = self.name(array);
                match subs {
                    None => {
                        self.emit(Op::DeleteArray(i));
                    }
                    Some(subs) => {
                        self.emit(Op::ResolveArray(i));
                        self.index_key(subs)?;
                        if subs.len() == 1 {
                            self.emit(Op::ToKey);
                        }
                        self.emit(Op::DeleteElem(i));
                    }
                };
            }
            _ => return None,
        }
        Some(())
    }

    fn finish_loop(&mut self) {
        let done = self.here();
        if let Some(lp) = self.loops.pop() {
            for at in lp.breaks {
                self.patch_end(at, done);
            }
            for at in lp.continues {
                self.patch_end(at, lp.continue_to);
            }
        }
    }

    fn expr(&mut self, e: &Expr) -> Option<()> {
        self.depth += 1;
        if self.depth > 400 {
            self.depth -= 1;
            return None;
        }
        let result = self.expr_inner(e);
        self.depth -= 1;
        result
    }

    fn expr_inner(&mut self, e: &Expr) -> Option<()> {
        match e {
            Expr::Num(n) => {
                self.emit(Op::ConstNum(*n));
            }
            Expr::Str(s) => {
                let i = self.string(s);
                self.emit(Op::ConstStr(i));
            }
            Expr::Var(name) => {
                if let Some(params) = &self.inline_params
                    && let Some(i) = params.iter().position(|p| p == name)
                {
                    self.emit(Op::LoadInline(i as u8));
                } else {
                    self.load_var(name);
                }
            }
            Expr::Field(index) => {
                if matches!(index.as_ref(), Expr::Num(n) if *n == 0.0) {
                    self.emit(Op::Field0);
                } else {
                    self.expr(index)?;
                    self.emit(Op::Field);
                }
            }
            Expr::Index(name, subs) => {
                let i = self.name(name);
                // The tree walker resolves the array before the subscript.
                self.emit(Op::ResolveArray(i));
                self.index_key(subs)?;
                self.emit(Op::LoadElem(i));
            }
            Expr::Assign(op, target, value) => self.assign(*op, target, value)?,
            Expr::Compare(op, l, r) => {
                if let (Expr::Var(name), Expr::Num(n)) = (l.as_ref(), r.as_ref())
                    && !self.inline_param(name)
                {
                    let slot = self.name(name);
                    self.emit(Op::SlotCmpConst {
                        slot,
                        op: *op,
                        n: *n,
                    });
                } else {
                    self.expr(l)?;
                    self.expr(r)?;
                    self.emit(Op::Compare(*op));
                }
            }
            Expr::Binary(op, l, r) => {
                self.expr(l)?;
                self.expr(r)?;
                self.emit(Op::Arith(*op));
            }
            Expr::Unary(UnOp::Neg, x) => {
                self.expr(x)?;
                self.emit(Op::Neg);
            }
            Expr::Unary(UnOp::Plus, x) => {
                self.expr(x)?;
                self.emit(Op::ToNum);
            }
            Expr::Unary(UnOp::Not, x) => {
                self.expr(x)?;
                self.emit(Op::Not);
            }
            Expr::And(l, r) => self.logic(l, r, true)?,
            Expr::Or(l, r) => self.logic(l, r, false)?,
            Expr::IncDec {
                incr,
                prefix,
                target,
            } => self.incdec(*incr, *prefix, target)?,
            Expr::Call(b, args) => self.call(*b, args)?,
            Expr::Concat(l, r) => {
                self.expr(l)?;
                // Convert now.  The right operand may change CONVFMT.
                self.emit(Op::ToStr);
                self.expr(r)?;
                self.emit(Op::ToStr);
                self.emit(Op::Concat);
            }
            Expr::Cond(test, yes, no) => {
                self.expr(test)?;
                let jump = self.emit(Op::JumpIfFalse(0));
                self.emit(Op::Pop);
                self.expr(yes)?;
                let end = self.emit(Op::Jump(0));
                self.patch_end(jump, self.here());
                self.emit(Op::Pop);
                self.expr(no)?;
                self.patch_end(end, self.here());
            }
            Expr::In(subs, name) => {
                self.key(subs)?;
                let i = self.name(name);
                self.emit(Op::In(i));
            }
            Expr::UserCall(name, args) => {
                let func = self.functions.iter().position(|n| n == name)? as u16;
                if self.inline_params.is_none()
                    && let Some((params, body)) = self.inlines.get(func as usize).cloned().flatten()
                    && args.len() == params.len()
                    && args.len() <= u8::MAX as usize
                    && args.iter().all(|a| !matches!(a, Expr::Var(_)))
                {
                    for a in args {
                        self.expr(a)?;
                    }
                    self.emit(Op::InlineBegin(args.len() as u8));
                    self.inline_params = Some(params);
                    let compiled = self.expr(&body);
                    self.inline_params = None;
                    compiled?;
                    self.emit(Op::InlineEnd(args.len() as u8));
                    return Some(());
                }
                if args.len() > u8::MAX as usize {
                    return None;
                }
                self.emit(Op::CallBegin);
                let nparams = self.functions.iter().position(|n| n == name).map(|_| ());
                let _ = nparams;
                // Parameter count is checked at runtime from the function.
                // Bind each parameter argument before the next one runs.
                for (k, a) in args.iter().enumerate() {
                    let param = self.param_count(name).is_some_and(|n| k < n);
                    if param {
                        if let Expr::Var(v) = a {
                            let i = self.name(v);
                            self.emit(Op::Ref(i));
                        } else {
                            self.expr(a)?;
                        }
                        self.emit(Op::Bind);
                    } else if let Expr::Var(v) = a {
                        // Extra bare names are read, so a scalar use is visible.
                        self.load_var(v);
                        self.emit(Op::Pop);
                    } else {
                        self.expr(a)?;
                        self.emit(Op::Pop);
                    }
                }
                self.emit(Op::CallUser {
                    func,
                    argc: args.len() as u8,
                });
            }
            _ => return None,
        }
        Some(())
    }

    fn logic(&mut self, l: &Expr, r: &Expr, and: bool) -> Option<()> {
        self.expr(l)?;
        let jump = if and {
            self.emit(Op::JumpIfFalse(0))
        } else {
            self.emit(Op::JumpIfTrue(0))
        };
        self.emit(Op::Pop);
        self.expr(r)?;
        let end = self.emit(Op::Jump(0));
        self.patch_end(jump, self.here());
        self.emit(Op::Pop);
        self.emit(Op::ConstNum(if and { 0.0 } else { 1.0 }));
        self.patch_end(end, self.here());
        self.emit(Op::Not);
        self.emit(Op::Not);
        Some(())
    }

    /// One subscript may stay a number; the executor formats an integer
    /// without building a string value first.  Several subscripts still
    /// become one SUBSEP key.
    fn index_key(&mut self, subs: &[Expr]) -> Option<()> {
        if subs.len() == 1 {
            self.expr(&subs[0])
        } else {
            self.key(subs)
        }
    }

    fn key(&mut self, subs: &[Expr]) -> Option<()> {
        let (first, rest) = subs.split_first()?;
        if !rest.is_empty() {
            // One separator for the whole key, captured before any
            // subscript can change SUBSEP.
            self.emit(Op::CaptureSubsep);
        }
        self.expr(first)?;
        self.emit(Op::ToKey);
        for sub in rest {
            self.expr(sub)?;
            self.emit(Op::ToKey);
            self.emit(Op::ConcatKey);
        }
        if !rest.is_empty() {
            self.emit(Op::PopSubsep);
        }
        Some(())
    }

    /// Compile an expression that is used only for its effect.  Returns
    /// false when the caller should compile it as a value and pop it.
    fn effect(&mut self, e: &Expr) -> Option<bool> {
        match e {
            Expr::Assign(op, target, value) => {
                self.assign_store(*op, target, value)?;
                Some(true)
            }
            Expr::IncDec {
                incr,
                prefix: _,
                target,
            } => match target.as_ref() {
                Expr::Var(name) if *incr && self.local(name).is_none() => {
                    let i = self.name(name);
                    self.emit(Op::IncSlot(i));
                    Some(true)
                }
                Expr::Var(name) => {
                    self.load_var(name);
                    self.emit(Op::ToNum);
                    self.emit(Op::ConstNum(1.0));
                    self.emit(Op::Arith(if *incr { BinOp::Add } else { BinOp::Sub }));
                    self.store_var(name);
                    Some(true)
                }
                Expr::Index(name, subs) => {
                    self.index_key(subs)?;
                    let array = self.name(name);
                    self.emit(Op::IncElem {
                        array,
                        incr: *incr,
                        prefix: false,
                    });
                    self.emit(Op::Pop);
                    Some(true)
                }
                _ => Some(false),
            },
            _ => Some(false),
        }
    }

    /// Assignment that leaves the stored value on the stack.
    fn assign(&mut self, op: AssignOp, target: &Expr, value: &Expr) -> Option<()> {
        // The stored value stays on the stack.  Reading the target again
        // would re-evaluate subscripts and could change NF's text.
        self.assign_keep(op, target, value)
    }

    fn assign_keep(&mut self, op: AssignOp, target: &Expr, value: &Expr) -> Option<()> {
        match target {
            Expr::Var(name) => {
                self.assign_value(op, name, value)?;
            }
            Expr::Index(name, subs) => {
                let i = self.name(name);
                self.emit(Op::ResolveArray(i));
                self.index_key(subs)?;
                if subs.len() == 1 {
                    self.emit(Op::ToKey);
                }
                if let Some(bin) = op.0 {
                    // Read the element after the right-hand side runs.
                    self.emit(Op::Dup);
                    self.expr(value)?;
                    self.emit(Op::Swap);
                    self.emit(Op::LoadElem(i));
                    self.emit(Op::Swap);
                    self.emit(Op::Arith(bin));
                } else {
                    self.expr(value)?;
                }
                self.emit(Op::StoreElemKeep(i));
            }
            _ => return None,
        }
        Some(())
    }

    /// Evaluate a scalar assignment and leave the assigned value.
    fn assign_value(&mut self, op: AssignOp, name: &str, value: &Expr) -> Option<()> {
        match op.0 {
            None => self.expr(value)?,
            Some(bin) => {
                self.expr(value)?;
                self.load_var(name);
                self.emit(Op::Swap);
                self.emit(Op::Arith(bin));
            }
        }
        if let Some(i) = self.local(name) {
            self.emit(Op::StoreLocalKeep(i));
        } else {
            let i = self.name(name);
            self.emit(Op::StoreKeep(i));
        }
        Some(())
    }

    /// Assignment that stores and leaves nothing on the stack.
    fn assign_store(&mut self, op: AssignOp, target: &Expr, value: &Expr) -> Option<()> {
        match target {
            Expr::Var(name) => {
                match op.0 {
                    None => self.expr(value)?,
                    Some(BinOp::Add)
                        if self.local(name).is_none()
                            && matches!(value, Expr::Var(src) if self.local(src).is_none()) =>
                    {
                        let Expr::Var(src) = value else {
                            unreachable!()
                        };
                        let dst = self.name(name);
                        let src = self.name(src);
                        self.emit(Op::AddSlots { dst, src });
                        return Some(());
                    }
                    Some(bin) => {
                        // Right-hand side first, then the current value.
                        self.expr(value)?;
                        self.load_var(name);
                        self.emit(Op::Swap);
                        self.emit(Op::Arith(bin));
                    }
                }
                self.store_var(name);
            }
            Expr::Index(name, subs) => {
                let i = self.name(name);
                self.emit(Op::ResolveArray(i));
                self.index_key(subs)?;
                // Convert now, before the right-hand side can change CONVFMT.
                if subs.len() == 1 {
                    self.emit(Op::ToKey);
                }
                if let Some(bin) = op.0 {
                    self.emit(Op::Dup);
                    self.expr(value)?;
                    self.emit(Op::Swap);
                    self.emit(Op::LoadElem(i));
                    self.emit(Op::Swap);
                    self.emit(Op::Arith(bin));
                } else {
                    self.expr(value)?;
                }
                self.emit(Op::StoreElem(i));
            }
            Expr::Field(index) => {
                self.expr(index)?;
                self.emit(Op::CheckField);
                if let Some(bin) = op.0 {
                    self.emit(Op::Dup);
                    self.emit(Op::Field);
                    self.expr(value)?;
                    self.emit(Op::Arith(bin));
                } else {
                    self.expr(value)?;
                }
                self.emit(Op::StoreField);
            }
            _ => return None,
        }
        Some(())
    }

    fn incdec(&mut self, incr: bool, prefix: bool, target: &Expr) -> Option<()> {
        match target {
            Expr::Index(name, subs) => {
                self.index_key(subs)?;
                let array = self.name(name);
                self.emit(Op::IncElem {
                    array,
                    incr,
                    prefix,
                });
            }
            Expr::Var(name) => {
                if prefix {
                    self.load_var(name);
                    self.emit(Op::ConstNum(1.0));
                    self.emit(Op::Arith(if incr { BinOp::Add } else { BinOp::Sub }));
                    self.store_var(name);
                    self.load_var(name);
                } else {
                    self.load_var(name);
                    // The postfix result is the old value as a number.
                    self.emit(Op::ToNum);
                    self.emit(Op::Dup);
                    self.emit(Op::ConstNum(1.0));
                    self.emit(Op::Arith(if incr { BinOp::Add } else { BinOp::Sub }));
                    self.store_var(name);
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn call(&mut self, b: Builtin, args: &[Expr]) -> Option<()> {
        match b {
            Builtin::Length => match args {
                [] => {
                    self.emit(Op::Field0);
                    self.emit(Op::Length);
                }
                [Expr::Var(name)] if !self.inline_param(name) => {
                    let i = self.name(name);
                    self.emit(Op::LengthVar(i));
                }
                [Expr::Field(ix)] if matches!(ix.as_ref(), Expr::Num(n) if *n == 0.0) => {
                    self.emit(Op::LengthRecord);
                }
                [arg] => {
                    self.expr(arg)?;
                    self.emit(Op::Length);
                }
                _ => return None,
            },
            Builtin::Tolower | Builtin::Toupper => {
                let [arg] = args else {
                    return None;
                };
                self.expr(arg)?;
                self.emit(if b == Builtin::Tolower {
                    Op::Tolower
                } else {
                    Op::Toupper
                });
            }
            Builtin::Split => {
                let [text, array, pattern] = args else {
                    return None;
                };
                let Expr::Var(name) = array else {
                    return None;
                };
                let Expr::Regex(src) = pattern else {
                    return None;
                };
                let array = self.name(name);
                let regex = self.regex(src);
                if matches!(text, Expr::Field(ix) if matches!(ix.as_ref(), Expr::Num(n) if *n == 0.0))
                {
                    self.emit(Op::SplitRecord { array, regex });
                } else {
                    self.expr(text)?;
                    self.emit(Op::Split { array, regex });
                }
            }
            Builtin::Sub => {
                let (pattern, repl, target) = match args {
                    [p, r] => (p, r, None),
                    [p, r, t] => (p, r, Some(t)),
                    _ => return None,
                };
                let Expr::Regex(src) = pattern else {
                    return None;
                };
                let regex = self.regex(src);
                // Pattern is a literal, so evaluating it has no side effect.
                // The replacement is evaluated next, then the target.
                self.expr(repl)?;
                let target = match target {
                    None => SubTarget::Record,
                    Some(Expr::Var(name)) => SubTarget::Var(self.name(name)),
                    Some(Expr::Index(name, subs)) => {
                        let mut sub = self.child();
                        sub.key(subs)?;
                        let array = sub.name(name);
                        self.adopt(&sub);
                        SubTarget::Elem {
                            array,
                            key: sub.chunk.code,
                        }
                    }
                    Some(Expr::Field(index)) => {
                        let mut sub = self.child();
                        sub.expr(index)?;
                        self.adopt(&sub);
                        SubTarget::Field(sub.chunk.code)
                    }
                    Some(_) => return None,
                };
                self.emit(Op::Sub { regex, target });
            }
            _ => return None,
        }
        Some(())
    }
}

fn flatten_print(args: &[Expr]) -> Option<Vec<&Expr>> {
    if args.len() == 1
        && let Expr::Group(g) = &args[0]
    {
        return Some(g.iter().collect());
    }
    if args.iter().any(|a| matches!(a, Expr::Group(_))) {
        return None;
    }
    Some(args.iter().collect())
}

fn cmp_holds(op: CmpOp, ord: Option<Ordering>) -> bool {
    let lt = ord == Some(Ordering::Less);
    let le = matches!(ord, Some(Ordering::Less | Ordering::Equal));
    let eq = ord == Some(Ordering::Equal);
    match op {
        CmpOp::Lt => lt,
        CmpOp::Le => le,
        CmpOp::Eq => eq,
        CmpOp::Ne => !eq,
        CmpOp::Gt => !le,
        CmpOp::Ge => !lt,
    }
}

struct ForState {
    keys: Vec<Key>,
    index: usize,
    arr: ArrayRef,
}

/// Buffers reused for every record, so the rule action does not allocate
/// a fresh stack and name table on every line.
pub struct Runner {
    stack: Vec<Value>,
    fors: Vec<ForState>,
    regexes: Vec<Option<Rc<Regex>>>,
    bound: Rc<Vec<Option<usize>>>,
    /// False when the chunk never passes a bare name to a function.
    track_refs: bool,
    /// Array references resolved on first use.  The inner loop of a
    /// program often alternates two arrays, and a one-entry cache misses
    /// on every switch.
    arrays: Vec<Option<ArrayRef>>,
    nums: Vec<Option<f64>>,
    refs: Vec<Option<String>>,
    functions: Vec<Rc<FunctionChunk>>,
}

impl Runner {
    pub fn new(interp: &mut Interp<'_>, chunk: &Chunk) -> Self {
        Runner {
            stack: Vec::with_capacity(16),
            fors: Vec::new(),
            regexes: vec![None; chunk.regexes.len()],
            bound: Rc::new(
                chunk
                    .names
                    .iter()
                    .map(|name| interp.vm_slot(name))
                    .collect(),
            ),
            track_refs: chunk_needs_refs(chunk),
            arrays: vec![None; chunk.names.len()],
            nums: vec![None; chunk.names.len()],
            refs: Vec::new(),
            functions: interp.vm_functions(),
        }
    }

    pub fn run(&mut self, interp: &mut Interp<'_>, chunk: &Chunk) -> R<()> {
        self.stack.clear();
        self.refs.clear();
        self.fors.clear();
        // Another rule may have changed a global since this runner last ran.
        self.nums.fill(None);
        run_code(
            interp,
            &chunk.code,
            &mut Machine {
                chunk,
                stack: &mut self.stack,
                fors: &mut self.fors,
                regexes: &mut self.regexes,
                bound_rc: Rc::clone(&self.bound),
                track_refs: self.track_refs,
                arrays: &mut self.arrays,
                nums: &mut self.nums,
                refs: &mut self.refs,
                functions: &self.functions,
            },
        )
    }
}

/// Run one compiled block.
pub fn run_chunk(interp: &mut Interp<'_>, chunk: &Chunk) -> R<()> {
    let mut runner = Runner::new(interp, chunk);
    runner.run(interp, chunk)
}

fn cached_array(
    interp: &mut Interp<'_>,
    chunk: &Chunk,
    bound: &[Option<usize>],
    arrays: &mut [Option<ArrayRef>],
    index: u16,
) -> R<ArrayRef> {
    let ix = index as usize;
    if let Some(arr) = &arrays[ix] {
        return Ok(arr.clone());
    }
    let name = &chunk.names[ix];
    let arr = match bound[ix] {
        Some(slot) => interp.vm_array_slot(slot, name)?,
        None => interp.vm_array(name)?,
    };
    arrays[ix] = Some(arr.clone());
    Ok(arr)
}

fn cached_regex(
    interp: &mut Interp<'_>,
    chunk: &Chunk,
    cache: &mut [Option<Rc<Regex>>],
    index: u16,
) -> R<Rc<Regex>> {
    if let Some(re) = &cache[index as usize] {
        return Ok(re.clone());
    }
    let re = interp.vm_regex(&chunk.regexes[index as usize])?;
    cache[index as usize] = Some(re.clone());
    Ok(re)
}

fn next_key(state: &mut ForState) -> Option<Key> {
    while state.index < state.keys.len() {
        let key = state.keys[state.index].clone();
        state.index += 1;
        if state.arr.borrow().contains(&key) {
            return Some(key);
        }
    }
    None
}

struct Machine<'a> {
    chunk: &'a Chunk,
    stack: &'a mut Vec<Value>,
    fors: &'a mut Vec<ForState>,
    regexes: &'a mut Vec<Option<Rc<Regex>>>,
    bound_rc: Rc<Vec<Option<usize>>>,
    arrays: &'a mut Vec<Option<ArrayRef>>,
    nums: &'a mut Vec<Option<f64>>,
    refs: &'a mut Vec<Option<String>>,
    functions: &'a [Rc<FunctionChunk>],
    track_refs: bool,
}

type PrintState = (Rc<[u8]>, Rc<[u8]>, Vec<u8>);

struct SavedCall<'a> {
    func_ix: Option<usize>,
    code: &'a [Op],
    pc: usize,
    bound: Rc<Vec<Option<usize>>>,
    arrays: Vec<Option<ArrayRef>>,
    nums: Vec<Option<f64>>,
    regexes: Vec<Option<Rc<crate::regex::Regex>>>,
    fors: usize,
}

fn run_code<'p, 'a>(interp: &mut Interp<'p>, code: &'a [Op], m: &mut Machine<'a>) -> R<()> {
    let top = m.chunk;
    let mut func_ix: Option<usize> = None;
    let mut chunk = top;
    let mut code = code;
    let stack = &mut *m.stack;
    let fors = &mut *m.fors;
    // Move the runner's buffers in and put them back before returning, so
    // a record does not clone the name table or drop the numeric cache.
    let mut regexes_owned = std::mem::take(m.regexes);
    let mut bound_owned = m.bound_rc.clone();
    let track_refs = m.track_refs;
    TRACK_REFS.set(track_refs);
    let mut arrays_owned = std::mem::take(m.arrays);
    let mut nums_owned = std::mem::take(m.nums);
    if nums_owned.len() != bound_owned.len() {
        nums_owned.resize(bound_owned.len(), None);
    }
    let mut calls: Vec<SavedCall<'a>> = Vec::new();
    let functions = m.functions;
    // Bound slots for each function, filled on the first call.
    let mut fn_bound: Vec<Option<Rc<Vec<Option<usize>>>>> = vec![None; functions.len()];
    let mut spare_arrays: Vec<Vec<Option<ArrayRef>>> = Vec::new();
    let mut spare_nums: Vec<Vec<Option<f64>>> = Vec::new();
    let mut spare_regexes: Vec<Vec<Option<Rc<Regex>>>> = Vec::new();
    let mut spare_cells: Vec<Vec<crate::interp::Cell>> = Vec::new();
    // When a slot holds a number, keep the f64 here so the next load or
    // `+=` does not clone the `Value`.  `None` means the slot is not a
    // plain number, or has not been seen yet.
    // Parallel to `stack`.  `Some(name)` means that argument was a bare
    // variable and must be passed by reference.
    let refs = &mut *m.refs;
    let mut subsep: Vec<Rc<[u8]>> = Vec::new();
    let mut print_ofs: Rc<[u8]> = Rc::from(&b" "[..]);
    let mut print_ors: Rc<[u8]> = Rc::from(&b"\n"[..]);
    let mut print_line: Vec<u8> = Vec::new();
    let mut print_stack: Vec<PrintState> = Vec::new();
    let mut pc = 0usize;
    let mut inline_base = 0usize;
    let mut pending: Vec<crate::interp::Cell> = Vec::new();
    let mut pending_stack: Vec<Vec<crate::interp::Cell>> = Vec::new();
    // Scalar-only calls keep locals here: (base, values).
    let mut scalar_locals: Vec<Value> = Vec::new();
    let mut scalar_bases: Vec<usize> = Vec::new();
    let mut scalar_calls: Vec<bool> = Vec::new();
    let mut scalar_saved: Vec<(Option<usize>, &[Op], usize)> = Vec::new();
    let result = (|| -> R<()> {
        loop {
            if pc >= code.len() {
                if scalar_calls.last() == Some(&true) {
                    scalar_calls.pop();
                    if let Some(base) = scalar_bases.pop() {
                        scalar_locals.truncate(base);
                    }
                    if let Some((saved_fn, saved_code, saved_pc)) = scalar_saved.pop() {
                        func_ix = saved_fn;
                        chunk = match func_ix {
                            Some(i) => &functions[i].chunk,
                            None => top,
                        };
                        code = saved_code;
                        pc = saved_pc;
                        push_val(stack, refs, Value::Uninit);
                        continue;
                    }
                }
                if let Some(saved) = calls.pop() {
                    // A function that ends without `return` yields uninitialized.
                    if scalar_calls.last() == Some(&false) {
                        scalar_calls.pop();
                    }
                    spare_cells.push(interp.vm_leave());
                    fors.truncate(saved.fors);
                    func_ix = saved.func_ix;
                    chunk = match func_ix {
                        Some(i) => &functions[i].chunk,
                        None => top,
                    };
                    code = saved.code;
                    pc = saved.pc;
                    bound_owned = saved.bound;
                    arrays_owned = saved.arrays;
                    nums_owned = saved.nums;
                    nums_owned.fill(None);
                    regexes_owned = saved.regexes;
                    if let Some((ofs, ors, line)) = print_stack.pop() {
                        print_ofs = ofs;
                        print_ors = ors;
                        print_line = line;
                    }
                    push_val(stack, refs, Value::Uninit);
                    continue;
                }
                break;
            }
            let op = &code[pc];
            pc += 1;
            match op {
                Op::ConstNum(n) => push_val(stack, refs, Value::Num(*n)),
                Op::ConstStr(i) => {
                    push_val(stack, refs, Value::Str(chunk.strings[*i as usize].clone()))
                }
                Op::LoadLocal(i) => {
                    if let Some(base) = scalar_bases.last() {
                        let v = scalar_locals[base + *i as usize].clone();
                        push_val(stack, refs, v);
                    } else {
                        push_val(stack, refs, interp.vm_get_local(*i as usize)?);
                    }
                }
                Op::StoreLocal(i) => {
                    let v = pop_val(stack, refs).expect("store local");
                    if let Some(base) = scalar_bases.last() {
                        scalar_locals[base + *i as usize] = v;
                    } else {
                        interp.vm_set_local(*i as usize, v)?;
                    }
                }
                Op::Load(i) => {
                    let ix = *i as usize;
                    if let Some(n) = nums_owned[ix] {
                        push_val(stack, refs, Value::Num(n));
                    } else {
                        let name = &chunk.names[ix];
                        let v = match bound_owned[ix] {
                            Some(slot) => interp.vm_get_slot(slot, name)?,
                            None => interp.vm_get(name)?,
                        };
                        if bound_owned[ix].is_some()
                            && let Value::Num(n) = v
                        {
                            nums_owned[ix] = Some(n);
                        }
                        push_val(stack, refs, v);
                    }
                }
                Op::StoreKeep(i) => {
                    let v = stack.last().expect("store keep").clone();
                    let ix = *i as usize;
                    nums_owned[ix] = match &v {
                        Value::Num(n) if bound_owned[ix].is_some() => Some(*n),
                        _ => None,
                    };
                    let name = &chunk.names[ix];
                    match bound_owned[ix] {
                        Some(slot) => interp.vm_set_slot(slot, name, v)?,
                        None => interp.vm_set(name, v)?,
                    }
                }
                Op::StoreLocalKeep(i) => {
                    let v = stack.last().expect("store local keep").clone();
                    if let Some(base) = scalar_bases.last() {
                        scalar_locals[base + *i as usize] = v;
                    } else {
                        interp.vm_set_local(*i as usize, v)?;
                    }
                }
                Op::Store(i) => {
                    let v = pop_val(stack, refs).expect("store");
                    let ix = *i as usize;
                    nums_owned[ix] = match v {
                        Value::Num(n) if bound_owned[ix].is_some() => Some(n),
                        _ => None,
                    };
                    let name = &chunk.names[ix];
                    match bound_owned[ix] {
                        Some(slot) => interp.vm_set_slot(slot, name, v)?,
                        None => interp.vm_set(name, v)?,
                    }
                }
                Op::Field0 => push_val(stack, refs, interp.vm_field(0)?),
                Op::Field => {
                    let n = pop_val(stack, refs).expect("field");
                    let i = interp.vm_field_number(&n)?;
                    push_val(stack, refs, interp.vm_field(i)?);
                }
                Op::StoreField => {
                    let v = pop_val(stack, refs).expect("store field");
                    let n = pop_val(stack, refs).expect("field number");
                    let i = interp.vm_field_number(&n)?;
                    interp.vm_set_field(i, v)?;
                }
                Op::ToStr => {
                    let v = pop_val(stack, refs).expect("tostr");
                    push_val(stack, refs, Value::Str(interp.vm_to_str(&v)));
                }
                Op::ResolveArray(i) => {
                    cached_array(interp, chunk, &bound_owned, &mut arrays_owned, *i)?;
                }
                Op::CheckField => {
                    let n = stack.last().expect("field index");
                    interp.vm_field_number(n)?;
                }
                Op::CallBegin => {
                    pending_stack.push(std::mem::take(&mut pending));
                }
                Op::Bind => {
                    if let Some(name) = refs.last().cloned().flatten() {
                        pop_val(stack, refs);
                        pending.push(interp.vm_bind_name(&name)?);
                    } else {
                        let v = pop_val(stack, refs).expect("bind");
                        pending.push(crate::interp::Cell::Scalar(v));
                    }
                }
                Op::PopFor => {
                    fors.pop();
                }
                Op::ToKey => {
                    let v = pop_val(stack, refs).expect("key");
                    // An integer subscript is the common case (`parts[i]`).
                    // Writing its digits avoids a CONVFMT conversion.
                    if let Value::Num(n) = v
                        && n.is_finite()
                        && n == n.trunc()
                        && (0.0..=1_000_000_000.0).contains(&n)
                    {
                        push_val(stack, refs, Value::Str(Rc::from(itoa(n as u64).as_slice())));
                    } else {
                        push_val(stack, refs, Value::Str(interp.vm_to_str(&v)));
                    }
                }
                Op::Concat => {
                    let right = pop_val(stack, refs).expect("concat right");
                    let left = pop_val(stack, refs).expect("concat left");
                    push_val(stack, refs, interp.vm_concat(&left, &right));
                }
                Op::In(i) => {
                    let key = pop_val(stack, refs).expect("in key");
                    let key = interp.vm_to_str(&key);
                    let arr = cached_array(interp, chunk, &bound_owned, &mut arrays_owned, *i)?;
                    let found = interp.vm_has_elem(&arr, &key);
                    push_val(stack, refs, Value::Num(if found { 1.0 } else { 0.0 }));
                }
                Op::Ref(i) => {
                    push_val(stack, refs, Value::Uninit);
                    *refs.last_mut().expect("ref") = Some(chunk.names[*i as usize].clone());
                }
                Op::CallUser { func, argc: _ } => {
                    let fi = *func as usize;
                    let args_now = std::mem::take(&mut pending);
                    pending = pending_stack.pop().unwrap_or_default();
                    pending_stack.push(args_now);
                    if functions[fi].scalar_only
                        && pending_stack.last().is_some_and(|args| {
                            args.iter()
                                .all(|cell| matches!(cell, crate::interp::Cell::Scalar(_)))
                        })
                    {
                        let nparams = functions[fi].params.len();
                        let base = scalar_locals.len();
                        for cell in pending_stack.pop().unwrap_or_default() {
                            match cell {
                                crate::interp::Cell::Scalar(v) => scalar_locals.push(v),
                                _ => crate::interp::vm_array_scalar("parameter")?,
                            }
                        }
                        while scalar_locals.len() < base + nparams {
                            scalar_locals.push(Value::Uninit);
                        }
                        scalar_saved.push((func_ix, code, pc));
                        scalar_bases.push(base);
                        scalar_calls.push(true);
                        func_ix = Some(fi);
                        chunk = &functions[fi].chunk;
                        code = &chunk.code;
                        pc = 0;
                        continue;
                    }
                    let mut cells = spare_cells.pop().unwrap_or_default();
                    cells.clear();
                    cells.append(&mut pending_stack.pop().unwrap_or_default());
                    scalar_calls.push(false);
                    print_stack.push((
                        print_ofs.clone(),
                        print_ors.clone(),
                        std::mem::take(&mut print_line),
                    ));
                    calls.push(SavedCall {
                        func_ix,
                        code,
                        pc,
                        bound: std::mem::take(&mut bound_owned),
                        arrays: std::mem::take(&mut arrays_owned),
                        nums: std::mem::take(&mut nums_owned),
                        regexes: std::mem::take(&mut regexes_owned),
                        fors: fors.len(),
                    });
                    interp.vm_enter(&functions[fi].name, cells)?;
                    func_ix = Some(fi);
                    chunk = &functions[fi].chunk;
                    code = &chunk.code;
                    pc = 0;
                    let entered = chunk;
                    if fn_bound[fi].is_none() {
                        fn_bound[fi] = Some(Rc::new(
                            entered
                                .names
                                .iter()
                                .map(|name| interp.vm_slot(name))
                                .collect(),
                        ));
                    }
                    bound_owned = Rc::clone(fn_bound[fi].as_ref().unwrap());
                    arrays_owned = spare_arrays.pop().unwrap_or_default();
                    arrays_owned.clear();
                    arrays_owned.resize(entered.names.len(), None);
                    nums_owned = spare_nums.pop().unwrap_or_default();
                    nums_owned.clear();
                    nums_owned.resize(entered.names.len(), None);
                    regexes_owned = spare_regexes.pop().unwrap_or_default();
                    regexes_owned.clear();
                    regexes_owned.resize(entered.regexes.len(), None);
                }
                Op::InlineBegin(argc) => {
                    inline_base = stack.len() - *argc as usize;
                }
                Op::LoadInline(i) => {
                    let v = stack[inline_base + *i as usize].clone();
                    push_val(stack, refs, v);
                }
                Op::InlineEnd(argc) => {
                    let v = pop_val(stack, refs).expect("inline result");
                    let keep = stack.len() - *argc as usize;
                    stack.truncate(keep);
                    refs.truncate(keep);
                    push_val(stack, refs, v);
                }
                Op::Return | Op::ReturnNone => {
                    let v = if matches!(op, Op::Return) {
                        pop_val(stack, refs).expect("return")
                    } else {
                        Value::Uninit
                    };
                    if scalar_calls.pop() == Some(true) {
                        if let Some(base) = scalar_bases.pop() {
                            scalar_locals.truncate(base);
                        }
                        if let Some((saved_fn, saved_code, saved_pc)) = scalar_saved.pop() {
                            func_ix = saved_fn;
                            chunk = match func_ix {
                                Some(i) => &functions[i].chunk,
                                None => top,
                            };
                            code = saved_code;
                            pc = saved_pc;
                            push_val(stack, refs, v);
                            continue;
                        }
                    } else {
                        spare_cells.push(interp.vm_leave());
                    }
                    if let Some(saved) = calls.pop() {
                        func_ix = saved.func_ix;
                        chunk = match func_ix {
                            Some(i) => &functions[i].chunk,
                            None => top,
                        };
                        code = saved.code;
                        pc = saved.pc;
                        spare_arrays.push(std::mem::take(&mut arrays_owned));
                        spare_nums.push(std::mem::take(&mut nums_owned));
                        spare_regexes.push(std::mem::take(&mut regexes_owned));
                        bound_owned = saved.bound;
                        arrays_owned = saved.arrays;
                        nums_owned = saved.nums;
                        nums_owned.fill(None);
                        regexes_owned = saved.regexes;
                        fors.truncate(saved.fors);
                        if let Some((ofs, ors, line)) = print_stack.pop() {
                            print_ofs = ofs;
                            print_ors = ors;
                            print_line = line;
                        }
                        push_val(stack, refs, v);
                    } else {
                        interp.vm_set_return(v);
                        return Ok(());
                    }
                }
                Op::CaptureSubsep => {
                    subsep.push(interp.vm_subsep());
                }
                Op::PopSubsep => {
                    subsep.pop();
                }
                Op::ConcatKey => {
                    let right = pop_val(stack, refs).expect("right key");
                    let left = pop_val(stack, refs).expect("left key");
                    let mut s = interp.vm_to_str(&left).to_vec();
                    let sep = subsep.last().cloned().unwrap_or_else(|| interp.vm_subsep());
                    s.extend_from_slice(&sep);
                    s.extend_from_slice(&interp.vm_to_str(&right));
                    push_val(stack, refs, Value::Str(Rc::from(s)));
                }
                Op::PrintBegin => {
                    let (ofs, ors) = interp.vm_ofs_ors();
                    print_ofs = ofs;
                    print_ors = ors;
                    print_line.clear();
                }
                Op::PrintArg { first } => {
                    let v = pop_val(stack, refs).expect("print arg");
                    if !first {
                        print_line.extend_from_slice(&print_ofs);
                    }
                    interp.vm_format_print_arg(&v, &mut print_line);
                }
                Op::PrintEnd => {
                    print_line.extend_from_slice(&print_ors);
                    interp.vm_write(&print_line)?;
                }
                Op::LoadElem(i) => {
                    let key = pop_val(stack, refs).expect("elem key");
                    let arr = cached_array(interp, chunk, &bound_owned, &mut arrays_owned, *i)?;
                    let value = if let Some(n) = int_key(&key) {
                        interp.vm_elem_arr_index(&arr, n)
                    } else {
                        let key = interp.vm_to_str(&key);
                        arr.borrow_mut().get_or_create(&key).clone()
                    };
                    push_val(stack, refs, value);
                }
                Op::StoreElem(i) | Op::StoreElemKeep(i) => {
                    let keep = matches!(op, Op::StoreElemKeep(_));
                    let v = pop_val(stack, refs).expect("elem value");
                    let key = pop_val(stack, refs).expect("elem key");
                    let key = key_bytes(interp, &key);
                    let arr = cached_array(interp, chunk, &bound_owned, &mut arrays_owned, *i)?;
                    arr.borrow_mut().set(&key, v.clone());
                    if keep {
                        push_val(stack, refs, v);
                    }
                }
                Op::Dup2 => {
                    let n = stack.len();
                    let a = stack[n - 2].clone();
                    let b = stack[n - 1].clone();
                    push_val(stack, refs, a);
                    push_val(stack, refs, b);
                }
                Op::DeleteArray(i) => {
                    let arr = cached_array(interp, chunk, &bound_owned, &mut arrays_owned, *i)?;
                    arr.borrow_mut().clear();
                    arrays_owned.fill(None);
                }
                Op::DeleteElem(i) => {
                    let key = pop_val(stack, refs).expect("delete key");
                    let key = key_bytes(interp, &key);
                    let arr = cached_array(interp, chunk, &bound_owned, &mut arrays_owned, *i)?;
                    arr.borrow_mut().remove(&key);
                }
                Op::Dup => {
                    let v = stack.last().expect("dup").clone();
                    let r = refs.last().cloned().flatten();
                    push_val(stack, refs, v);
                    if let Some(slot) = refs.last_mut() {
                        *slot = r;
                    }
                }
                Op::Swap => {
                    let n = stack.len();
                    stack.swap(n - 1, n - 2);
                    if refs.len() == stack.len() {
                        refs.swap(n - 1, n - 2);
                    }
                }
                Op::IncElem {
                    array,
                    incr,
                    prefix,
                } => {
                    let key = pop_val(stack, refs).expect("inc key");
                    let key = key_bytes(interp, &key);
                    let delta = if *incr { 1.0 } else { -1.0 };
                    let arr = cached_array(interp, chunk, &bound_owned, &mut arrays_owned, *array)?;
                    let old = arr.borrow_mut().add_number(&key, delta);
                    push_val(
                        stack,
                        refs,
                        Value::Num(if *prefix { old + delta } else { old }),
                    );
                }
                Op::Arith(op) => {
                    let b = pop_val(stack, refs).expect("arith right");
                    let a = pop_val(stack, refs).expect("arith left");
                    let x = number(&a);
                    let y = number(&b);
                    push_val(stack, refs, Value::Num(interp.vm_arith(*op, x, y)?));
                }
                Op::Compare(op) => {
                    let b = pop_val(stack, refs).expect("compare right");
                    let a = pop_val(stack, refs).expect("compare left");
                    let ord = match (&a, &b) {
                        (Value::Num(x), Value::Num(y)) => x.partial_cmp(y),
                        _ => compare(&a, &b, &interp.vm_convfmt()),
                    };
                    push_val(
                        stack,
                        refs,
                        Value::Num(if cmp_holds(*op, ord) { 1.0 } else { 0.0 }),
                    );
                }
                Op::Not => {
                    let v = pop_val(stack, refs).expect("not");
                    push_val(stack, refs, Value::Num(if v.to_bool() { 0.0 } else { 1.0 }));
                }
                Op::Neg => {
                    let v = pop_val(stack, refs).expect("neg");
                    push_val(stack, refs, Value::Num(-v.to_num()));
                }
                Op::ToNum => {
                    let v = pop_val(stack, refs).expect("unary plus");
                    push_val(stack, refs, Value::Num(v.to_num()));
                }
                Op::Jump(d) => pc = *d as usize,
                Op::JumpIfFalse(d) => {
                    if !stack.last().expect("jump").to_bool() {
                        pc = *d as usize;
                    }
                }
                Op::JumpIfTrue(d) => {
                    if stack.last().expect("jump").to_bool() {
                        pc = *d as usize;
                    }
                }
                Op::Pop => {
                    pop_val(stack, refs);
                }
                Op::LengthRecord => push_val(stack, refs, Value::Num(interp.vm_record_len())),
                Op::SlotCmpConst { slot, op, n } => {
                    let ix = *slot as usize;
                    let left = if let Some(v) = nums_owned[ix] {
                        Value::Num(v)
                    } else {
                        let name = &chunk.names[ix];
                        match bound_owned[ix] {
                            Some(s) => interp.vm_get_slot(s, name)?,
                            None => interp.vm_get(name)?,
                        }
                    };
                    let right = Value::Num(*n);
                    let ord = match &left {
                        Value::Num(x) => x.partial_cmp(n),
                        _ => compare(&left, &right, &interp.vm_convfmt()),
                    };
                    push_val(
                        stack,
                        refs,
                        Value::Num(if cmp_holds(*op, ord) { 1.0 } else { 0.0 }),
                    );
                }
                Op::AddSlots { dst, src } => {
                    let d = *dst as usize;
                    let s = *src as usize;
                    let a = slot_num(interp, chunk, &bound_owned, &nums_owned, d)?;
                    let b = slot_num(interp, chunk, &bound_owned, &nums_owned, s)?;
                    let sum = a + b;
                    if bound_owned[d].is_some() {
                        nums_owned[d] = Some(sum);
                    }
                    let name = &chunk.names[d];
                    match bound_owned[d] {
                        Some(slot) => interp.vm_set_slot(slot, name, Value::Num(sum))?,
                        None => interp.vm_set(name, Value::Num(sum))?,
                    }
                }
                Op::IncSlot(i) => {
                    let ix = *i as usize;
                    let n = slot_num(interp, chunk, &bound_owned, &nums_owned, ix)? + 1.0;
                    if bound_owned[ix].is_some() {
                        nums_owned[ix] = Some(n);
                    }
                    let name = &chunk.names[ix];
                    match bound_owned[ix] {
                        Some(slot) => interp.vm_set_slot(slot, name, Value::Num(n))?,
                        None => interp.vm_set(name, Value::Num(n))?,
                    }
                }
                Op::SplitRecord { array, regex } => {
                    let re = cached_regex(interp, chunk, &mut regexes_owned, *regex)?;
                    let arr = cached_array(interp, chunk, &bound_owned, &mut arrays_owned, *array)?;
                    let n = interp.vm_split_record(&arr, &re)?;
                    push_val(stack, refs, Value::Num(n));
                }
                Op::Length => {
                    let v = pop_val(stack, refs).expect("length");
                    let s = interp.vm_to_str(&v);
                    push_val(stack, refs, Value::Num(interp.vm_length(&s)));
                }
                Op::LengthVar(i) => {
                    let n = interp.vm_length_var(&chunk.names[*i as usize])?;
                    push_val(stack, refs, Value::Num(n));
                }
                Op::Tolower | Op::Toupper => {
                    let v = pop_val(stack, refs).expect("case");
                    let s = interp.vm_to_str(&v);
                    push_val(
                        stack,
                        refs,
                        Value::Str(Rc::from(interp.vm_case(&s, matches!(op, Op::Toupper)))),
                    );
                }
                Op::Split { array, regex } => {
                    let text = pop_val(stack, refs).expect("split");
                    let re = cached_regex(interp, chunk, &mut regexes_owned, *regex)?;
                    let arr = cached_array(interp, chunk, &bound_owned, &mut arrays_owned, *array)?;
                    let n = interp.vm_split(&arr, &text, &re)?;
                    push_val(stack, refs, Value::Num(n));
                }
                Op::ForIn { var, array, end } => {
                    nums_owned.fill(None);
                    let arr = cached_array(interp, chunk, &bound_owned, &mut arrays_owned, *array)?;
                    let keys = arr.borrow().keys();
                    fors.push(ForState {
                        keys,
                        index: 0,
                        arr,
                    });
                    match next_key(fors.last_mut().unwrap()) {
                        Some(key) => interp.vm_set(&chunk.names[*var as usize], Value::Str(key))?,
                        None => {
                            fors.pop();
                            pc = *end as usize;
                        }
                    }
                }
                Op::ForInNext { var, end } => {
                    nums_owned.fill(None);
                    match next_key(fors.last_mut().expect("for in")) {
                        Some(key) => interp.vm_set(&chunk.names[*var as usize], Value::Str(key))?,
                        None => {
                            fors.pop();
                            pc = *end as usize;
                        }
                    }
                }
                Op::Sub { regex, target } => {
                    nums_owned.fill(None);
                    let repl = pop_val(stack, refs).expect("sub replacement");
                    let re = cached_regex(interp, chunk, &mut regexes_owned, *regex)?;
                    let mut exec = Exec {
                        chunk,
                        stack,
                        fors,
                        regexes: &mut regexes_owned,
                        bound: bound_owned.as_slice(),
                        arrays: &mut arrays_owned,
                        nums: &mut nums_owned,
                        refs,
                        functions,
                    };
                    let n = apply_sub(interp, &mut exec, target, &repl, &re)?;
                    push_val(stack, refs, Value::Num(n));
                }
                Op::PrintRecord => interp.vm_print_record()?,
                Op::Print(argc) => {
                    let start = stack.len() - *argc as usize;
                    let args: Vec<Value> = stack.drain(start..).collect();
                    refs.drain(start..);
                    interp.vm_print(&args)?;
                }
                Op::Printf(parts) => {
                    printf(
                        interp,
                        parts,
                        &mut Machine {
                            chunk,
                            stack,
                            fors,
                            regexes: &mut regexes_owned,
                            arrays: &mut arrays_owned,
                            nums: &mut nums_owned,
                            refs,
                            functions,
                            bound_rc: Rc::clone(&bound_owned),
                            track_refs,
                        },
                    )?;
                }
            }
        }
        Ok(())
    })();
    *m.regexes = regexes_owned;
    *m.arrays = arrays_owned;
    *m.nums = nums_owned;
    result
}

thread_local! {
    static TRACK_REFS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

fn push_val(stack: &mut Vec<Value>, refs: &mut Vec<Option<String>>, v: Value) {
    stack.push(v);
    if TRACK_REFS.get() {
        refs.push(None);
    }
}

fn pop_val(stack: &mut Vec<Value>, refs: &mut Vec<Option<String>>) -> Option<Value> {
    if TRACK_REFS.get() {
        refs.pop();
    }
    stack.pop()
}

/// Decimal digits of a non-negative integer, without a format string.
fn itoa(mut n: u64) -> Vec<u8> {
    if n == 0 {
        return vec![b'0'];
    }
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    while n > 0 {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    buf[i..].to_vec()
}

fn slot_num(
    interp: &mut Interp<'_>,
    chunk: &Chunk,
    bound: &[Option<usize>],
    nums: &[Option<f64>],
    ix: usize,
) -> R<f64> {
    if let Some(n) = nums[ix] {
        return Ok(n);
    }
    let name = &chunk.names[ix];
    let v = match bound[ix] {
        Some(slot) => interp.vm_get_slot(slot, name)?,
        None => interp.vm_get(name)?,
    };
    Ok(v.to_num())
}

fn int_key(v: &Value) -> Option<u64> {
    match v {
        Value::Num(n)
            if n.is_finite() && *n == n.trunc() && (0.0..=1_000_000_000.0).contains(n) =>
        {
            Some(*n as u64)
        }
        _ => None,
    }
}

fn key_bytes(interp: &Interp<'_>, v: &Value) -> Rc<[u8]> {
    if let Some(n) = int_key(v) {
        Rc::from(itoa(n).as_slice())
    } else {
        interp.vm_to_str(v)
    }
}

fn number(v: &Value) -> f64 {
    match v {
        Value::Num(n) => *n,
        _ => v.to_num(),
    }
}

struct Exec<'a> {
    chunk: &'a Chunk,
    stack: &'a mut Vec<Value>,
    fors: &'a mut Vec<ForState>,
    regexes: &'a mut Vec<Option<Rc<Regex>>>,
    bound: &'a [Option<usize>],
    arrays: &'a mut Vec<Option<ArrayRef>>,
    nums: &'a mut Vec<Option<f64>>,
    refs: &'a mut Vec<Option<String>>,
    functions: &'a [Rc<FunctionChunk>],
}

fn apply_sub(
    interp: &mut Interp<'_>,
    exec: &mut Exec<'_>,
    target: &SubTarget,
    repl: &Value,
    re: &Regex,
) -> R<f64> {
    let repl = interp.vm_to_str(repl);
    match target {
        SubTarget::Record => interp.vm_sub_record(re, &repl),
        SubTarget::Var(i) => interp.vm_sub_var(&exec.chunk.names[*i as usize], re, &repl),
        SubTarget::Elem { array, key } => {
            run_code(
                interp,
                key,
                &mut Machine {
                    chunk: exec.chunk,
                    stack: exec.stack,
                    fors: exec.fors,
                    regexes: exec.regexes,
                    arrays: exec.arrays,
                    nums: exec.nums,
                    refs: exec.refs,
                    functions: exec.functions,
                    bound_rc: Rc::new(exec.bound.to_vec()),
                    track_refs: true,
                },
            )?;
            let key = pop_val(exec.stack, exec.refs).expect("sub key");
            let key = interp.vm_to_str(&key);
            interp.vm_sub_elem(&exec.chunk.names[*array as usize], &key, re, &repl)
        }
        SubTarget::Field(index) => {
            run_code(
                interp,
                index,
                &mut Machine {
                    chunk: exec.chunk,
                    stack: exec.stack,
                    fors: exec.fors,
                    regexes: exec.regexes,
                    arrays: exec.arrays,
                    nums: exec.nums,
                    refs: exec.refs,
                    functions: exec.functions,
                    bound_rc: Rc::new(exec.bound.to_vec()),
                    track_refs: true,
                },
            )?;
            let n = pop_val(exec.stack, exec.refs).expect("sub field");
            let i = interp.vm_field_number(&n)?;
            interp.vm_sub_field(i, re, &repl)
        }
    }
}

/// `printf`.  The format is evaluated first.  Each later argument is
/// evaluated only when the formatter asks for it, then any argument the
/// format did not use is evaluated and dropped, as the tree walker does.
fn printf<'p, 'a>(interp: &mut Interp<'p>, parts: &'a [Vec<Op>], m: &mut Machine<'a>) -> R<()> {
    run_code(interp, &parts[0], m)?;
    let fmt = pop_val(m.stack, m.refs).expect("printf format");
    let fmt = interp.vm_to_str(&fmt);
    let compiled = crate::format::compile_format(&fmt);
    let convfmt = interp.vm_convfmt();
    let mut out = Vec::new();
    let mut next = 1usize;
    let utf8 = interp.vm_utf8();
    let formatted = crate::format::format_compiled(&mut out, &compiled, &convfmt, utf8, |kind| {
        let value = if next < parts.len() {
            run_code(interp, &parts[next], m)?;
            next += 1;
            pop_val(m.stack, m.refs).expect("printf arg")
        } else {
            next += 1;
            Value::Str(crate::value::empty())
        };
        let _ = kind;
        Ok::<Value, crate::interp::Unwind>(value)
    });
    formatted?;
    while next < parts.len() {
        run_code(interp, &parts[next], m)?;
        pop_val(m.stack, m.refs);
        next += 1;
    }
    // Nested evaluation writes variables behind this chunk's numeric cache.
    m.nums.fill(None);
    interp.vm_write(&out)
}
