//! A bytecode engine for a slice of AWK.
//!
//! The tree walker in `interp.rs` stays the default.  When `HAWK_VM` is
//! set, hawk tries to compile the parsed program into the instructions
//! below.  If any construct is outside this slice, compilation fails and
//! the tree walker runs the program unchanged.
//!
//! Stage 2 covers expressions, control statements, arrays, the builtins
//! `length`, `split`, `tolower`, `toupper` and `sub`, and user functions.
//! `~`, `getline`, redirections, `next` and `exit` still fall back.
//!
//! Names are resolved when the program is compiled: a global becomes an
//! index in a program-wide table, and a function parameter becomes a
//! local index.  The runner then binds each ordinary global to the
//! interpreter's slot number once, so a load or a store does not hash
//! the name.  User calls use one value stack and a frame stack; a call
//! does not allocate a fresh set of buffers.
//!
//! Values stay hawk's [`Value`].  When both operands of arithmetic or a
//! comparison are already numbers, the engine uses the `f64`s directly.

mod compile;
mod exec;

use std::rc::Rc;

use crate::ast::{BinOp, CmpOp, Program};

pub use exec::{Runner, run_chunk};

/// Why compilation stopped.  The stats file records this so a coverage
/// scan can group fallbacks by the compiler's own reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fallback {
    Pattern,
    Redirect,
    Match,
    Getline,
    Next,
    Exit,
    Builtin,
    RegexValue,
    Call,
    Limit,
    Other,
}

impl Fallback {
    pub fn as_str(self) -> &'static str {
        match self {
            Fallback::Pattern => "pattern",
            Fallback::Redirect => "redirect",
            Fallback::Match => "match",
            Fallback::Getline => "getline",
            Fallback::Next => "next",
            Fallback::Exit => "exit",
            Fallback::Builtin => "builtin",
            Fallback::RegexValue => "regex-value",
            Fallback::Call => "call",
            Fallback::Limit => "limit",
            Fallback::Other => "other",
        }
    }
}

/// One instruction.  The names are meant to be readable in a listing.
#[derive(Clone, Debug)]
pub enum Op {
    ConstNum(f64),
    ConstStr(u16),
    /// An ordinary global, a special variable, or `NF`.  The index is
    /// into [`Compiled::globals`].
    LoadGlobal(u16),
    StoreGlobal(u16),
    /// Store, and leave the stored value on the stack.
    StoreGlobalKeep(u16),
    LoadLocal(u16),
    StoreLocal(u16),
    StoreLocalKeep(u16),
    Field,
    /// `$n` when `n` is a constant.
    FieldN(u32),
    Field0,
    /// Validate the top value as a field index and leave it there.
    CheckField,
    /// Stack is `index, rhs`.  Push the current field without popping.
    LoadFieldUnder,
    StoreField,
    /// Store a field and leave the stored value on the stack.
    StoreFieldKeep,
    /// Pop a value and push its subscript text.
    ToKey,
    /// Convert the top value to a string with the current CONVFMT.
    ToStr,
    /// Resolve a global array before a subscript or assignment value runs.
    ResolveGlobalArray(u16),
    ResolveLocalArray(u16),
    /// Save the outer call's partial argument list before binding a nested call.
    CallBegin,
    /// Bind a global name as the next function argument, now.
    BindGlobal(u16),
    BindLocal(u16),
    /// Bind the top value as the next function argument.
    BindValue,
    /// Call a user function.  Arguments have already been bound.
    Call(u16),
    Return,
    ReturnNone,
    Concat,
    InGlobal(u16),
    InLocal(u16),
    LoadElemGlobal(u16),
    LoadElemLocal(u16),
    StoreElemGlobal(u16),
    StoreElemGlobalKeep(u16),
    StoreElemLocal(u16),
    StoreElemLocalKeep(u16),
    /// Stack is `key, rhs`.  Push the current element without popping.
    LoadElemUnderGlobal(u16),
    LoadElemUnderLocal(u16),
    Dup,
    Swap,
    DeleteGlobal(u16),
    DeleteLocal(u16),
    DeleteElemGlobal(u16),
    DeleteElemLocal(u16),
    IncElemGlobal {
        array: u16,
        incr: bool,
        prefix: bool,
    },
    IncElemLocal {
        array: u16,
        incr: bool,
        prefix: bool,
    },
    Arith(BinOp),
    Compare(CmpOp),
    Not,
    Neg,
    ToNum,
    Jump(u32),
    JumpIfFalse(u32),
    JumpIfTrue(u32),
    Pop,
    Length,
    LengthGlobal(u16),
    LengthLocal(u16),
    LengthRecord,
    /// Compare an ordinary numeric global with a constant.
    GlobalCmpConst {
        slot: u16,
        op: CmpOp,
        n: f64,
    },
    LocalCmpConst {
        slot: u16,
        op: CmpOp,
        n: f64,
    },
    /// `dst = dst + src`, both ordinary globals.
    AddGlobals {
        dst: u16,
        src: u16,
    },
    IncGlobal(u16),
    IncLocal(u16),
    /// `dst += $field`, `dst` an ordinary global and `field` a constant.
    AddGlobalField {
        dst: u16,
        field: u32,
    },
    SplitRecord {
        array: u16,
        regex: u16,
        local: bool,
    },
    Split {
        array: u16,
        regex: u16,
        local: bool,
    },
    Tolower,
    Toupper,
    SubRecord {
        regex: u16,
    },
    SubGlobal {
        regex: u16,
        var: u16,
    },
    SubLocal {
        regex: u16,
        var: u16,
    },
    /// Key is already on the stack.
    SubElemGlobal {
        regex: u16,
        array: u16,
    },
    SubElemLocal {
        regex: u16,
        array: u16,
    },
    /// Field index is already on the stack.
    SubField {
        regex: u16,
    },
    PrintBegin,
    PrintArg {
        first: bool,
    },
    PrintEnd,
    PrintRecord,
    Printf(Vec<Vec<Op>>),
    ForIn {
        var: u16,
        var_local: bool,
        array: u16,
        array_local: bool,
        end: u32,
    },
    ForInNext {
        var: u16,
        var_local: bool,
        end: u32,
    },
    PopFor,
    CaptureSubsep,
    ConcatKey,
    ReleaseSubsep,
}

