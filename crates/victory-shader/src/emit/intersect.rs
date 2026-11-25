//! The console's ray-tracing node test, `image_bvh_intersect_ray` and
//! `image_bvh64_intersect_ray`, as inline DXIL: the host has no instruction
//! that tests one ray against one node of the title's own structures.
//!
//! [`crate::bvh`] says what the instruction computes and is the reference:
//! the code made here does the same float operations in the same order
//! (DXIL float operations carry no fast-math flags, so the host may not
//! reorder or fuse them), and the tests in `intersect_tests.rs` run it on
//! the card against the reference, the nodes and rays measured on RDNA2
//! among them. The box test's subtractions and products round toward zero
//! on the hardware: each is made rounded to nearest and stepped back one
//! unit where that went away from zero, which TwoSum tells for the
//! difference and the exact 48-bit product of the significands for the
//! product.
//!
//! The title's nodes are in title memory, named by address: they are read
//! through the host's copies of title memory ([`Lower::memory`]), one look
//! in its directory per node (two for a 128-byte box node).
//!
//! Shape of the code, under the instruction's lane guard:
//!
//! ```text
//! kind = pointer & 7
//! box (4, 5):  4 child pointers; 24 box floats (kind 5) or 24 halves widened (kind 4);
//!              four slab tests; the sorting network
//! triangle (0-3): the id dword, three vertices at the bytes it names; the watertight test
//! other (6, 7): a triangle miss
//! ```
//!
//! Each lane reads only the dwords its node's kind needs: 28 for a 32-bit
//! box node, 16 for a 16-bit one, 10 for a triangle.

use super::{Attr, Bin, Fields, Inst, Lower, Operand, Reg, Term, V, Why, flags, pred};
use crate::bvh;
use crate::resource::BvhNodes;

#[cfg(test)]
thread_local! {
    /// The tests' stand-in for title memory ([`Lower::bvh_memory`]): a
    /// heap slot holding a raw buffer, and the title address of its first
    /// byte. (The card tests have no host to keep copies of title memory
    /// and their directory.)
    pub(in crate::emit) static TEST_MEMORY: std::cell::Cell<Option<(u32, u64)>> =
        const { std::cell::Cell::new(None) };
}

/// Where the instruction's node is.
#[derive(Clone, Copy)]
enum NodeAt {
    /// At this byte of a raw buffer of the host.
    Buffer { handle: V, byte: V },
    /// In title memory: the raw view of the host copy holding the node's
    /// first 64 bytes and the node's byte in it ([`Lower::bvh_memory`]),
    /// and the node's address, for the second half of a 128-byte node.
    Memory { handle: V, byte: V, low: V, high: V },
}

/// The ray operands, as floats.
struct Ray {
    extent: V,
    origin: [V; 3],
    direction: [V; 3],
    inverse: [V; 3],
}

