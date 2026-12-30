//! Shortest-match selection for a pattern that contains `*?`, `+?`, `??`,
//! or `{m,n}?`.
//!
//! The selection follows the structured automaton in gawk 5.4.1's
//! `support/minrx.c` (Mike Haertel, BSD-2-Clause). Each iteration of a
//! shortest repetition is wrapped in `MinL`/`MinR`, a `MinB` marks the
//! repetition, and one counter is kept per nesting level. Competing paths
//! that reach the same node are merged by MinRX's ordering: newer
//! generation, then earlier start, then the POSIX stack, then the
//! minimized counters. A later match at the same start is kept only when
//! it does not lengthen the minimized repetitions, measured by the
//! counter MinRX stores in slot 0.
//!
//! The scan is the unanchored one. A match that starts later can be found
//! before the leftmost match has finished, and the minimized count of that
//! earlier find stays in force. That is why some ends differ from a search
//! that looks only at the leftmost start.
//!
//! Ordinary patterns keep the lazy DFA. This module runs only when the
//! pattern contains a shortest repetition. One path is kept per automaton
//! node, so the work stays proportional to the text length times the
//! pattern size.
//!
//! Portions adapted from MinRX:
//! Copyright (C) 2023, 2024, 2025, 2026 Michael J. Haertel.
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the BSD-2-Clause conditions
//! in `MINRX-LICENSE` are met.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::rc::Rc;

use super::parse::{ByteSet, Node};

const NONE: u64 = u64::MAX;

#[derive(Clone, Copy, Debug)]
enum Kind {
    /// Consume one byte in `set`, then continue at the next node.
    Byte,
    /// Start of an alternative. `a0` is the length of the left branch.
    Fork,
    /// End of a non-final alternative. `a1` is the distance to `Join`.
    Goto,
    /// End of an alternative; continue at the next node.
    Join,
    /// Start of a repeat. `a0` is the body length; `a1` is 1 if the repeat
    /// may be skipped. Pushes the start position, the remaining count, and
    /// the position of the last iteration.
    Loop,
    /// End of a repeat body. `a1` is 1 if the repeat is unbounded.
    Next,
    /// Optional counted copy. `a0` is the body length; `a1` selects which
    /// branch is preferred.
    Skip,
    /// Marks a shortest repetition and clears its minimized bits.
    MinB,
    /// Start of one shortest iteration. Pushes the iteration's start.
    MinL,
    /// End of one shortest iteration. Adds the iteration length to the
    /// minimized counters of this level and of every outer level.
    MinR,
    /// Start of a parenthesized group. Records the group start.
    SubL,
    /// End of a parenthesized group.
    SubR,
    /// `^`: succeeds only at the start of the text.
    Bol,
    /// `$`: succeeds only at the end of the text.
    Eol,
    /// Accept.
    Exit,
}

#[derive(Clone)]
struct Inst {
    kind: Kind,
    a0: u32,
    a1: u32,
    /// Stack slots in use when this node runs. New values are pushed above it.
    nstk: u32,
    set: ByteSet,
}

/// A compiled shortest-match program.
pub struct Prog {
    insts: Vec<Inst>,
    /// Number of nesting levels. Minimized counters occupy one stack slot
    /// per level, and the valid bits occupy one word per 64 levels.
    nmin: u32,
    maxstk: u32,
    /// The pattern can match the empty string at some position. When it
    /// cannot, a search with no live node may skip bytes that no node consumes.
    nullable: bool,
    /// Bytes that some `Byte` node can consume.
    can_start: [bool; 256],
}

impl Prog {
    /// Number of automaton nodes, used for the pattern size limit.
    pub fn len(&self) -> u64 {
        self.insts.len() as u64
    }
}

#[derive(Clone)]
struct State {
    beg: usize,
    stack: Rc<Vec<u64>>,
}

/// True if the pattern text contains a shortest-repetition marker.
/// The ordinary tree drops some of those markers when it simplifies a
/// repeated anchor, so the source is checked as well as the tree.
pub fn source_has_minimal(src: &[u8]) -> bool {
    src.windows(2)
        .any(|w| matches!(w, [b'*' | b'+' | b'?', b'?'] | [b'}', b'?']))
}

