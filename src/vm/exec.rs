//! Run compiled bytecode.
//!
//! One loop dispatches instructions.  A user call pushes a frame that
//! records where to resume; it does not allocate a fresh set of buffers.
//! Globals are read from interpreter slots bound once per run.

use std::cmp::Ordering;
use std::rc::Rc;

use super::{Chunk, Compiled, FunctionChunk, GlobalKind, Op};
use crate::array::Key;
use crate::ast::CmpOp;
use crate::interp::{ArrayRef, Cell, Interp, R};
use crate::regex::Regex;
use crate::value::{Value, compare};

/// Buffers reused for every record, so a rule action does not allocate a
/// fresh stack on every line.
pub struct Runner {
    vm: Vm,
}

impl Runner {
    pub fn new(interp: &mut Interp<'_>, compiled: &Compiled) -> Self {
        Runner {
            vm: Vm::new(interp, compiled),
        }
    }

    pub fn run(&mut self, interp: &mut Interp<'_>, compiled: &Compiled, chunk: &Chunk) -> R<()> {
        self.vm.reset_for_chunk();
        self.vm.run(interp, compiled, chunk)
    }

    pub fn run_cond(
        &mut self,
        interp: &mut Interp<'_>,
        compiled: &Compiled,
        chunk: &Chunk,
    ) -> R<bool> {
        self.run(interp, compiled, chunk)?;
        let v = self.vm.stack.pop().unwrap_or(Value::Uninit);
        Ok(v.to_bool())
    }
}

/// Run one compiled block.  BEGIN and END use this; rules reuse a [`Runner`].
pub fn run_chunk(interp: &mut Interp<'_>, compiled: &Compiled, chunk: &Chunk) -> R<()> {
    let mut runner = Runner::new(interp, compiled);
    runner.run(interp, compiled, chunk)
}

struct Bound {
    slot: Option<usize>,
    kind: GlobalKind,
    name: String,
}

struct ForState {
    keys: Vec<Key>,
    index: usize,
    arr: ArrayRef,
}

/// A saved caller.  `pc` is the instruction after the call.
struct Frame {
    caller_func: Option<usize>,
    caller_pc: usize,
    fors: usize,
    subsep: usize,
    scalar: bool,
    scalar_base: usize,
}

struct PrintState {
    ofs: Rc<[u8]>,
    ors: Rc<[u8]>,
    line: Vec<u8>,
    io_span: Option<crate::source::Span>,
    op_span: Option<crate::source::Span>,
}

struct Vm {
    stack: Vec<Value>,
    fors: Vec<ForState>,
    bound: Vec<Bound>,
    arrays: Vec<Option<ArrayRef>>,
    regexes: Vec<Option<Rc<Regex>>>,
    frames: Vec<Frame>,
    scalar_locals: Vec<Value>,
    pending: Vec<Cell>,
    pending_stack: Vec<Vec<Cell>>,
    spare_pending: Vec<Vec<Cell>>,
    subsep: Vec<Rc<[u8]>>,
    prints: Vec<PrintState>,
    print_ofs: Rc<[u8]>,
    print_ors: Rc<[u8]>,
    print_line: Vec<u8>,
    functions: Vec<Rc<FunctionChunk>>,
    /// Last printf/sprintf format and its parse.  A constant format is
    /// reused on every record.
    fmt_text: Vec<u8>,
    fmt_compiled: Rc<crate::format::CompiledFormat>,
    /// `RS` snapshots for file and command `getline`.  A nested
    /// `getline` pushes its own snapshot and pops it when it reads.
    rs_snap: Vec<Rc<[u8]>>,
    /// Function and instruction that were running when the last dispatch
    /// started.  Used only after an error, to look up a span.
    fail_func: Option<usize>,
    fail_pc: usize,
}

impl Vm {
    fn new(interp: &mut Interp<'_>, compiled: &Compiled) -> Self {
        let bound = compiled
            .globals
            .iter()
            .map(|g| Bound {
                slot: match g.kind {
                    GlobalKind::Ordinary => interp.vm_slot(&g.name),
                    _ => None,
                },
                kind: g.kind,
                name: g.name.clone(),
            })
            .collect::<Vec<_>>();
        Vm {
            stack: Vec::with_capacity(16),
            fors: Vec::new(),
            arrays: vec![None; bound.len()],
            bound,
            regexes: vec![None; compiled.regexes.len()],
            frames: Vec::new(),
            scalar_locals: Vec::new(),
            pending: Vec::new(),
            pending_stack: Vec::new(),
            spare_pending: Vec::new(),
            subsep: Vec::new(),
            prints: Vec::new(),
            print_ofs: Rc::from(&b" "[..]),
            print_ors: Rc::from(&b"\n"[..]),
            print_line: Vec::new(),
            functions: compiled.functions.clone(),
            fmt_text: Vec::new(),
            fmt_compiled: Rc::new(crate::format::CompiledFormat::default()),
            rs_snap: Vec::new(),
            fail_func: None,
            fail_pc: 0,
        }
    }

    fn op_span(
        &self,
        compiled: &Compiled,
        top_spans: &[Option<crate::source::Span>],
        func_ix: Option<usize>,
        pc: usize,
    ) -> Option<crate::source::Span> {
        let table = match func_ix {
            Some(i) => compiled.functions[i].chunk.spans.as_slice(),
            None => top_spans,
        };
        table.get(pc.saturating_sub(1)).copied().flatten()
    }

    fn fail_span(
        &self,
        compiled: &Compiled,
        top_spans: &[Option<crate::source::Span>],
    ) -> Option<crate::source::Span> {
        let table = match self.fail_func {
            Some(i) => compiled.functions[i].chunk.spans.as_slice(),
            None => top_spans,
        };
        table.get(self.fail_pc).copied().flatten()
    }

    fn reset_for_chunk(&mut self) {
        self.stack.clear();
        self.fors.clear();
        self.frames.clear();
        self.scalar_locals.clear();
        self.pending.clear();
        self.pending_stack.clear();
        self.subsep.clear();
        self.prints.clear();
        self.print_line.clear();
        self.rs_snap.clear();
    }

    fn run(&mut self, interp: &mut Interp<'_>, compiled: &Compiled, chunk: &Chunk) -> R<()> {
        self.run_depth(interp, compiled, &chunk.code, &chunk.spans, 0)
    }