impl<'a> Lower<'a> {
    /// `image_bvh_intersect_ray` and `image_bvh64_intersect_ray`.
    pub(super) fn bvh(&mut self, inst: &Inst, b: usize, i: usize) -> Result<(), Why> {
        let Fields::Image {
            data,
            addr,
            rsrc,
            dmask,
            a16,
            d16,
            tfe,
            lwe,
            ..
        } = &inst.fields
        else {
            unreachable!()
        };
        if *a16 || *d16 || *tfe || *lwe || *dmask != 0xf {
            return Err("a ray-tracing node test with 16-bit operands or a partial result");
        }
        let wide = inst.name() == "image_bvh64_intersect_ray";
        // Operand VGPRs in order: the node pointer (two dwords in the
        // 64-bit form), the ray's extent, origin, direction and inverse
        // direction.
        let mut regs = Vec::new();
        for a in addr {
            if let Operand::Vector { reg, dwords } = *a {
                regs.extend((0..dwords).map(|k| reg + k));
            }
        }
        if regs.len() != if wide { 12 } else { 11 } {
            return Err("a ray-tracing node test's operands");
        }
        let Operand::Vector { reg: dst, .. } = *data else {
            return Err("a ray-tracing node test's result");
        };
        let site = (b, i);
        let nodes = self
            .x
            .res
            .bvh
            .iter()
            .find(|n| n.0 == site)
            .map(|n| n.1)
            .ok_or("an untracked ray-tracing structure")?;
        let (sort, barycentrics) = match nodes {
            BvhNodes::Resource => (true, true),
            BvhNodes::Memory { word1, word3 } => (
                word1 & bvh::BOX_SORT != 0,
                word3 & bvh::RETURN_BARYCENTRICS != 0,
            ),
        };
        if !barycentrics {
            // Mode 0 returns a triangle id and a hit status in the last two
            // dwords; no program of the title asks for it.
            return Err("a ray-tracing structure that returns triangle ids");
        }
        let guard = self.guard(b, i)?;
        let mut x = Vec::with_capacity(regs.len());
        for &r in &regs {
            let v = inst.read(Reg::V(r)).ok_or("an unread operand")?;
            x.push(self.i32_of(v)?);
        }
        let pointer = x[0];
        let pointer_high = wide.then(|| x[1]);
        let f: Vec<V> = x[1 + usize::from(wide)..]
            .iter()
            .map(|&v| self.as_float(v))
            .collect();
        let ray = Ray {
            extent: f[0],
            origin: [f[1], f[2], f[3]],
            direction: [f[4], f[5], f[6]],
            inverse: [f[7], f[8], f[9]],
        };
        let c = self.cur;
        let at = match nodes {
            BvhNodes::Resource => {
                let src = self
                    .descriptors
                    .get(&(site, false))
                    .copied()
                    .ok_or("an untracked ray-tracing structure")?;
                let handle = self.handle(site, src, false, (11, 0))?;
                // (pointer >> 3) << 6 from the buffer's start.
                let (kind_bits, k3) = (self.s.m.i32(!7), self.s.m.i32(3));
                let byte = self.s.m.bin(c, Bin::And, pointer, kind_bits);
                let byte = self.s.m.bin(c, Bin::Shl, byte, k3);
                NodeAt::Buffer { handle, byte }
            }
            BvhNodes::Memory { .. } => {
                let Operand::Scalar { code, .. } = *rsrc else {
                    return Err("a ray-tracing structure descriptor not in SGPRs");
                };
                let mut words = [pointer; 2];
                for (k, w) in words.iter_mut().enumerate() {
                    let v = inst
                        .read(Reg::S(code + k as u8))
                        .ok_or("an unread operand")?;
                    *w = self.i32_of(v)?;
                }
                let (low, high) = self.bvh_address(words[0], words[1], pointer, pointer_high);
                // One look for the node's copy, before the branches: a
                // node is 64 bytes on 64, so its first half lies in one
                // 64 KiB page whatever its kind.
                let (handle, byte) = self.bvh_memory(low, high, guard);
                NodeAt::Memory {
                    handle,
                    byte,
                    low,
                    high,
                }
            }
        };
        let zero = self.s.m.i32(0);
        let gate = self.begin_guarded(guard);
        let head = self.cur;
        let (k4, k6, k7) = (self.s.m.i32(4), self.s.m.i32(6), self.s.m.i32(7));
        let kind = self.s.m.bin(head, Bin::And, pointer, k7);
        let pair = self.s.m.bin(head, Bin::And, pointer, k6);
        let is_box = self.s.m.cmp(head, pred::EQ, pair, k4);
        let is_triangle = self.s.m.cmp(head, pred::IULT, kind, k4);
        let (box_block, leaf_block) = (self.s.m.new_block(), self.s.m.new_block());
        let (triangle_block, join) = (self.s.m.new_block(), self.s.m.new_block());
        self.s
            .m
            .terminate(head, Term::CondBr(is_box, box_block, leaf_block));
        self.s
            .m
            .terminate(leaf_block, Term::CondBr(is_triangle, triangle_block, join));
        self.cur = box_block;
        let boxes = self.bvh_boxes(at, kind, &ray, sort);
        let box_end = self.cur;
        self.s.m.terminate(box_end, Term::Br(join));
        self.cur = triangle_block;
        let triangle = self.bvh_triangle(at, kind, &ray);
        let triangle_end = self.cur;
        self.s.m.terminate(triangle_end, Term::Br(join));
        self.cur = join;
        // Kinds 6 and 7 (an instance, a procedural primitive): not known
        // what the console returns; the title's programs do not read it.
        let other = bvh::MISS.map(|w| self.s.m.i32(w));
        let i32t = self.s.t.i32;
        let mut results = Vec::with_capacity(4);
        for k in 0..4 {
            let phi = self.s.m.phi(join, i32t);
            self.s.m.set_phi(
                phi,
                vec![
                    (boxes[k], box_end),
                    (triangle[k], triangle_end),
                    (other[k], leaf_block),
                ],
            );
            results.push((phi, zero));
        }
        let results = self.end_guarded(gate, &results);
        for (k, &r) in results.iter().enumerate() {
            self.write(inst, Reg::V(dst + k as u8), r, guard);
        }
        Ok(())
    }