/// True if `node` contains a shortest repetition.
pub fn has_minimal(node: &Node) -> bool {
    match node {
        Node::Repeat(inner, _, _, minimal) => *minimal || has_minimal(inner),
        Node::Cat(items) | Node::Alt(items) => items.iter().any(has_minimal),
        Node::Group(inner) => has_minimal(inner),
        _ => false,
    }
}

/// Instructions the shortest-match program would emit, including the final Exit.
/// Counted before [`compile`] so an oversized expansion is rejected without
/// allocating the program.
pub fn program_size(tree: &Node) -> u64 {
    node_size(tree).saturating_add(1)
}

fn node_size(node: &Node) -> u64 {
    match node {
        Node::Set(_) | Node::Bol | Node::Eol => 1,
        Node::Empty => 0,
        Node::Group(inner) => node_size(inner).saturating_add(2),
        Node::Cat(items) => items.iter().map(node_size).fold(0, u64::saturating_add),
        Node::Alt(branches) => {
            let body = branches.iter().map(node_size).fold(0, u64::saturating_add);
            // Fork, one Goto for each branch but the last, and Join.
            body.saturating_add(branches.len() as u64 + 1)
        }
        Node::Repeat(inner, lo, hi, minimal) => {
            let mut body = node_size(inner);
            if *minimal {
                body = body.saturating_add(2);
            }
            let mut size = repeat_size(body, *lo, *hi);
            if *minimal {
                size = size.saturating_add(1);
            }
            size
        }
    }
}

fn repeat_size(body: u64, lo: u32, hi: Option<u32>) -> u64 {
    match (lo, hi) {
        (0, None) | (1, None) => body.saturating_add(2),
        (0, Some(1)) => body.saturating_add(1),
        (1, Some(1)) => body,
        _ => braces_size(body, lo, hi),
    }
}

fn braces_size(body: u64, m: u32, n: Option<u32>) -> u64 {
    if n == Some(0) {
        return 0;
    }
    if m == 0 && n == Some(1) {
        return body.saturating_add(1);
    }
    if m == 0 && n.is_none() {
        return body.saturating_add(2);
    }
    if m == 1 && n == Some(1) {
        return body;
    }
    if m == 1 && n.is_none() {
        return body.saturating_add(2);
    }
    let copies = u64::from(m.max(1));
    let mut size = body.saturating_mul(copies);
    let mut k = copies;
    if let Some(limit) = n {
        let limit = u64::from(limit);
        if k < limit {
            size = size.saturating_add((limit - k).saturating_mul(body.saturating_add(1)));
            k = limit;
        }
    } else {
        size = size.saturating_add(body.saturating_add(2));
    }
    let _ = k;
    if m == 0 { size.saturating_add(1) } else { size }
}

/// Compile a grouped syntax tree into the MinRX automaton.
pub fn compile(tree: &Node) -> Prog {
    let mut c = Compiler { nmin: 0 };
    let mut seq = c.build(tree, 0);
    seq.push(Inst {
        kind: Kind::Exit,
        a0: 0,
        a1: 0,
        nstk: 0,
        set: ByteSet([0; 4]),
    });
    if c.nmin > 0 {
        for inst in &mut seq {
            inst.nstk += c.nmin;
        }
    }
    let maxstk = seq.iter().map(|i| i.nstk).max().unwrap_or(0);
    let mut can_start = [false; 256];
    for inst in &seq {
        if matches!(inst.kind, Kind::Byte) {
            for b in 0..=255u8 {
                if inst.set.contains(b) {
                    can_start[b as usize] = true;
                }
            }
        }
    }
    let nullable = reaches_exit(&seq);
    Prog {
        insts: seq,
        nmin: c.nmin,
        maxstk,
        nullable,
        can_start,
    }
}

