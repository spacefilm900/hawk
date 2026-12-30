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
    Field,
    Field0,
    StoreField,
    /// Pop a value and push its subscript text.
    ToKey,
    /// Pop two keys and push them joined by SUBSEP.
    ConcatKey,
    LoadElem(u16),
    StoreElem(u16),
    Dup,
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
}

/// Compile `prog` when every construct is in the slice.
pub fn compile(prog: &Program) -> Option<Compiled> {
    if !prog.functions.is_empty() {
        return None;
    }
    let mut begin = Vec::new();
    for block in &prog.begin {
        begin.push(compile_block(block)?);
    }
    let mut rules = Vec::new();
    for rule in &prog.rules {
        if rule.pattern.is_some() || rule.end.is_some() {
            return None;
        }
        let body = rule.action.as_ref()?;
        rules.push(compile_block(body)?);
    }
    let mut end = Vec::new();
    for block in &prog.end {
        end.push(compile_block(block)?);
    }
    Some(Compiled { begin, rules, end })
}

fn compile_block(stmts: &[Stmt]) -> Option<Chunk> {
    let mut c = Compiler::fresh();
    for s in stmts {
        c.stmt(s)?;
    }
    Some(c.chunk)
}

struct Compiler {
    chunk: Chunk,
}

impl Compiler {
    fn fresh() -> Self {
        Compiler {
            chunk: Chunk::default(),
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
        }
    }

