//! A numbered listing of compiled bytecode, for `hawkr --dump-bytecode`.
//!
//! The listing is for people debugging a program.  It names each section
//! the runner uses: BEGIN, the main rules, END, and every function.  It
//! does not run the program.

use super::{Chunk, Compiled, GetlineTarget, Op};

/// Render `compiled` as a numbered instruction listing.
pub fn dump_compiled(compiled: &Compiled) -> String {
    let mut out = String::new();
    out.push_str("BEGIN\n");
    dump_chunks(&mut out, &compiled.begin, compiled);
    out.push_str("main rules\n");
    if compiled.rules.is_empty() {
        out.push_str("  (none)\n");
    }
    for (i, rule) in compiled.rules.iter().enumerate() {
        out.push_str(&format!("  rule {}\n", i + 1));
        if let Some(pattern) = &rule.pattern {
            out.push_str("    pattern\n");
            dump_chunk(&mut out, pattern, compiled, "      ");
        }
        if let Some(end) = &rule.end {
            out.push_str("    range end\n");
            dump_chunk(&mut out, end, compiled, "      ");
        }
        out.push_str("    action\n");
        match &rule.action {
            Some(action) => dump_chunk(&mut out, action, compiled, "      "),
            None => out.push_str("      (print)\n"),
        }
    }
    out.push_str("END\n");
    dump_chunks(&mut out, &compiled.end, compiled);
    for func in &compiled.functions {
        out.push_str(&format!("function {}\n", func.name));
        dump_chunk(&mut out, &func.chunk, compiled, "  ");
    }
    out.push_str("strings\n");
    if compiled.strings.is_empty() {
        out.push_str("  (none)\n");
    }
    for (i, text) in compiled.strings.iter().enumerate() {
        out.push_str(&format!("  {i}  {}\n", quote_bytes(text)));
    }
    out.push_str("regexes\n");
    if compiled.regexes.is_empty() {
        out.push_str("  (none)\n");
    }
    for (i, text) in compiled.regexes.iter().enumerate() {
        // Keep every byte.  Invalid UTF-8 is written as \xNN, the same
        // way the string table does, so two different patterns stay distinct.
        let quoted = quote_bytes(text);
        let inner = &quoted[1..quoted.len() - 1];
        out.push_str(&format!("  {i}  /{inner}/\n"));
    }
    out
}

fn dump_chunks(out: &mut String, chunks: &[Chunk], compiled: &Compiled) {
    if chunks.is_empty() {
        out.push_str("  (none)\n");
        return;
    }
    for (i, chunk) in chunks.iter().enumerate() {
        if chunks.len() > 1 {
            out.push_str(&format!("  block {}\n", i + 1));
            dump_chunk(out, chunk, compiled, "    ");
        } else {
            dump_chunk(out, chunk, compiled, "  ");
        }
    }
}

fn dump_chunk(out: &mut String, chunk: &Chunk, compiled: &Compiled, indent: &str) {
    if chunk.code.is_empty() {
        out.push_str(&format!("{indent}(empty)\n"));
        return;
    }
    for (i, op) in chunk.code.iter().enumerate() {
        dump_op(out, i, op, compiled, indent);
    }
}

fn dump_op(out: &mut String, i: usize, op: &Op, compiled: &Compiled, indent: &str) {
    match op {
        Op::Printf(parts) | Op::Sprintf(parts) => {
            let name = if matches!(op, Op::Printf(_)) {
                "Printf"
            } else {
                "Sprintf"
            };
            out.push_str(&format!("{indent}{i:4}  {name}\n"));
            for (p, part) in parts.iter().enumerate() {
                out.push_str(&format!("{indent}      part {p}\n"));
                for (j, nested) in part.code.iter().enumerate() {
                    dump_op(out, j, nested, compiled, &format!("{indent}        "));
                }
            }
        }
        _ => {
            out.push_str(&format!("{indent}{i:4}  {}\n", format_op(op, compiled)));
        }
    }
}