/// True if `Exit` is reachable without consuming a byte. Anchors are
/// treated as passable, so a pattern that matches empty only at the
/// start or the end still counts as nullable and is not skipped.
fn reaches_exit(insts: &[Inst]) -> bool {
    let mut seen = vec![false; insts.len()];
    let mut stack = vec![0usize];
    while let Some(k) = stack.pop() {
        if k >= insts.len() || seen[k] {
            continue;
        }
        seen[k] = true;
        match insts[k].kind {
            Kind::Exit => return true,
            Kind::Byte => {}
            Kind::Fork => {
                stack.push(k + 1);
                let mut at = k;
                loop {
                    at = at + 1 + insts[at].a0 as usize;
                    if matches!(insts[at].kind, Kind::Join) {
                        break;
                    }
                    // The next branch starts after this Goto.
                    stack.push(at + 1);
                }
            }
            Kind::Goto => stack.push(k + 1 + insts[k].a1 as usize),
            Kind::Loop => {
                stack.push(k + 1);
                if insts[k].a1 != 0 {
                    stack.push(k + 1 + insts[k].a0 as usize);
                }
            }
            Kind::Next => {
                stack.push(k + 1);
                if insts[k].a1 != 0 {
                    stack.push(k - insts[k].a0 as usize);
                }
            }
            Kind::Skip => {
                stack.push(k + 1);
                stack.push(k + 1 + insts[k].a0 as usize);
            }
            Kind::Join
            | Kind::MinB
            | Kind::MinL
            | Kind::MinR
            | Kind::SubL
            | Kind::SubR
            | Kind::Bol
            | Kind::Eol => stack.push(k + 1),
        }
    }
    false
}

struct Compiler {
    nmin: u32,
}

impl Compiler {
    fn build(&mut self, node: &Node, nstk: u32) -> Vec<Inst> {
        match node {
            Node::Set(set) => vec![Inst {
                kind: Kind::Byte,
                a0: 0,
                a1: 0,
                nstk,
                set: *set,
            }],
            Node::Bol => vec![plain(Kind::Bol, nstk)],
            Node::Eol => vec![plain(Kind::Eol, nstk)],
            Node::Empty => Vec::new(),
            Node::Group(inner) => {
                let mut seq = vec![plain(Kind::SubL, nstk + 1)];
                seq.extend(self.build(inner, nstk + 1));
                seq.push(plain(Kind::SubR, nstk));
                seq
            }
            Node::Cat(items) => {
                let mut seq = Vec::new();
                for item in items {
                    seq.extend(self.build(item, nstk));
                }
                seq
            }
            Node::Alt(branches) => self.alt(branches, nstk),
            Node::Repeat(inner, lo, hi, minimal) => self.repeat(inner, *lo, *hi, *minimal, nstk),
        }
    }

    fn alt(&mut self, branches: &[Node], nstk: u32) -> Vec<Inst> {
        let mut built: Vec<Vec<Inst>> = branches.iter().map(|b| self.build(b, nstk + 1)).collect();
        let mut left = built.remove(0);
        for inst in &mut left {
            inst.nstk += 1;
        }
        let mut right = built.pop().unwrap_or_default();
        let last = right.len() as u32;
        right.insert(0, ctrl(Kind::Goto, last, last + 1, nstk + 1));
        while let Some(mut mid) = built.pop() {
            let mid_len = mid.len() as u32;
            let combined = mid_len + right.len() as u32;
            mid.insert(0, ctrl(Kind::Goto, mid_len, combined + 1, nstk + 1));
            mid.extend(right);
            right = mid;
        }
        let mut seq = vec![ctrl(Kind::Fork, left.len() as u32, 0, nstk + 1)];
        seq.extend(left);
        seq.extend(right);
        seq.push(plain(Kind::Join, nstk + 1));
        seq
    }

