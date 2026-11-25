//! The address of a buffer view a program picks from the view heap by an
//! index it computes, read as a number (`shader.rs` `SLOT_ADDRESSES`).
//!
//! Five of the title's trace programs find their ray-tracing structure that
//! way: they load a buffer view's descriptor from the heap at an index made
//! from their constants (`s_load_dwordx4 s[0:3], s[6:7], s21`), mask the
//! 40-bit address out of dwords 0 and 1 (`s_and_b32 s16, s0, 0xffffff00`,
//! `s_and_b32 s17, s1, 0xff`) and walk the memory there through raw
//! addresses, never using the descriptor as one. A view at a constant table
//! place has its address from the host as user data (`USER_VIEW_ADDRESS`);
//! for one picked by a computed index the host keeps a table of the
//! addresses of the buffer views by heap slot, and the program reads its
//! slot's entry.

use super::{Attr, Bin, Lower, Reg, Tag, V, Why};
use crate::native::RootType;
use crate::resource::Site;

impl<'a> Lower<'a> {
    /// Dwords 0 and 1 of the descriptor the scalar load at `site` reads from
    /// the view heap (or a table) at an index the program computes, when
    /// nothing in the program uses it as a descriptor and the program reads
    /// dword 0, which only holds the address (see the module): the low 32 bits
    /// and the bits from 32 up of the title address of the buffer view at that
    /// slot, from the host's table. `None` for any other load.
    // shortcut: dword 1 of the console's descriptor also holds the stride from
    // bit 16 up, which reads 0 here (code that takes the address masks it
    // away); a slot holding no buffer view reads address 0, as a texture's
    // descriptor read this way would on the console only by chance.
    pub(super) fn slot_view_address(&mut self, site: Site) -> Result<Option<(V, V)>, Why> {
        let Some(a) = self.scalar.get(&site).copied() else {
            return Ok(None);
        };
        let picked = match self.x.native.layout.get(a.param).map(|p| p.root) {
            Some(RootType::ResourceHeap) => true,
            // A constant place of a table is `view_address`'s.
            Some(RootType::Table) => a.dynamic.is_some(),
            _ => false,
        };
        let inst = &self.x.p.blocks[site.0].insts[site.1];
        let whole = matches!(inst.name(), "s_load_dwordx4" | "s_load_dwordx8");
        if !picked || !whole || !a.offset.is_multiple_of(32) {
            return Ok(None);
        }
        // Dword 0 is the address and nothing else: a program that reads it
        // takes the address.
        let crate::gfx10::Fields::Smem {
            data: Some(crate::gfx10::Operand::Scalar { code, .. }),
            ..
        } = inst.fields
        else {
            return Ok(None);
        };
        let Some(first) = inst.write(Reg::S(code)) else {
            return Ok(None);
        };
        let mut insts = self.x.p.blocks.iter().flat_map(|b| &b.insts);
        if !insts.any(|u| u.reads.iter().any(|r| r.1 == first)) {
            return Ok(None);
        }
        let c = self.cur;
        let slot = self.heap_index(site, 0, false)?;
        // Inside the table whatever the index.
        let i32t = self.s.t.i32;
        let last = self.s.m.i32(crate::emit::SLOT_STRIDES_COUNT - 1);
        let at = self
            .s
            .op(c, "binary.i32", Attr::ReadNone, i32t, 40, &[slot, last]);
        self.s.m.tag(at, Tag::Clamp);
        let three = self.s.m.i32(3);
        let byte = self.s.m.bin(c, Bin::Shl, at, three);
        let h = self.s.root_srv_handle(crate::emit::SLOT_ADDRESSES);
        let (iu, both, align) = (self.s.m.undef(i32t), self.s.m.i8(3), self.s.m.i32(4));
        let r = self.s.op(
            c,
            "rawBufferLoad.f32",
            Attr::ReadOnly,
            self.s.t.res_ret,
            139,
            &[h, byte, iu, both, align],
        );
        let (lo, hi) = (self.s.m.extract(c, r, 0), self.s.m.extract(c, r, 1));
        Ok(Some((self.as_int(lo), self.as_int(hi))))
    }
}
