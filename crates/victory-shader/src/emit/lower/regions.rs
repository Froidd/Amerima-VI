//! Where the host waves of a console wave64 program can meet (a group barrier): the regions
//! of its branches, and the blocks every thread of a group of one or several console waves
//! runs as often as every other.

use std::collections::HashSet;

use super::all_lane_blocks;
use crate::gfx10::Fields;
use crate::ir::{EXEC, Program, Reg, Value};
use crate::structure::{Atom, LaneExit, Structured};

/// Per IR block: whether the host waves of a compute program's thread group can meet there
/// (a group barrier): every thread of the group gets there, as often as every other –
/// [`all_lane_blocks`] for a group of one console wave, [`group_blocks`] for a group of
/// several.
/// shortcut: a thread the iteration limit takes out of a loop closed by a plain jump leaves the
/// program there (`abort_block`), before barriers the others may still meet at. The console
/// cuts no loop short; the limit is for loops that run away on data the host has not got.
pub(super) fn meeting_blocks(p: &Program, st: &Structured, cs: crate::native::ComputeIo, wave64: bool) -> Option<Vec<bool>> {
    let console_wave = if wave64 { 64 } else { 32 };
    if cs.threads.iter().product::<u32>() > console_wave {
        group_blocks(p, st, cs.initialized_sgprs())
    } else {
        all_lane_blocks(st)
    }
}

/// Per IR block: every thread of a thread group of several console waves runs it, as often as
/// every other thread – the blocks where the host group can meet (a group barrier) when each
/// console wave is two host waves. [`all_lane_blocks`] is that for one console wave; with
/// several, a branch on a scalar splits the group too where the scalar may differ between its
/// console waves. A scalar is the same in every console wave of the group when it comes from
/// the user data and group ids the hardware gives every wave, constants, scalar loads of
/// addresses made of such scalars, and arithmetic on them; or from a first-lane or lane read
/// of a vector value made only of such scalars in every thread. Anything from the lanes (masks,
/// EXEC, vector results), the SGPRs the hardware leaves uninitialised (above `initialized`),
/// the clock or the hardware registers is per wave, and so is a join of different values
/// behind such a branch – unless one of the title's own barriers stands behind it. None with an
/// indirect exit.
/// shortcut: memory a scalar load reads is taken not to change during the dispatch (the
/// console's scalar cache is not kept coherent with vector writes, so a title cannot count on
/// that either).
pub(in crate::emit) fn group_blocks(p: &Program, st: &Structured, initialized: u8) -> Option<Vec<bool>> {
    let n = st.exits.len();
    let regions = branch_regions(st)?;
    let exec = |r: Reg| matches!(r, Reg::S(c) if c == EXEC || c == EXEC + 1);
    let mut varying: HashSet<Value> = HashSet::new();
    for &(r, v) in &p.inputs {
        if !matches!(r, Reg::S(c) if c < initialized && !exec(r)) {
            varying.insert(v);
        }
    }
    // branches whose way may differ between the threads of the group
    let mut split: HashSet<usize> = HashSet::new();
    let barrier = |b: usize| p.blocks[b].insts.iter().any(|i| i.name() == "s_barrier");
    loop {
        let before = (varying.len(), split.len());
        for (b, block) in p.blocks.iter().enumerate().take(n) {
            for phi in &block.phis {
                if varying.contains(&phi.value) {
                    continue;
                }
                let differ = phi.args.iter().any(|a| *a != phi.args[0]);
                let behind = differ
                    && regions.iter().any(|(d, region)| {
                        split.contains(d) && (region[b] || block.preds.iter().any(|&q| q == *d || region[q]))
                    });
                if behind || phi.args.iter().any(|a| varying.contains(a)) {
                    varying.insert(phi.value);
                }
            }
            for (i, inst) in block.insts.iter().enumerate() {
                if inst.writes.iter().all(|w| varying.contains(&w.1)) {
                    continue;
                }
                let name = inst.name();
                let reads = inst.reads.iter().any(|&(r, v)| !exec(r) && varying.contains(&v));
                let vary = match &inst.fields {
                    Fields::Sop { .. } | Fields::Sopp { .. } | Fields::Smem { .. } => {
                        reads
                            || inst.reads.iter().any(|r| exec(r.0))
                            || name.starts_with("s_getreg")
                            || name.starts_with("s_memtime")
                            || name.starts_with("s_memrealtime")
                    }
                    // (a vector value the same in every thread, and lane reads of one)
                    Fields::Valu(v) => {
                        let plain = v.dpp.is_none()
                            && !name.starts_with("v_mbcnt")
                            && !name.starts_with("v_cmp")
                            && !(name.contains("lane") && !matches!(name, "v_readfirstlane_b32" | "v_readlane_b32"))
                            && st.guards.get(b).and_then(|g| g.get(i)).is_some_and(Option::is_none);
                        !plain || reads
                    }
                    _ => true,
                };
                if vary {
                    varying.extend(inst.writes.iter().map(|w| w.1));
                }
            }
        }
        for (d, region) in &regions {
            let LaneExit::Branch { when, .. } = st.exits[*d] else { continue };
            let atoms = st.bools.support(when);
            let per_lane = st.wide.contains(d) || atoms.iter().any(|a| !matches!(a, Atom::Uniform(_)));
            let per_wave = atoms.iter().any(|a| matches!(a, Atom::Uniform(v) if varying.contains(v)));
            // A branch on a wave's own scalar around one of the title's barriers: the title
            // takes it alike in every wave of the group, or that barrier would part the waves
            // on the console too (the title's loop over a count it read for itself).
            if per_lane || per_wave && !(0..n).any(|b| region[b] && barrier(b)) {
                split.insert(*d);
            }
        }
        if (varying.len(), split.len()) == before {
            break;
        }
    }
    let mut all = vec![true; n];
    for (d, region) in &regions {
        if split.contains(d) {
            for b in (0..n).filter(|&b| region[b]) {
                all[b] = false;
            }
        }
    }
    Some(all)
}