    fn repeat(
        &mut self,
        inner: &Node,
        lo: u32,
        hi: Option<u32>,
        minimal: bool,
        nstk: u32,
    ) -> Vec<Inst> {
        // `{0}` emits nothing. Build the body only after that check:
        // `((a{32767}){32767}){0}` would otherwise allocate about a
        // billion instructions that the repeat then discards.
        if hi == Some(0) {
            return if minimal {
                vec![plain(Kind::MinB, nstk)]
            } else {
                Vec::new()
            };
        }
        let mut body = self.build(inner, nstk);
        if body
            .iter()
            .any(|i| matches!(i.kind, Kind::MinB | Kind::MinL | Kind::MinR))
        {
            self.raise(&mut body);
        }
        if minimal {
            body = self.minimize(body, nstk);
        }
        let mut seq = match (lo, hi) {
            (0, None) => mkrep(body, true, true, nstk),
            (1, None) => mkrep(body, false, true, nstk),
            (0, Some(1)) => mkrep(body, true, false, nstk),
            (1, Some(1)) => body,
            _ => mkrep_braces(body, lo, hi, nstk),
        };
        if minimal {
            seq.insert(0, plain(Kind::MinB, nstk));
        }
        seq
    }

    fn minimize(&mut self, mut body: Vec<Inst>, nstk: u32) -> Vec<Inst> {
        for inst in &mut body {
            inst.nstk += 1;
        }
        let mut seq = vec![plain(Kind::MinL, nstk + 1)];
        seq.append(&mut body);
        seq.push(plain(Kind::MinR, nstk));
        self.nmin = self.nmin.max(1);
        seq
    }

    fn raise(&mut self, body: &mut [Inst]) {
        // MinRX writes `maxlevel = MAX(maxlevel, ++level)`. The MAX macro
        // evaluates the incremented level twice when it is the larger
        // argument, so the first raised node is incremented twice.
        let mut level = 0u32;
        for inst in body.iter_mut() {
            if matches!(inst.kind, Kind::MinB | Kind::MinL | Kind::MinR) {
                inst.a0 += 1;
                if level < inst.a0 {
                    inst.a0 += 1;
                    level = inst.a0;
                }
            }
        }
        self.nmin = self.nmin.max(level + 1);
    }
}

fn plain(kind: Kind, nstk: u32) -> Inst {
    ctrl(kind, 0, 0, nstk)
}

fn ctrl(kind: Kind, a0: u32, a1: u32, nstk: u32) -> Inst {
    Inst {
        kind,
        a0,
        a1,
        nstk,
        set: ByteSet([0; 4]),
    }
}

fn clone_seq(seq: &[Inst]) -> Vec<Inst> {
    seq.to_vec()
}

fn mkrep(mut body: Vec<Inst>, optional: bool, infinite: bool, nstk: u32) -> Vec<Inst> {
    if optional && !infinite {
        for inst in &mut body {
            inst.nstk += 2;
        }
        let mut seq = vec![ctrl(Kind::Skip, body.len() as u32, 0, nstk + 2)];
        seq.append(&mut body);
        return seq;
    }
    for inst in &mut body {
        inst.nstk += 3;
    }
    let len = body.len() as u32;
    let mut seq = vec![ctrl(Kind::Loop, len, u32::from(optional), nstk + 3)];
    seq.append(&mut body);
    seq.push(ctrl(Kind::Next, len, u32::from(infinite), nstk));
    seq
}

fn mkrep_braces(body: Vec<Inst>, m: u32, n: Option<u32>, nstk: u32) -> Vec<Inst> {
    if n == Some(0) {
        return Vec::new();
    }
    if m == 0 && n == Some(1) {
        return mkrep(body, true, false, nstk);
    }
    if m == 0 && n.is_none() {
        return mkrep(body, true, true, nstk);
    }
    if m == 1 && n == Some(1) {
        return body;
    }
    if m == 1 && n.is_none() {
        return mkrep(body, false, true, nstk);
    }
    let mut copies = clone_seq(&body);
    let mut k = 1u32;
    while k < m {
        copies.extend(clone_seq(&body));
        k += 1;
    }
    if let Some(limit) = n {
        if k < limit {
            let mut raised = clone_seq(&body);
            for inst in &mut raised {
                inst.nstk += 2;
            }
            let mut rest = vec![ctrl(Kind::Skip, body.len() as u32, 1, nstk + 2)];
            rest.extend(raised);
            while k < limit {
                copies.extend(clone_seq(&rest));
                k += 1;
            }
        }
    } else {
        let mut raised = clone_seq(&body);
        for inst in &mut raised {
            inst.nstk += 3;
        }
        let len = body.len() as u32;
        copies.push(ctrl(Kind::Loop, len, 1, nstk + 3));
        copies.extend(raised);
        copies.push(ctrl(Kind::Next, len, 1, nstk));
    }
    if m == 0 {
        mkrep(copies, true, false, nstk)
    } else {
        copies
    }
}

