//! Match end for a pattern that contains a shortest repetition.
//!
//! Ordinary patterns keep the lazy DFA and the longest-match step.
//! This module runs only when the pattern contains `*?`, `+?`, `??`,
//! or `{m,n}?`. It walks the automaton from an already chosen start
//! and returns the end that gawk 5.4.1's matcher chooses.
//!
//! The rule, which POSIX.1-2024 states only in part:
//!
//! * The start is still the leftmost place a match can begin.
//! * A shortest repetition prefers fewer characters, but a later part
//!   of the pattern may still force it to take more (`a+?b` on `aaab`).
//! * Alternatives are not "first branch wins". The leftmost branch
//!   decides whether the match used a shortest repetition. A longer
//!   match is then accepted when it does not lengthen those repetitions.
//!   That is why `a|ab*?` matches `ab` on `abc`, while `ab*?|a` matches `a`.
//!
//! The walk keeps one path per automaton position, so time and memory
//! stay proportional to the text length times the pattern size. There
//! is no backtracking blow-up.

use std::collections::HashMap;
use std::rc::Rc;

use super::parse::{ByteSet, Node};

/// One step of the automaton used only by this matcher.
enum Inst {
    /// Consume one byte from the set, then go to `next`.
    Byte(ByteSet, usize),
    /// Try `left` and `right`. `alt` is true for `|`, whose left branch
    /// has priority when the first match is chosen.
    Split(usize, usize, bool),
    /// Start of shortest repetition `id`.
    Enter(usize, usize),
    /// End of shortest repetition `id`.
    Exit(usize, usize),
    Bol(usize),
    Eol(usize),
    Match,
}

pub struct Prog {
    insts: Vec<Inst>,
    start: usize,
    nmin: usize,
}

/// One path through the automaton at the current text position.
#[derive(Clone)]
struct Thread {
    /// Shared so a pattern with many shortest repetitions does not copy a
    /// dense counter vector into every thread.
    counts: Rc<Vec<u32>>,
    /// For each open shortest repetition: its id and the position where it started.
    enters: Vec<(usize, usize)>,
    /// True once this path has finished at least one shortest repetition.
    minvalid: bool,
    /// Lower means a more left-hand alternative.
    pri: u32,
}

/// True when `node` contains a shortest repetition.
pub fn has_minimal(node: &Node) -> bool {
    match node {
        Node::Repeat(inner, _, _, minimal) => *minimal || has_minimal(inner),
        Node::Cat(items) | Node::Alt(items) => items.iter().any(has_minimal),
        _ => false,
    }
}

/// Compile a pattern once. The matcher reuses this program for every search.
pub fn compile(node: &Node) -> Prog {
    let mut b = Builder {
        insts: Vec::new(),
        nmin: 0,
    };
    let m = b.emit(Inst::Match);
    let start = b.build(node, m);
    Prog {
        insts: b.insts,
        start,
        nmin: b.nmin,
    }
}

struct Builder {
    insts: Vec<Inst>,
    nmin: usize,
}

impl Builder {
    fn emit(&mut self, inst: Inst) -> usize {
        self.insts.push(inst);
        self.insts.len() - 1
    }

    fn build(&mut self, node: &Node, next: usize) -> usize {
        match node {
            Node::Set(set) => self.emit(Inst::Byte(*set, next)),
            Node::Empty => next,
            Node::Bol => self.emit(Inst::Bol(next)),
            Node::Eol => self.emit(Inst::Eol(next)),
            Node::Cat(items) => {
                let mut cur = next;
                for item in items.iter().rev() {
                    cur = self.build(item, cur);
                }
                cur
            }
            Node::Alt(branches) => {
                let mut cur = next;
                for (i, branch) in branches.iter().enumerate().rev() {
                    let start = self.build(branch, next);
                    if i + 1 == branches.len() {
                        cur = start;
                    } else {
                        cur = self.emit(Inst::Split(start, cur, true));
                    }
                }
                cur
            }
            Node::Repeat(inner, lo, hi, minimal) => {
                let id = if *minimal {
                    let id = self.nmin;
                    self.nmin += 1;
                    Some(id)
                } else {
                    None
                };
                let after = match id {
                    Some(id) => self.emit(Inst::Exit(id, next)),
                    None => next,
                };
                let mut cur = match hi {
                    None => {
                        let split = self.emit(Inst::Split(0, 0, false));
                        let body = self.build(inner, split);
                        self.insts[split] = Inst::Split(body, after, false);
                        split
                    }
                    Some(h) => {
                        let mut cur = after;
                        for _ in 0..(h - lo) {
                            let body = self.build(inner, cur);
                            cur = self.emit(Inst::Split(body, after, false));
                        }
                        cur
                    }
                };
                for _ in 0..*lo {
                    cur = self.build(inner, cur);
                }
                match id {
                    Some(id) => self.emit(Inst::Enter(id, cur)),
                    None => cur,
                }
            }
        }
    }
}

/// End of the chosen match that starts exactly at `start`, if any.
pub fn end_at(prog: &Prog, text: &[u8], start: usize) -> Option<usize> {
    match_end(prog, text, start)
}

