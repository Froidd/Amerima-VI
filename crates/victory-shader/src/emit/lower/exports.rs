//! Whether a pixel shader's lane leaving at the program's end has made its final (`done`)
//! export: one that has not was killed, and is discarded there ([`Lower::exit_kill`]).
//!
//! The state was one boolean per IR block, "a `done` export is behind every lane entering it",
//! taken in one pass in reverse postorder. Where an exporting path and a path without the
//! export meet before `s_endpgm` (a branch around the export, a wave that skips it with
//! `s_cbranch_execz`), the joined block had it false, and the end discarded every lane, those
//! that had exported too: those pixels were silently missing. And a block entered over a back
//! edge read its predecessor's state before it was set. Upstream VIctory pull request #1473
//! (Texbirds).
//!
//! Now each block is `Always`, `Never` or `Dynamic` (an `i1` phi that is true in a lane that has
//! not exported), from a fixed point over every path: the end of an `Always` block discards
//! nothing, of a `Never` block every lane (as before), of a `Dynamic` one the lanes that did not
//! export. Programs without such a join get the same code as before.
//! `VICTORY_EXPORT_JOINS=0` takes the one pass as before; the switch is part of the shader
//! cache's key ([`EXPORT_SWITCHES`]). With `VICTORY_EXPORT_JOINS_WHY=1` the translation of a
//! program that has a mixed join says so on standard error (`EXPORT-JOIN`), for counting.

use super::Lower;
use crate::emit::bitcode::V;

/// The environment variables of this module, for the shader cache's key.
pub const EXPORT_SWITCHES: [&str; 1] = ["VICTORY_EXPORT_JOINS"];

/// Whether joins of exporting and non-exporting paths are told apart: unless
/// `VICTORY_EXPORT_JOINS=0`.
fn joins_on() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_JOINS.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os(EXPORT_SWITCHES[0]).is_none_or(|v| v != "0"))
}

#[cfg(test)]
thread_local! {
    /// A test's choice for [`joins_on`], for its thread only.
    pub(crate) static TEST_JOINS: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether lanes entering an IR block have made their `done` export.
#[derive(Clone, Copy, Debug)]
pub(super) enum Exported {
    /// No lane has.
    Never,
    /// Every lane has.
    Always,
    /// Some paths have, others not: this `i1` phi is true in a lane that has not.
    Dynamic(V),
}

impl Lower<'_> {
    /// The export state of every reachable block of a pixel shader, in `order` (the reverse
    /// postorder): before the blocks are lowered, as their phis are made then.
    pub(super) fn export_states(&mut self, order: &[usize]) {
        if !self.s.pixel {
            return;
        }
        let p = self.x.p;
        let done: Vec<bool> = (0..p.blocks.len()).map(|b| self.has_done_export(b)).collect();
        let preds = |b: usize, lower: &Self| -> Vec<usize> {
            p.blocks[b].preds.iter().copied().filter(|&q| lower.block[q].is_some()).collect()
        };
        if !joins_on() {
            // As before: one pass, a predecessor not yet seen counting as not exported.
            let mut all = vec![false; p.blocks.len()];
            for &b in order {
                let from = preds(b, self);
                all[b] = !from.is_empty() && from.iter().all(|&q| all[q] || done[q]);
                self.exported[b] = if all[b] { Exported::Always } else { Exported::Never };
            }
            return;
        }
        let rest = order.get(1..).unwrap_or(&[]);
        let from: Vec<Vec<usize>> = (0..p.blocks.len()).map(|b| preds(b, self)).collect();
        // Every path has exported: the greatest fixed point; some path has: the least.
        let mut all = vec![false; p.blocks.len()];
        for &b in rest {
            all[b] = true;
        }
        let mut any = vec![false; p.blocks.len()];
        let mut changed = true;
        while changed {
            changed = false;
            for &b in rest {
                let a = from[b].iter().all(|&q| all[q] || done[q]);
                let s = from[b].iter().any(|&q| any[q] || done[q]);
                if a != all[b] || s != any[b] {
                    (all[b], any[b]) = (a, s);
                    changed = true;
                }
            }
        }
        let mut mixed = false;
        for &b in order {
            self.exported[b] = if all[b] && !from[b].is_empty() {
                Exported::Always
            } else if !any[b] {
                Exported::Never
            } else {
                mixed = true;
                let blk = self.block[b].expect("reachable");
                Exported::Dynamic(self.s.m.phi(blk, self.s.t.i1))
            };
        }
        if mixed && std::env::var_os("VICTORY_EXPORT_JOINS_WHY").is_some() {
            eprintln!("EXPORT-JOIN mixed");
        }
    }

    /// At the end of IR block `b` of a pixel shader: what to discard, as the lanes that never
    /// made their final export (`None`: no lane).
    pub(super) fn exit_kill(&mut self, b: usize) -> Option<V> {
        if !self.s.pixel || self.has_done_export(b) {
            return None;
        }
        match self.exported[b] {
            Exported::Always => None,
            Exported::Never => Some(self.s.m.bool(true)),
            Exported::Dynamic(killed) => Some(killed),
        }
    }

    /// The incoming values of the `Dynamic` export states' phis, once every block is lowered.
    pub(super) fn fill_export_phis(&mut self) {
        let p = self.x.p;
        for b in 0..p.blocks.len() {
            let Exported::Dynamic(phi) = self.exported[b] else {
                continue;
            };
            let mut incoming = Vec::new();
            for &q in &p.blocks[b].preds {
                let Some(qb) = self.tail[q] else { continue };
                let qb = self.edges.get(&(q, b)).copied().unwrap_or(qb);
                let killed = if self.has_done_export(q) {
                    self.s.m.bool(false)
                } else {
                    match self.exported[q] {
                        Exported::Always => self.s.m.bool(false),
                        Exported::Never => self.s.m.bool(true),
                        Exported::Dynamic(v) => v,
                    }
                };
                incoming.push((killed, qb));
            }
            self.s.m.set_phi(phi, incoming);
        }
    }
}