/// One name the compiled program uses as a global.
#[derive(Clone, Debug)]
pub struct Global {
    pub name: String,
    pub kind: GlobalKind,
}

#[derive(Clone, Copy, Debug)]
pub enum GlobalKind {
    Ordinary,
    Nf,
    Special(u8),
}

/// One compiled block.  Constants live on the program, not on the block.
#[derive(Clone, Debug, Default)]
pub struct Chunk {
    pub code: Vec<Op>,
}

/// A program the slice could compile.
#[derive(Clone, Debug)]
pub struct Compiled {
    pub begin: Vec<Chunk>,
    pub rules: Vec<Chunk>,
    pub end: Vec<Chunk>,
    pub functions: Vec<Rc<FunctionChunk>>,
    pub globals: Vec<Global>,
    pub strings: Vec<Rc<[u8]>>,
    pub regexes: Vec<Vec<u8>>,
    /// True when any chunk can call a user function.
    pub uses_calls: bool,
}

/// One compiled user function.
#[derive(Clone, Debug)]
pub struct FunctionChunk {
    pub name: String,
    pub params: Vec<String>,
    pub chunk: Chunk,
    /// True when the body only reads and writes its parameters as scalars.
    pub scalar_only: bool,
}

/// Compile `prog` when every construct is in the slice.
pub fn compile(prog: &Program) -> Option<Compiled> {
    compile_program(prog).ok()
}

/// Compile `prog`, or say why the tree walker must run it.
pub fn compile_program(prog: &Program) -> Result<Compiled, Fallback> {
    compile::compile_program(prog)
}

/// Special-variable index used by [`GlobalKind::Special`].
pub fn special_index(name: &str) -> Option<u8> {
    Some(match name {
        "FS" => 0,
        "RS" => 1,
        "OFS" => 2,
        "ORS" => 3,
        "OFMT" => 4,
        "CONVFMT" => 5,
        "SUBSEP" => 6,
        "NR" => 7,
        "FNR" => 8,
        _ => return None,
    })
}
