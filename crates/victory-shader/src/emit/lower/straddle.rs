//! Accesses of several dwords to title memory by address that cross a 64 KiB page.
//!
//! The directory of title memory (`Lower::memory`) maps each 64 KiB page to a host view
//! and a byte offset of its own; adjacent pages may lie in different views or far apart in
//! one. A `global_load_dwordxN`, `global_store_dwordxN` or `s_load_dwordxN` looked up only
//! the page of its first dword, so where the dwords crossed into the next page the access
//! read or wrote bytes of whatever followed the first page in its view: wrong values in, and
//! unrelated memory overwritten. Now a group of up to four dwords that fits its page is one
//! access as before; one that crosses looks up the next page too (the 64-bit address with
//! its carry) and makes one access in each page, per split position (DXIL's component mask
//! is a constant). After fxceless/victory-fork#846 (gomeaw; 61 synthetic cases on WARP and
//! an RTX 2080 Ti: with the old lowering two crossing loads returned `[17, 17]` for
//! `[17, 34]` and a crossing store overwrote a dword past the first page).
//!
//! `VICTORY_PAGE_STRADDLE=0`: the first page only, as before (part of the shader cache's
//! key).

use super::{Attr, Lower};
use crate::emit::bitcode::{Bin, Term, V, pred};

/// Whether accesses that cross a page take each page's view (unless `VICTORY_PAGE_STRADDLE=0`).
fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PAGE_STRADDLE").is_none_or(|v| v != "0"))
}

impl Lower<'_> {
    /// `count` (1-4) consecutive dwords of title memory from the address (`lo`, `hi`):
    /// `transfer` makes the access of dwords `range` through a view and byte offset and
    /// returns its values (a load's, one per dword; a store's, none); the values of the
    /// whole group come back, joined where the group crossed a page. `store` and `coherent`
    /// as for [`Lower::memory`].
    #[allow(clippy::too_many_arguments)]
    pub(super) fn memory_transfer(
        &mut self,
        (lo, hi): (V, V),
        guard: Option<V>,
        (store, coherent): (bool, bool),
        count: u8,
        mut transfer: impl FnMut(&mut Self, V, V, std::ops::Range<u8>) -> Vec<V>,
    ) -> Vec<V> {
        let (handle, byte) = self.memory(lo, hi, guard, store, coherent);
        if count == 1 || !on() {
            return transfer(self, handle, byte, 0..count);
        }
        let head = self.cur;
        let page_mask = self.s.m.i32(0xFFFF);
        let within = self.s.m.bin(head, Bin::And, lo, page_mask);
        let limit = self.s.m.i32(0x10000 - 4 * u32::from(count));
        let fits = self.s.m.cmp(head, pred::IULE, within, limit);
        let (whole, split, join) = (self.s.m.new_block(), self.s.m.new_block(), self.s.m.new_block());
        self.s.m.terminate(head, Term::CondBr(fits, whole, split));
        self.cur = whole;
        let values = transfer(self, handle, byte, 0..count);
        let whole_end = self.cur;
        self.s.m.terminate(whole_end, Term::Br(join));
        let mut incoming: Vec<Vec<(V, usize)>> = values.into_iter().map(|v| vec![(v, whole_end)]).collect();
        self.cur = split;
        // The last dword is in the next page: that page's start, with the carry where the
        // low address wraps.
        let (end_lo, end_hi) = self.address_plus(lo, hi, 4 * i32::from(count - 1));
        let page_base = self.s.m.i32(!0xFFFF);
        let next_lo = self.s.m.bin(split, Bin::And, end_lo, page_base);
        let (next_handle, next_byte) = self.memory(next_lo, end_hi, guard, store, coherent);
        for first in (1..count).rev() {
            let rest = if first > 1 {
                let (case, rest) = (self.s.m.new_block(), self.s.m.new_block());
                let boundary = self.s.m.i32(0x10000 - 4 * u32::from(first));
                let fits = self.s.m.cmp(self.cur, pred::IULE, within, boundary);
                self.s.m.terminate(self.cur, Term::CondBr(fits, case, rest));
                self.cur = case;
                rest
            } else {
                join
            };
            let mut values = transfer(self, handle, byte, 0..first);
            values.extend(transfer(self, next_handle, next_byte, first..count));
            for (edges, value) in incoming.iter_mut().zip(values) {
                edges.push((value, self.cur));
            }
            self.s.m.terminate(self.cur, Term::Br(join));
            self.cur = rest;
        }
        self.cur = join;
        incoming
            .into_iter()
            .map(|edges| {
                let phi = self.s.m.phi(join, self.s.t.i32);
                self.s.m.set_phi(phi, edges);
                phi
            })
            .collect()
    }

    /// `count` dwords through a raw view at `byte`, as integers.
    pub(super) fn memory_load_words(&mut self, handle: V, byte: V, count: u8) -> Vec<V> {
        let c = self.cur;
        let iu = self.s.m.undef(self.s.t.i32);
        let (mask, align) = (self.s.m.i8((1u8 << count) - 1), self.s.m.i32(4));
        let r = self.s.op(c, "rawBufferLoad.f32", Attr::ReadOnly, self.s.t.res_ret, 139, &[handle, byte, iu, mask, align]);
        (0..count)
            .map(|k| {
                let x = self.s.m.extract(c, r, u32::from(k));
                self.as_int(x)
            })
            .collect()
    }

    /// `words` through a raw view at `byte`.
    pub(super) fn memory_store_words(&mut self, handle: V, byte: V, words: &[V]) -> Vec<V> {
        let iu = self.s.m.undef(self.s.t.i32);
        let mut args = [iu; 9];
        args[0] = handle;
        args[1] = byte;
        args[3..3 + words.len()].copy_from_slice(words);
        args[7] = self.s.m.i8((1u8 << words.len()) - 1);
        args[8] = self.s.m.i32(4);
        self.s.op(self.cur, "rawBufferStore.i32", Attr::NoUnwind, self.s.t.void, 140, &args);
        Vec::new()
    }
}