fn match_end(prog: &Prog, text: &[u8], start: usize) -> Option<usize> {
    let mut threads = closure(
        prog,
        text,
        start,
        vec![Thread {
            counts: Rc::new(vec![0; prog.nmin]),
            enters: Vec::new(),
            minvalid: false,
            pri: 0,
        }],
        prog.start,
    );
    let mut best_end = None;
    let mut best_score = 0u32;
    let mut pos = start;
    loop {
        let mut accepts: Vec<Thread> = threads
            .iter()
            .filter(|(pc, _)| matches!(prog.insts[*pc], Inst::Match))
            .flat_map(|(_, ts)| ts.iter().cloned())
            .collect();
        // Left alternative first, then a path that finished a shortest
        // repetition. Only this first accept sets the bound.
        accepts.sort_by_key(|t| (t.pri, !t.minvalid, t.counts.iter().sum::<u32>()));
        if let Some(t) = accepts.first() {
            let score = score_of(t);
            if best_end.is_none() {
                best_end = Some(pos);
                best_score = if t.minvalid { score } else { 0 };
            }
        }
        // A later, longer accept is allowed when it did not finish a
        // shortest repetition, or when it did not lengthen those repetitions.
        if best_end.is_some() {
            for t in &accepts {
                let score = score_of(t);
                if pos > best_end.unwrap() && (!t.minvalid || score >= best_score) {
                    best_end = Some(pos);
                    if t.minvalid {
                        best_score = best_score.max(score);
                    }
                }
            }
        }
        if pos == text.len() || threads.is_empty() {
            break;
        }
        // Once a shortest repetition has fixed the bound, a thread that is
        // still inside one can only lengthen it. Those later accepts are
        // rejected, so the walk can stop. A thread outside every shortest
        // repetition may still grow the match, as in `a+?(a|aa)`.
        if best_end.is_some()
            && best_score > 0
            && threads.iter().all(|(pc, ts)| {
                matches!(prog.insts[*pc], Inst::Match) || ts.iter().all(|t| !t.enters.is_empty())
            })
        {
            break;
        }
        let ch = text[pos];
        let mut stepped = Vec::new();
        for (pc, ts) in &threads {
            if let Inst::Byte(set, next) = &prog.insts[*pc]
                && set.contains(ch)
            {
                for t in ts {
                    stepped.push((*next, t.clone()));
                }
            }
        }
        pos += 1;
        threads = closure_many(prog, text, pos, stepped);
    }
    best_end
}

fn score_of(t: &Thread) -> u32 {
    if t.minvalid {
        u32::MAX - t.counts.iter().sum::<u32>()
    } else {
        0
    }
}

/// Threads grouped by instruction index.
type Bucket = Vec<(usize, Vec<Thread>)>;

fn closure(prog: &Prog, text: &[u8], pos: usize, seeds: Vec<Thread>, start: usize) -> Bucket {
    let stepped: Vec<(usize, Thread)> = seeds.into_iter().map(|t| (start, t)).collect();
    closure_many(prog, text, pos, stepped)
}

fn closure_many(prog: &Prog, text: &[u8], pos: usize, seeds: Vec<(usize, Thread)>) -> Bucket {
    let mut best: Vec<Vec<Thread>> = vec![Vec::new(); prog.insts.len()];
    let mut stack = seeds;
    // A `*` loop is an epsilon cycle. Remember the paths already expanded
    // so the closure cannot run forever.
    // Priority grows when an alternative is re-entered inside a `*` loop,
    // so it cannot be part of the visit key. Remember the best priority
    // seen for each (position, counts, minvalid) and expand a state again
    // only when a better priority arrives.
    let mut seen: Vec<(usize, Rc<Vec<u32>>, bool, u32)> = Vec::new();
    let mut pool: HashMap<Vec<u32>, Rc<Vec<u32>>> = HashMap::new();
    // The bucket keeps the best path at each byte instruction, and every
    // path that reaches Match.
    while let Some((pc, thread)) = stack.pop() {
        if let Some(prev) = seen
            .iter_mut()
            .find(|s| s.0 == pc && *s.1 == *thread.counts && s.2 == thread.minvalid)
        {
            if thread.pri >= prev.3 {
                continue;
            }
            prev.3 = thread.pri;
        } else {
            seen.push((pc, thread.counts.clone(), thread.minvalid, thread.pri));
        }
        match &prog.insts[pc] {
            Inst::Split(left, right, alt) => {
                let mut right_thread = thread.clone();
                if *alt {
                    right_thread.pri += 1;
                }
                stack.push((*right, right_thread));
                stack.push((*left, thread));
            }
            Inst::Enter(id, next) => {
                let mut next_thread = thread;
                next_thread.enters.push((*id, pos));
                stack.push((*next, next_thread));
            }
            Inst::Exit(id, next) => {
                let mut next_thread = thread;
                if let Some((open, began)) = next_thread.enters.pop() {
                    debug_assert_eq!(open, *id);
                    Rc::make_mut(&mut next_thread.counts)[*id] += (pos - began) as u32;
                    next_thread.counts = intern(&mut pool, next_thread.counts);
                    next_thread.minvalid = true;
                    stack.push((*next, next_thread));
                }
            }
            Inst::Bol(next) => {
                if pos == 0 {
                    stack.push((*next, thread));
                }
            }
            Inst::Eol(next) => {
                if pos == text.len() {
                    stack.push((*next, thread));
                }
            }
            Inst::Match => best[pc].push(thread),
            Inst::Byte(_, _) => {
                let slot = &mut best[pc];
                if slot.is_empty() || rank(&thread) < rank(&slot[0]) {
                    slot.clear();
                    slot.push(thread);
                }
            }
        }
    }
    best.into_iter()
        .enumerate()
        .filter(|(_, ts)| !ts.is_empty())
        .collect()
}

/// Reuse an existing counter vector when the contents match, so `seen`
/// and the live threads share one allocation per distinct count set.
fn intern(pool: &mut HashMap<Vec<u32>, Rc<Vec<u32>>>, counts: Rc<Vec<u32>>) -> Rc<Vec<u32>> {
    if let Some(found) = pool.get(counts.as_ref()) {
        return found.clone();
    }
    pool.insert(counts.as_ref().clone(), counts.clone());
    counts
}

fn rank(t: &Thread) -> (u32, bool, u32) {
    (t.pri, t.minvalid, t.counts.iter().sum())
}
