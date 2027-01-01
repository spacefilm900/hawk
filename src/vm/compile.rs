//! Compile a parsed program into bytecode.
//!
//! The compiler walks the same tree the walker walks, and it emits
//! instructions in the walker's evaluation order.  A construct outside
//! the compiled language returns a [`Fallback`] reason instead of guessing.

use std::rc::Rc;

use super::{
    Chunk, Compiled, CompiledRule, Fallback, FunctionChunk, GetlineTarget, Global, GlobalKind, Op,
    special_index,
};
use crate::ast::{AssignOp, BinOp, Expr, Program, Stmt, UnOp};
use crate::ast::{GetlineKind, Redirect};
use crate::lexer::Builtin;

pub fn compile_program(prog: &Program) -> Result<Compiled, Fallback> {
    if prog.functions.len() > u16::MAX as usize
        || prog
            .functions
            .iter()
            .any(|f| f.params.len() > u16::MAX as usize)
    {
        return Err(Fallback::Limit);
    }
    let mut cx = ProgramCx {
        functions: prog.functions.iter().map(|f| f.name.clone()).collect(),
        param_counts: prog.functions.iter().map(|f| f.params.len()).collect(),
        globals: Vec::new(),
        strings: Vec::new(),
        regexes: Vec::new(),
        uses_calls: false,
    };
    let mut begin = Vec::new();
    for block in &prog.begin {
        begin.push(compile_block(block, &mut cx, prog, &[])?);
    }
    let mut rules = Vec::new();
    for rule in &prog.rules {
        let pattern = match &rule.pattern {
            Some(e) => Some(compile_expr_chunk(e, &mut cx, prog)?),
            None => None,
        };
        let end = match &rule.end {
            Some(e) => Some(compile_expr_chunk(e, &mut cx, prog)?),
            None => None,
        };
        let action = match &rule.action {
            Some(body) => Some(compile_block(body, &mut cx, prog, &[])?),
            None => None,
        };
        rules.push(CompiledRule {
            pattern,
            end,
            action,
        });
    }
    let mut end = Vec::new();
    for block in &prog.end {
        end.push(compile_block(block, &mut cx, prog, &[])?);
    }
    let mut functions = Vec::new();
    for f in &prog.functions {
        let chunk = compile_block(&f.body, &mut cx, prog, &f.params)?;
        let scalar_only = chunk.code.iter().all(scalar_op);
        functions.push(Rc::new(FunctionChunk {
            name: f.name.clone(),
            params: f.params.clone(),
            chunk,
            scalar_only,
        }));
    }
    if cx.globals.len() > u16::MAX as usize
        || cx.strings.len() > u16::MAX as usize
        || cx.regexes.len() > u16::MAX as usize
    {
        return Err(Fallback::Limit);
    }
    Ok(Compiled {
        begin,
        rules,
        end,
        functions,
        globals: cx.globals,
        strings: cx.strings,
        regexes: cx.regexes,
        uses_calls: cx.uses_calls,
    })
}

struct ProgramCx {
    functions: Vec<String>,
    param_counts: Vec<usize>,
    globals: Vec<Global>,
    strings: Vec<Rc<[u8]>>,
    regexes: Vec<Vec<u8>>,
    uses_calls: bool,
}

fn scalar_op(op: &Op) -> bool {
    matches!(
        op,
        Op::ConstNum(_)
            | Op::ConstStr(_)
            | Op::LoadGlobal(_)
            | Op::StoreGlobal(_)
            | Op::StoreGlobalKeep(_)
            | Op::LoadLocal(_)
            | Op::StoreLocal(_)
            | Op::StoreLocalKeep(_)
            | Op::Field
            | Op::FieldN(_)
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
            | Op::IncGlobal(_)
            | Op::IncLocal(_)
            | Op::AddGlobals { .. }
            | Op::AddGlobalField { .. }
            | Op::GlobalCmpConst { .. }
            | Op::LocalCmpConst { .. }
            | Op::CheckField
            | Op::StoreField
    )
}

fn compile_expr_chunk(e: &Expr, cx: &mut ProgramCx, prog: &Program) -> Result<Chunk, Fallback> {
    let mut c = Compiler::fresh(cx, prog, &[]);
    c.expr(e)?;
    Ok(Chunk {
        code: c.code,
        spans: c.spans,
    })
}

fn compile_block(
    stmts: &[Stmt],
    cx: &mut ProgramCx,
    prog: &Program,
    locals: &[String],
) -> Result<Chunk, Fallback> {
    let mut c = Compiler::fresh(cx, prog, locals);
    for s in stmts {
        c.stmt(s)?;
    }
    c.fuse_return();
    Ok(Chunk {
        code: c.code,
        spans: c.spans,
    })
}

struct Compiler<'a> {
    code: Vec<Op>,
    spans: Vec<Option<crate::source::Span>>,
    span: Option<crate::source::Span>,
    /// Operator span of the print or printf now being compiled.
    redirect_span: Option<crate::source::Span>,
    cx: &'a mut ProgramCx,
    prog: &'a Program,
    locals: Vec<String>,
    loops: Vec<Loop>,
    depth: u32,
}

struct Loop {
    breaks: Vec<usize>,
    continues: Vec<usize>,
    continue_to: u32,
    for_in: bool,
}

impl<'a> Compiler<'a> {
    fn fresh(cx: &'a mut ProgramCx, prog: &'a Program, locals: &[String]) -> Self {
        Compiler {
            code: Vec::new(),
            spans: Vec::new(),
            span: None,
            redirect_span: None,
            cx,
            prog,
            locals: locals.to_vec(),
            loops: Vec::new(),
            depth: 0,
        }
    }