    /// Title memory at `low`/`high` for a node's bytes: the raw view of the
    /// host copy holding the address and the byte in that view
    /// ([`Lower::memory`]: a page the host has no copy of reads zeros and
    /// is left for the host to fetch, for lanes that run).
    fn bvh_memory(&mut self, low: V, high: V, guard: Option<V>) -> (V, V) {
        #[cfg(test)]
        if let Some((slot, base)) = TEST_MEMORY.get() {
            // The buffer at heap slot `slot` holds the bytes from title
            // address `base` on; any other address reads past its end,
            // which is zeros.
            let c = self.cur;
            let slot = self.s.m.i32(slot);
            let handle = self.s.heap_handle(c, slot, false, false, (11, 0));
            let (base_low, base_high) =
                (self.s.m.i32(base as u32), self.s.m.i32((base >> 32) as u32));
            let at = self.s.m.bin(c, Bin::Sub, low, base_low);
            let in_low = self.s.m.cmp(c, pred::IUGE, low, base_low);
            let in_high = self.s.m.cmp(c, pred::EQ, high, base_high);
            let inside = self.s.m.bin(c, Bin::And, in_low, in_high);
            let outside = self.s.m.i32(0xffff_ff00);
            let at = self.s.m.select(c, inside, at, outside);
            return (handle, at);
        }
        self.memory(low, high, guard, false, false)
    }

    /// `count` dwords of the node from its byte `base` + `offset` (`base`
    /// computed, `offset` fixed; none of the node's bytes past 127), read
    /// four at a time.
    fn bvh_node_words(&mut self, at: NodeAt, base: Option<V>, offset: u32, count: u32) -> Vec<V> {
        let c = self.cur;
        let (undef, align) = (self.s.m.undef(self.s.t.i32), self.s.m.i32(4));
        // The second half of a 128-byte node may lie in the next 64 KiB
        // page, which may be in another copy: its own look, made once.
        let mut second = None;
        let mut out = Vec::with_capacity(count as usize);
        for start in (0..count).step_by(4) {
            let n = (count - start).min(4);
            let node_byte = offset + 4 * start;
            let (handle, mut byte) = match at {
                NodeAt::Buffer { handle, byte } => (handle, byte),
                NodeAt::Memory { handle, byte, .. } if node_byte < 64 => (handle, byte),
                NodeAt::Memory { low, high, .. } => *second.get_or_insert_with(|| {
                    let (low, high) = self.address_plus(low, high, 64);
                    // Every lane in this block runs the instruction.
                    let (handle, byte) = self.bvh_memory(low, high, None);
                    let k64 = self.s.m.i32(64);
                    (handle, self.s.m.bin(c, Bin::Sub, byte, k64))
                }),
            };
            if let Some(b) = base {
                byte = self.s.m.bin(c, Bin::Add, byte, b);
            }
            let k = self.s.m.i32(node_byte);
            let byte = self.s.m.bin(c, Bin::Add, byte, k);
            let mask = self.s.m.i8((1u8 << n) - 1);
            let r = self.s.op(
                c,
                "rawBufferLoad.f32",
                Attr::ReadOnly,
                self.s.t.res_ret,
                139,
                &[handle, byte, undef, mask, align],
            );
            for k in 0..n {
                let f = self.s.m.extract(c, r, k);
                out.push(self.as_int(f));
            }
        }
        out
    }

    /// The node's title address, [`bvh::node_address`]: the descriptor's
    /// base (dword 0 and the low byte of dword 1, in 256-byte units) plus
    /// `(pointer >> 3) << 6`.
    fn bvh_address(&mut self, word0: V, word1: V, pointer: V, pointer_high: Option<V>) -> (V, V) {
        let c = self.cur;
        let i64t = self.s.m.int(64);
        let (zero, byte) = (self.s.m.i32(0), self.s.m.i32(0xff));
        let base_high = self.s.m.bin(c, Bin::And, word1, byte);
        let base = self.join64(word0, base_high);
        let k8 = self.s.m.int_const(i64t, 8);
        let base = self.s.m.bin(c, Bin::Shl, base, k8);
        let p = self.join64(pointer, pointer_high.unwrap_or(zero));
        let (k3, k6) = (self.s.m.int_const(i64t, 3), self.s.m.int_const(i64t, 6));
        let p = self.s.m.bin(c, Bin::LShr, p, k3);
        let p = self.s.m.bin(c, Bin::Shl, p, k6);
        let a = self.s.m.bin(c, Bin::Add, base, p);
        self.s.flags |= flags::INT64;
        self.split64(a)
    }