/// Leftmost shortest-rule match at or after `pos`, as byte offsets.
/// `char_pos` is the character index of `pos` (the same as `pos` in the
/// C locale). The caller keeps that index so a later search does not
/// rescan the text from the start.
pub fn search(
    prog: &Prog,
    text: &[u8],
    pos: usize,
    char_pos: usize,
    utf8: bool,
    escaped: bool,
) -> Option<(usize, usize)> {
    scan(prog, text, pos, char_pos, utf8, escaped, false).map(|(beg, end, _)| (beg, end))
}

/// True if the pattern matches at or after `pos`. Stops at the first
/// accept: existence does not depend on the chosen end.
pub fn found(
    prog: &Prog,
    text: &[u8],
    pos: usize,
    char_pos: usize,
    utf8: bool,
    escaped: bool,
) -> bool {
    scan(prog, text, pos, char_pos, utf8, escaped, true).is_some()
}

fn scan(
    prog: &Prog,
    text: &[u8],
    pos: usize,
    mut char_pos: usize,
    utf8: bool,
    escaped: bool,
    stop_early: bool,
) -> Option<(usize, usize, u64)> {
    let mut exec = Exec::new(prog);
    let mut at = pos;
    // A match starts on a character. An invalid byte is a character of
    // its own, so only a byte inside a valid sequence is skipped.
    if utf8 {
        at = next_boundary(text, at, escaped);
    }
    if at <= text.len() {
        exec.inject(at);
        exec.closure(at, char_pos, text.len());
    }
    if stop_early && exec.best.is_some() {
        return exec.best;
    }
    while at < text.len() {
        let next = at + 1;
        if !utf8 || next == text.len() || char_boundary(text, next, escaped) {
            char_pos += 1;
        }
        exec.advance(text, at, next);
        at = next;
        if exec.best.is_none() {
            // Starts are injected only at character boundaries. When no
            // node is live and the pattern cannot match empty, skip to
            // the next byte some node can consume.
            if exec.idle() && !prog.nullable {
                while at < text.len() {
                    if utf8 && !char_boundary(text, at, escaped) {
                        at += 1;
                        continue;
                    }
                    if prog.can_start[text[at] as usize] {
                        break;
                    }
                    let step = if utf8 {
                        char_width(text, at, escaped).max(1)
                    } else {
                        1
                    };
                    at = (at + step).min(text.len());
                    char_pos += 1;
                }
            }
            if at <= text.len() && (!utf8 || char_boundary(text, at, escaped)) {
                exec.inject(at);
            }
        }
        exec.closure(at, char_pos, text.len());
        if exec.best.is_some() && (stop_early || exec.idle()) {
            break;
        }
    }
    exec.best
}

/// True at a character boundary. In UTF-8 mode an invalid byte is its
/// own character, which is the same rule `charset::round_up` uses.
/// Transcoded text also stores each invalid byte as `ED B2/B3 xx`, and
/// that three-byte form is still one character.
fn char_boundary(text: &[u8], at: usize, escaped: bool) -> bool {
    if at >= text.len() {
        return true;
    }
    if escaped && inside_escape(text, at) {
        return false;
    }
    crate::charset::round_up(text, at) == at
}

fn next_boundary(text: &[u8], at: usize, escaped: bool) -> usize {
    let mut i = at.min(text.len());
    while i < text.len() && !char_boundary(text, i, escaped) {
        i += 1;
    }
    i
}

fn char_width(text: &[u8], at: usize, escaped: bool) -> usize {
    if escaped && escape_at(text, at) {
        3
    } else {
        crate::charset::char_len(text, at)
    }
}

