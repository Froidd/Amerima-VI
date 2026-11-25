//! LDS atomics DXIL has no operation for, as compare-exchange loops on the dword.

use super::Lower;
use crate::emit::bitcode::{Bin, Term, V, pred};

/// An LDS atomic made of compare-exchanges ([`Lower::lds_exchanged`]).
#[derive(Clone, Copy)]
pub(super) enum Exchanged {
    /// `ds_max_f32` (`max`) or `ds_min_f32`, the float bits of the data.
    ///
    /// DXIL has no float atomics on group-shared memory; the dword written
    /// is what RDNA2 writes (measured on gfx1036, reported on the pull
    /// request, [`Lower::lds_float_pick`]): an sNaN, data first, then
    /// memory, is written quieted; otherwise a NaN loses to a number (two
    /// quiet NaNs give the data); numbers compare as floats with -0 below +0.
    // shortcut: f32 denormals compare as kept; with the console's MODE
    // flushing them they would order as +-0 first (MODE is not modelled).
    Float { max: bool },
    /// `ds_sub_u32`: the dword less the data, modulo 2^32. DXIL's atomic
    /// operations have no subtraction (fxceless/victory-fork#638: an
    /// `atomicrmw sub` removed WARP's device), and an `atomicrmw add` of the
    /// negated data is refused by NVIDIA's driver (`compute_pipeline`:
    /// E_OUTOFMEMORY on an RTX 5080, 2026-11-25, with the negation as
    /// `0 - x` and as `(x ^ !0) + 1` alike); the loop leaves and returns the
    /// same dwords as the console's atomic.
    Sub,
    /// `ds_write_b8`/`_b16` and their `_d16_hi` forms: the dword with the bits
    /// `keep` clears replaced by the data (shifted into place). One exchange
    /// per lane where two atomics (clear, then set) let lanes writing the same
    /// part of one dword in one instruction OR their values together (a value
    /// no lane wrote) and let a reader in between see the part cleared; as
    /// on the console, one of such lanes' values stands. After
    /// fxceless/victory-fork#913 (SpaghettiMaster545). `VICTORY_LDS_PART_EXCHANGE=0`:
    /// the two atomics, as before ([`part_exchange`]).
    Part { keep: V },
}

/// Whether LDS byte and half writes are one exchange ([`Exchanged::Part`]);
/// `VICTORY_LDS_PART_EXCHANGE=0`: two atomics, as before (part of the shader
/// cache's key, `victory_gpu::shader_cache`).
pub(super) fn part_exchange() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_LDS_PART_EXCHANGE").is_none_or(|v| v != "0"))
}

impl Exchanged {
    /// The loop for the LDS atomic `op` (its name without `ds_` and `_rtn`).
    pub(super) fn of(op: &str) -> Option<Self> {
        match op {
            "max_f32" => Some(Self::Float { max: true }),
            "min_f32" => Some(Self::Float { max: false }),
            "sub_u32" => Some(Self::Sub),
            _ => None,
        }
    }
}

impl Lower<'_> {
    /// The atomic `how` on the LDS dword at `p` with `data`; the dword from
    /// before returns. A compare-exchange loop: the new dword is made from
    /// the one the last exchange found until an exchange finds the dword it
    /// was made from.
    pub(super) fn lds_exchanged(&mut self, p: V, data: V, how: Exchanged) -> V {
        let pre = self.cur;
        let init = self.s.m.load(pre, p);
        let (lp, exit) = (self.s.m.new_block(), self.s.m.new_block());
        self.s.m.terminate(pre, Term::Br(lp));
        let i32t = self.s.t.i32;
        let old = self.s.m.phi(lp, i32t);
        self.cur = lp;
        let new = match how {
            Exchanged::Float { max } => self.lds_float_pick(old, data, max),
            Exchanged::Sub => self.s.m.bin(lp, Bin::Sub, old, data),
            Exchanged::Part { keep } => {
                let kept = self.s.m.bin(lp, Bin::And, old, keep);
                self.s.m.bin(lp, Bin::Or, kept, data)
            }
        };
        let prev = self.s.m.cmpxchg(lp, p, old, new);
        let done = self.s.m.cmp(lp, pred::EQ, prev, old);
        self.s.m.set_phi(old, vec![(init, pre), (prev, lp)]);
        self.s.m.terminate(lp, Term::CondBr(done, exit, lp));
        self.cur = exit;
        old
    }

    /// What `ds_max_f32` (`max`) or `ds_min_f32` writes over the dword
    /// `mem` with `data` (float bits; see [`Exchanged::Float`]).
    pub(super) fn lds_float_pick(&mut self, mem: V, data: V, max: bool) -> V {
        let c = self.cur;
        let k = |l: &mut Self, v: u32| l.s.m.i32(v);
        let (abs_mask, inf, quiet, zero) = (
            k(self, 0x7FFF_FFFF),
            k(self, 0x7F80_0000),
            k(self, 0x40_0000),
            k(self, 0),
        );
        let nan = |l: &mut Self, x: V| {
            let m = l.s.m.bin(c, Bin::And, x, abs_mask);
            l.s.m.cmp(c, pred::IUGT, m, inf)
        };
        let snan = |l: &mut Self, x: V| {
            let n = nan(l, x);
            let q = l.s.m.bin(c, Bin::And, x, quiet);
            let sig = l.s.m.cmp(c, pred::EQ, q, zero);
            l.s.m.bin(c, Bin::And, n, sig)
        };
        // A total order of the numbers as signed integers, -0 below +0:
        // negative floats' magnitude bits reversed.
        let key = |l: &mut Self, x: V| {
            let k31 = l.s.m.i32(31);
            let sign = l.s.m.bin(c, Bin::AShr, x, k31);
            let flip = l.s.m.bin(c, Bin::And, sign, abs_mask);
            l.s.m.bin(c, Bin::Xor, x, flip)
        };
        let (dk, mk) = (key(self, data), key(self, mem));
        let take = self
            .s
            .m
            .cmp(c, if max { pred::SGT } else { pred::SLT }, dk, mk);
        let r = self.s.m.select(c, take, data, mem);
        let (dn, mn) = (nan(self, data), nan(self, mem));
        // One NaN: the number; two quiet NaNs: the data.
        let r = self.s.m.select(c, mn, data, r);
        let both = self.s.m.bin(c, Bin::And, dn, mn);
        let only_data = {
            let t = self.s.m.bool(true);
            let not_both = self.s.m.bin(c, Bin::Xor, both, t);
            self.s.m.bin(c, Bin::And, dn, not_both)
        };
        let r = self.s.m.select(c, only_data, mem, r);
        // Signalling NaNs win, quieted: the data's first.
        let qm = self.s.m.bin(c, Bin::Or, mem, quiet);
        let sm = snan(self, mem);
        let r = self.s.m.select(c, sm, qm, r);
        let qd = self.s.m.bin(c, Bin::Or, data, quiet);
        let sd = snan(self, data);
        self.s.m.select(c, sd, qd, r)
    }
}