    /// `a - b` rounded toward zero ([`bvh::sub_toward_zero`]).
    fn sub_toward_zero(&mut self, a: V, b: V) -> V {
        let c = self.cur;
        let r = self.s.m.bin(c, Bin::Sub, a, b);
        let bb = self.s.m.bin(c, Bin::Sub, r, a);
        let t1 = self.s.m.bin(c, Bin::Sub, r, bb);
        let t2 = self.s.m.bin(c, Bin::Sub, a, t1);
        let t3 = self.s.m.bin(c, Bin::Add, b, bb);
        let e = self.s.m.bin(c, Bin::Sub, t2, t3);
        let away = self.rounded_away(r, e);
        self.toward_zero(r, a, b, away)
    }

    /// Whether `r` lies farther from zero than `r + e` (opposite signs).
    fn rounded_away(&mut self, r: V, e: V) -> V {
        let c = self.cur;
        let fzero = self.s.m.f32(0);
        let (rp, rn) = (
            self.s.m.cmp(c, pred::OGT, r, fzero),
            self.s.m.cmp(c, pred::OLT, r, fzero),
        );
        let (ep, en) = (
            self.s.m.cmp(c, pred::OGT, e, fzero),
            self.s.m.cmp(c, pred::OLT, e, fzero),
        );
        let a1 = self.s.m.bin(c, Bin::And, rp, en);
        let a2 = self.s.m.bin(c, Bin::And, rn, ep);
        self.s.m.bin(c, Bin::Or, a1, a2)
    }

    /// `r` (the result of an operation on `a` and `b` rounded to nearest)
    /// one step toward zero where it was rounded `away`, or where it
    /// overflowed to infinity from finite operands (the largest float).
    fn toward_zero(&mut self, r: V, a: V, b: V, away: V) -> V {
        let c = self.cur;
        let k = |l: &mut Self, v: u32| l.s.m.i32(v);
        let (abs, inf) = (k(self, 0x7fff_ffff), k(self, 0x7f80_0000));
        let bits = [r, a, b].map(|x| {
            let x = self.as_int(x);
            self.s.m.bin(c, Bin::And, x, abs)
        });
        let r_inf = self.s.m.cmp(c, pred::EQ, bits[0], inf);
        let a_finite = self.s.m.cmp(c, pred::IULT, bits[1], inf);
        let b_finite = self.s.m.cmp(c, pred::IULT, bits[2], inf);
        let over = self.s.m.bin(c, Bin::And, r_inf, a_finite);
        let over = self.s.m.bin(c, Bin::And, over, b_finite);
        let step = self.s.m.bin(c, Bin::Or, away, over);
        let rb = self.as_int(r);
        let one = k(self, 1);
        let back = self.s.m.bin(c, Bin::Sub, rb, one);
        let out = self.s.m.select(c, step, back, rb);
        self.as_float(out)
    }