/// `ED B2/B3 xx`: the transcoding of one invalid byte.
fn escape_at(text: &[u8], at: usize) -> bool {
    text.get(at) == Some(&0xED)
        && matches!(text.get(at + 1), Some(0xB2 | 0xB3))
        && text.get(at + 2).is_some_and(|b| b & 0xC0 == 0x80)
}

fn inside_escape(text: &[u8], at: usize) -> bool {
    (at >= 1 && escape_at(text, at - 1)) || (at >= 2 && escape_at(text, at - 2))
}

struct Exec<'a> {
    prog: &'a Prog,
    /// Nodes waiting to consume the next byte.
    chars: Vec<Option<State>>,
    /// Nodes reached by an epsilon step at the current position.
    eps: Vec<Option<State>>,
    /// Spare buffer swapped with `chars` on each step.
    next: Vec<Option<State>>,
    /// Indices of the live nodes in `chars`.
    live: Vec<usize>,
    pending: BinaryHeap<Reverse<usize>>,
    queued: Vec<bool>,
    best: Option<(usize, usize, u64)>,
    bestmin: u64,
    /// Unmodified stack shared by every new start until a step writes it.
    blank: Rc<Vec<u64>>,
    /// First stack slot of the minimized-valid bits.
    minvoff: usize,
    /// First stack slot of the nesting-depth counters, one per level.
    nestoff: usize,
}

impl<'a> Exec<'a> {
    fn new(prog: &'a Prog) -> Self {
        let n = prog.insts.len();
        let minvoff = prog.maxstk as usize + 2;
        // One valid-bit word per 64 nesting levels. A single word is not
        // enough once a pattern nests more than 64 shortest repetitions.
        let minvcnt = if prog.nmin == 0 {
            0
        } else {
            (prog.nmin as usize).div_ceil(64)
        };
        let nestoff = minvoff + minvcnt;
        let slen = nestoff + prog.nmin as usize + 2;
        let mut blank = vec![NONE; slen];
        for i in 0..prog.nmin as usize {
            blank[nestoff + i] = 0;
        }
        Self {
            prog,
            chars: vec![None; n],
            eps: vec![None; n],
            next: vec![None; n],
            live: Vec::new(),
            pending: BinaryHeap::new(),
            queued: vec![false; n],
            best: None,
            bestmin: 0,
            blank: Rc::new(blank),
            minvoff,
            nestoff,
        }
    }

    fn inject(&mut self, byte_pos: usize) {
        let state = State {
            beg: byte_pos,
            stack: Rc::clone(&self.blank),
        };
        self.add(0, state, self.prog.insts[0].nstk, None);
    }

    fn idle(&self) -> bool {
        self.live.is_empty() && self.pending.is_empty()
    }

    fn advance(&mut self, text: &[u8], from: usize, to: usize) {
        self.next.fill(None);
        self.eps.fill(None);
        self.pending.clear();
        self.queued.fill(false);
        let piece = &text[from..to];
        let live = std::mem::take(&mut self.live);
        for k in live {
            let Some(state) = self.chars[k].clone() else {
                continue;
            };
            let inst = &self.prog.insts[k];
            if matches!(inst.kind, Kind::Byte) && consumes(inst.set, piece) {
                let dest = k + 1;
                let nstk = inst.nstk;
                if matches!(self.prog.insts[dest].kind, Kind::Byte) {
                    self.place_next(dest, state, nstk);
                } else {
                    self.place_eps(dest, state, nstk);
                }
            }
        }
        std::mem::swap(&mut self.chars, &mut self.next);
    }

