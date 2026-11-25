//! Where a loop closed by a plain jump is stopped at the iteration limit
//! ([`super::LOOP_LIMIT`]).
//!
//! A back edge that is a branch is taken only below the limit, so a thread held there leaves
//! the loop by its own exit. A back edge that is a jump has no other way to go: the thread
//! left the program there (`abort_block`), and a group barrier after the loop then waited for
//! a thread that never came (the barrier proof, `bitcode::converge`, refuses such a module:
//! the five wave sums of doubles of 2026-11-25 among them). Where the loop has an exit in a
//! block every round that ends in a jump passes (the loop may have other exits, and back
//! edges that are branches besides, which test the limit where they stand: two 64-thread
//! light programs of the first room have a loop closed both ways, and kept the 64-lane waves
//! the host refuses until that was allowed; run m7, 2026-11-25),
//! the limit is tested there instead: the thread held at the limit
//! leaves by that exit, as a branch-closed loop's does, and goes on to what follows. Compute
//! programs only: a pixel held at the limit is still discarded.

use std::collections::HashMap;

use crate::ir::Program;
use crate::structure::{LaneExit, Structured};

/// By block: the loop header whose limit the branch closing that block tests (an exit of
/// the loop that every round ending in a jump back passes), and the successor that leaves
/// the loop.
pub(super) fn moved_limits(p: &Program, st: &Structured) -> HashMap<usize, (usize, usize)> {
    let n = p.blocks.len();
    let order = crate::ir::reverse_postorder(&p.blocks);
    let mut index = vec![usize::MAX; n];
    for (k, &b) in order.iter().enumerate() {
        index[b] = k;
    }
    let idom = crate::ir::idoms(&p.blocks, &order, &index);
    let dominates = |a: usize, mut b: usize| loop {
        if a == b {
            break true;
        }
        if idom[b] == b || idom[b] == usize::MAX {
            break false;
        }
        b = idom[b];
    };
    let succ = |b: usize| -> Vec<usize> {
        match st.exits[b] {
            LaneExit::Jump(t) => vec![t],
            LaneExit::Branch { taken, not_taken, .. } => vec![taken, not_taken],
            _ => Vec::new(),
        }
    };
    let mut out = HashMap::new();
    for h in 0..n {
        if index[h] == usize::MAX {
            continue;
        }
        let latches: Vec<usize> = p.blocks[h].preds.iter().copied().filter(|&q| index[q] != usize::MAX && index[h] <= index[q]).collect();
        // (a loop may have back edges that are branches besides: those test the limit
        // themselves, and only the jumps need the exit)
        let jumps: Vec<usize> = latches.iter().copied().filter(|&l| matches!(st.exits[l], LaneExit::Jump(_))).collect();
        if jumps.is_empty() {
            continue;
        }
        // the natural loop: what reaches a latch without passing the header
        let mut inside = vec![false; n];
        inside[h] = true;
        let mut stack = latches.clone();
        while let Some(b) = stack.pop() {
            if std::mem::replace(&mut inside[b], true) {
                continue;
            }
            stack.extend(p.blocks[b].preds.iter().copied().filter(|&q| index[q] != usize::MAX));
        }
        let exits: Vec<usize> = (0..n).filter(|&b| inside[b] && succ(b).iter().any(|&t| !inside[t])).collect();
        // (the first such exit in program order: the loop may have others, which a thread
        // below the limit still takes as written; not a block that goes back to a header,
        // this loop's or an inner one's, which counts that loop's round where it tests)
        let at = exits.iter().copied().find(|&x| {
            matches!(st.exits[x], LaneExit::Branch { taken, not_taken, .. } if inside[taken] != inside[not_taken])
                && succ(x).iter().all(|&t| index[x] < index[t])
                && jumps.iter().all(|&l| dominates(x, l))
                && !out.contains_key(&x)
        });
        if at.is_none() && std::env::var_os("VICTORY_WAVE_WHY").is_some() {
            eprintln!("WAVE64-WHY the loop at {:#x} leaves the program at the iteration limit: no exit every round to a jump back passes", p.blocks[h].offset);
        }
        if let Some(x) = at
            && let LaneExit::Branch { taken, not_taken, .. } = st.exits[x]
        {
            out.insert(x, (h, if inside[taken] { not_taken } else { taken }));
        }
    }
    out
}