    fn child(&mut self) -> Compiler<'_> {
        Compiler {
            code: Vec::new(),
            spans: Vec::new(),
            span: self.span,
            redirect_span: self.redirect_span,
            cx: self.cx,
            prog: self.prog,
            locals: self.locals.clone(),
            loops: Vec::new(),
            depth: 0,
        }
    }

    fn local(&self, name: &str) -> Option<u16> {
        self.locals.iter().position(|n| n == name).map(|i| i as u16)
    }

    fn global(&mut self, name: &str) -> u16 {
        if let Some(i) = self.cx.globals.iter().position(|g| g.name == name) {
            return i as u16;
        }
        let kind = if name == "NF" {
            GlobalKind::Nf
        } else if let Some(i) = special_index(name) {
            GlobalKind::Special(i)
        } else {
            GlobalKind::Ordinary
        };
        self.cx.globals.push(Global {
            name: name.to_string(),
            kind,
        });
        (self.cx.globals.len() - 1) as u16
    }

    fn string(&mut self, s: &[u8]) -> u16 {
        self.cx.strings.push(Rc::from(s));
        (self.cx.strings.len() - 1) as u16
    }

    fn regex(&mut self, src: &[u8]) -> u16 {
        self.cx.regexes.push(src.to_vec());
        (self.cx.regexes.len() - 1) as u16
    }

    fn emit(&mut self, op: Op) -> usize {
        self.code.push(op);
        self.spans.push(self.span);
        self.code.len() - 1
    }

    fn here(&self) -> u32 {
        self.code.len() as u32
    }

    fn patch_end(&mut self, at: usize, dest: u32) {
        match &mut self.code[at] {
            Op::Jump(d) | Op::JumpIfFalse(d) | Op::JumpIfTrue(d) => *d = dest,
            Op::ForIn { end, .. } | Op::ForInNext { end, .. } => *end = dest,
            _ => {}
        }
    }

    fn load_var(&mut self, name: &str) {
        if let Some(i) = self.local(name) {
            self.emit(Op::LoadLocal(i));
        } else {
            let i = self.global(name);
            self.emit(Op::LoadGlobal(i));
        }
    }

    fn store_var(&mut self, name: &str) {
        if let Some(i) = self.local(name) {
            self.emit(Op::StoreLocal(i));
        } else {
            let i = self.global(name);
            self.emit(Op::StoreGlobal(i));
        }
    }

    fn store_var_keep(&mut self, name: &str) {
        if let Some(i) = self.local(name) {
            self.emit(Op::StoreLocalKeep(i));
        } else {
            let i = self.global(name);
            self.emit(Op::StoreGlobalKeep(i));
        }
    }

    fn stmt(&mut self, s: &Stmt) -> Result<(), Fallback> {
        let saved = self.span;
        if let Some(span) = self.prog.stmt_span(s) {
            self.span = Some(span);
        }
        let saved_redirect = self.redirect_span;
        self.redirect_span = self.prog.redirect_span(s);
        self.depth += 1;
        if self.depth > 400 {
            self.depth -= 1;
            self.span = saved;
            self.redirect_span = saved_redirect;
            return Err(Fallback::Limit);
        }
        let result = self.stmt_inner(s);
        self.depth -= 1;
        self.span = saved;
        self.redirect_span = saved_redirect;
        result
    }

    fn fuse_return(&mut self) {
        // `y = expr; return y` can return the value already on the stack.
        // A branch may land on the store, the load, or the return.  Removing
        // those instructions would leave that jump past the end of the
        // function, and the call would return an uninitialized value.
        let n = self.code.len();
        if n >= 3
            && matches!(self.code[n - 1], Op::Return)
            && let Op::LoadLocal(a) = self.code[n - 2]
            && let Op::StoreLocal(b) = self.code[n - 3]
            && a == b
        {
            let first = (n - 3) as u32;
            let targeted = self.code.iter().any(|op| match op {
                Op::Jump(d) | Op::JumpIfFalse(d) | Op::JumpIfTrue(d) => *d >= first,
                Op::ForIn { end, .. } | Op::ForInNext { end, .. } => *end >= first,
                _ => false,
            });
            if targeted {
                return;
            }
            self.code.truncate(n - 3);
            self.spans.truncate(n - 3);
            self.emit(Op::Return);
        }
    }

    fn stmt_inner(&mut self, s: &Stmt) -> Result<(), Fallback> {
        match s {
            Stmt::Block(body) => {
                for s in body {
                    self.stmt(s)?;
                }
            }
            Stmt::Expr(e) => {
                if !self.effect(e)? {
                    self.expr(e)?;
                    self.emit(Op::Pop);
                }
            }
            Stmt::Print { args, redirect } => {
                if args.is_empty() && redirect.is_none() {
                    self.emit(Op::PrintRecord);
                } else if args.is_empty() {
                    self.emit(Op::PrintBegin);
                    self.emit(Op::Field0);
                    self.emit(Op::PrintArg { first: true });
                    self.emit(Op::PrintEnd);
                    self.flush_print(redirect)?;
                } else {
                    let args = flatten_print(args)?;
                    self.emit(Op::PrintBegin);
                    for (k, a) in args.iter().enumerate() {
                        self.expr(a)?;
                        self.emit(Op::PrintArg { first: k == 0 });
                    }
                    self.emit(Op::PrintEnd);
                    self.flush_print(redirect)?;
                }
            }
            Stmt::Printf { args, redirect } => {
                if args.is_empty() {
                    // A bare printf prints nothing, but a redirection still opens.
                    self.print_line_clear_empty();
                    self.flush_print(redirect)?;
                    return Ok(());
                }
                let args = flatten_print(args)?;
                let mut parts = Vec::new();
                for a in args {
                    let mut sub = self.child();
                    sub.expr(a)?;
                    parts.push(Chunk {
                        code: sub.code,
                        spans: sub.spans,
                    });
                }
                self.emit(Op::Printf(parts));
                self.flush_print(redirect)?;
            }
            Stmt::If { test, then, orelse } => {
                self.expr(test)?;
                let jump = self.emit(Op::JumpIfFalse(0));
                self.emit(Op::Pop);
                self.stmt(then)?;
                if let Some(other) = orelse {
                    let end = self.emit(Op::Jump(0));
                    self.patch_end(jump, self.here());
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
                if self.loops.last().ok_or(Fallback::Other)?.for_in {
                    self.emit(Op::PopFor);
                }
                let at = self.emit(Op::Jump(0));
                self.loops
                    .last_mut()
                    .ok_or(Fallback::Other)?
                    .breaks
                    .push(at);
            }
            Stmt::Continue => {
                let at = self.emit(Op::Jump(0));
                self.loops
                    .last_mut()
                    .ok_or(Fallback::Other)?
                    .continues
                    .push(at);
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
                let (var_i, var_local) = if let Some(v) = self.local(var) {
                    (v, true)
                } else {
                    (self.global(var), false)
                };
                let (array_i, array_local) = if let Some(a) = self.local(array) {
                    (a, true)
                } else {
                    (self.global(array), false)
                };
                let start = self.emit(Op::ForIn {
                    var: var_i,
                    var_local,
                    array: array_i,
                    array_local,
                    end: 0,
                });
                self.loops.push(Loop {
                    breaks: Vec::new(),
                    continues: Vec::new(),
                    continue_to: 0,
                    for_in: true,
                });
                self.stmt(body)?;
                let cont = self.here();
                self.loops.last_mut().unwrap().continue_to = cont;
                self.emit(Op::ForInNext {
                    var: var_i,
                    var_local,
                    end: 0,
                });
                self.emit(Op::Jump(start as u32 + 1));
                let end = self.here();
                self.patch_end(start, end);
                let next = self.code.len() - 2;
                self.patch_end(next, end);
                self.finish_loop();
            }
            Stmt::Delete { array, subs } => match subs {
                None => {
                    if let Some(i) = self.local(array) {
                        self.emit(Op::DeleteLocal(i));
                    } else {
                        let i = self.global(array);
                        self.emit(Op::DeleteGlobal(i));
                    }
                }
                Some(subs) => {
                    self.resolve_array(array);
                    self.index_key(subs)?;
                    if subs.len() == 1 {
                        self.emit(Op::ToKey);
                    }
                    if let Some(i) = self.local(array) {
                        self.emit(Op::DeleteElemLocal(i));
                    } else {
                        let i = self.global(array);
                        self.emit(Op::DeleteElemGlobal(i));
                    }
                }
            },
            Stmt::Next => {
                self.emit(Op::Next);
            }
            Stmt::NextFile => {
                self.emit(Op::NextFile);
            }
            Stmt::Exit(status) => {
                if let Some(e) = status {
                    self.expr(e)?;
                    self.emit(Op::Exit { has_status: true });
                } else {
                    self.emit(Op::Exit { has_status: false });
                }
            }
        }
        Ok(())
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

    fn expr(&mut self, e: &Expr) -> Result<(), Fallback> {
        let saved = self.span;
        if let Some(span) = self.prog.expr_span(e) {
            self.span = Some(span);
        }
        self.depth += 1;
        if self.depth > 400 {
            self.depth -= 1;
            self.span = saved;
            return Err(Fallback::Limit);
        }
        let result = self.expr_inner(e);
        self.depth -= 1;
        self.span = saved;
        result
    }

    fn expr_inner(&mut self, e: &Expr) -> Result<(), Fallback> {
        match e {
            Expr::Num(n) => {
                self.emit(Op::ConstNum(*n));
            }
            Expr::Str(s) => {
                let i = self.string(s);
                self.emit(Op::ConstStr(i));
            }
            Expr::Var(name) => self.load_var(name),
            Expr::Field(index) => {
                if let Expr::Num(n) = index.as_ref()
                    && n.is_finite()
                    && *n >= 0.0
                    && *n == n.trunc()
                    && *n <= u32::MAX as f64
                {
                    if *n == 0.0 {
                        self.emit(Op::Field0);
                    } else {
                        self.emit(Op::FieldN(*n as u32));
                    }
                } else {
                    self.expr(index)?;
                    self.emit(Op::Field);
                }
            }
            Expr::Index(name, subs) => {
                self.resolve_array(name);
                self.index_key(subs)?;
                self.load_elem(name);
            }
            Expr::Assign(op, target, value) => self.assign(*op, target, value)?,
            Expr::Compare(op, l, r) => {
                if let (Expr::Var(name), Expr::Num(n)) = (l.as_ref(), r.as_ref()) {
                    if let Some(slot) = self.local(name) {
                        self.emit(Op::LocalCmpConst {
                            slot,
                            op: *op,
                            n: *n,
                        });
                    } else {
                        let slot = self.global(name);
                        self.emit(Op::GlobalCmpConst {
                            slot,
                            op: *op,
                            n: *n,
                        });
                    }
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
                if let Some(i) = self.local(name) {
                    self.emit(Op::InLocal(i));
                } else {
                    let i = self.global(name);
                    self.emit(Op::InGlobal(i));
                }
            }
            Expr::UserCall(name, args) => self.user_call(name, args)?,
            Expr::Regex(src) => {
                let regex = self.regex(src);
                self.emit(Op::RecordMatch {
                    regex,
                    negate: false,
                });
            }
            Expr::Match {
                negate,
                left,
                regex,
            } => {
                // The tree walker evaluates and compiles the regex first.
                self.regex_operand(regex)?;
                self.emit(Op::PrepRegex);
                self.expr(left)?;
                self.emit(Op::MatchOp { negate: *negate });
            }
            Expr::Getline {
                kind,
                target,
                source,
            } => {
                // Target validation keeps the target's span.  The operator
                // span is applied only to the getline instruction itself.
                self.getline(
                    *kind,
                    target.as_deref(),
                    source.as_deref(),
                    self.prog.getline_op_span(e),
                )?;
            }
            Expr::Group(_) => return Err(Fallback::Other),
        }
        Ok(())
    }

    fn user_call(&mut self, name: &str, args: &[Expr]) -> Result<(), Fallback> {
        let Some(func) = self.cx.functions.iter().position(|n| n == name) else {
            let i = self.string(name.as_bytes());
            self.emit(Op::CallUndefined(i));
            return Ok(());
        };
        let func = func as u16;
        let nparams = self.cx.param_counts[func as usize];
        self.cx.uses_calls = true;
        // A nested call must not overwrite arguments already bound by the caller.
        self.emit(Op::CallBegin);
        // Bind each parameter argument before the next argument runs.
        for (k, a) in args.iter().enumerate() {
            if k < nparams {
                if let Expr::Var(v) = a {
                    if let Some(i) = self.local(v) {
                        self.emit(Op::BindLocal(i));
                    } else {
                        let i = self.global(v);
                        self.emit(Op::BindGlobal(i));
                    }
                } else {
                    self.expr(a)?;
                    self.emit(Op::BindValue);
                }
            } else if let Expr::Var(v) = a {
                // Extra bare names are read, so a scalar use is visible.
                self.load_var(v);
                self.emit(Op::Pop);
            } else {
                self.expr(a)?;
                self.emit(Op::Pop);
            }
        }
        self.emit(Op::Call(func));
        Ok(())
    }

    fn logic(&mut self, l: &Expr, r: &Expr, and: bool) -> Result<(), Fallback> {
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
        Ok(())
    }

    fn index_key(&mut self, subs: &[Expr]) -> Result<(), Fallback> {
        if subs.len() == 1 {
            self.expr(&subs[0])
        } else {
            self.key(subs)
        }
    }

    fn key(&mut self, subs: &[Expr]) -> Result<(), Fallback> {
        let (first, rest) = subs.split_first().ok_or(Fallback::Other)?;
        if !rest.is_empty() {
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
            self.emit(Op::ReleaseSubsep);
        }
        Ok(())
    }

    fn resolve_array(&mut self, name: &str) {
        if let Some(i) = self.local(name) {
            self.emit(Op::ResolveLocalArray(i));
        } else {
            let i = self.global(name);
            self.emit(Op::ResolveGlobalArray(i));
        }
    }

    fn load_elem(&mut self, name: &str) {
        if let Some(i) = self.local(name) {
            self.emit(Op::LoadElemLocal(i));
        } else {
            let i = self.global(name);
            self.emit(Op::LoadElemGlobal(i));
        }
    }

    fn effect(&mut self, e: &Expr) -> Result<bool, Fallback> {
        let saved = self.span;
        if let Some(span) = self.prog.expr_span(e) {
            self.span = Some(span);
        }
        let result = self.effect_inner(e);
        self.span = saved;
        result
    }

    fn effect_inner(&mut self, e: &Expr) -> Result<bool, Fallback> {
        match e {
            Expr::Assign(op, target, value) => {
                self.assign_store(*op, target, value)?;
                Ok(true)
            }
            Expr::IncDec { incr, target, .. } => match target.as_ref() {
                Expr::Var(name) if self.local(name).is_none() && *incr => {
                    let i = self.global(name);
                    self.emit(Op::IncGlobal(i));
                    Ok(true)
                }
                Expr::Var(name) => {
                    if let Some(i) = self.local(name)
                        && *incr
                    {
                        self.emit(Op::IncLocal(i));
                        return Ok(true);
                    }
                    self.load_var(name);
                    self.emit(Op::ToNum);
                    self.emit(Op::ConstNum(1.0));
                    self.emit(Op::Arith(if *incr { BinOp::Add } else { BinOp::Sub }));
                    self.store_var(name);
                    Ok(true)
                }
                Expr::Index(name, subs) => {
                    if let [Expr::Field(index)] = subs.as_slice()
                        && let Expr::Num(n) = index.as_ref()
                        && n.is_finite()
                        && *n >= 1.0
                        && *n == n.trunc()
                        && *n <= u32::MAX as f64
                    {
                        let field = *n as u32;
                        if let Some(array) = self.local(name) {
                            self.emit(Op::IncElemFieldLocal {
                                array,
                                field,
                                incr: *incr,
                                prefix: false,
                            });
                        } else {
                            let array = self.global(name);
                            self.emit(Op::IncElemFieldGlobal {
                                array,
                                field,
                                incr: *incr,
                                prefix: false,
                            });
                        }
                    } else {
                        self.index_key(subs)?;
                        if let Some(array) = self.local(name) {
                            self.emit(Op::IncElemLocal {
                                array,
                                incr: *incr,
                                prefix: false,
                            });
                        } else {
                            let array = self.global(name);
                            self.emit(Op::IncElemGlobal {
                                array,
                                incr: *incr,
                                prefix: false,
                            });
                        }
                    }
                    self.emit(Op::Pop);
                    Ok(true)
                }
                _ => Ok(false),
            },
            _ => Ok(false),
        }
    }

    fn assign(&mut self, op: AssignOp, target: &Expr, value: &Expr) -> Result<(), Fallback> {
        self.assign_keep(op, target, value)
    }

    fn assign_keep(&mut self, op: AssignOp, target: &Expr, value: &Expr) -> Result<(), Fallback> {
        match target {
            Expr::Var(name) => self.assign_value(op, name, value)?,
            Expr::Index(name, subs) => {
                let assign_span = self.span;
                if let Some(span) = self.prog.expr_span(target) {
                    self.span = Some(span);
                }
                self.resolve_array(name);
                self.index_key(subs)?;
                if subs.len() == 1 {
                    self.emit(Op::ToKey);
                }
                if let Some(bin) = op.0 {
                    // Resolve the key first, evaluate the right-hand side,
                    // then read the current element.
                    self.expr(value)?;
                    self.load_elem_under(name);
                    self.emit(Op::Swap);
                    // Division by zero belongs to the operator, not the array name.
                    self.span = assign_span;
                    self.emit(Op::Arith(bin));
                } else {
                    self.expr(value)?;
                }
                self.store_elem_keep(name);
            }
            Expr::Field(index) => {
                let assign_span = self.span;
                if let Some(span) = self.prog.expr_span(target) {
                    self.span = Some(span);
                }
                self.expr(index)?;
                self.emit(Op::CheckField);
                if let Some(bin) = op.0 {
                    // Resolve the index, evaluate the right-hand side, then
                    // read the current field.
                    self.expr(value)?;
                    self.emit(Op::LoadFieldUnder);
                    self.emit(Op::Swap);
                    // Division by zero belongs to the operator, not the field.
                    self.span = assign_span;
                    self.emit(Op::Arith(bin));
                } else {
                    self.expr(value)?;
                }
                self.emit(Op::StoreFieldKeep);
            }
            _ => return Err(Fallback::Other),
        }
        Ok(())
    }

    fn assign_value(&mut self, op: AssignOp, name: &str, value: &Expr) -> Result<(), Fallback> {
        match op.0 {
            None => self.expr(value)?,
            Some(bin) => {
                self.expr(value)?;
                self.load_var(name);
                self.emit(Op::Swap);
                self.emit(Op::Arith(bin));
            }
        }
        self.store_var_keep(name);
        Ok(())
    }

    fn assign_store(&mut self, op: AssignOp, target: &Expr, value: &Expr) -> Result<(), Fallback> {
        match target {
            Expr::Var(name) => {
                match op.0 {
                    None => self.expr(value)?,
                    Some(BinOp::Add)
                        if self.local(name).is_none()
                            && matches!(value, Expr::Field(ix) if matches!(ix.as_ref(), Expr::Num(n) if n.is_finite() && *n >= 0.0 && *n == n.trunc() && *n <= u32::MAX as f64)) =>
                    {
                        let Expr::Field(ix) = value else {
                            unreachable!()
                        };
                        let Expr::Num(n) = ix.as_ref() else {
                            unreachable!()
                        };
                        let dst = self.global(name);
                        self.emit(Op::AddGlobalField {
                            dst,
                            field: *n as u32,
                        });
                        return Ok(());
                    }
                    Some(BinOp::Add)
                        if self.local(name).is_none()
                            && matches!(value, Expr::Var(src) if self.local(src).is_none()) =>
                    {
                        let Expr::Var(src) = value else {
                            unreachable!()
                        };
                        let dst = self.global(name);
                        let src = self.global(src);
                        self.emit(Op::AddGlobals { dst, src });
                        return Ok(());
                    }
                    Some(bin) => {
                        self.expr(value)?;
                        self.load_var(name);
                        self.emit(Op::Swap);
                        self.emit(Op::Arith(bin));
                    }
                }
                self.store_var(name);
            }
            Expr::Index(name, subs) => {
                let assign_span = self.span;
                if let Some(span) = self.prog.expr_span(target) {
                    self.span = Some(span);
                }
                self.resolve_array(name);
                self.index_key(subs)?;
                if subs.len() == 1 {
                    self.emit(Op::ToKey);
                }
                if let Some(bin) = op.0 {
                    self.expr(value)?;
                    self.load_elem_under(name);
                    self.emit(Op::Swap);
                    self.span = assign_span;
                    self.emit(Op::Arith(bin));
                } else {
                    self.expr(value)?;
                }
                self.store_elem(name);
            }
            Expr::Field(index) => {
                let assign_span = self.span;
                if let Some(span) = self.prog.expr_span(target) {
                    self.span = Some(span);
                }
                self.expr(index)?;
                self.emit(Op::CheckField);
                if let Some(bin) = op.0 {
                    self.expr(value)?;
                    self.emit(Op::LoadFieldUnder);
                    self.emit(Op::Swap);
                    self.span = assign_span;
                    self.emit(Op::Arith(bin));
                } else {
                    self.expr(value)?;
                }
                self.emit(Op::StoreField);
            }
            _ => return Err(Fallback::Other),
        }
        Ok(())
    }

    fn load_elem_under(&mut self, name: &str) {
        if let Some(i) = self.local(name) {
            self.emit(Op::LoadElemUnderLocal(i));
        } else {
            let i = self.global(name);
            self.emit(Op::LoadElemUnderGlobal(i));
        }
    }

    fn store_elem(&mut self, name: &str) {
        if let Some(i) = self.local(name) {
            self.emit(Op::StoreElemLocal(i));
        } else {
            let i = self.global(name);
            self.emit(Op::StoreElemGlobal(i));
        }
    }

    fn store_elem_keep(&mut self, name: &str) {
        if let Some(i) = self.local(name) {
            self.emit(Op::StoreElemLocalKeep(i));
        } else {
            let i = self.global(name);
            self.emit(Op::StoreElemGlobalKeep(i));
        }
    }

    fn incdec(&mut self, incr: bool, prefix: bool, target: &Expr) -> Result<(), Fallback> {
        match target {
            Expr::Index(name, subs) => {
                // `c[$1]++` is the regex-FS benchmark.  Use the field text
                // as the key without building a value first.
                if let [Expr::Field(index)] = subs.as_slice()
                    && let Expr::Num(n) = index.as_ref()
                    && n.is_finite()
                    && *n >= 1.0
                    && *n == n.trunc()
                    && *n <= u32::MAX as f64
                {
                    let field = *n as u32;
                    if let Some(array) = self.local(name) {
                        self.emit(Op::IncElemFieldLocal {
                            array,
                            field,
                            incr,
                            prefix,
                        });
                    } else {
                        let array = self.global(name);
                        self.emit(Op::IncElemFieldGlobal {
                            array,
                            field,
                            incr,
                            prefix,
                        });
                    }
                    return Ok(());
                }
                self.index_key(subs)?;
                if let Some(array) = self.local(name) {
                    self.emit(Op::IncElemLocal {
                        array,
                        incr,
                        prefix,
                    });
                } else {
                    let array = self.global(name);
                    self.emit(Op::IncElemGlobal {
                        array,
                        incr,
                        prefix,
                    });
                }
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
                    self.emit(Op::ToNum);
                    self.emit(Op::Dup);
                    self.emit(Op::ConstNum(1.0));
                    self.emit(Op::Arith(if incr { BinOp::Add } else { BinOp::Sub }));
                    self.store_var(name);
                }
            }
            Expr::Field(index) => self.field_incdec(incr, prefix, index)?,
            _ => return Err(Fallback::Other),
        }
        Ok(())
    }

    fn field_incdec(&mut self, incr: bool, prefix: bool, index: &Expr) -> Result<(), Fallback> {
        self.expr(index)?;
        self.emit(Op::CheckField);
        if prefix {
            // [index] -> read, add, store, leave the new value.
            self.emit(Op::Dup);
            self.emit(Op::Field);
            self.emit(Op::ToNum);
            self.emit(Op::ConstNum(1.0));
            self.emit(Op::Arith(if incr { BinOp::Add } else { BinOp::Sub }));
            self.emit(Op::StoreFieldKeep);
        } else {
            // Keep the old numeric value under the store.
            self.emit(Op::Dup);
            self.emit(Op::Field);
            self.emit(Op::ToNum); // [index, old]
            self.emit(Op::Swap); // [old, index]
            self.emit(Op::Dup); // [old, index, index]
            self.emit(Op::Field);
            self.emit(Op::ToNum);
            self.emit(Op::ConstNum(1.0));
            self.emit(Op::Arith(if incr { BinOp::Add } else { BinOp::Sub }));
            self.emit(Op::StoreFieldKeep); // [old, new]
            self.emit(Op::Pop); // [old]
        }
        Ok(())
    }

    fn call(&mut self, b: Builtin, args: &[Expr]) -> Result<(), Fallback> {
        match b {
            Builtin::Length => match args {
                [] => {
                    self.emit(Op::Field0);
                    self.emit(Op::Length);
                }
                [Expr::Var(name)] => {
                    if let Some(i) = self.local(name) {
                        self.emit(Op::LengthLocal(i));
                    } else {
                        let i = self.global(name);
                        self.emit(Op::LengthGlobal(i));
                    }
                }
                [Expr::Field(ix)] if matches!(ix.as_ref(), Expr::Num(n) if *n == 0.0) => {
                    self.emit(Op::LengthRecord);
                }
                [arg] => {
                    self.expr(arg)?;
                    self.emit(Op::Length);
                }
                _ => return Err(Fallback::Builtin),
            },
            Builtin::Tolower | Builtin::Toupper => {
                let [arg] = args else {
                    return Err(Fallback::Builtin);
                };
                self.expr(arg)?;
                self.emit(if b == Builtin::Tolower {
                    Op::Tolower
                } else {
                    Op::Toupper
                });
            }
            Builtin::Split => {
                let (text, array, pattern) = match args {
                    [text, array] => (text, array, None),
                    [text, array, pattern] => (text, array, Some(pattern)),
                    _ => return Err(Fallback::Builtin),
                };
                let Expr::Var(name) = array else {
                    return Err(Fallback::Other);
                };
                let Some(Expr::Regex(src)) = pattern else {
                    let (array, local) = if let Some(i) = self.local(name) {
                        (i, true)
                    } else {
                        (self.global(name), false)
                    };
                    self.expr(text)?;
                    // The walker resolves the destination, then converts
                    // the text, before the separator runs.
                    self.emit(Op::SplitCheck { array, local });
                    self.emit(Op::ToStr);
                    if let Some(sep) = pattern {
                        self.expr(sep)?;
                    }
                    self.emit(Op::SplitFs {
                        array,
                        local,
                        has_sep: pattern.is_some(),
                    });
                    return Ok(());
                };
                let regex = self.regex(src);
                let (array, local) = if let Some(i) = self.local(name) {
                    (i, true)
                } else {
                    (self.global(name), false)
                };
                if matches!(text, Expr::Field(ix) if matches!(ix.as_ref(), Expr::Num(n) if *n == 0.0))
                {
                    self.emit(Op::SplitRecord {
                        array,
                        regex,
                        local,
                    });
                } else {
                    self.expr(text)?;
                    self.emit(Op::Split {
                        array,
                        regex,
                        local,
                    });
                }
            }
            Builtin::Gsub => {
                if matches!(args.first(), Some(Expr::Regex(_)))
                    && matches!(args, [_, _] | [_, _, Expr::Field(_)])
                    && (args.len() == 2
                        || matches!(args.get(2), Some(Expr::Field(ix)) if matches!(ix.as_ref(), Expr::Num(n) if *n == 0.0)))
                {
                    let Expr::Regex(src) = &args[0] else {
                        unreachable!()
                    };
                    let regex = self.regex(src);
                    self.expr(&args[1])?;
                    self.emit(Op::ToStr);
                    self.emit(Op::GsubRecord { regex });
                } else {
                    self.sub_or_gsub(args, true)?;
                }
            }
            Builtin::Sub => {
                // Literal patterns keep the stage 2 fast path.  A computed
                // pattern is compiled when the call runs.
                if !matches!(args.first(), Some(Expr::Regex(_))) {
                    self.sub_or_gsub(args, false)?;
                    return Ok(());
                }
                self.sub_literal(args)?;
            }
            Builtin::Substr => {
                if args.len() == 2 {
                    self.expr(&args[0])?;
                    self.emit(Op::ToStr);
                    self.expr(&args[1])?;
                    self.emit(Op::Substr { three: false });
                } else if args.len() == 3 {
                    self.expr(&args[0])?;
                    self.emit(Op::ToStr);
                    self.expr(&args[1])?;
                    self.expr(&args[2])?;
                    self.emit(Op::Substr { three: true });
                } else {
                    return Err(Fallback::Builtin);
                }
            }
            Builtin::Index => {
                let [a, b] = args else {
                    return Err(Fallback::Builtin);
                };
                self.expr(a)?;
                self.emit(Op::ToStr);
                self.expr(b)?;
                self.emit(Op::Index);
            }
            Builtin::Match => {
                let [text, regex] = args else {
                    return Err(Fallback::Builtin);
                };
                self.expr(text)?;
                self.emit(Op::ToStr);
                self.regex_operand(regex)?;
                self.emit(Op::MatchBuiltin);
            }
            Builtin::Sprintf => {
                if args.is_empty() {
                    return Err(Fallback::Builtin);
                }
                let mut parts = Vec::new();
                for (i, a) in args.iter().enumerate() {
                    let mut sub = self.child();
                    sub.expr(a)?;
                    // The format is converted before later arguments run.
                    if i == 0 {
                        sub.emit(Op::ToStr);
                    }
                    parts.push(Chunk {
                        code: sub.code,
                        spans: sub.spans,
                    });
                }
                self.emit(Op::Sprintf(parts));
            }
            Builtin::Sin
            | Builtin::Cos
            | Builtin::Exp
            | Builtin::Log
            | Builtin::Sqrt
            | Builtin::Int => {
                let [arg] = args else {
                    return Err(Fallback::Builtin);
                };
                self.expr(arg)?;
                let which = match b {
                    Builtin::Sin => 0,
                    Builtin::Cos => 1,
                    Builtin::Exp => 2,
                    Builtin::Log => 3,
                    Builtin::Sqrt => 4,
                    _ => 5,
                };
                self.emit(Op::Math1(which));
            }
            Builtin::Atan2 => {
                let [y, x] = args else {
                    return Err(Fallback::Builtin);
                };
                self.expr(y)?;
                self.expr(x)?;
                self.emit(Op::Atan2);
            }
            Builtin::Rand => {
                self.emit(Op::Rand);
            }
            Builtin::Srand => {
                if let Some(a) = args.first() {
                    self.expr(a)?;
                    self.emit(Op::Srand { has_seed: true });
                } else {
                    self.emit(Op::Srand { has_seed: false });
                }
            }
            Builtin::System => {
                let [arg] = args else {
                    return Err(Fallback::Builtin);
                };
                self.expr(arg)?;
                self.emit(Op::System);
            }
            Builtin::Close => {
                let [arg] = args else {
                    return Err(Fallback::Builtin);
                };
                self.expr(arg)?;
                self.emit(Op::Close);
            }
            Builtin::Fflush => {
                if let Some(a) = args.first() {
                    self.expr(a)?;
                    self.emit(Op::Fflush { has_name: true });
                } else {
                    self.emit(Op::Fflush { has_name: false });
                }
            }
        }
        Ok(())
    }

    fn regex_operand(&mut self, e: &Expr) -> Result<(), Fallback> {
        if let Expr::Regex(src) = e {
            let i = self.string(src);
            self.emit(Op::ConstStr(i));
            Ok(())
        } else {
            self.expr(e)
        }
    }

    fn redirect(&mut self, redirect: &Option<(Redirect, Expr)>) -> Result<(), Fallback> {
        let Some((kind, dest)) = redirect else {
            return Ok(());
        };
        self.expr(dest)?;
        let kind = match kind {
            Redirect::Write => 0,
            Redirect::Append => 1,
            Redirect::Pipe => 2,
        };
        // The write instruction carries the operator span.  A later write
        // failure is moved back to the print or printf when it is reported.
        let saved = self.span;
        if let Some(span) = self.redirect_span {
            self.span = Some(span);
        }
        self.emit(Op::PrintWrite { kind });
        self.span = saved;
        Ok(())
    }

    fn print_line_clear_empty(&mut self) {
        self.emit(Op::PrintBegin);
        // PrintBegin captures ORS, but a bare printf must not append it.
        self.emit(Op::PrintBare);
    }

    fn flush_print(&mut self, redirect: &Option<(Redirect, Expr)>) -> Result<(), Fallback> {
        if redirect.is_none() {
            self.emit(Op::PrintFlush);
            Ok(())
        } else {
            self.redirect(redirect)
        }
    }

    fn getline(
        &mut self,
        kind: GetlineKind,
        target: Option<&Expr>,
        source: Option<&Expr>,
        op_span: Option<crate::source::Span>,
    ) -> Result<(), Fallback> {
        // File and command forms evaluate the source first, then the target.
        if !matches!(kind, GetlineKind::Simple)
            && let Some(src) = source
        {
            // Capture `RS` first.  Then convert the source before the
            // target runs, because the target may change `CONVFMT`.
            self.emit(Op::CaptureRs);
            self.expr(src)?;
            self.emit(Op::ToStr);
        }
        let target = match target {
            None => GetlineTarget::None,
            Some(Expr::Var(name)) => {
                if let Some(i) = self.local(name) {
                    GetlineTarget::Local(i)
                } else {
                    GetlineTarget::Global(self.global(name))
                }
            }
            Some(field @ Expr::Field(index)) => {
                self.expr(index)?;
                let saved = self.span;
                if let Some(span) = self.prog.expr_span(field) {
                    self.span = Some(span);
                }
                self.emit(Op::CheckField);
                self.span = saved;
                GetlineTarget::Field
            }
            Some(Expr::Index(name, subs)) => {
                self.resolve_array(name);
                self.key(subs)?;
                if let Some(i) = self.local(name) {
                    GetlineTarget::ElemLocal(i)
                } else {
                    GetlineTarget::ElemGlobal(self.global(name))
                }
            }
            Some(_) => return Err(Fallback::Other),
        };
        let kind = match kind {
            GetlineKind::Simple => 0,
            GetlineKind::File => 1,
            GetlineKind::Cmd => 2,
        };
        let saved = self.span;
        if let Some(span) = op_span {
            self.span = Some(span);
        }
        self.emit(Op::Getline { kind, target });
        self.span = saved;
        Ok(())
    }

    fn sub_literal(&mut self, args: &[Expr]) -> Result<(), Fallback> {
        let (pattern, repl, target) = match args {
            [p, r] => (p, r, None),
            [p, r, t] => (p, r, Some(t)),
            _ => return Err(Fallback::Builtin),
        };
        let Expr::Regex(src) = pattern else {
            return Err(Fallback::Other);
        };
        let regex = self.regex(src);
        self.expr(repl)?;
        self.emit(Op::ToStr);
        match target {
            None => {
                self.emit(Op::SubRecord { regex });
            }
            Some(Expr::Var(name)) => {
                if let Some(i) = self.local(name) {
                    self.emit(Op::SubLocal { regex, var: i });
                } else {
                    let i = self.global(name);
                    self.emit(Op::SubGlobal { regex, var: i });
                }
            }
            Some(Expr::Index(name, subs)) => {
                self.resolve_array(name);
                self.key(subs)?;
                if let Some(i) = self.local(name) {
                    self.emit(Op::SubElemLocal { regex, array: i });
                } else {
                    let i = self.global(name);
                    self.emit(Op::SubElemGlobal { regex, array: i });
                }
            }
            Some(Expr::Field(index)) => {
                self.expr(index)?;
                self.emit(Op::CheckField);
                self.emit(Op::SubField { regex });
            }
            Some(_) => return Err(Fallback::Other),
        }
        Ok(())
    }

    fn sub_or_gsub(&mut self, args: &[Expr], global: bool) -> Result<(), Fallback> {
        let (pattern, repl, target) = match args {
            [p, r] => (p, r, None),
            [p, r, t] => (p, r, Some(t)),
            _ => return Err(Fallback::Builtin),
        };
        // Pattern, then replacement, then the target.
        self.regex_operand(pattern)?;
        // Compile the pattern before the replacement or the target runs.
        self.emit(Op::PrepRegex);
        self.expr(repl)?;
        // The walker converts the replacement before it resolves the target.
        self.emit(Op::ToStr);
        match target {
            None => {
                self.emit(Op::Field0);
                self.emit(Op::SubDyn { global });
                self.emit(Op::SubStoreField0);
            }
            Some(Expr::Var(name)) => {
                if let Some(i) = self.local(name) {
                    self.emit(Op::LoadLocal(i));
                } else {
                    let i = self.global(name);
                    self.emit(Op::LoadGlobal(i));
                }
                self.emit(Op::SubDyn { global });
                // Count is on the stack.  The helper stored the new text
                // only when the target was the record; variable targets
                // are written by SubStore.
                if let Some(i) = self.local(name) {
                    self.emit(Op::SubStoreLocal(i));
                } else {
                    let i = self.global(name);
                    self.emit(Op::SubStoreGlobal(i));
                }
            }
            Some(Expr::Field(index)) => {
                self.expr(index)?;
                self.emit(Op::CheckField);
                self.emit(Op::LoadFieldKeep);
                self.emit(Op::SubDynField { global });
                self.emit(Op::SubStoreField);
            }
            Some(Expr::Index(name, subs)) => {
                self.resolve_array(name);
                self.key(subs)?;
                if let Some(i) = self.local(name) {
                    self.emit(Op::LoadElemKeepLocal(i));
                } else {
                    let i = self.global(name);
                    self.emit(Op::LoadElemKeepGlobal(i));
                }
                self.emit(Op::SubDynElem { global });
                if let Some(i) = self.local(name) {
                    self.emit(Op::SubStoreElemLocal(i));
                } else {
                    let i = self.global(name);
                    self.emit(Op::SubStoreElemGlobal(i));
                }
            }
            Some(_) => {
                // The parser accepts only a variable, element, or field.
                // Anything else stays on the tree walker.
                return Err(Fallback::Other);
            }
        }
        Ok(())
    }
}

fn flatten_print(args: &[Expr]) -> Result<Vec<&Expr>, Fallback> {
    if args.len() == 1
        && let Expr::Group(g) = &args[0]
    {
        return Ok(g.iter().collect());
    }
    if args.iter().any(|a| matches!(a, Expr::Group(_))) {
        return Err(Fallback::Other);
    }
    Ok(args.iter().collect())
}