fn format_op(op: &Op, compiled: &Compiled) -> String {
    let g = |i: u16| global_name(compiled, i);
    match op {
        Op::ConstNum(n) => format!("ConstNum {n}"),
        Op::ConstStr(i) => format!("ConstStr {i}"),
        Op::LoadGlobal(i) => format!("LoadGlobal {i} {}", g(*i)),
        Op::StoreGlobal(i) => format!("StoreGlobal {i} {}", g(*i)),
        Op::StoreGlobalKeep(i) => format!("StoreGlobalKeep {i} {}", g(*i)),
        Op::LoadLocal(i) => format!("LoadLocal {i}"),
        Op::StoreLocal(i) => format!("StoreLocal {i}"),
        Op::StoreLocalKeep(i) => format!("StoreLocalKeep {i}"),
        Op::Field => "Field".into(),
        Op::FieldN(n) => format!("FieldN {n}"),
        Op::Field0 => "Field0".into(),
        Op::CheckField => "CheckField".into(),
        Op::LoadFieldUnder => "LoadFieldUnder".into(),
        Op::StoreField => "StoreField".into(),
        Op::StoreFieldKeep => "StoreFieldKeep".into(),
        Op::ToKey => "ToKey".into(),
        Op::ToStr => "ToStr".into(),
        Op::ResolveGlobalArray(i) => format!("ResolveGlobalArray {i} {}", g(*i)),
        Op::ResolveLocalArray(i) => format!("ResolveLocalArray {i}"),
        Op::CallBegin => "CallBegin".into(),
        Op::BindGlobal(i) => format!("BindGlobal {i} {}", g(*i)),
        Op::BindLocal(i) => format!("BindLocal {i}"),
        Op::BindValue => "BindValue".into(),
        Op::Call(i) => format!("Call {i} {}", function_name(compiled, *i)),
        Op::Return => "Return".into(),
        Op::ReturnNone => "ReturnNone".into(),
        Op::Concat => "Concat".into(),
        Op::InGlobal(i) => format!("InGlobal {i} {}", g(*i)),
        Op::InLocal(i) => format!("InLocal {i}"),
        Op::LoadElemGlobal(i) => format!("LoadElemGlobal {i} {}", g(*i)),
        Op::LoadElemLocal(i) => format!("LoadElemLocal {i}"),
        Op::StoreElemGlobal(i) => format!("StoreElemGlobal {i} {}", g(*i)),
        Op::StoreElemGlobalKeep(i) => format!("StoreElemGlobalKeep {i} {}", g(*i)),
        Op::StoreElemLocal(i) => format!("StoreElemLocal {i}"),
        Op::StoreElemLocalKeep(i) => format!("StoreElemLocalKeep {i}"),
        Op::LoadElemUnderGlobal(i) => format!("LoadElemUnderGlobal {i} {}", g(*i)),
        Op::LoadElemUnderLocal(i) => format!("LoadElemUnderLocal {i}"),
        Op::Dup => "Dup".into(),
        Op::Swap => "Swap".into(),
        Op::DeleteGlobal(i) => format!("DeleteGlobal {i} {}", g(*i)),
        Op::DeleteLocal(i) => format!("DeleteLocal {i}"),
        Op::DeleteElemGlobal(i) => format!("DeleteElemGlobal {i} {}", g(*i)),
        Op::DeleteElemLocal(i) => format!("DeleteElemLocal {i}"),
        Op::IncElemGlobal {
            array,
            incr,
            prefix,
        } => format!(
            "IncElemGlobal {} {} {}",
            g(*array),
            inc_name(*incr),
            prefix_name(*prefix)
        ),
        Op::IncElemFieldGlobal {
            array,
            field,
            incr,
            prefix,
        } => format!(
            "IncElemFieldGlobal {} ${field} {} {}",
            g(*array),
            inc_name(*incr),
            prefix_name(*prefix)
        ),
        Op::IncElemFieldLocal {
            array,
            field,
            incr,
            prefix,
        } => format!(
            "IncElemFieldLocal {array} ${field} {} {}",
            inc_name(*incr),
            prefix_name(*prefix)
        ),
        Op::IncElemLocal {
            array,
            incr,
            prefix,
        } => format!(
            "IncElemLocal {array} {} {}",
            inc_name(*incr),
            prefix_name(*prefix)
        ),
        Op::Arith(op) => format!("Arith {}", op.as_str()),
        Op::Compare(op) => format!("Compare {}", op.as_str()),
        Op::Not => "Not".into(),
        Op::Neg => "Neg".into(),
        Op::ToNum => "ToNum".into(),
        Op::Jump(to) => format!("Jump {to}"),
        Op::JumpIfFalse(to) => format!("JumpIfFalse {to}"),
        Op::JumpIfTrue(to) => format!("JumpIfTrue {to}"),
        Op::Pop => "Pop".into(),
        Op::Length => "Length".into(),
        Op::LengthGlobal(i) => format!("LengthGlobal {i} {}", g(*i)),
        Op::LengthLocal(i) => format!("LengthLocal {i}"),
        Op::LengthRecord => "LengthRecord".into(),
        Op::GlobalCmpConst { slot, op, n } => {
            format!("GlobalCmpConst {} {} {n}", g(*slot), op.as_str())
        }
        Op::LocalCmpConst { slot, op, n } => {
            format!("LocalCmpConst {slot} {} {n}", op.as_str())
        }
        Op::AddGlobals { dst, src } => format!("AddGlobals {} {}", g(*dst), g(*src)),
        Op::IncGlobal(i) => format!("IncGlobal {i} {}", g(*i)),
        Op::IncLocal(i) => format!("IncLocal {i}"),
        Op::AddGlobalField { dst, field } => format!("AddGlobalField {} ${field}", g(*dst)),
        Op::SplitRecord {
            array,
            regex,
            local,
        } => format!(
            "SplitRecord {} regex {regex} {}",
            array_name(compiled, *array, *local),
            local_name(*local)
        ),
        Op::Split {
            array,
            regex,
            local,
        } => format!(
            "Split {} regex {regex} {}",
            array_name(compiled, *array, *local),
            local_name(*local)
        ),
        Op::Tolower => "Tolower".into(),
        Op::Toupper => "Toupper".into(),
        Op::SubRecord { regex } => format!("SubRecord regex {regex}"),
        Op::SubGlobal { regex, var } => format!("SubGlobal regex {regex} {}", g(*var)),
        Op::SubLocal { regex, var } => format!("SubLocal regex {regex} {var}"),
        Op::SubElemGlobal { regex, array } => {
            format!("SubElemGlobal regex {regex} {}", g(*array))
        }
        Op::SubElemLocal { regex, array } => format!("SubElemLocal regex {regex} {array}"),
        Op::SubField { regex } => format!("SubField regex {regex}"),
        Op::PrintBegin => "PrintBegin".into(),
        Op::PrintArg { first } => format!("PrintArg first={first}"),
        Op::PrintEnd => "PrintEnd".into(),
        Op::PrintRecord => "PrintRecord".into(),
        Op::Printf(_) => "Printf".into(),
        Op::ForIn {
            var,
            var_local,
            array,
            array_local,
            end,
        } => format!(
            "ForIn {} {} end {end}",
            array_name(compiled, *var, *var_local),
            array_name(compiled, *array, *array_local)
        ),
        Op::ForInNext {
            var,
            var_local,
            end,
        } => format!(
            "ForInNext {} end {end}",
            array_name(compiled, *var, *var_local)
        ),
        Op::PopFor => "PopFor".into(),
        Op::CaptureSubsep => "CaptureSubsep".into(),
        Op::ConcatKey => "ConcatKey".into(),
        Op::ReleaseSubsep => "ReleaseSubsep".into(),
        Op::RecordMatch { regex, negate } => {
            format!("RecordMatch regex {regex} negate={negate}")
        }
        Op::MatchOp { negate } => format!("MatchOp negate={negate}"),
        Op::Substr { three } => format!("Substr three={three}"),
        Op::Index => "Index".into(),
        Op::SplitFs {
            array,
            local,
            has_sep,
        } => format!(
            "SplitFs {} {} has_sep={has_sep}",
            array_name(compiled, *array, *local),
            local_name(*local)
        ),
        Op::MatchBuiltin => "MatchBuiltin".into(),
        Op::Sprintf(_) => "Sprintf".into(),
        Op::Math1(which) => format!("Math1 {}", math_name(*which)),
        Op::Atan2 => "Atan2".into(),
        Op::Rand => "Rand".into(),
        Op::Srand { has_seed } => format!("Srand has_seed={has_seed}"),
        Op::System => "System".into(),
        Op::Close => "Close".into(),
        Op::Fflush { has_name } => format!("Fflush has_name={has_name}"),
        Op::SubDyn { global } => format!("SubDyn global={global}"),
        Op::SubDynField { global } => format!("SubDynField global={global}"),
        Op::SubDynElem { global } => format!("SubDynElem global={global}"),
        Op::GsubRecord { regex } => format!("GsubRecord regex {regex}"),
        Op::SubStoreGlobal(i) => format!("SubStoreGlobal {i} {}", g(*i)),
        Op::SubStoreLocal(i) => format!("SubStoreLocal {i}"),
        Op::SubStoreField => "SubStoreField".into(),
        Op::SubStoreField0 => "SubStoreField0".into(),
        Op::LoadFieldKeep => "LoadFieldKeep".into(),
        Op::LoadElemKeepGlobal(i) => format!("LoadElemKeepGlobal {i} {}", g(*i)),
        Op::LoadElemKeepLocal(i) => format!("LoadElemKeepLocal {i}"),
        Op::SubStoreElemGlobal(i) => format!("SubStoreElemGlobal {i} {}", g(*i)),
        Op::SubStoreElemLocal(i) => format!("SubStoreElemLocal {i}"),
        Op::PrintFlush => "PrintFlush".into(),
        Op::PrintBare => "PrintBare".into(),
        Op::Getline { kind, target } => {
            format!(
                "Getline {} {}",
                getline_kind(*kind),
                getline_target(compiled, target)
            )
        }
        Op::PrintWrite { kind } => format!("PrintWrite {}", redirect_kind(*kind)),
        Op::Next => "Next".into(),
        Op::NextFile => "NextFile".into(),
        Op::Exit { has_status } => format!("Exit has_status={has_status}"),
        Op::CallUndefined(i) => format!("CallUndefined {i}"),
        Op::CaptureRs => "CaptureRs".into(),
        Op::PrepRegex => "PrepRegex".into(),
        Op::SplitCheck { array, local } => format!(
            "SplitCheck {} {}",
            array_name(compiled, *array, *local),
            local_name(*local)
        ),
    }
}

