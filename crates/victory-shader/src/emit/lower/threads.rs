//! Dispatches counted in threads: the console's `DispatchX(x, y, z, flags)` with flag 0x20
//! (`COMPUTE_DISPATCH_INITIATOR.USE_THREAD_DIMENSIONS` in AMD's register definitions, as
//! Mesa's public headers name it) takes x, y and z as thread counts, not group counts. The
//! hardware launches ceil(count / group size) groups per axis; in the last one the threads
//! past the count do not exist: whole waves past it are not launched, and the lanes past it
//! in the wave that holds the count start outside EXEC. The ray-tracing structure builder
//! dispatches this way (`XboxBvhBuilder.dll`: four inline packets `x, 1, 1, 0x20 | 0x8020`,
//! found by the study of ubiquitarianism/leonida; fxceless/victory-fork#646 does the same as
//! here, and this module follows its design).
//!
//! The host launches whole groups (`draw::State::dispatch_x`), so the program itself leaves
//! out the threads past the count: the host passes the count of each axis whose group is
//! wider than one thread in a user-data dword of kind [`USER_DISPATCH_THREADS`] (0: no
//! limit, a dispatch in groups or a count that fills its groups), and a thread whose global
//! id `group * size + thread` is at or past it is one the console does not run. Two forms:
//!
//! - **It leaves.** A program with no group barrier of its own or of ours (no `s_barrier`, no
//!   exchange between two host waves of one console wave, no LDS barriers for split waves)
//!   branches such threads to its end right after the entry block's inputs: they take no
//!   part in anything, as on the console. Exact.
//! - **It stays, without effect.** Where a barrier needs every thread of the group, such a
//!   thread runs the program as a lane outside EXEC would ride along: its memory accesses
//!   (buffer, image, flat, by address, LDS other than lane shuffles) do not happen and loads
//!   leave their registers as they were, and it has no bit in any lane mask the program reads
//!   as data, in any wave reduction, vote or first-lane read ([`Lower::running`]). shortcut:
//!   such a thread still computes its VALU results on what its registers hold, and a lane
//!   shuffle (DPP, `ds_swizzle`, the permutes) reading it reads that, where the console's
//!   lane holds what it held before the program; a mask that holds lanes outside EXEC (the
//!   complement of one) gets no bit of it either, where the console's has its bit set.
//!
//! Only programs with a spilled user-data table get this (`spill::is_spilled`: in the title
//! exactly the builder's), so no other program changes; the host says when another one gets
//! a dispatch counted in threads that does not fill its groups.

use super::Lower;
use super::Why;
use crate::emit::bitcode::{Bin, Term, V, pred};
use crate::emit::shader::USER_DISPATCH_THREADS;
use crate::ir::Value;
use crate::native::RootType;

impl Lower<'_> {
    /// Whether the program takes a thread count per axis ([`USER_DISPATCH_THREADS`]).
    pub(super) fn counts_threads(&self) -> bool {
        self.s.mesh.is_none() && self.s.threads.is_some() && crate::spill::is_spilled(self.x.native)
    }

    /// Where the program's body starts: the entry block, or past the branch that sends the
    /// threads past the count away. Lane masks of the program's inputs (EXEC on entry) are
    /// read there.
    pub(super) fn body_entry(&self) -> usize {
        self.body.unwrap_or(self.s.entry)
    }

    /// In the entry block, after the inputs: whether this thread is one the console runs, and
    /// either the branch away for the others (the first IR block then starts in `body`) or
    /// the predicate [`Self::running`] applies. `order` is the IR blocks' reverse postorder.
    pub(super) fn thread_count_prologue(&mut self, order: &[usize]) {
        let Some(threads) = self.s.threads else { return };
        let e = self.s.entry;
        let zero = self.s.m.i32(0);
        let mut here: Option<V> = None;
        for (c, &size) in threads.iter().enumerate() {
            if size <= 1 {
                // a group of one thread on this axis is never cut
                continue;
            }
            let limit = self.host_word(RootType::Other(USER_DISPATCH_THREADS), 0, c as u32);
            let super::Val::I32(thread) = self.thread_id(c as u8) else { unreachable!() };
            let super::Val::I32(group) = self.compute_id("groupId.i32", 94, c as u8) else {
                unreachable!()
            };
            let k = self.s.m.i32(size);
            let first = self.s.m.bin(e, Bin::Mul, group, k);
            let global = self.s.m.bin(e, Bin::Add, first, thread);
            let open = self.s.m.cmp(e, pred::EQ, limit, zero);
            let below = self.s.m.cmp(e, pred::IULT, global, limit);
            let ok = self.s.m.bin(e, Bin::Or, open, below);
            here = Some(match here {
                None => ok,
                Some(h) => self.s.m.bin(e, Bin::And, h, ok),
            });
        }
        let Some(here) = here else { return };
        let p = self.x.p;
        let barrier = p.blocks.iter().any(|b| b.insts.iter().any(|i| i.name() == "s_barrier"));
        let leaves = !barrier
            && self.exchange.is_none()
            && !self.split_lds
            && self.lds_meet.is_none()
            && order.first().is_some_and(|&b| p.blocks[b].preds.is_empty());
        if leaves {
            let (body, away) = (self.s.m.new_block(), self.s.m.new_block());
            self.s.m.terminate(e, Term::CondBr(here, body, away));
            self.s.m.terminate(away, Term::Ret);
            self.body = Some(body);
            self.block[order[0]] = Some(body);
            self.cur = body;
        } else {
            self.partial = Some(here);
        }
    }

    /// The lane guard of a memory access: the structure's guard, and with a thread count
    /// that stays ([`Self::thread_count_prologue`]), that this thread runs.
    pub(super) fn effect_guard(&mut self, b: usize, i: usize) -> Result<Option<V>, Why> {
        let g = self.guard(b, i)?;
        Ok(match (g, self.partial) {
            (Some(g), Some(p)) => Some(self.s.m.bin(self.cur, Bin::And, g, p)),
            (g, p) => g.or(p),
        })
    }

    /// `bit`, this lane's bit of a lane mask made at DXIL block `at`, without the threads the
    /// console does not run when the mask holds only lanes in EXEC (`active`; a mask that
    /// holds lanes outside it is left as it is: see the module).
    pub(super) fn running(&mut self, at: usize, bit: V, mask: Option<Value>) -> V {
        match self.partial {
            Some(p) if mask.is_none_or(|m| self.x.st.active.contains(&m)) => self.s.m.bin(at, Bin::And, bit, p),
            _ => bit,
        }
    }

    /// A vote's lane condition `mine` (`any`: some lane's holds; else every lane's) with the
    /// threads the console does not run left out: false for "some", true for "every".
    pub(super) fn voting(&mut self, at: usize, mine: V, any: bool) -> V {
        let Some(p) = self.partial else { return mine };
        if any {
            self.s.m.bin(at, Bin::And, mine, p)
        } else {
            let t = self.s.m.bool(true);
            let off = self.s.m.bin(at, Bin::Xor, p, t);
            self.s.m.bin(at, Bin::Or, mine, off)
        }
    }

    /// The guard of a first-lane read with the threads the console does not run left out.
    pub(super) fn first_guard(&mut self, guard: Option<V>) -> Option<V> {
        match (guard, self.partial) {
            (Some(g), Some(p)) => Some(self.s.m.bin(self.cur, Bin::And, g, p)),
            (g, p) => g.or(p),
        }
    }
}