/// Every branch (by its block), per lane or not, with its region: the blocks reachable from it
/// that do not strictly post-dominate it, which a thread runs or not by the way it went there.
/// None with an indirect exit.
pub(super) fn branch_regions(st: &Structured) -> Option<Vec<(usize, Vec<bool>)>> {
    let n = st.exits.len();
    let mut succ: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (b, e) in st.exits.iter().enumerate() {
        match *e {
            LaneExit::Jump(t) => succ[b].push(t),
            LaneExit::Branch { taken, not_taken, .. } => {
                succ[b].push(taken);
                succ[b].push(not_taken);
            }
            LaneExit::End => {}
            LaneExit::Indirect => return None,
        }
    }
    // post-dominators (bitsets; a virtual exit after every End)
    let words = n.div_ceil(64);
    let full = vec![u64::MAX; words];
    let mut pdom: Vec<Vec<u64>> = (0..n).map(|b| if succ[b].is_empty() { let mut v = vec![0; words]; v[b / 64] |= 1 << (b % 64); v } else { full.clone() }).collect();
    let mut changed = true;
    while changed {
        changed = false;
        for b in (0..n).rev() {
            if succ[b].is_empty() {
                continue;
            }
            let mut v = full.clone();
            for &t in &succ[b] {
                for w in 0..words {
                    v[w] &= pdom[t][w];
                }
            }
            v[b / 64] |= 1 << (b % 64);
            if v != pdom[b] {
                pdom[b] = v;
                changed = true;
            }
        }
    }
    let mut regions = Vec::new();
    for (d, e) in st.exits.iter().enumerate() {
        let LaneExit::Branch { .. } = *e else { continue };
        // Blocks reachable from the branch that do not strictly post-dominate it. The
        // branch's own block is one when a path from the branch comes back to it: a loop it
        // leaves per lane runs it again only in the lanes that stayed. (Leaving it out made the
        // block of a loop's per-lane exit a block every lane runs; a barrier there waited for
        // lanes that had left the loop and stood at the next barrier after it.)
        let mut seen = vec![false; n];
        let mut stack: Vec<usize> = succ[d].clone();
        while let Some(b) = stack.pop() {
            if seen[b] || b != d && pdom[d][b / 64] >> (b % 64) & 1 == 1 {
                continue;
            }
            seen[b] = true;
            stack.extend(succ[b].iter().copied());
        }
        regions.push((d, seen));
    }
    Some(regions)
}
