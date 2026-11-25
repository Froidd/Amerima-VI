//! The f32 operations whose denormal and special values RDNA2 fixes whatever MODE says,
//! measured on desktop parts by the Leonida project (ubiquitarianism/leonida,
//! `docs/design.md`, "Denormal flush and special results", RX 6800, gfx1030, in both wave
//! sizes and all four IEEE / DX10_CLAMP settings; and gfx1031 / gfx1036 for the rounding
//! operations): not the console's chip, assumed alike.
//!
//! - `v_rcp_f32`, `v_rcp_iflag_f32`, `v_rsq_f32`, `v_sqrt_f32`, `v_log_f32`, `v_exp_f32` read a
//!   denormal input as a zero of its sign and flush a denormal result to a zero of its sign;
//!   `rcp(+-0) = +-inf`, `rsq(+0) = +inf`, `rsq(-0) = -inf`, `sqrt(+-0) = +-0`,
//!   `log(+-0) = -inf`, and every invalid result is 0xffc0_0000 (a NaN input's result is the
//!   host's: not measured).
//! - `v_floor_f32`, `v_ceil_f32`, `v_fract_f32` and `v_cvt_flr_i32_f32` read a denormal as a
//!   zero of its sign (`floor` of a negative denormal is -0, not -1).
//!
//! shortcut: the values in between are the host's (the hardware's are within an ulp of the
//! correctly rounded ones, not equal to them).

use super::Lower;
use crate::emit::bitcode::{Bin, V, pred};

impl Lower<'_> {
    /// `x` with a denormal read as a zero of its sign.
    pub(super) fn denormal_as_zero(&mut self, x: V) -> V {
        let c = self.cur;
        let bits = self.as_int(x);
        let (exponent, sign, z) = (self.s.m.i32(0x7f80_0000), self.s.m.i32(0x8000_0000), self.s.m.i32(0));
        let e = self.s.m.bin(c, Bin::And, bits, exponent);
        let tiny = self.s.m.cmp(c, pred::EQ, e, z);
        let signed_zero = self.s.m.bin(c, Bin::And, bits, sign);
        let out = self.s.m.select(c, tiny, signed_zero, bits);
        self.as_float(out)
    }

    /// `v_rcp_f32` and `v_rcp_iflag_f32` (`op` 0), `v_rsq_f32` (25), `v_sqrt_f32` (24),
    /// `v_log_f32` (23), `v_exp_f32` (21) of `a`, with the module's rules.
    pub(super) fn transcendental(&mut self, op: u32, a: V) -> V {
        let c = self.cur;
        let a = self.denormal_as_zero(a);
        let r = if op == 0 {
            let one = self.s.m.f32(1.0f32.to_bits());
            self.s.m.bin(c, Bin::SDiv, one, a)
        } else {
            self.unary(op, a)
        };
        let k = |l: &mut Self, v: u32| l.s.m.i32(v);
        let (abs, sign, inf, nan) = (k(self, 0x7fff_ffff), k(self, 0x8000_0000), k(self, 0x7f80_0000), k(self, 0xffc0_0000));
        let z = k(self, 0);
        let bits = self.as_int(a);
        let zero = self.s.m.bin(c, Bin::And, bits, abs);
        let zero = self.s.m.cmp(c, pred::EQ, zero, z);
        let a_sign = self.s.m.bin(c, Bin::And, bits, sign);
        // what a zero input gives
        let at_zero = match op {
            0 | 25 => Some(self.s.m.bin(c, Bin::Or, a_sign, inf)),
            24 => Some(a_sign),
            23 => Some(self.s.m.bin(c, Bin::Or, sign, inf)),
            _ => None,
        };
        let r = self.denormal_as_zero(r);
        let mut out = self.as_int(r);
        let magnitude = self.s.m.bin(c, Bin::And, out, abs);
        let is_nan = self.s.m.cmp(c, pred::IUGT, magnitude, inf);
        // an invalid result (not a NaN that came in: what that gives was not measured)
        let in_magnitude = self.s.m.bin(c, Bin::And, bits, abs);
        let came_in = self.s.m.cmp(c, pred::IUGT, in_magnitude, inf);
        let on = self.s.m.bool(true);
        let fresh = self.s.m.bin(c, Bin::Xor, came_in, on);
        let invalid = self.s.m.bin(c, Bin::And, is_nan, fresh);
        out = self.s.m.select(c, invalid, nan, out);
        if let Some(w) = at_zero {
            out = self.s.m.select(c, zero, w, out);
        }
        self.as_float(out)
    }
}