    /// Run `top` until it ends and the frame stack is back to `depth`.
    /// Printf arguments use this so a nested slice does not unwind the
    /// caller.
    fn run_depth(
        &mut self,
        interp: &mut Interp<'_>,
        compiled: &Compiled,
        top: &[Op],
        spans: &[Option<crate::source::Span>],
        depth: usize,
    ) -> R<()> {
        // A `next`, `exit`, or error can leave this slice while a
        // function frame is still on the interpreter.  Drop every frame
        // this slice pushed, including frames from nested calls.
        let frame_base = interp.vm_frame_len();
        let rs_base = self.rs_snap.len();
        let saved_fail = (self.fail_func, self.fail_pc);
        let mut pc = 0usize;
        let mut func_ix: Option<usize> = None;
        let result = self.run_ops(interp, compiled, top, spans, depth, &mut pc, &mut func_ix);
        if result.is_err() {
            // Record the failing instruction only on the error path, so
            // the dispatch loop does not write span state on every step.
            self.fail_func = func_ix;
            self.fail_pc = pc.saturating_sub(1);
            if matches!(result, Err(crate::interp::Unwind::Err(_))) && interp.error_span.is_none() {
                interp.error_span = self.fail_span(compiled, spans);
                // A write failure stays on the print or printf.  Other
                // redirect and getline failures keep the operator span
                // recorded on the failing instruction.
                if let Err(crate::interp::Unwind::Err(err)) = &result {
                    let msg = err.message_bytes();
                    if msg.starts_with(b"can't write to ")
                        && !msg.starts_with(b"can't write to standard output:")
                    {
                        interp.error_span = interp.io_span.or(interp.error_span);
                    } else if msg == b"this output redirection has an empty file name"
                        || msg == b"this getline has an empty file name"
                        || (msg.starts_with(b"can't open ")
                            && msg.windows(13).any(|w| w == b" for writing:"))
                        || msg.starts_with(b"can't start the command ")
                        || msg.starts_with(b"can't read input file ")
                    {
                        interp.error_span = interp.op_span.or(interp.error_span);
                    }
                }
            }
            interp.vm_unwind_frames(frame_base);
            self.rs_snap.truncate(rs_base);
            // A nested printf/sprintf slice overwrites fail_pc; put the
            // caller's instruction back so an outer lookup still works.
            self.fail_func = saved_fail.0;
            self.fail_pc = saved_fail.1;
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn run_ops(
        &mut self,
        interp: &mut Interp<'_>,
        compiled: &Compiled,
        top: &[Op],
        spans: &[Option<crate::source::Span>],
        depth: usize,
        pc: &mut usize,
        func_ix: &mut Option<usize>,
    ) -> R<()> {
        let mut code = top;
        loop {
            if *pc >= code.len() {
                if self.frames.len() == depth {
                    break;
                }
                self.return_from(interp, compiled, Value::Uninit, top, &mut code, pc, func_ix);
                continue;
            }
            let op = &code[*pc];
            *pc += 1;
            match op {
                Op::ConstNum(n) => self.stack.push(Value::Num(*n)),
                Op::ConstStr(i) => self
                    .stack
                    .push(Value::Str(compiled.strings[*i as usize].clone())),
                Op::LoadGlobal(i) => {
                    let ix = *i as usize;
                    let v = if let (GlobalKind::Ordinary, Some(slot)) =
                        (self.bound[ix].kind, self.bound[ix].slot)
                    {
                        interp.vm_get_slot(slot, &self.bound[ix].name)?
                    } else {
                        self.load_global(interp, *i)?
                    };
                    self.stack.push(v);
                }
                Op::StoreGlobal(i) => {
                    interp.csv_warn_span = self.op_span(compiled, spans, *func_ix, *pc);
                    let v = self.stack.pop().expect("store");
                    let ix = *i as usize;
                    self.arrays[ix] = None;
                    if let (GlobalKind::Ordinary, Some(slot)) =
                        (self.bound[ix].kind, self.bound[ix].slot)
                    {
                        interp.vm_set_slot(slot, &self.bound[ix].name, v)?;
                    } else {
                        self.store_global(interp, *i, v)?;
                    }
                }
                Op::StoreGlobalKeep(i) => {
                    interp.csv_warn_span = self.op_span(compiled, spans, *func_ix, *pc);
                    let v = self.stack.last().expect("store keep").clone();
                    self.store_global(interp, *i, v)?;
                }
                Op::LoadLocal(i) => {
                    let v = if self.in_scalar() {
                        let base = self.frames.last().unwrap().scalar_base;
                        self.scalar_locals[base + *i as usize].clone()
                    } else {
                        self.load_local(interp, *i)?
                    };
                    self.stack.push(v);
                }
                Op::StoreLocal(i) => {
                    let v = self.stack.pop().expect("store local");
                    self.store_local(interp, *i, v)?;
                }
                Op::StoreLocalKeep(i) => {
                    let v = self.stack.last().expect("store local keep").clone();
                    self.store_local(interp, *i, v)?;
                }
                Op::Field0 => self.stack.push(interp.vm_field(0)?),
                Op::FieldN(n) => self.stack.push(interp.vm_field(*n as usize)?),
                Op::Field => {
                    let n = self.stack.pop().expect("field");
                    let i = interp.vm_field_number(&n)?;
                    self.stack.push(interp.vm_field(i)?);
                }
                Op::CheckField => {
                    let n = self.stack.last().expect("check field");
                    interp.vm_field_number(n)?;
                }
                Op::LoadFieldKeep => {
                    let n = self.stack.last().expect("field keep").clone();
                    let i = interp.vm_field_number(&n)?;
                    self.stack.push(interp.vm_field(i)?);
                }
                Op::LoadFieldUnder => {
                    let n = self.stack[self.stack.len() - 2].clone();
                    let i = interp.vm_field_number(&n)?;
                    self.stack.push(interp.vm_field(i)?);
                }
                Op::StoreField | Op::StoreFieldKeep => {
                    let keep = matches!(op, Op::StoreFieldKeep);
                    let v = self.stack.pop().expect("store field");
                    let n = self.stack.pop().expect("field number");
                    let i = interp.vm_field_number(&n)?;
                    interp.vm_set_field(i, v.clone())?;
                    if keep {
                        self.stack.push(v);
                    }
                }
                Op::ToStr => {
                    let v = self.stack.pop().expect("tostr");
                    self.stack.push(Value::Str(interp.vm_to_str(&v)));
                }
                Op::ToKey => {
                    let v = self.stack.pop().expect("key");
                    if let Some(n) = int_key(&v) {
                        self.stack.push(Value::Str(Rc::from(itoa(n).as_slice())));
                    } else {
                        self.stack.push(Value::Str(interp.vm_to_str(&v)));
                    }
                }
                Op::ResolveGlobalArray(i) => {
                    self.global_array(interp, *i)?;
                }
                Op::ResolveLocalArray(i) => {
                    interp.vm_local_array(*i as usize)?;
                }
                Op::CallBegin => {
                    let mut next = self.spare_pending.pop().unwrap_or_default();
                    next.clear();
                    let prev = std::mem::replace(&mut self.pending, next);
                    self.pending_stack.push(prev);
                }
                Op::BindGlobal(i) => {
                    let cell = self.bind_global(interp, *i)?;
                    self.pending.push(cell);
                }
                Op::BindLocal(i) => {
                    let cell = self.bind_local(interp, *i)?;
                    self.pending.push(cell);
                }
                Op::BindValue => {
                    let v = self.stack.pop().expect("bind");
                    self.pending.push(Cell::Scalar(v));
                }
                Op::Call(func) => {
                    self.enter_call(interp, *func as usize, *func_ix, *pc)?;
                    let fi = *func as usize;
                    *func_ix = Some(fi);
                    code = &compiled.functions[fi].chunk.code;
                    *pc = 0;
                }
                Op::Return | Op::ReturnNone => {
                    let v = if matches!(op, Op::Return) {
                        self.stack.pop().unwrap_or(Value::Uninit)
                    } else {
                        Value::Uninit
                    };
                    if self.frames.len() == depth {
                        interp.vm_set_return(v);
                        return Ok(());
                    }
                    self.return_from(interp, compiled, v, top, &mut code, pc, func_ix);
                }
                Op::Concat => {
                    let right = self.stack.pop().expect("concat right");
                    let left = self.stack.pop().expect("concat left");
                    self.stack.push(interp.vm_concat(&left, &right));
                }
                Op::InGlobal(i) => {
                    let key = self.stack.pop().expect("in key");
                    let key = interp.vm_to_str(&key);
                    let arr = self.global_array(interp, *i)?;
                    let found = interp.vm_has_elem(&arr, &key);
                    self.stack.push(Value::Num(if found { 1.0 } else { 0.0 }));
                }
                Op::InLocal(i) => {
                    let key = self.stack.pop().expect("in key");
                    let key = interp.vm_to_str(&key);
                    let arr = interp.vm_local_array(*i as usize)?;
                    let found = interp.vm_has_elem(&arr, &key);
                    self.stack.push(Value::Num(if found { 1.0 } else { 0.0 }));
                }
                Op::LoadElemGlobal(i) => {
                    let key = self.stack.pop().expect("elem key");
                    let arr = self.global_array(interp, *i)?;
                    self.stack.push(elem_value(interp, &arr, &key));
                }
                Op::LoadElemLocal(i) => {
                    let key = self.stack.pop().expect("elem key");
                    let arr = interp.vm_local_array(*i as usize)?;
                    self.stack.push(elem_value(interp, &arr, &key));
                }
                Op::LoadElemKeepGlobal(i) => {
                    let key = self.stack.last().expect("elem key").clone();
                    let arr = self.global_array(interp, *i)?;
                    self.stack.push(elem_value(interp, &arr, &key));
                }
                Op::LoadElemKeepLocal(i) => {
                    let key = self.stack.last().expect("elem key").clone();
                    let arr = interp.vm_local_array(*i as usize)?;
                    self.stack.push(elem_value(interp, &arr, &key));
                }
                Op::LoadElemUnderGlobal(i) => {
                    let key = self.stack[self.stack.len() - 2].clone();
                    let arr = self.global_array(interp, *i)?;
                    self.stack.push(elem_value(interp, &arr, &key));
                }
                Op::LoadElemUnderLocal(i) => {
                    let key = self.stack[self.stack.len() - 2].clone();
                    let arr = interp.vm_local_array(*i as usize)?;
                    self.stack.push(elem_value(interp, &arr, &key));
                }
                Op::StoreElemGlobal(i) | Op::StoreElemGlobalKeep(i) => {
                    let keep = matches!(op, Op::StoreElemGlobalKeep(_));
                    let v = self.stack.pop().expect("elem value");
                    let key = self.stack.pop().expect("elem key");
                    let key = key_bytes(interp, &key);
                    let arr = self.global_array(interp, *i)?;
                    arr.borrow_mut().set(&key, v.clone());
                    if keep {
                        self.stack.push(v);
                    }
                }
                Op::StoreElemLocal(i) | Op::StoreElemLocalKeep(i) => {
                    let keep = matches!(op, Op::StoreElemLocalKeep(_));
                    let v = self.stack.pop().expect("elem value");
                    let key = self.stack.pop().expect("elem key");
                    let key = key_bytes(interp, &key);
                    let arr = interp.vm_local_array(*i as usize)?;
                    arr.borrow_mut().set(&key, v.clone());
                    if keep {
                        self.stack.push(v);
                    }
                }
                Op::Dup => {
                    let v = self.stack.last().expect("dup").clone();
                    self.stack.push(v);
                }
                Op::Swap => {
                    let n = self.stack.len();
                    self.stack.swap(n - 1, n - 2);
                }
                Op::DeleteGlobal(i) => {
                    let arr = self.global_array(interp, *i)?;
                    arr.borrow_mut().clear();
                    self.arrays[*i as usize] = None;
                }
                Op::DeleteLocal(i) => {
                    let arr = interp.vm_local_array(*i as usize)?;
                    arr.borrow_mut().clear();
                }
                Op::DeleteElemGlobal(i) => {
                    let key = self.stack.pop().expect("delete key");
                    let key = key_bytes(interp, &key);
                    let arr = self.global_array(interp, *i)?;
                    arr.borrow_mut().remove(&key);
                }
                Op::DeleteElemLocal(i) => {
                    let key = self.stack.pop().expect("delete key");
                    let key = key_bytes(interp, &key);
                    let arr = interp.vm_local_array(*i as usize)?;
                    arr.borrow_mut().remove(&key);
                }
                Op::IncElemFieldGlobal {
                    array,
                    field,
                    incr,
                    prefix,
                } => {
                    let arr = self.global_array(interp, *array)?;
                    let delta = if *incr { 1.0 } else { -1.0 };
                    let old = interp.vm_inc_field_elem(&arr, *field as usize, delta)?;
                    let n = if *prefix { old + delta } else { old };
                    self.stack.push(Value::Num(n));
                }
                Op::IncElemFieldLocal {
                    array,
                    field,
                    incr,
                    prefix,
                } => {
                    let arr = interp.vm_local_array(*array as usize)?;
                    let delta = if *incr { 1.0 } else { -1.0 };
                    let old = interp.vm_inc_field_elem(&arr, *field as usize, delta)?;
                    let n = if *prefix { old + delta } else { old };
                    self.stack.push(Value::Num(n));
                }
                Op::IncElemGlobal {
                    array,
                    incr,
                    prefix,
                } => {
                    let key = self.stack.pop().expect("inc key");
                    let key = key_bytes(interp, &key);
                    let arr = self.global_array(interp, *array)?;
                    self.stack.push(inc_elem(&arr, &key, *incr, *prefix));
                }
                Op::IncElemLocal {
                    array,
                    incr,
                    prefix,
                } => {
                    let key = self.stack.pop().expect("inc key");
                    let key = key_bytes(interp, &key);
                    let arr = interp.vm_local_array(*array as usize)?;
                    self.stack.push(inc_elem(&arr, &key, *incr, *prefix));
                }
                Op::Arith(binop) => {
                    let b = self.stack.pop().expect("arith right");
                    let a = self.stack.pop().expect("arith left");
                    self.stack.push(Value::Num(interp.vm_arith(
                        *binop,
                        number(&a),
                        number(&b),
                    )?));
                }
                Op::Compare(cmp) => {
                    let b = self.stack.pop().expect("compare right");
                    let a = self.stack.pop().expect("compare left");
                    self.stack.push(compare_values(interp, *cmp, &a, &b));
                }
                Op::Not => {
                    let v = self.stack.pop().expect("not");
                    self.stack
                        .push(Value::Num(if v.to_bool() { 0.0 } else { 1.0 }));
                }
                Op::Neg => {
                    let v = self.stack.pop().expect("neg");
                    self.stack.push(Value::Num(-v.to_num()));
                }
                Op::ToNum => {
                    let v = self.stack.pop().expect("unary plus");
                    self.stack.push(Value::Num(v.to_num()));
                }
                Op::Jump(d) => *pc = *d as usize,
                Op::JumpIfFalse(d) => {
                    if !self.stack.last().expect("jump").to_bool() {
                        *pc = *d as usize;
                    }
                }
                Op::JumpIfTrue(d) => {
                    if self.stack.last().expect("jump").to_bool() {
                        *pc = *d as usize;
                    }
                }
                Op::Pop => {
                    self.stack.pop();
                }
                Op::Length => {
                    let v = self.stack.pop().expect("length");
                    let s = interp.vm_to_str(&v);
                    self.stack.push(Value::Num(interp.vm_length(&s)));
                }
                Op::LengthRecord => self.stack.push(Value::Num(interp.vm_record_len())),
                Op::LengthGlobal(i) => {
                    let n = interp.vm_length_var(&self.bound[*i as usize].name)?;
                    self.stack.push(Value::Num(n));
                }
                Op::LengthLocal(i) => {
                    let n = if self.in_scalar() {
                        let v = self.load_local(interp, *i)?;
                        let s = interp.vm_to_str(&v);
                        interp.vm_length(&s)
                    } else {
                        interp.vm_length_local(*i as usize)?
                    };
                    self.stack.push(Value::Num(n));
                }
                Op::GlobalCmpConst { slot, op: cmp, n } => {
                    let ix = *slot as usize;
                    let value = if matches!(self.bound[ix].kind, GlobalKind::Ordinary)
                        && interp.vm_slot_is_plain_num(self.bound[ix].slot)
                    {
                        let left = self.global_num(interp, *slot)?;
                        Value::Num(if cmp_holds(*cmp, left.partial_cmp(n)) {
                            1.0
                        } else {
                            0.0
                        })
                    } else {
                        let left = self.load_global(interp, *slot)?;
                        compare_const(interp, *cmp, &left, *n)
                    };
                    self.stack.push(value);
                }
                Op::LocalCmpConst { slot, op: cmp, n } => {
                    let left = self.load_local(interp, *slot)?;
                    self.stack.push(compare_const(interp, *cmp, &left, *n));
                }
                Op::AddGlobals { dst, src } => {
                    interp.csv_warn_span = self.op_span(compiled, spans, *func_ix, *pc);
                    let a = self.global_num(interp, *dst)?;
                    let b = self.global_num(interp, *src)?;
                    self.store_global_num(interp, *dst, a + b)?;
                }
                Op::IncGlobal(i) => {
                    interp.csv_warn_span = self.op_span(compiled, spans, *func_ix, *pc);
                    let n = self.global_num(interp, *i)? + 1.0;
                    self.store_global_num(interp, *i, n)?;
                }
                Op::IncLocal(i) => {
                    let n = number(&self.load_local(interp, *i)?) + 1.0;
                    self.store_local(interp, *i, Value::Num(n))?;
                }
                Op::AddGlobalField { dst, field } => {
                    interp.csv_warn_span = self.op_span(compiled, spans, *func_ix, *pc);
                    let a = self.global_num(interp, *dst)?;
                    let b = interp.vm_field_num(*field as usize)?;
                    self.store_global_num(interp, *dst, a + b)?;
                }
                Op::SplitRecord {
                    array,
                    regex,
                    local,
                } => {
                    let re = self.regex(interp, compiled, *regex)?;
                    let arr = self.array_of(interp, *array, *local)?;
                    let n = interp.vm_split_record(&arr, &re)?;
                    self.stack.push(Value::Num(n));
                }
                Op::Split {
                    array,
                    regex,
                    local,
                } => {
                    let text = self.stack.pop().expect("split");
                    let re = self.regex(interp, compiled, *regex)?;
                    let arr = self.array_of(interp, *array, *local)?;
                    let n = interp.vm_split(&arr, &text, &re)?;
                    self.stack.push(Value::Num(n));
                }
                Op::Tolower | Op::Toupper => {
                    let v = self.stack.pop().expect("case");
                    let s = interp.vm_to_str(&v);
                    self.stack.push(Value::Str(Rc::from(
                        interp.vm_case(&s, matches!(op, Op::Toupper)),
                    )));
                }
                Op::PrintBegin => {
                    interp.io_span = self.op_span(compiled, spans, *func_ix, *pc);
                    let (ofs, ors) = interp.vm_ofs_ors();
                    self.print_ofs = ofs;
                    self.print_ors = ors;
                    self.print_line.clear();
                }
                Op::PrintArg { first } => {
                    let v = self.stack.pop().expect("print arg");
                    if !first {
                        self.print_line.extend_from_slice(&self.print_ofs);
                    }
                    interp.vm_format_print_arg(&v, &mut self.print_line);
                }
                Op::PrintEnd => {
                    self.print_line.extend_from_slice(&self.print_ors);
                }
                Op::PrintBare => {
                    self.print_line.clear();
                }
                Op::PrintFlush => {
                    interp.vm_write(&self.print_line)?;
                }
                Op::PrintWrite { kind } => {
                    let dest = self.stack.pop().expect("redirect");
                    let dest = interp.vm_to_str(&dest);
                    let redirect = match kind {
                        1 => Some(crate::ast::Redirect::Append),
                        2 => Some(crate::ast::Redirect::Pipe),
                        _ => Some(crate::ast::Redirect::Write),
                    };
                    interp.op_span = self.op_span(compiled, spans, *func_ix, *pc);
                    interp.vm_output(redirect, &dest, &self.print_line)?;
                }
                Op::PrintRecord => interp.vm_print_record()?,
                Op::CaptureSubsep => self.subsep.push(interp.vm_subsep()),
                Op::ReleaseSubsep => {
                    self.subsep.pop();
                }
                Op::ConcatKey => {
                    let right = self.stack.pop().expect("right key");
                    let left = self.stack.pop().expect("left key");
                    let mut s = interp.vm_to_str(&left).to_vec();
                    let sep = self
                        .subsep
                        .last()
                        .cloned()
                        .unwrap_or_else(|| interp.vm_subsep());
                    s.extend_from_slice(&sep);
                    s.extend_from_slice(&interp.vm_to_str(&right));
                    self.stack.push(Value::Str(Rc::from(s)));
                }
                Op::ForIn {
                    var,
                    var_local,
                    array,
                    array_local,
                    end,
                } => {
                    let arr = self.array_of(interp, *array, *array_local)?;
                    let keys = arr.borrow().keys();
                    self.fors.push(ForState {
                        keys,
                        index: 0,
                        arr,
                    });
                    match next_key(self.fors.last_mut().unwrap()) {
                        Some(key) => {
                            interp.csv_warn_span = self.op_span(compiled, spans, *func_ix, *pc);
                            self.store_var(interp, *var, *var_local, Value::Str(key))?
                        }
                        None => {
                            self.fors.pop();
                            *pc = *end as usize;
                        }
                    }
                }
                Op::ForInNext {
                    var,
                    var_local,
                    end,
                } => match next_key(self.fors.last_mut().expect("for in")) {
                    Some(key) => {
                        interp.csv_warn_span = self.op_span(compiled, spans, *func_ix, *pc);
                        self.store_var(interp, *var, *var_local, Value::Str(key))?
                    }
                    None => {
                        self.fors.pop();
                        *pc = *end as usize;
                    }
                },
                Op::PopFor => {
                    self.fors.pop();
                }
                Op::SubRecord { regex } => {
                    let repl = self.stack.pop().expect("sub replacement");
                    let re = self.regex(interp, compiled, *regex)?;
                    let repl = interp.vm_to_str(&repl);
                    self.stack
                        .push(Value::Num(interp.vm_sub_record(&re, &repl)?));
                }
                Op::SubGlobal { regex, var } => {
                    interp.csv_warn_span = self.op_span(compiled, spans, *func_ix, *pc);
                    let repl = self.stack.pop().expect("sub replacement");
                    let re = self.regex(interp, compiled, *regex)?;
                    let repl = interp.vm_to_str(&repl);
                    let n = if let Some(slot) = self.bound[*var as usize].slot {
                        interp.vm_sub_slot(slot, &self.bound[*var as usize].name, &re, &repl)?
                    } else {
                        interp.vm_sub_var(&self.bound[*var as usize].name, &re, &repl)?
                    };
                    self.stack.push(Value::Num(n));
                }
                Op::SubLocal { regex, var } => {
                    let repl = self.stack.pop().expect("sub replacement");
                    let re = self.regex(interp, compiled, *regex)?;
                    let repl = interp.vm_to_str(&repl);
                    let n = if self.in_scalar() {
                        self.sub_scalar_local(interp, *var, &re, &repl)?
                    } else {
                        interp.vm_sub_local(*var as usize, &re, &repl)?
                    };
                    self.stack.push(Value::Num(n));
                }
                Op::SubElemGlobal { regex, array } => {
                    let key = self.stack.pop().expect("sub key");
                    let repl = self.stack.pop().expect("sub replacement");
                    let re = self.regex(interp, compiled, *regex)?;
                    let repl = interp.vm_to_str(&repl);
                    let key = interp.vm_to_str(&key);
                    let n =
                        interp.vm_sub_elem(&self.bound[*array as usize].name, &key, &re, &repl)?;
                    self.stack.push(Value::Num(n));
                }
                Op::SubElemLocal { regex, array } => {
                    let key = self.stack.pop().expect("sub key");
                    let repl = self.stack.pop().expect("sub replacement");
                    let re = self.regex(interp, compiled, *regex)?;
                    let repl = interp.vm_to_str(&repl);
                    let key = interp.vm_to_str(&key);
                    let n = interp.vm_sub_local_elem(*array as usize, &key, &re, &repl)?;
                    self.stack.push(Value::Num(n));
                }
                Op::SubField { regex } => {
                    let n = self.stack.pop().expect("sub field");
                    let repl = self.stack.pop().expect("sub replacement");
                    let i = interp.vm_field_number(&n)?;
                    let re = self.regex(interp, compiled, *regex)?;
                    let repl = interp.vm_to_str(&repl);
                    self.stack
                        .push(Value::Num(interp.vm_sub_field(i, &re, &repl)?));
                }
                Op::RecordMatch { regex, negate } => {
                    let re = self.regex(interp, compiled, *regex)?;
                    let hit = interp.vm_record_match(&re) != *negate;
                    self.stack.push(Value::Num(if hit { 1.0 } else { 0.0 }));
                }
                Op::MatchOp { negate } => {
                    let left = self.stack.pop().expect("match left");
                    let regex = self.stack.pop().expect("match regex");
                    let text = interp.vm_to_str(&left);
                    let src = interp.vm_to_str(&regex);
                    let re = interp.vm_regex_text(&src)?;
                    let hit = interp.vm_match_text(&text, &re, *negate);
                    self.stack.push(Value::Num(if hit { 1.0 } else { 0.0 }));
                }
                Op::Substr { three } => {
                    let n = if *three {
                        Some(self.stack.pop().expect("substr n").to_num())
                    } else {
                        None
                    };
                    let m = self.stack.pop().expect("substr m").to_num();
                    let s = self.stack.pop().expect("substr s");
                    let s = interp.vm_to_str(&s);
                    self.stack.push(interp.vm_substr(&s, m, n));
                }
                Op::Index => {
                    let t = self.stack.pop().expect("index t");
                    let s = self.stack.pop().expect("index s");
                    let t = interp.vm_to_str(&t);
                    let s = interp.vm_to_str(&s);
                    self.stack.push(Value::Num(interp.vm_index(&s, &t)));
                }
                Op::SplitFs {
                    array,
                    local,
                    has_sep,
                } => {
                    let sep = if *has_sep {
                        Some(self.stack.pop().expect("split sep"))
                    } else {
                        None
                    };
                    let text = self.stack.pop().expect("split text");
                    let sep_bytes = sep.as_ref().map(|v| interp.vm_to_str(v));
                    let arr = self.array_of(interp, *array, *local)?;
                    let n = interp.vm_split_fs(&arr, &text, sep_bytes.as_deref())?;
                    self.stack.push(Value::Num(n));
                }
                Op::MatchBuiltin => {
                    let regex = self.stack.pop().expect("match regex");
                    let text = self.stack.pop().expect("match text");
                    let text = interp.vm_to_str(&text);
                    let src = interp.vm_to_str(&regex);
                    let re = interp.vm_regex_text(&src)?;
                    let n = interp.vm_match_builtin(&text, &re)?;
                    self.stack.push(Value::Num(n));
                }
                Op::Sprintf(parts) => {
                    let span = self.op_span(compiled, spans, *func_ix, *pc);
                    let mut args = Vec::new();
                    let depth = self.frames.len();
                    let convfmt = interp.vm_convfmt();
                    // Evaluate the format first, then warn, then the other
                    // arguments.  A nested sprintf therefore warns after
                    // this call, the same order as the tree walker.
                    if let Some(part) = parts.first() {
                        self.run_depth(interp, compiled, &part.code, &part.spans, depth)?;
                        args.push(self.stack.pop().expect("sprintf format"));
                    }
                    if let Some(fmt) = args.first() {
                        let fmt = interp.vm_to_str(fmt);
                        if self.fmt_text.as_slice() != fmt.as_ref() {
                            self.fmt_compiled = Rc::new(crate::format::compile_format(&fmt));
                            self.fmt_text.clear();
                            self.fmt_text.extend_from_slice(&fmt);
                        }
                        let needed = crate::format::values_needed(&self.fmt_compiled);
                        let given = parts.len().saturating_sub(1);
                        if needed > given {
                            interp.warn_too_few(span, needed, given, true)?;
                        }
                    }
                    for part in parts.iter().skip(1) {
                        self.run_depth(interp, compiled, &part.code, &part.spans, depth)?;
                        args.push(self.stack.pop().expect("sprintf arg"));
                    }
                    let out = interp.vm_sprintf_values(&args, &convfmt)?;
                    self.stack.push(Value::Str(Rc::from(out)));
                }
                Op::Math1(which) => {
                    let x = self.stack.pop().expect("math").to_num();
                    self.stack.push(Value::Num(interp.vm_math1(*which, x)));
                }
                Op::Atan2 => {
                    let x = self.stack.pop().expect("atan2 x").to_num();
                    let y = self.stack.pop().expect("atan2 y").to_num();
                    self.stack.push(Value::Num(y.atan2(x)));
                }
                Op::Rand => self.stack.push(Value::Num(interp.vm_rand())),
                Op::Srand { has_seed } => {
                    let seed = if *has_seed {
                        Some(self.stack.pop().expect("srand").to_num())
                    } else {
                        None
                    };
                    self.stack.push(Value::Num(interp.vm_srand(seed)));
                }
                Op::System => {
                    let cmd = self.stack.pop().expect("system");
                    let cmd = interp.vm_to_str(&cmd);
                    self.stack.push(Value::Num(interp.vm_system(&cmd)?));
                }
                Op::Close => {
                    let name = self.stack.pop().expect("close");
                    let name = interp.vm_to_str(&name);
                    self.stack.push(Value::Num(interp.vm_close(&name)?));
                }
                Op::Fflush { has_name } => {
                    let name = if *has_name {
                        interp.vm_to_str(&self.stack.pop().expect("fflush"))
                    } else {
                        Rc::from(&b""[..])
                    };
                    self.stack.push(Value::Num(interp.vm_fflush(&name)?));
                }
                Op::GsubRecord { regex } => {
                    let repl = self.stack.pop().expect("gsub replacement");
                    let re = self.regex(interp, compiled, *regex)?;
                    let repl = interp.vm_to_str(&repl);
                    self.stack
                        .push(Value::Num(interp.vm_gsub_record(&re, &repl)?));
                }
                Op::SubDynField { global } | Op::SubDynElem { global } => {
                    let text = self.stack.pop().expect("sub text");
                    let kept = self.stack.pop().expect("sub index");
                    let repl = self.stack.pop().expect("sub repl");
                    let pattern = self.stack.pop().expect("sub pattern");
                    let src = interp.vm_to_str(&pattern);
                    let re = interp.vm_regex_text(&src)?;
                    let repl = interp.vm_to_str(&repl);
                    let old = interp.vm_to_str(&text);
                    self.stack.push(kept);
                    match crate::subst::substitute_if_changed(&re, &repl, &old, *global) {
                        Some((out, n)) => {
                            self.stack.push(Value::Str(Rc::from(out)));
                            self.stack.push(Value::Num(n as f64));
                        }
                        None => {
                            self.stack.push(text);
                            self.stack.push(Value::Num(0.0));
                        }
                    }
                }
                Op::SubDyn { global } => {
                    let text = self.stack.pop().expect("sub text");
                    let repl = self.stack.pop().expect("sub repl");
                    let pattern = self.stack.pop().expect("sub pattern");
                    let src = interp.vm_to_str(&pattern);
                    let re = interp.vm_regex_text(&src)?;
                    let repl = interp.vm_to_str(&repl);
                    let old = interp.vm_to_str(&text);
                    match crate::subst::substitute_if_changed(&re, &repl, &old, *global) {
                        Some((out, n)) => {
                            self.stack.push(Value::Str(Rc::from(out)));
                            self.stack.push(Value::Num(n as f64));
                        }
                        None => {
                            self.stack.push(text);
                            self.stack.push(Value::Num(0.0));
                        }
                    }
                }
                Op::SubStoreGlobal(i) => {
                    interp.csv_warn_span = self.op_span(compiled, spans, *func_ix, *pc);
                    let n = self.stack.pop().expect("sub count");
                    let text = self.stack.pop().expect("sub text");
                    if n.to_num() != 0.0 {
                        self.store_global(interp, *i, text)?;
                    }
                    self.stack.push(n);
                }
                Op::SubStoreLocal(i) => {
                    let n = self.stack.pop().expect("sub count");
                    let text = self.stack.pop().expect("sub text");
                    if n.to_num() != 0.0 {
                        self.store_local(interp, *i, text)?;
                    }
                    self.stack.push(n);
                }
                Op::SubStoreField0 => {
                    let n = self.stack.pop().expect("sub count");
                    let text = self.stack.pop().expect("sub text");
                    if n.to_num() != 0.0 {
                        interp.vm_set_field(0, text)?;
                    }
                    self.stack.push(n);
                }
                Op::SubStoreField => {
                    let n = self.stack.pop().expect("sub count");
                    let text = self.stack.pop().expect("sub text");
                    let idx = self.stack.pop().expect("sub field");
                    if n.to_num() != 0.0 {
                        let i = interp.vm_field_number(&idx)?;
                        interp.vm_set_field(i, text)?;
                    }
                    self.stack.push(n);
                }
                Op::SubStoreElemGlobal(i) => {
                    let n = self.stack.pop().expect("sub count");
                    let text = self.stack.pop().expect("sub text");
                    let key = self.stack.pop().expect("sub key");
                    if n.to_num() != 0.0 {
                        let key = key_bytes(interp, &key);
                        let arr = self.global_array(interp, *i)?;
                        arr.borrow_mut().set(&key, text);
                    }
                    self.stack.push(n);
                }
                Op::SubStoreElemLocal(i) => {
                    let n = self.stack.pop().expect("sub count");
                    let text = self.stack.pop().expect("sub text");
                    let key = self.stack.pop().expect("sub key");
                    if n.to_num() != 0.0 {
                        let key = key_bytes(interp, &key);
                        let arr = interp.vm_local_array(*i as usize)?;
                        arr.borrow_mut().set(&key, text);
                    }
                    self.stack.push(n);
                }
                Op::Getline { kind, target } => {
                    interp.op_span = self.op_span(compiled, spans, *func_ix, *pc);
                    interp.csv_warn_span = interp.op_span;
                    // The source is evaluated first, then the target, so the
                    // target's index or key is on top of the source.
                    let place = self.getline_place(interp, target)?;
                    let source = if *kind != 0 {
                        Some(interp.vm_to_str(&self.stack.pop().expect("getline source")))
                    } else {
                        None
                    };
                    // File and command forms captured `RS` before the
                    // source and the target ran.
                    let rs = if *kind != 0 { self.rs_snap.pop() } else { None };
                    let n = interp.vm_getline(
                        match kind {
                            1 => crate::ast::GetlineKind::File,
                            2 => crate::ast::GetlineKind::Cmd,
                            _ => crate::ast::GetlineKind::Simple,
                        },
                        source.as_deref(),
                        place,
                        rs.as_deref(),
                    )?;
                    self.stack.push(Value::Num(n));
                }
                Op::CaptureRs => {
                    self.rs_snap.push(interp.vm_rs());
                }
                Op::SplitCheck { array, local } => {
                    // A scalar destination is an error before the
                    // separator expression is evaluated.
                    self.array_of(interp, *array, *local)?;
                }
                Op::PrepRegex => {
                    let src = self.stack.pop().expect("regex");
                    let src = interp.vm_to_str(&src);
                    interp.vm_regex_text(&src)?;
                    self.stack.push(Value::Str(src));
                }
                Op::Next => {
                    let table = match *func_ix {
                        Some(i) => compiled.functions[i].chunk.spans.as_slice(),
                        None => spans,
                    };
                    interp.error_span = table.get(pc.saturating_sub(1)).copied().flatten();
                    return Err(crate::interp::Unwind::Next);
                }
                Op::NextFile => {
                    let table = match *func_ix {
                        Some(i) => compiled.functions[i].chunk.spans.as_slice(),
                        None => spans,
                    };
                    interp.error_span = table.get(pc.saturating_sub(1)).copied().flatten();
                    return Err(crate::interp::Unwind::NextFile);
                }
                Op::Exit { has_status } => {
                    let status = if *has_status {
                        Some(self.stack.pop().expect("exit").to_num())
                    } else {
                        None
                    };
                    return Err(interp.vm_exit(status));
                }
                Op::CallUndefined(i) => {
                    let name = String::from_utf8_lossy(&compiled.strings[*i as usize]);
                    return Err(crate::interp::Unwind::Err(crate::error::Error::Runtime(
                        format!("there is no function called '{name}'"),
                    )));
                }
                Op::Printf(parts) => {
                    interp.io_span = self.op_span(compiled, spans, *func_ix, *pc);
                    self.printf(interp, compiled, parts)?;
                }
            }
        }
        Ok(())
    }

    fn in_scalar(&self) -> bool {
        self.frames.last().is_some_and(|f| f.scalar)
    }

    fn enter_call(
        &mut self,
        interp: &mut Interp<'_>,
        func: usize,
        caller_func: Option<usize>,
        caller_pc: usize,
    ) -> R<()> {
        let nparams = self.functions[func].params.len();
        let scalar = self.functions[func].scalar_only
            && self
                .pending
                .iter()
                .all(|cell| matches!(cell, Cell::Scalar(_)));
        self.prints.push(PrintState {
            ofs: self.print_ofs.clone(),
            ors: self.print_ors.clone(),
            line: std::mem::take(&mut self.print_line),
            io_span: interp.io_span,
            op_span: interp.op_span,
        });
        let scalar_base = self.scalar_locals.len();
        if scalar {
            for cell in self.pending.drain(..) {
                match cell {
                    Cell::Scalar(v) => self.scalar_locals.push(v),
                    _ => unreachable!(),
                }
            }
            while self.scalar_locals.len() < scalar_base + nparams {
                self.scalar_locals.push(Value::Uninit);
            }
        } else {
            let mut cells = std::mem::take(&mut self.pending);
            while cells.len() < nparams {
                cells.push(Cell::Untyped(None));
            }
            interp.vm_enter(&self.functions[func].name, cells)?;
        }
        let mut finished = std::mem::replace(
            &mut self.pending,
            self.pending_stack.pop().unwrap_or_default(),
        );
        finished.clear();
        self.spare_pending.push(finished);
        self.frames.push(Frame {
            caller_func,
            caller_pc,
            fors: self.fors.len(),
            subsep: self.subsep.len(),
            scalar,
            scalar_base,
        });
        // A call can change any global, including whether a name is an array.
        self.arrays.fill(None);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn return_from<'a>(
        &mut self,
        interp: &mut Interp<'_>,
        compiled: &'a Compiled,
        value: Value,
        top: &'a [Op],
        code: &mut &'a [Op],
        pc: &mut usize,
        func_ix: &mut Option<usize>,
    ) {
        let frame = self.frames.pop().expect("frame");
        self.fors.truncate(frame.fors);
        self.subsep.truncate(frame.subsep);
        if frame.scalar {
            self.scalar_locals.truncate(frame.scalar_base);
        } else {
            interp.vm_leave();
        }
        if let Some(saved) = self.prints.pop() {
            self.print_ofs = saved.ofs;
            self.print_ors = saved.ors;
            self.print_line = saved.line;
            interp.io_span = saved.io_span;
            interp.op_span = saved.op_span;
        }
        *func_ix = frame.caller_func;
        *pc = frame.caller_pc;
        *code = match frame.caller_func {
            Some(i) => &compiled.functions[i].chunk.code,
            None => top,
        };
        // Spans travel with the code slice; the caller restores them below.
        self.arrays.fill(None);
        self.stack.push(value);
    }

    fn load_global(&mut self, interp: &mut Interp<'_>, i: u16) -> R<Value> {
        let ix = i as usize;
        match self.bound[ix].kind {
            GlobalKind::Nf => Ok(Value::Num(interp.vm_get_nf()?)),
            GlobalKind::Special(s) => Ok(interp.vm_get_special(s)),
            GlobalKind::Ordinary => match self.bound[ix].slot {
                Some(slot) => interp.vm_get_slot(slot, &self.bound[ix].name),
                None => interp.vm_get(&self.bound[ix].name),
            },
        }
    }

    fn store_global(&mut self, interp: &mut Interp<'_>, i: u16, v: Value) -> R<()> {
        let ix = i as usize;
        self.arrays[ix] = None;
        match self.bound[ix].kind {
            GlobalKind::Nf => interp.vm_set_nf(&v),
            GlobalKind::Special(s) => interp.vm_set_special(s, v),
            GlobalKind::Ordinary => match self.bound[ix].slot {
                Some(slot) => interp.vm_set_slot(slot, &self.bound[ix].name, v),
                None => interp.vm_set(&self.bound[ix].name, v),
            },
        }
    }

    /// Read an ordinary global as a number when it is already numeric.
    fn global_num(&mut self, interp: &mut Interp<'_>, i: u16) -> R<f64> {
        let ix = i as usize;
        if let GlobalKind::Ordinary = self.bound[ix].kind
            && let Some(slot) = self.bound[ix].slot
            && let Some(n) = interp.vm_slot_num(slot)
        {
            return Ok(n);
        }
        Ok(number(&self.load_global(interp, i)?))
    }

    fn store_global_num(&mut self, interp: &mut Interp<'_>, i: u16, n: f64) -> R<()> {
        let ix = i as usize;
        self.arrays[ix] = None;
        if let GlobalKind::Ordinary = self.bound[ix].kind
            && let Some(slot) = self.bound[ix].slot
            && interp.vm_set_slot_num(slot, n)
        {
            return Ok(());
        }
        self.store_global(interp, i, Value::Num(n))
    }

    fn load_local(&mut self, interp: &mut Interp<'_>, i: u16) -> R<Value> {
        if self.in_scalar() {
            let base = self.frames.last().unwrap().scalar_base;
            return Ok(self.scalar_locals[base + i as usize].clone());
        }
        interp.vm_get_local(i as usize)
    }

    fn store_local(&mut self, interp: &mut Interp<'_>, i: u16, v: Value) -> R<()> {
        if self.in_scalar() {
            let base = self.frames.last().unwrap().scalar_base;
            self.scalar_locals[base + i as usize] = v;
            return Ok(());
        }
        interp.vm_set_local(i as usize, v)
    }

    fn store_var(&mut self, interp: &mut Interp<'_>, i: u16, local: bool, v: Value) -> R<()> {
        if local {
            self.store_local(interp, i, v)
        } else {
            self.store_global(interp, i, v)
        }
    }

    fn global_array(&mut self, interp: &mut Interp<'_>, i: u16) -> R<ArrayRef> {
        let ix = i as usize;
        if let Some(arr) = &self.arrays[ix] {
            return Ok(arr.clone());
        }
        let arr = match self.bound[ix].slot {
            Some(slot) => interp.vm_array_slot(slot, &self.bound[ix].name)?,
            None => interp.vm_array(&self.bound[ix].name)?,
        };
        self.arrays[ix] = Some(arr.clone());
        Ok(arr)
    }

    fn array_of(&mut self, interp: &mut Interp<'_>, i: u16, local: bool) -> R<ArrayRef> {
        if local {
            interp.vm_local_array(i as usize)
        } else {
            self.global_array(interp, i)
        }
    }

    fn bind_global(&mut self, interp: &mut Interp<'_>, i: u16) -> R<Cell> {
        let b = &self.bound[i as usize];
        match b.kind {
            GlobalKind::Nf => Ok(Cell::Scalar(Value::Num(interp.vm_get_nf()?))),
            GlobalKind::Special(s) => Ok(Cell::Scalar(interp.vm_get_special(s))),
            GlobalKind::Ordinary => match b.slot {
                Some(slot) => Ok(interp.vm_bind_slot(slot, &b.name)),
                None => interp.vm_bind_name(&b.name),
            },
        }
    }

    fn bind_local(&mut self, interp: &mut Interp<'_>, i: u16) -> R<Cell> {
        if self.in_scalar() {
            let base = self.frames.last().unwrap().scalar_base;
            return Ok(Cell::Scalar(self.scalar_locals[base + i as usize].clone()));
        }
        interp.vm_bind_local(i as usize)
    }

    fn regex(&mut self, interp: &mut Interp<'_>, compiled: &Compiled, i: u16) -> R<Rc<Regex>> {
        let ix = i as usize;
        if let Some(re) = &self.regexes[ix] {
            return Ok(re.clone());
        }
        let re = interp.vm_regex(&compiled.regexes[ix])?;
        self.regexes[ix] = Some(re.clone());
        Ok(re)
    }

    fn sub_scalar_local(
        &mut self,
        interp: &mut Interp<'_>,
        var: u16,
        re: &Regex,
        repl: &[u8],
    ) -> R<f64> {
        let old = self.load_local(interp, var)?;
        let text = interp.vm_to_str(&old);
        Ok(
            match crate::subst::substitute_if_changed(re, repl, &text, false) {
                Some((out, n)) => {
                    self.store_local(interp, var, Value::Str(Rc::from(out)))?;
                    n as f64
                }
                None => 0.0,
            },
        )
    }

    fn printf(
        &mut self,
        interp: &mut Interp<'_>,
        compiled: &Compiled,
        parts: &[crate::vm::Chunk],
    ) -> R<()> {
        let depth = self.frames.len();
        // The walker snapshots CONVFMT before the format expression runs.
        let convfmt = interp.vm_convfmt();
        let warn_span = interp.io_span;
        self.run_depth(interp, compiled, &parts[0].code, &parts[0].spans, depth)?;
        let fmt = self.stack.pop().expect("printf format");
        let fmt = interp.vm_to_str(&fmt);
        if self.fmt_text.as_slice() != fmt.as_ref() {
            self.fmt_compiled = Rc::new(crate::format::compile_format(&fmt));
            self.fmt_text.clear();
            self.fmt_text.extend_from_slice(&fmt);
        }
        let needed = crate::format::values_needed(&self.fmt_compiled);
        let given = parts.len().saturating_sub(1);
        if needed > given {
            interp.warn_too_few(warn_span, needed, given, false)?;
        }
        let mut out = std::mem::take(&mut self.print_line);
        out.clear();
        let mut next = 1usize;
        let utf8 = interp.vm_utf8();
        // Hold the parse: an argument may call printf again and replace
        // the cache.  Cloning the Rc does not copy the pieces.
        let compiled_fmt = Rc::clone(&self.fmt_compiled);
        let formatted =
            crate::format::format_compiled(&mut out, &compiled_fmt, &convfmt, utf8, |kind| {
                let value = if next < parts.len() {
                    let part = &parts[next];
                    next += 1;
                    if matches!(kind, crate::format::FmtArg::Number)
                        && let [Op::FieldN(n)] = part.code.as_slice()
                    {
                        Value::Num(interp.vm_field_num(*n as usize)?)
                    } else {
                        self.run_depth(interp, compiled, &part.code, &part.spans, depth)?;
                        self.stack.pop().expect("printf arg")
                    }
                } else {
                    next += 1;
                    Value::Str(crate::value::empty())
                };
                Ok::<Value, crate::interp::Unwind>(value)
            });
        formatted?;
        while next < parts.len() {
            self.run_depth(
                interp,
                compiled,
                &parts[next].code,
                &parts[next].spans,
                depth,
            )?;
            self.stack.pop();
            next += 1;
        }
        self.print_line = out;
        Ok(())
    }

    fn getline_place(
        &mut self,
        interp: &mut Interp<'_>,
        target: &crate::vm::GetlineTarget,
    ) -> R<Option<crate::interp::VmPlace>> {
        Ok(match target {
            crate::vm::GetlineTarget::None => None,
            crate::vm::GetlineTarget::Global(i) => {
                let b = &self.bound[*i as usize];
                if let Some(slot) = b.slot {
                    Some(crate::interp::VmPlace::Global(slot, b.name.clone()))
                } else if b.name == "NF" {
                    Some(crate::interp::VmPlace::Nf)
                } else {
                    Some(crate::interp::VmPlace::Named(b.name.clone()))
                }
            }
            crate::vm::GetlineTarget::Local(i) => Some(crate::interp::VmPlace::Local(*i as usize)),
            crate::vm::GetlineTarget::Field => {
                let n = self.stack.pop().expect("getline field");
                let i = interp.vm_field_number(&n)?;
                Some(crate::interp::VmPlace::Field(i))
            }
            crate::vm::GetlineTarget::ElemGlobal(i) => {
                let key = self.stack.pop().expect("getline key");
                let key = key_bytes(interp, &key);
                let arr = self.global_array(interp, *i)?;
                // The walker creates the element when it resolves the target,
                // even if the later read hits end of file.
                arr.borrow_mut().get_or_create(&key);
                Some(crate::interp::VmPlace::Elem(arr, key))
            }
            crate::vm::GetlineTarget::ElemLocal(i) => {
                let key = self.stack.pop().expect("getline key");
                let key = key_bytes(interp, &key);
                let arr = interp.vm_local_array(*i as usize)?;
                arr.borrow_mut().get_or_create(&key);
                Some(crate::interp::VmPlace::Elem(arr, key))
            }
        })
    }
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

fn elem_value(interp: &mut Interp<'_>, arr: &ArrayRef, key: &Value) -> Value {
    if let Some(n) = int_key(key) {
        interp.vm_elem_arr_index(arr, n)
    } else {
        let key = interp.vm_to_str(key);
        arr.borrow_mut().get_or_create(&key).clone()
    }
}

fn inc_elem(arr: &ArrayRef, key: &[u8], incr: bool, prefix: bool) -> Value {
    let delta = if incr { 1.0 } else { -1.0 };
    let old = arr.borrow_mut().add_number(key, delta);
    Value::Num(if prefix { old + delta } else { old })
}

fn compare_values(interp: &Interp<'_>, op: CmpOp, a: &Value, b: &Value) -> Value {
    let ord = match (a, b) {
        (Value::Num(x), Value::Num(y)) => x.partial_cmp(y),
        _ => compare(a, b, &interp.vm_convfmt()),
    };
    Value::Num(if cmp_holds(op, ord) { 1.0 } else { 0.0 })
}

fn compare_const(interp: &Interp<'_>, op: CmpOp, left: &Value, n: f64) -> Value {
    let right = Value::Num(n);
    let ord = match left {
        Value::Num(x) => x.partial_cmp(&n),
        _ => compare(left, &right, &interp.vm_convfmt()),
    };
    Value::Num(if cmp_holds(op, ord) { 1.0 } else { 0.0 })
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