    fn adopt(&mut self, child: &Compiler) {
        self.chunk.names = child.chunk.names.clone();
        self.chunk.strings = child.chunk.strings.clone();
        self.chunk.regexes = child.chunk.regexes.clone();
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
                    for a in &args {
                        self.expr(a)?;
                    }
                    self.emit(Op::Print(args.len() as u8));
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
                self.expr(test)?;
                let jump = self.emit(Op::JumpIfFalse(0));
                self.emit(Op::Pop);
                self.stmt(body)?;
                self.emit(Op::Jump(start));
                self.patch_end(jump, self.here());
                self.emit(Op::Pop);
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
                let jump = if let Some(t) = test {
                    self.expr(t)?;
                    let j = self.emit(Op::JumpIfFalse(0));
                    self.emit(Op::Pop);
                    Some(j)
                } else {
                    None
                };
                self.stmt(body)?;
                if let Some(st) = step {
                    self.stmt(st)?;
                }
                self.emit(Op::Jump(start));
                if let Some(j) = jump {
                    self.patch_end(j, self.here());
                    self.emit(Op::Pop);
                }
            }
            Stmt::ForIn { var, array, body } => {
                let var = self.name(var);
                let array = self.name(array);
                let start = self.emit(Op::ForIn { var, array, end: 0 });
                self.stmt(body)?;
                self.emit(Op::ForInNext { var, end: 0 });
                self.emit(Op::Jump(start as u32 + 1));
                let end = self.here();
                self.patch_end(start, end);
                // The ForInNext end is patched to the same place.  Find it:
                // it is the instruction before the Jump just emitted.
                let next = self.chunk.code.len() - 2;
                self.patch_end(next, end);
            }
            _ => return None,
        }
        Some(())
    }

    fn expr(&mut self, e: &Expr) -> Option<()> {
        match e {
            Expr::Num(n) => {
                self.emit(Op::ConstNum(*n));
            }
            Expr::Str(s) => {
                let i = self.string(s);
                self.emit(Op::ConstStr(i));
            }
            Expr::Var(name) => {
                let i = self.name(name);
                self.emit(Op::Load(i));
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
                self.index_key(subs)?;
                let i = self.name(name);
                self.emit(Op::LoadElem(i));
            }
            Expr::Assign(op, target, value) => self.assign(*op, target, value)?,
            Expr::Compare(op, l, r) => {
                if let (Expr::Var(name), Expr::Num(n)) = (l.as_ref(), r.as_ref()) {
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
        self.expr(first)?;
        self.emit(Op::ToKey);
        for sub in rest {
            self.expr(sub)?;
            self.emit(Op::ToKey);
            self.emit(Op::ConcatKey);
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
                Expr::Var(name) if *incr => {
                    let i = self.name(name);
                    self.emit(Op::IncSlot(i));
                    Some(true)
                }
                Expr::Var(name) => {
                    let i = self.name(name);
                    self.emit(Op::Load(i));
                    self.emit(Op::ConstNum(1.0));
                    self.emit(Op::Arith(BinOp::Sub));
                    self.emit(Op::Store(i));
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
        self.assign_store(op, target, value)?;
        match target {
            Expr::Var(name) => {
                let i = self.name(name);
                self.emit(Op::Load(i));
            }
            Expr::Index(name, subs) => {
                self.index_key(subs)?;
                let i = self.name(name);
                self.emit(Op::LoadElem(i));
            }
            _ => return None,
        }
        Some(())
    }

    /// Assignment that stores and leaves nothing on the stack.
    fn assign_store(&mut self, op: AssignOp, target: &Expr, value: &Expr) -> Option<()> {
        match target {
            Expr::Var(name) => {
                let i = self.name(name);
                match op.0 {
                    None => self.expr(value)?,
                    Some(BinOp::Add) if matches!(value, Expr::Var(_)) => {
                        let Expr::Var(src) = value else {
                            unreachable!()
                        };
                        let src = self.name(src);
                        self.emit(Op::AddSlots { dst: i, src });
                        // AddSlots stores the sum.  The caller that wants
                        // the value will load it.
                        return Some(());
                    }
                    Some(bin) => {
                        // Right-hand side first, then the current value.
                        self.expr(value)?;
                        self.emit(Op::Load(i));
                        self.emit(Op::Swap);
                        self.emit(Op::Arith(bin));
                    }
                }
                self.emit(Op::Store(i));
            }
            Expr::Index(name, subs) => {
                if op.0.is_some() || !subs.iter().all(plain_subscript) {
                    return None;
                }
                self.index_key(subs)?;
                let i = self.name(name);
                self.expr(value)?;
                self.emit(Op::StoreElem(i));
            }
            Expr::Field(_) => return None,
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
                let i = self.name(name);
                if prefix {
                    self.emit(Op::Load(i));
                    self.emit(Op::ConstNum(1.0));
                    self.emit(Op::Arith(if incr { BinOp::Add } else { BinOp::Sub }));
                    self.emit(Op::Store(i));
                    self.emit(Op::Load(i));
                } else {
                    self.emit(Op::Load(i));
                    self.emit(Op::Dup);
                    self.emit(Op::ConstNum(1.0));
                    self.emit(Op::Arith(if incr { BinOp::Add } else { BinOp::Sub }));
                    self.emit(Op::Store(i));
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
                [Expr::Var(name)] => {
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

fn plain_subscript(e: &Expr) -> bool {
    matches!(e, Expr::Num(_) | Expr::Str(_) | Expr::Var(_))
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
    bound: Vec<Option<usize>>,
    /// Array references resolved on first use.  The inner loop of a
    /// program often alternates two arrays, and a one-entry cache misses
    /// on every switch.
    arrays: Vec<Option<ArrayRef>>,
}

impl Runner {
    pub fn new(interp: &mut Interp<'_>, chunk: &Chunk) -> Self {
        Runner {
            stack: Vec::with_capacity(16),
            fors: Vec::new(),
            regexes: vec![None; chunk.regexes.len()],
            bound: chunk
                .names
                .iter()
                .map(|name| interp.vm_slot(name))
                .collect(),
            arrays: vec![None; chunk.names.len()],
        }
    }

    pub fn run(&mut self, interp: &mut Interp<'_>, chunk: &Chunk) -> R<()> {
        self.stack.clear();
        self.fors.clear();
        run_code(
            interp,
            &chunk.code,
            &mut Machine {
                chunk,
                stack: &mut self.stack,
                fors: &mut self.fors,
                regexes: &mut self.regexes,
                bound: &self.bound,
                arrays: &mut self.arrays,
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
    regexes: &'a mut [Option<Rc<Regex>>],
    bound: &'a [Option<usize>],
    arrays: &'a mut [Option<ArrayRef>],
}

fn run_code(interp: &mut Interp<'_>, code: &[Op], m: &mut Machine<'_>) -> R<()> {
    let chunk = m.chunk;
    let stack = &mut *m.stack;
    let fors = &mut *m.fors;
    let regexes = &mut *m.regexes;
    let bound = m.bound;
    let arrays = &mut *m.arrays;
    // When a slot holds a number, keep the f64 here so the next load or
    // `+=` does not clone the `Value`.  `None` means the slot is not a
    // plain number, or has not been seen yet.
    let mut nums: Vec<Option<f64>> = vec![None; bound.len()];
    let mut pc = 0usize;
    while pc < code.len() {
        let op = &code[pc];
        pc += 1;
        match op {
            Op::ConstNum(n) => stack.push(Value::Num(*n)),
            Op::ConstStr(i) => stack.push(Value::Str(chunk.strings[*i as usize].clone())),
            Op::Load(i) => {
                let ix = *i as usize;
                if let Some(n) = nums[ix] {
                    stack.push(Value::Num(n));
                } else {
                    let name = &chunk.names[ix];
                    let v = match bound[ix] {
                        Some(slot) => interp.vm_get_slot(slot, name)?,
                        None => interp.vm_get(name)?,
                    };
                    if let Value::Num(n) = v {
                        nums[ix] = Some(n);
                    }
                    stack.push(v);
                }
            }
            Op::Store(i) => {
                let v = stack.pop().expect("store");
                let ix = *i as usize;
                nums[ix] = match v {
                    Value::Num(n) => Some(n),
                    _ => None,
                };
                let name = &chunk.names[ix];
                match bound[ix] {
                    Some(slot) => interp.vm_set_slot(slot, name, v)?,
                    None => interp.vm_set(name, v)?,
                }
            }
            Op::Field0 => stack.push(interp.vm_field(0)?),
            Op::Field => {
                let n = stack.pop().expect("field");
                let i = interp.vm_field_number(&n)?;
                stack.push(interp.vm_field(i)?);
            }
            Op::StoreField => {
                let v = stack.pop().expect("store field");
                let n = stack.pop().expect("field number");
                let i = interp.vm_field_number(&n)?;
                interp.vm_set_field(i, v)?;
            }
            Op::ToKey => {
                let v = stack.pop().expect("key");
                // An integer subscript is the common case (`parts[i]`).
                // Writing its digits avoids a CONVFMT conversion.
                if let Value::Num(n) = v
                    && n.is_finite()
                    && n == n.trunc()
                    && (0.0..=1_000_000_000.0).contains(&n)
                {
                    stack.push(Value::Str(Rc::from(itoa(n as u64).as_slice())));
                } else {
                    stack.push(Value::Str(interp.vm_to_str(&v)));
                }
            }
            Op::ConcatKey => {
                let right = stack.pop().expect("right key");
                let left = stack.pop().expect("left key");
                let mut s = interp.vm_to_str(&left).to_vec();
                s.extend_from_slice(&interp.vm_subsep());
                s.extend_from_slice(&interp.vm_to_str(&right));
                stack.push(Value::Str(Rc::from(s)));
            }
            Op::LoadElem(i) => {
                let key = stack.pop().expect("elem key");
                let arr = cached_array(interp, chunk, bound, arrays, *i)?;
                let value = if let Some(n) = int_key(&key) {
                    interp.vm_elem_arr_index(&arr, n)
                } else {
                    let key = interp.vm_to_str(&key);
                    arr.borrow_mut().get_or_create(&key).clone()
                };
                stack.push(value);
            }
            Op::StoreElem(i) => {
                let v = stack.pop().expect("elem value");
                let key = stack.pop().expect("elem key");
                let key = key_bytes(interp, &key);
                let arr = cached_array(interp, chunk, bound, arrays, *i)?;
                arr.borrow_mut().set(&key, v);
            }
            Op::Dup => stack.push(stack.last().expect("dup").clone()),
            Op::Swap => {
                let n = stack.len();
                stack.swap(n - 1, n - 2);
            }
            Op::IncElem {
                array,
                incr,
                prefix,
            } => {
                let key = stack.pop().expect("inc key");
                let key = key_bytes(interp, &key);
                let delta = if *incr { 1.0 } else { -1.0 };
                let arr = cached_array(interp, chunk, bound, arrays, *array)?;
                let old = arr.borrow_mut().add_number(&key, delta);
                stack.push(Value::Num(if *prefix { old + delta } else { old }));
            }
            Op::Arith(op) => {
                let b = stack.pop().expect("arith right");
                let a = stack.pop().expect("arith left");
                let x = number(&a);
                let y = number(&b);
                stack.push(Value::Num(interp.vm_arith(*op, x, y)?));
            }
            Op::Compare(op) => {
                let b = stack.pop().expect("compare right");
                let a = stack.pop().expect("compare left");
                let ord = match (&a, &b) {
                    (Value::Num(x), Value::Num(y)) => x.partial_cmp(y),
                    _ => compare(&a, &b, &interp.vm_convfmt()),
                };
                stack.push(Value::Num(if cmp_holds(*op, ord) { 1.0 } else { 0.0 }));
            }
            Op::Not => {
                let v = stack.pop().expect("not");
                stack.push(Value::Num(if v.to_bool() { 0.0 } else { 1.0 }));
            }
            Op::Neg => {
                let v = stack.pop().expect("neg");
                stack.push(Value::Num(-v.to_num()));
            }
            Op::ToNum => {
                let v = stack.pop().expect("unary plus");
                stack.push(Value::Num(v.to_num()));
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
                stack.pop();
            }
            Op::LengthRecord => stack.push(Value::Num(interp.vm_record_len())),
            Op::SlotCmpConst { slot, op, n } => {
                let ix = *slot as usize;
                let left = if let Some(v) = nums[ix] {
                    Value::Num(v)
                } else {
                    let name = &chunk.names[ix];
                    match bound[ix] {
                        Some(s) => interp.vm_get_slot(s, name)?,
                        None => interp.vm_get(name)?,
                    }
                };
                let right = Value::Num(*n);
                let ord = match &left {
                    Value::Num(x) => x.partial_cmp(n),
                    _ => compare(&left, &right, &interp.vm_convfmt()),
                };
                stack.push(Value::Num(if cmp_holds(*op, ord) { 1.0 } else { 0.0 }));
            }
            Op::AddSlots { dst, src } => {
                let d = *dst as usize;
                let s = *src as usize;
                let a = slot_num(interp, chunk, bound, &nums, d)?;
                let b = slot_num(interp, chunk, bound, &nums, s)?;
                let sum = a + b;
                nums[d] = Some(sum);
                let name = &chunk.names[d];
                match bound[d] {
                    Some(slot) => interp.vm_set_slot(slot, name, Value::Num(sum))?,
                    None => interp.vm_set(name, Value::Num(sum))?,
                }
            }
            Op::IncSlot(i) => {
                let ix = *i as usize;
                let n = slot_num(interp, chunk, bound, &nums, ix)? + 1.0;
                nums[ix] = Some(n);
                let name = &chunk.names[ix];
                match bound[ix] {
                    Some(slot) => interp.vm_set_slot(slot, name, Value::Num(n))?,
                    None => interp.vm_set(name, Value::Num(n))?,
                }
            }
            Op::SplitRecord { array, regex } => {
                let re = cached_regex(interp, chunk, regexes, *regex)?;
                let arr = cached_array(interp, chunk, bound, arrays, *array)?;
                let n = interp.vm_split_record(&arr, &re)?;
                stack.push(Value::Num(n));
            }
            Op::Length => {
                let v = stack.pop().expect("length");
                let s = interp.vm_to_str(&v);
                stack.push(Value::Num(interp.vm_length(&s)));
            }
            Op::LengthVar(i) => {
                let n = interp.vm_length_var(&chunk.names[*i as usize])?;
                stack.push(Value::Num(n));
            }
            Op::Tolower | Op::Toupper => {
                let v = stack.pop().expect("case");
                let s = interp.vm_to_str(&v);
                stack.push(Value::Str(Rc::from(
                    interp.vm_case(&s, matches!(op, Op::Toupper)),
                )));
            }
            Op::Split { array, regex } => {
                let text = stack.pop().expect("split");
                let re = cached_regex(interp, chunk, regexes, *regex)?;
                let arr = cached_array(interp, chunk, bound, arrays, *array)?;
                let n = interp.vm_split(&arr, &text, &re)?;
                stack.push(Value::Num(n));
            }
            Op::ForIn { var, array, end } => {
                nums.fill(None);
                let arr = cached_array(interp, chunk, bound, arrays, *array)?;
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
                nums.fill(None);
                match next_key(fors.last_mut().expect("for in")) {
                    Some(key) => interp.vm_set(&chunk.names[*var as usize], Value::Str(key))?,
                    None => {
                        fors.pop();
                        pc = *end as usize;
                    }
                }
            }
            Op::Sub { regex, target } => {
                nums.fill(None);
                let repl = stack.pop().expect("sub replacement");
                let re = cached_regex(interp, chunk, regexes, *regex)?;
                let mut exec = Exec {
                    chunk,
                    stack,
                    fors,
                    regexes,
                    bound,
                    arrays,
                };
                let n = apply_sub(interp, &mut exec, target, &repl, &re)?;
                stack.push(Value::Num(n));
            }
            Op::PrintRecord => interp.vm_print_record()?,
            Op::Print(argc) => {
                let start = stack.len() - *argc as usize;
                let args: Vec<Value> = stack.drain(start..).collect();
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
                        regexes,
                        bound,
                        arrays,
                    },
                )?;
            }
        }
    }
    Ok(())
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
    regexes: &'a mut [Option<Rc<Regex>>],
    bound: &'a [Option<usize>],
    arrays: &'a mut [Option<ArrayRef>],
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
                    bound: exec.bound,
                    arrays: exec.arrays,
                },
            )?;
            let key = exec.stack.pop().expect("sub key");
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
                    bound: exec.bound,
                    arrays: exec.arrays,
                },
            )?;
            let n = exec.stack.pop().expect("sub field");
            let i = interp.vm_field_number(&n)?;
            interp.vm_sub_field(i, re, &repl)
        }
    }
}

/// `printf`.  The format is evaluated first.  Each later argument is
/// evaluated only when the formatter asks for it, then any argument the
/// format did not use is evaluated and dropped, as the tree walker does.
fn printf(interp: &mut Interp<'_>, parts: &[Vec<Op>], m: &mut Machine<'_>) -> R<()> {
    run_code(interp, &parts[0], m)?;
    let fmt = m.stack.pop().expect("printf format");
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
            m.stack.pop().expect("printf arg")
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
        m.stack.pop();
        next += 1;
    }
    interp.vm_write(&out)
}