    fn closure(&mut self, byte_pos: usize, char_pos: usize, text_len: usize) {
        // Node 0 may be an epsilon node. Seed it if inject placed it there.
        if !matches!(self.prog.insts[0].kind, Kind::Byte)
            && let Some(state) = self.chars[0].take()
        {
            self.eps[0] = Some(state);
            self.pending.push(Reverse(0));
            self.queued[0] = true;
        }
        while let Some(k) = self.take_pending() {
            let Some(state) = self.eps[k].clone() else {
                continue;
            };
            if let Some((beg, _, _)) = self.best
                && state.beg > beg
            {
                continue;
            }
            let inst = self.prog.insts[k].clone();
            let nstk = inst.nstk;
            match inst.kind {
                Kind::Exit => self.accept(&state, byte_pos),
                Kind::Fork => {
                    let mut priority = NONE;
                    let mut at = k;
                    loop {
                        self.add(at + 1, state.clone(), nstk, Some(vec![priority]));
                        at = at + 1 + self.prog.insts[at].a0 as usize;
                        priority = priority.wrapping_sub(1);
                        if matches!(self.prog.insts[at].kind, Kind::Join) {
                            break;
                        }
                    }
                }
                Kind::Goto => {
                    let dest = k + 1 + inst.a1 as usize;
                    self.add(dest, state, nstk, None);
                }
                Kind::Join | Kind::SubR => self.add(k + 1, state, nstk, None),
                Kind::Loop => {
                    self.add(
                        k + 1,
                        state.clone(),
                        nstk,
                        Some(vec![char_pos as u64, NONE, char_pos as u64]),
                    );
                    if inst.a1 != 0 {
                        self.add(
                            k + 1 + inst.a0 as usize,
                            state,
                            nstk,
                            Some(vec![char_pos as u64, 0, char_pos as u64]),
                        );
                    }
                }
                Kind::MinB => {
                    let mut stack = (*state.stack).clone();
                    clear_min_bits(&mut stack, self.minvoff, inst.a0);
                    self.add(
                        k + 1,
                        State {
                            beg: state.beg,
                            stack: Rc::new(stack),
                        },
                        nstk,
                        None,
                    );
                }
                Kind::MinL => self.add(k + 1, state, nstk, Some(vec![char_pos as u64])),
                Kind::MinR => {
                    let mut stack = (*state.stack).clone();
                    let level = inst.a0 as usize;
                    let mut mininc = (char_pos as u64).wrapping_sub(stack[nstk as usize]);
                    let mut oldlen = NONE.wrapping_sub(stack[level]);
                    mininc = mininc.wrapping_sub(stack[self.nestoff + level]);
                    stack[self.nestoff + level] = 0;
                    stack[level] = NONE.wrapping_sub(oldlen.wrapping_add(mininc));
                    let mut i = level;
                    while i > 0 {
                        i -= 1;
                        oldlen = NONE.wrapping_sub(stack[i]);
                        stack[i] = NONE.wrapping_sub(oldlen.wrapping_add(mininc));
                        stack[self.nestoff + i] = stack[self.nestoff + i].wrapping_add(mininc);
                    }
                    self.add(
                        k + 1,
                        State {
                            beg: state.beg,
                            stack: Rc::new(stack),
                        },
                        nstk,
                        None,
                    );
                }
                Kind::Next => {
                    self.add(k + 1, state.clone(), nstk, None);
                    if inst.a1 != 0 && (char_pos as u64) > state.stack[nstk as usize + 2] {
                        let saved = state.stack[nstk as usize];
                        let count = state.stack[nstk as usize + 1].wrapping_sub(1);
                        self.add(
                            k - inst.a0 as usize,
                            state,
                            nstk + 3,
                            Some(vec![saved, count, char_pos as u64]),
                        );
                    }
                }
                Kind::Skip => {
                    self.add(
                        k + 1,
                        state.clone(),
                        nstk,
                        Some(vec![char_pos as u64, 1 ^ u64::from(inst.a1)]),
                    );
                    self.add(
                        k + 1 + inst.a0 as usize,
                        state,
                        nstk,
                        Some(vec![char_pos as u64, u64::from(inst.a1)]),
                    );
                }
                Kind::SubL => {
                    let mut stack = (*state.stack).clone();
                    if nstk > 0 {
                        stack[nstk as usize - 1] = char_pos as u64;
                    }
                    self.add(
                        k + 1,
                        State {
                            beg: state.beg,
                            stack: Rc::new(stack),
                        },
                        nstk,
                        None,
                    );
                }
                Kind::Bol => {
                    if byte_pos == 0 {
                        self.add(k + 1, state, nstk, None);
                    }
                }
                Kind::Eol => {
                    if byte_pos == text_len {
                        self.add(k + 1, state, nstk, None);
                    }
                }
                Kind::Byte => {}
            }
        }
    }