fn global_name(compiled: &Compiled, i: u16) -> &str {
    compiled
        .globals
        .get(i as usize)
        .map(|g| g.name.as_str())
        .unwrap_or("?")
}

fn function_name(compiled: &Compiled, i: u16) -> &str {
    compiled
        .functions
        .get(i as usize)
        .map(|f| f.name.as_str())
        .unwrap_or("?")
}

fn array_name(compiled: &Compiled, i: u16, local: bool) -> String {
    if local {
        format!("local {i}")
    } else {
        format!("{} {}", i, global_name(compiled, i))
    }
}

fn local_name(local: bool) -> &'static str {
    if local { "local" } else { "global" }
}

fn inc_name(incr: bool) -> &'static str {
    if incr { "++" } else { "--" }
}

fn prefix_name(prefix: bool) -> &'static str {
    if prefix { "prefix" } else { "postfix" }
}

fn math_name(which: u8) -> &'static str {
    match which {
        0 => "sin",
        1 => "cos",
        2 => "exp",
        3 => "log",
        4 => "sqrt",
        _ => "int",
    }
}

fn getline_kind(kind: u8) -> &'static str {
    match kind {
        1 => "file",
        2 => "command",
        _ => "simple",
    }
}

fn redirect_kind(kind: u8) -> &'static str {
    match kind {
        1 => ">>",
        2 => "|",
        _ => ">",
    }
}

fn getline_target(compiled: &Compiled, target: &GetlineTarget) -> String {
    match target {
        GetlineTarget::None => "none".into(),
        GetlineTarget::Global(i) => format!("global {}", global_name(compiled, *i)),
        GetlineTarget::Local(i) => format!("local {i}"),
        GetlineTarget::Field => "field".into(),
        GetlineTarget::ElemGlobal(i) => format!("elem {}", global_name(compiled, *i)),
        GetlineTarget::ElemLocal(i) => format!("elem local {i}"),
    }
}

fn quote_bytes(text: &[u8]) -> String {
    let mut out = String::from("\"");
    for &b in text {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            b'\n' => out.push_str("\\n"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(b as char),
            _ => out.push_str(&format!("\\x{b:02x}")),
        }
    }
    out.push('"');
    out
}
