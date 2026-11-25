//! The lane permutes: `ds_bpermute_b32`, each lane reads the data register of the lane its
//! address names, and `ds_permute_b32`, each lane gives its data register to the lane its
//! address names. No LDS is touched. (The title's checkerboard shadow-mask generators read
//! their neighbours' samples with the first; without them every shadowed light was
//! multiplied by an empty mask.)
//!
//! In a console wave of 64 they stay inside the calling lane's 32-lane half: the lane named
//! is `(lane & 32) | ((address + offset) / 4 & 31)`. Measured on an RDNA2 GPU (RX 6800M,
//! gfx1031) in native wave64 (xcl-dev/xcl#772: with `63 - lane` as the source, lane 0 read
//! lane 31 and lane 32 lane 63, 64 of 64 lanes as the half-wave model says), and what Mesa's
//! ACO assumes for GFX10 to GFX11.7 ("the bpermute instruction is limited to half-wave
//! operation"). The instruction set document's pseudocode (`mod 64`) says otherwise; the
//! hardware wins. (The forward permute is taken to share the backward one's half-wave reach,
//! as fxceless/victory-fork#454 reads the ISA; it was not measured.) A permute therefore
//! never leaves the host wave that holds the half, on
//! hosts of 32 lanes or 64, and needs no 64-lane waves: the thread relabelling makes each
//! host wave of 32 one half of a console wave. (Before 2026-11-25 the lane was taken modulo
//! 64: a group of 32 or fewer threads read lanes 32 to 63 a host wave of 32 has not,
//! fxceless/victory-fork#615, and every wave64 program with a permute kept 64-lane waves.)
//!
//! A source lane outside EXEC gives 0, as do the lanes past the end of the group (EXEC
//! clear on the console, absent on the host). A forward permute's lane that no lane names
//! receives 0; of several lanes that name one, the highest wins (the ISA's order).

use super::{Lower, Why};
use crate::emit::bitcode::{Attr, Bin, V, pred};
use crate::emit::shader::flags;
use crate::gfx10::Operand;
use crate::ir::{Inst, Reg};

impl Lower<'_> {
    /// `ds_bpermute_b32` (`forward` clear) or `ds_permute_b32`: `addr` and `data` its
    /// operands, `offset` its byte offset, `dst_reg` its result, `guard` EXEC.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn lane_permute(
        &mut self,
        inst: &Inst,
        forward: bool,
        addr: Option<&Operand>,
        data: Option<&Operand>,
        offset: u32,
        dst_reg: Option<u8>,
        guard: Option<V>,
    ) -> Result<(), Why> {
        // shortcut: a source lane that is not at this instruction on the host (it left
        // through a branch, not a guard) is read as the host gives it by the backward
        // permute; the console reads 0. (The forward one asks the lanes that are here.)
        self.cross_lane(false)?;
        let c = self.cur;
        let at = self.vgprs(inst, addr.ok_or("a permute address")?, 1)?[0];
        let x = self.vgprs(inst, data.ok_or("a permute source")?, 1)?[0];
        let o = self.s.m.i32(offset);
        let at = self.s.m.bin(c, Bin::Add, at, o);
        let two = self.s.m.i32(2);
        let named = self.s.m.bin(c, Bin::LShr, at, two);
        let k31 = self.s.m.i32(31);
        let named = self.s.m.bin(c, Bin::And, named, k31);
        // the first host lane of this lane's half (0 on a host of 32 lanes)
        let lane = self.lane_index();
        let not31 = self.s.m.i32(!31);
        let half = self.s.m.bin(c, Bin::And, lane, not31);
        if forward {
            let r = self.permute_forward(x, named, half, lane, guard);
            let reg = dst_reg.ok_or("a permute result")?;
            self.write(inst, Reg::V(reg), r, guard);
            return Ok(());
        }
        let x = match guard {
            Some(g) => {
                let z = self.s.m.i32(0);
                self.s.m.select(c, g, x, z)
            }
            None => x,
        };
        let src = self.s.m.bin(c, Bin::Or, half, named);
        let mut r = self.read_lane(x, src);
        if let Some(e) = self.in_group(named) {
            let z = self.s.m.i32(0);
            r = self.s.m.select(c, e, r, z);
        }
        let reg = dst_reg.ok_or("a permute result")?;
        self.write(inst, Reg::V(reg), r, guard);
        Ok(())
    }

    /// Whether the thread of lane `named` (0..31) of this lane's half is in the thread group;
    /// none when every half of the group is whole.
    fn in_group(&mut self, named: V) -> Option<V> {
        let n = self.s.threads?.iter().product::<u32>();
        if n.is_multiple_of(32) {
            return None;
        }
        let c = self.cur;
        let thread = self.console_thread();
        let not31 = self.s.m.i32(!31);
        let first = self.s.m.bin(c, Bin::And, thread, not31);
        let src = self.s.m.bin(c, Bin::Or, first, named);
        let k = self.s.m.i32(n);
        Some(self.s.m.cmp(c, pred::IULT, src, k))
    }

    /// `ds_permute_b32`: what this lane receives. Every lane in EXEC gives `x` to the lane
    /// `named` of its half; a lane no one names receives 0, and of several that name one lane
    /// the highest wins. Each of the 32 lanes of the half in turn is asked whom it names; a
    /// ballot says which are here and in EXEC (a lane past the group is in none).
    fn permute_forward(&mut self, x: V, named: V, half: V, lane: V, guard: Option<V>) -> V {
        let c = self.cur;
        let i32t = self.s.t.i32;
        self.s.flags |= flags::WAVE_OPS;
        let here = guard.unwrap_or(self.s.m.bool(true));
        let four = self.s.m.named_struct("dx.types.fouri32", vec![i32t; 4]);
        let ballot = self
            .s
            .op(c, "waveActiveBallot", Attr::NoUnwind, four, 116, &[here]);
        let (lo, hi) = (
            self.s.m.extract(c, ballot, 0),
            self.s.m.extract(c, ballot, 1),
        );
        let (z, one) = (self.s.m.i32(0), self.s.m.i32(1));
        // this half's word of the ballot
        let upper = self.s.m.cmp(c, pred::NE, half, z);
        let giving = self.s.m.select(c, upper, hi, lo);
        let k31 = self.s.m.i32(31);
        let mine = self.s.m.bin(c, Bin::And, lane, k31);
        let mut r = z;
        for k in 0..32u32 {
            let kk = self.s.m.i32(k);
            let src = self.s.m.bin(c, Bin::Or, half, kk);
            let to = self.read_lane(named, src);
            let from = self.read_lane(x, src);
            let bit = self.s.m.bin(c, Bin::LShr, giving, kk);
            let bit = self.s.m.bin(c, Bin::And, bit, one);
            let gives = self.s.m.cmp(c, pred::NE, bit, z);
            let to_me = self.s.m.cmp(c, pred::EQ, to, mine);
            let takes = self.s.m.bin(c, Bin::And, gives, to_me);
            r = self.s.m.select(c, takes, from, r);
        }
        r
    }
}