    /// `a * b` rounded toward zero ([`bvh::mul_toward_zero`]): whether the
    /// product rounded to nearest went away from zero is read off the
    /// exact 48-bit product of the two significands.
    fn mul_toward_zero(&mut self, a: V, b: V) -> V {
        let c = self.cur;
        let r = self.s.m.bin(c, Bin::Mul, a, b);
        let k = |l: &mut Self, v: u32| l.s.m.i32(v);
        let (k23, kff, mantissa, implicit) = (
            k(self, 23),
            k(self, 0xff),
            k(self, 0x7f_ffff),
            k(self, 0x80_0000),
        );
        let normal = |l: &mut Self, x: V| {
            let bits = l.as_int(x);
            let e = l.s.m.bin(c, Bin::LShr, bits, k23);
            let e = l.s.m.bin(c, Bin::And, e, kff);
            let z = l.s.m.i32(0);
            let not_zero = l.s.m.cmp(c, pred::NE, e, z);
            let not_max = l.s.m.cmp(c, pred::NE, e, kff);
            l.s.m.bin(c, Bin::And, not_zero, not_max)
        };
        let (na, nb, nr) = (normal(self, a), normal(self, b), normal(self, r));
        let i64t = self.s.m.int(64);
        self.s.flags |= flags::INT64;
        let significand = |l: &mut Self, x: V| {
            let bits = l.as_int(x);
            let m = l.s.m.bin(c, Bin::And, bits, mantissa);
            let m = l.s.m.bin(c, Bin::Or, m, implicit);
            l.s.m.cast(c, super::Cast::ZExt, m, i64t)
        };
        let (ma, mb) = (significand(self, a), significand(self, b));
        let p = self.s.m.bin(c, Bin::Mul, ma, mb);
        let q = |l: &mut Self, v: i64| l.s.m.int_const(i64t, v);
        let (k47, k24, k23w, one) = (q(self, 47), q(self, 24), q(self, 23), q(self, 1));
        let top = self.s.m.bin(c, Bin::LShr, p, k47);
        let zero64 = q(self, 0);
        let wide = self.s.m.cmp(c, pred::NE, top, zero64);
        let drop = self.s.m.select(c, wide, k24, k23w);
        let kept = self.s.m.bin(c, Bin::LShr, p, drop);
        let unit = self.s.m.bin(c, Bin::Shl, one, drop);
        let low = self.s.m.bin(c, Bin::Sub, unit, one);
        let rest = self.s.m.bin(c, Bin::And, p, low);
        let half = self.s.m.bin(c, Bin::LShr, unit, one);
        let above = self.s.m.cmp(c, pred::IUGT, rest, half);
        let tie = self.s.m.cmp(c, pred::EQ, rest, half);
        let odd = self.s.m.bin(c, Bin::And, kept, one);
        let odd = self.s.m.cmp(c, pred::NE, odd, zero64);
        let even_up = self.s.m.bin(c, Bin::And, tie, odd);
        let up = self.s.m.bin(c, Bin::Or, above, even_up);
        let normals = self.s.m.bin(c, Bin::And, na, nb);
        let normals = self.s.m.bin(c, Bin::And, normals, nr);
        let away = self.s.m.bin(c, Bin::And, normals, up);
        self.toward_zero(r, a, b, away)
    }