    fn accept(&mut self, state: &State, byte_pos: usize) {
        let mincount = if self.prog.nmin > 0 {
            state.stack[0]
        } else {
            NONE
        };
        let minvalid = self.prog.nmin > 0 && state.stack[self.minvoff] < (1u64 << 63);
        let take = match self.best {
            None => true,
            Some((beg, end, _)) => {
                state.beg < beg
                    || (state.beg == beg
                        && byte_pos > end
                        && (!minvalid || mincount >= self.bestmin))
            }
        };
        if take {
            self.best = Some((state.beg, byte_pos, mincount));
            if minvalid {
                self.bestmin = self.bestmin.max(mincount);
            }
        }
    }

    fn take_pending(&mut self) -> Option<usize> {
        let Reverse(k) = self.pending.pop()?;
        self.queued[k] = false;
        Some(k)
    }

    fn add(&mut self, k: usize, state: State, nstk: u32, pending: Option<Vec<u64>>) {
        let mut stack = state.stack;
        if let Some(vals) = pending {
            let base = nstk as usize - vals.len();
            let slot = Rc::make_mut(&mut stack);
            for (j, v) in vals.into_iter().enumerate() {
                slot[base + j] = v;
            }
        }
        let state = State {
            beg: state.beg,
            stack,
        };
        if matches!(self.prog.insts[k].kind, Kind::Byte) {
            self.place_chars(k, state, nstk);
        } else {
            self.place_eps(k, state, nstk);
        }
    }

    fn place_chars(&mut self, k: usize, state: State, nstk: u32) {
        if better(&state, self.chars[k].as_ref(), nstk, self) {
            if self.chars[k].is_none() {
                self.live.push(k);
            }
            self.chars[k] = Some(state);
        }
    }

    fn place_next(&mut self, k: usize, state: State, nstk: u32) {
        if better(&state, self.next[k].as_ref(), nstk, self) {
            if self.next[k].is_none() {
                self.live.push(k);
            }
            self.next[k] = Some(state);
        }
    }

    fn place_eps(&mut self, k: usize, state: State, nstk: u32) {
        if better(&state, self.eps[k].as_ref(), nstk, self) {
            self.eps[k] = Some(state);
            if !self.queued[k] {
                self.queued[k] = true;
                self.pending.push(Reverse(k));
            }
        }
    }
}

fn better(new: &State, old: Option<&State>, nstk: u32, exec: &Exec) -> bool {
    match old {
        None => true,
        Some(old) => stack_better(new, old, nstk, exec.minvoff, exec.prog.nmin),
    }
}

fn stack_better(new: &State, old: &State, nstk: u32, minvoff: usize, nmin: u32) -> bool {
    if new.beg != old.beg {
        return new.beg < old.beg;
    }
    let n = nstk as usize;
    for i in 0..n {
        if new.stack[i] != old.stack[i] {
            return new.stack[i] > old.stack[i];
        }
    }
    if nmin == 0 {
        return false;
    }
    let words = (nmin as usize).div_ceil(64);
    for w in 0..words {
        if new.stack[minvoff + w] != old.stack[minvoff + w] {
            return new.stack[minvoff + w] > old.stack[minvoff + w];
        }
    }
    false
}

fn clear_min_bits(stack: &mut [u64], minvoff: usize, level: u32) {
    let mut w = (level / 64) as usize;
    let mut bit = 1u64 << (63 - (level % 64));
    bit |= bit.wrapping_neg();
    loop {
        stack[minvoff + w] &= !bit;
        bit = NONE;
        if w == 0 {
            break;
        }
        w -= 1;
    }
}

fn consumes(set: ByteSet, piece: &[u8]) -> bool {
    piece.len() == 1 && set.contains(piece[0])
}