    /// The box test ([`bvh::boxes`]): four result dwords. Starts in the
    /// current block and leaves `self.cur` at the block it ends in.
    fn bvh_boxes(&mut self, at: NodeAt, kind: V, ray: &Ray, sort: bool) -> [V; 4] {
        let head = self.cur;
        let children = self.bvh_node_words(at, None, 0, 4);
        let k5 = self.s.m.i32(5);
        let wide = self.s.m.cmp(head, pred::EQ, kind, k5);
        let (wide_block, half_block) = (self.s.m.new_block(), self.s.m.new_block());
        let join = self.s.m.new_block();
        self.s
            .m
            .terminate(head, Term::CondBr(wide, wide_block, half_block));
        // 32-bit floats: 24 dwords from byte 16.
        self.cur = wide_block;
        let k16 = self.s.m.i32(16);
        let words = self.bvh_node_words(at, None, 16, 24);
        let floats: Vec<V> = words.iter().map(|&w| self.as_float(w)).collect();
        self.s.m.terminate(wide_block, Term::Br(join));
        // 16-bit floats: 24 halves in 12 dwords from byte 16, the low half
        // of a dword first.
        self.cur = half_block;
        let words = self.bvh_node_words(at, None, 16, 12);
        let f32t = self.s.t.f32;
        let mut halves = Vec::with_capacity(24);
        for n in 0..24 {
            let mut h = words[n / 2];
            if n % 2 == 1 {
                h = self.s.m.bin(half_block, Bin::LShr, h, k16);
            }
            // The conversion reads the low 16 bits.
            halves.push(self.s.op(
                half_block,
                "legacyF16ToF32",
                Attr::ReadNone,
                f32t,
                131,
                &[h],
            ));
        }
        self.s.m.terminate(half_block, Term::Br(join));
        self.cur = join;
        let mut coords = Vec::with_capacity(24);
        for n in 0..24 {
            let phi = self.s.m.phi(join, f32t);
            self.s
                .m
                .set_phi(phi, vec![(floats[n], wide_block), (halves[n], half_block)]);
            coords.push(phi);
        }
        let c = join;
        let (none, infinity, fzero) = (
            self.s.m.i32(bvh::NONE),
            self.s.m.f32(f32::INFINITY.to_bits()),
            self.s.m.f32(0),
        );
        // The near plane by the sign of the inverse direction as given.
        let forward = ray.inverse.map(|x| self.s.m.cmp(c, pred::OGE, x, fzero));
        let mut ids = [none; 4];
        let mut keys = [infinity; 4];
        for n in 0..4 {
            let bx = &coords[6 * n..6 * n + 6];
            let (mut near, mut far) = ([fzero; 3], [fzero; 3]);
            for a in 0..3 {
                let low = self.sub_toward_zero(bx[a], ray.origin[a]);
                let low = self.mul_toward_zero(low, ray.inverse[a]);
                let high = self.sub_toward_zero(bx[3 + a], ray.origin[a]);
                let high = self.mul_toward_zero(high, ray.inverse[a]);
                near[a] = self.s.m.select(c, forward[a], low, high);
                far[a] = self.s.m.select(c, forward[a], high, low);
            }
            // FMax and FMin skip a NaN; three NaN are a miss (ordered
            // compares below).
            let enter = self.binary(35, near[0], near[1]);
            let enter = self.binary(35, enter, near[2]);
            let leave = self.binary(36, far[0], far[1]);
            let leave = self.binary(36, leave, far[2]);
            let key = self.binary(35, enter, fzero);
            let through = self.s.m.cmp(c, pred::OGE, leave, key);
            let before = self.s.m.cmp(c, pred::OLT, enter, ray.extent);
            let hit = self.s.m.bin(c, Bin::And, through, before);
            ids[n] = self.s.m.select(c, hit, children[n], none);
            keys[n] = self.s.m.select(c, hit, key, infinity);
        }
        if sort {
            for (a, b) in [(0, 2), (1, 3), (0, 1), (2, 3), (1, 2)] {
                let swap = self.s.m.cmp(c, pred::OLT, keys[b], keys[a]);
                let (ka, kb) = (keys[a], keys[b]);
                keys[a] = self.s.m.select(c, swap, kb, ka);
                keys[b] = self.s.m.select(c, swap, ka, kb);
                let (ia, ib) = (ids[a], ids[b]);
                ids[a] = self.s.m.select(c, swap, ib, ia);
                ids[b] = self.s.m.select(c, swap, ia, ib);
            }
        }
        ids
    }

    /// The triangle test ([`bvh::triangle`] of [`bvh::triangle_vertices`]):
    /// four result dwords, made in the current block.
    fn bvh_triangle(&mut self, at: NodeAt, kind: V, ray: &Ray) -> [V; 4] {
        let c = self.cur;
        let k = |l: &mut Self, v: u32| l.s.m.i32(v);
        // The triangle's id byte ([`bvh::id_byte`]).
        let id = self.bvh_node_words(at, None, 60, 1)[0];
        let (k2, k3, k12, k15) = (k(self, 2), k(self, 3), k(self, 12), k(self, 15));
        let shift = self.s.m.bin(c, Bin::Shl, kind, k3);
        let id = self.s.m.bin(c, Bin::LShr, id, shift);
        let first = self.s.m.bin(c, Bin::And, id, k3);
        let second = self.s.m.bin(c, Bin::LShr, id, k2);
        let second = self.s.m.bin(c, Bin::And, second, k3);
        // The node's vertices the triangle is made of, four bits each.
        let (k0, k1) = (k(self, 0), k(self, 1));
        let maps: [V; 4] = std::array::from_fn(|n| k(self, bvh::vertex_map(n as u32)));
        let (is0, is1, is2) = (
            self.s.m.cmp(c, pred::EQ, kind, k0),
            self.s.m.cmp(c, pred::EQ, kind, k1),
            self.s.m.cmp(c, pred::EQ, kind, k2),
        );
        let map = self.s.m.select(c, is2, maps[2], maps[3]);
        let map = self.s.m.select(c, is1, maps[1], map);
        let map = self.s.m.select(c, is0, maps[0], map);
        let mut p = Vec::with_capacity(3);
        for n in [k0, k1, k2] {
            let nibble = self.s.m.bin(c, Bin::Shl, n, k2);
            let vertex = self.s.m.bin(c, Bin::LShr, map, nibble);
            let vertex = self.s.m.bin(c, Bin::And, vertex, k15);
            let byte = self.s.m.bin(c, Bin::Mul, vertex, k12);
            let words = self.bvh_node_words(at, Some(byte), 0, 3);
            // Relative to the ray's origin.
            let r: Vec<V> = (0..3)
                .map(|a| {
                    let f = self.as_float(words[a]);
                    self.s.m.bin(c, Bin::Sub, f, ray.origin[a])
                })
                .collect();
            p.push([r[0], r[1], r[2]]);
        }
        // The ray's largest axis z (ties x, y, z), and x and y after it in
        // an order that keeps the winding.
        let fzero = self.s.m.f32(0);
        let size = ray.direction.map(|d| self.unary(6, d));
        let xy = self.s.m.cmp(c, pred::OGE, size[0], size[1]);
        let xz = self.s.m.cmp(c, pred::OGE, size[0], size[2]);
        let yz = self.s.m.cmp(c, pred::OGE, size[1], size[2]);
        let z0 = self.s.m.bin(c, Bin::And, xy, xz);
        let on = self.s.m.bool(true);
        let not_xy = self.s.m.bin(c, Bin::Xor, xy, on);
        let z1 = self.s.m.bin(c, Bin::And, not_xy, yz);
        // Component (kz + n) % 3 of `q`.
        let pick = |l: &mut Self, q: [V; 3], n: usize| {
            let rest = l.s.m.select(c, z1, q[(1 + n) % 3], q[(2 + n) % 3]);
            l.s.m.select(c, z0, q[n % 3], rest)
        };
        let dz = pick(self, ray.direction, 0);
        let backwards = self.s.m.cmp(c, pred::OLT, dz, fzero);
        // (x, y, z) of `q`: the two after the largest axis, swapped for a
        // ray that runs backwards along it.
        let axes = |l: &mut Self, q: [V; 3]| {
            let (x, y) = (pick(l, q, 1), pick(l, q, 2));
            [
                l.s.m.select(c, backwards, y, x),
                l.s.m.select(c, backwards, x, y),
                pick(l, q, 0),
            ]
        };
        let d = axes(self, ray.direction);
        let (one, minus_one) = (
            self.s.m.f32(1f32.to_bits()),
            self.s.m.f32((-1f32).to_bits()),
        );
        let sign = self.s.m.select(c, backwards, minus_one, one);
        let size_z = self.unary(6, dz);
        let sx = self.s.m.bin(c, Bin::Mul, sign, d[0]);
        let sy = self.s.m.bin(c, Bin::Mul, sign, d[1]);
        let mut sheared = Vec::with_capacity(3);
        for r in p {
            let r = axes(self, r);
            let x = self.s.m.bin(c, Bin::Mul, r[0], size_z);
            let x2 = self.s.m.bin(c, Bin::Mul, sx, r[2]);
            let x = self.s.m.bin(c, Bin::Sub, x, x2);
            let y = self.s.m.bin(c, Bin::Mul, r[1], size_z);
            let y2 = self.s.m.bin(c, Bin::Mul, sy, r[2]);
            let y = self.s.m.bin(c, Bin::Sub, y, y2);
            sheared.push((x, y, r[2]));
        }
        let [(ax, ay, az), (bx, by, bz), (cx, cy, cz)] = sheared[..] else {
            unreachable!()
        };
        // p * q - r * s.
        let cross = |l: &mut Self, p: V, q: V, r: V, s: V| {
            let a = l.s.m.bin(c, Bin::Mul, p, q);
            let b = l.s.m.bin(c, Bin::Mul, r, s);
            l.s.m.bin(c, Bin::Sub, a, b)
        };
        let u = cross(self, cx, by, cy, bx);
        let v = cross(self, ax, cy, ay, cx);
        let w = cross(self, bx, ay, by, ax);
        let det = self.s.m.bin(c, Bin::Add, v, w);
        let det = self.s.m.bin(c, Bin::Add, u, det);
        let t = self.s.m.bin(c, Bin::Mul, u, az);
        let t2 = self.s.m.bin(c, Bin::Mul, v, bz);
        let t = self.s.m.bin(c, Bin::Add, t, t2);
        let t2 = self.s.m.bin(c, Bin::Mul, w, cz);
        let t = self.s.m.bin(c, Bin::Add, t, t2);
        let t = self.s.m.bin(c, Bin::Mul, sign, t);
        let positive = self.s.m.cmp(c, pred::OGT, det, fzero);
        let negative = self.s.m.cmp(c, pred::OLT, det, fzero);
        let sd = self.s.m.select(c, positive, one, minus_one);
        let sdz = self.s.m.bin(c, Bin::Mul, sign, sd);
        // An edge function of 0 is inside where its edge, P to Q, passes
        // the tie rule ([`bvh::triangle`]).
        let inside = |l: &mut Self, e: V, p: (V, V), q: (V, V)| {
            let tx = l.s.m.bin(c, Bin::Sub, q.0, p.0);
            let ty = l.s.m.bin(c, Bin::Sub, q.1, p.1);
            let (tx, ty) = (
                l.s.m.select(c, backwards, ty, tx),
                l.s.m.select(c, backwards, tx, ty),
            );
            let along = l.s.m.bin(c, Bin::Mul, sd, tx);
            let along = l.s.m.cmp(c, pred::OGT, along, fzero);
            let across = l.s.m.bin(c, Bin::Mul, sdz, ty);
            let across = l.s.m.cmp(c, pred::OGT, across, fzero);
            let flat = l.s.m.cmp(c, pred::OEQ, ty, fzero);
            let tie = l.s.m.select(c, flat, along, across);
            let signed = l.s.m.bin(c, Bin::Mul, sd, e);
            let signed = l.s.m.cmp(c, pred::OGT, signed, fzero);
            let zero = l.s.m.cmp(c, pred::OEQ, e, fzero);
            l.s.m.select(c, zero, tie, signed)
        };
        let (a2, b2, c2) = ((ax, ay), (bx, by), (cx, cy));
        let in_u = inside(self, u, b2, c2);
        let in_v = inside(self, v, c2, a2);
        let in_w = inside(self, w, a2, b2);
        let ahead = self.s.m.bin(c, Bin::Mul, sd, t);
        let ahead = self.s.m.cmp(c, pred::OGE, ahead, fzero);
        let hit = self.s.m.bin(c, Bin::Or, positive, negative);
        let hit = [in_u, in_v, in_w, ahead]
            .into_iter()
            .fold(hit, |h, x| self.s.m.bin(c, Bin::And, h, x));
        // The weights the id byte names first and second.
        let weight = |l: &mut Self, n: V| {
            let is1 = l.s.m.cmp(c, pred::EQ, n, k1);
            let is2 = l.s.m.cmp(c, pred::EQ, n, k2);
            let x = l.s.m.select(c, is1, v, u);
            l.s.m.select(c, is2, w, x)
        };
        let (wi, wj) = (weight(self, first), weight(self, second));
        // Zeros as +0, NaNs as 0xffc0_0000, chosen in integer arithmetic.
        let (nan, abs) = (k(self, 0xffc0_0000), k(self, 0x7fff_ffff));
        let (infinity, sign_bit) = (k(self, 0x7f80_0000), k(self, 0x8000_0000));
        let word = |l: &mut Self, x: V| {
            let bits = l.as_int(x);
            let magnitude = l.s.m.bin(c, Bin::And, bits, abs);
            let is_nan = l.s.m.cmp(c, pred::IUGT, magnitude, infinity);
            let is_zero = l.s.m.cmp(c, pred::EQ, magnitude, k0);
            let bits = l.s.m.select(c, is_zero, k0, bits);
            l.s.m.select(c, is_nan, nan, bits)
        };
        let scaled = [det, wi, wj].map(|x| self.s.m.bin(c, Bin::Mul, size_z, x));
        let mut out = [t, scaled[0], scaled[1], scaled[2]].map(|x| word(self, x));
        let det_sign = self.s.m.bin(c, Bin::And, out[1], sign_bit);
        let missed = self.s.m.bin(c, Bin::Or, det_sign, infinity);
        out[0] = self.s.m.select(c, hit, out[0], missed);
        // A ray with a NaN in it or an infinite origin is not tested.
        let mut untested = self.is_nan_f32(ray.extent);
        for x in ray.direction.into_iter().chain(ray.inverse) {
            let n = self.is_nan_f32(x);
            untested = self.s.m.bin(c, Bin::Or, untested, n);
        }
        for x in ray.origin {
            let bits = self.as_int(x);
            let magnitude = self.s.m.bin(c, Bin::And, bits, abs);
            let n = self.s.m.cmp(c, pred::IUGE, magnitude, infinity);
            untested = self.s.m.bin(c, Bin::Or, untested, n);
        }
        let miss = bvh::MISS.map(|w| self.s.m.i32(w));
        std::array::from_fn(|n| self.s.m.select(c, untested, miss[n], out[n]))
    }
}
