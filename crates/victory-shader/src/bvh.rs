//! The console GPU's ray-tracing node test, `image_bvh_intersect_ray` and
//! `image_bvh64_intersect_ray`, on the CPU: the node formats, and what the
//! instruction returns for one ray and one node. The emitter lowers the
//! instruction to the same arithmetic in the same order
//! (`emit/intersect.rs`), so its code can be compared against this dword
//! for dword.
//!
//! The instruction tests one ray against one 64-byte node of a bounding
//! volume hierarchy and returns four dwords. Traversal (the stack, instance
//! transforms, culling, the hit distance `numerator / denominator`) is the
//! program's own code.
//!
//! # Node pointers
//!
//! A node pointer's low three bits are the node's kind, the rest its byte
//! offset in 8-byte units: the node is at `(pointer >> 3) << 6` past the
//! base address of the descriptor (40 bits in dword 0 and the low byte of
//! dword 1, in 256-byte units). The 32-bit form takes a 32-bit pointer;
//! the 64-bit form a 64-bit one, with which a program uses one descriptor
//! with base 0 for every structure and adds `address >> 3` itself.
//!
//! | kind | node |
//! |---|---|
//! | 0-3 | triangle 0-3 of a triangle node |
//! | 4 | box node, 16-bit floats (64 bytes) |
//! | 5 | box node, 32-bit floats (128 bytes) |
//! | 6 | instance: not read by the instruction |
//! | 7 | procedural primitive: not read by the instruction |
//!
//! # Box nodes
//!
//! Four child pointers at bytes 0-15 (`0xffff_ffff`: none), then four
//! boxes, each minimum x y z, maximum x y z: 16-bit floats from byte 16
//! (12 bytes a box), or 32-bit floats from byte 16 (24 bytes a box; bytes
//! 112-127 are not read). The result is the pointers of the children whose
//! box the ray enters before its extent, nearest entry first when the
//! descriptor enables box sorting (bit 63), and `0xffff_ffff` for the rest.
//!
//! # Triangle nodes
//!
//! Five vertices of three 32-bit floats at bytes 0-59 and a dword at byte
//! 60 with one byte per triangle: bits 1:0 name the vertex (0-2 of the
//! triangle; 3 reads vertex 0) whose weight the result gives first, bits
//! 3:2 the one whose weight it gives second (the title's builder writes
//! 0x09 for the plain order, the weights of vertices 1 and 2); bits 7:4
//! are not read. Triangle `k` of the node uses the node's vertices
//! [`TRIANGLE_VERTICES`]`[k]`, in that order. A program that keeps fewer
//! triangles in a node uses the bytes of the unused vertices for its own
//! data.
//!
//! With the descriptor's triangle return mode set (bit 120) the result is
//! the hit distance's numerator, its denominator, and the numerators of
//! the two weights over the same denominator, all scaled alike (see
//! below), as floats: a program divides by the second. The ray's extent
//! is not tested for triangles.
//!
//! # Where this comes from
//!
//! The node formats and the descriptor bits are those of the public
//! software emulation of this instruction in the open-source Vulkan driver
//! for this GPU family, and agree with what the title's own structure
//! builder writes and its trace programs read. The arithmetic is what the
//! instruction returned on desktop RDNA2 cards (RX 6900 XT and RX 6800,
//! gfx1030), measured by the Leonida project (ubiquitarianism/leonida,
//! GPL-3.0-or-later: `docs/design.md`, its ray-tracing row, and
//! `tests/semantic/test_image_bvh_box_hw.py` and `test_image_bvh_tri_hw.py`,
//! whose 291 box and rounding cases and 648 triangle rows are the tests
//! here, `bvh_measured.rs`). Not the console's own chip (gfx1013): that it
//! does the same is an assumption.
//!
//! Boxes: per axis the near plane is the minimum and the far one the
//! maximum where the inverse direction (used as given) is not negative,
//! swapped otherwise; `t = (plane - origin) * inverse` with the
//! subtraction and the product each rounded toward zero (a finite overflow
//! gives the largest float), so `0 * inf` is a NaN; the entry distance is
//! the largest of the three near distances and the exit the smallest far
//! one, each skipping a NaN (three NaN: a miss). A box is entered when
//! `max(entry, 0) <= exit` and `entry < extent`: a lone NaN bound leaves
//! its plane open, an empty box (minimum above maximum) is missed without
//! a test of its own. Sorting is by `max(entry, 0)` through the network
//! (0,2) (1,3) (0,1) (2,3) (1,2), a strict `<` swapping.
//!
//! Triangles: the watertight test (Woop, Benthin and Wald, JCGT 2013) with
//! its shear from the direction, not the supplied inverse: `kz` the axis
//! of the largest `|d|` (ties x, y, z), `kx`, `ky` the two after it,
//! swapped when `d[kz] < 0`. With the edge functions U, V, W of vertices
//! 0, 1, 2, `det = U + (V + W)`, `T = (U Az + V Bz) + W Cz` and
//! `k = |d[kz]|^3`, a hit returns `k * (T, det, w_i, w_j)` and a miss
//! `(copysign(inf, k * det), k * det, k * w_i, k * w_j)`; a hit needs a
//! denominator that is not 0 or NaN, `t >= 0`, and every edge function of
//! det's sign or 0 with its edge passing RDNA2's tie rule (the edge from P
//! to Q, `(tx, ty) = Q - P` sheared with the swap undone, passes when
//! `ty == 0 ? sign(det) tx > 0 : sign(d[kz]) sign(det) ty > 0`), so a ray
//! through a shared edge or vertex hits exactly one triangle. Zero words
//! are +0, NaN words 0xffc0_0000. A NaN in the extent, the origin, the
//! direction or the inverse direction, or an infinite origin, returns
//! +infinity, 1.0, 0, 0 whatever the node. Not measured: kinds 6 and 7
//! (here that same miss; the title's programs do not read it), the box
//! extent's boundary, denormal operands of the box arithmetic (here the
//! product of a denormal keeps its rounding to nearest).

/// The result dword for a box the ray misses, or a child that is not there.
pub const NONE: u32 = 0xffff_ffff;

/// The node's vertices that make triangle 0-3, by the triangle's own
/// vertex numbers 0-2.
pub const TRIANGLE_VERTICES: [[u32; 3]; 4] = [[0, 1, 2], [1, 3, 2], [2, 3, 4], [2, 4, 0]];

/// Descriptor dword 1: boxes are returned nearest first.
pub const BOX_SORT: u32 = 1 << 31;
/// Descriptor dword 3: triangles return the numerators of I and J (clear:
/// a triangle id and a hit status, which nothing here produces).
pub const RETURN_BARYCENTRICS: u32 = 1 << 24;
/// Descriptor dword 3, bits 31:28: the descriptor's type, a ray-tracing
/// structure.
pub const DESCRIPTOR_TYPE: u32 = 8;

/// The ray as the instruction takes it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ray {
    pub extent: f32,
    pub origin: [f32; 3],
    pub direction: [f32; 3],
    /// What the program computed as `1 / direction`.
    pub inverse: [f32; 3],
}

impl Ray {
    /// A ray with the inverse direction a program computes by division.
    pub fn new(origin: [f32; 3], direction: [f32; 3], extent: f32) -> Self {
        Self {
            extent,
            origin,
            direction,
            inverse: direction.map(|d| 1.0 / d),
        }
    }
}

/// The kind of the node a pointer names.
pub fn kind(pointer: u64) -> u32 {
    (pointer & 7) as u32
}

/// The byte address of the node `pointer` names, for a descriptor whose
/// first two dwords are `word0` and `word1`.
pub fn node_address(word0: u32, word1: u32, pointer: u64) -> u64 {
    let base = (u64::from(word1 & 0xff) << 32 | u64::from(word0)) << 8;
    base.wrapping_add((pointer >> 3) << 6)
}

/// What the instruction returns for the node at `words` (its first 28
/// dwords; a 64-byte node's dwords 16-27 are not read) named by a pointer
/// of this `kind`, with box sorting as `sort` says and the triangle return
/// mode set.
pub fn intersect(words: &[u32; 28], kind: u32, ray: &Ray, sort: bool) -> [u32; 4] {
    match kind & 7 {
        4 => boxes(&children(words), &boxes16(words), ray, sort),
        5 => boxes(&children(words), &boxes32(words), ray, sort),
        k @ 0..=3 => triangle(&triangle_vertices(words, k), id_byte(words, k), ray),
        _ => MISS,
    }
}

/// A box node's four child pointers.
pub fn children(words: &[u32; 28]) -> [u32; 4] {
    [words[0], words[1], words[2], words[3]]
}

/// The four boxes of a 16-bit box node: minimum x y z, maximum x y z.
pub fn boxes16(words: &[u32; 28]) -> [[f32; 6]; 4] {
    std::array::from_fn(|b| {
        std::array::from_fn(|k| {
            let half = 6 * b + k;
            half_to_f32((words[4 + half / 2] >> (16 * (half % 2))) as u16)
        })
    })
}

/// The four boxes of a 32-bit box node.
pub fn boxes32(words: &[u32; 28]) -> [[f32; 6]; 4] {
    std::array::from_fn(|b| std::array::from_fn(|k| f32::from_bits(words[4 + 6 * b + k])))
}

/// [`TRIANGLE_VERTICES`] of triangle `k` in four bits each, vertex 0 lowest
/// (as the public descriptions of the format give it: 0x210, 0x231, 0x432,
/// 0x042).
pub fn vertex_map(k: u32) -> u32 {
    let v = TRIANGLE_VERTICES[(k & 3) as usize];
    v[0] | v[1] << 4 | v[2] << 8
}

/// The vertices of triangle `k` (0-3) of a triangle node, in the order of
/// [`TRIANGLE_VERTICES`].
pub fn triangle_vertices(words: &[u32; 28], k: u32) -> [[f32; 3]; 3] {
    [0, 1, 2].map(|n| {
        let vertex = (vertex_map(k) >> (4 * n) & 0xf) as usize;
        std::array::from_fn(|c| f32::from_bits(words[3 * vertex + c]))
    })
}

/// Triangle `k`'s byte of the dword at byte 60, the bits the instruction
/// reads: bits 1:0 name the vertex whose weight comes first in the result,
/// bits 3:2 the one whose weight comes second (3 reads vertex 0's).
pub fn id_byte(words: &[u32; 28], k: u32) -> u32 {
    words[15] >> (8 * (k & 3)) & 0xf
}

/// `a - b` rounded toward zero, as the box test's subtraction: the sum
/// rounded to nearest, one step back toward zero where it was rounded
/// away (its error, exact by TwoSum, has the other sign); a finite
/// difference past the largest float is the largest float.
pub fn sub_toward_zero(a: f32, b: f32) -> f32 {
    let r = a - b;
    let bb = r - a;
    let e = (a - (r - bb)) - (b + bb);
    let away = r > 0.0 && e < 0.0 || r < 0.0 && e > 0.0;
    let over = r.is_infinite() && a.is_finite() && b.is_finite();
    if away || over { f32::from_bits(r.to_bits() - 1) } else { r }
}

/// `a * b` rounded toward zero, as the box test's product: the product
/// rounded to nearest, one step back toward zero where that was rounded
/// away, which the exact product of the two 24-bit significands tells
/// (both factors and the product normal: a denormal or zero factor or
/// product keeps the product rounded to nearest); a finite product past
/// the largest float is the largest float.
pub fn mul_toward_zero(a: f32, b: f32) -> f32 {
    let r = a * b;
    let normal = |x: f32| {
        let e = x.to_bits() >> 23 & 0xff;
        e != 0 && e != 0xff
    };
    let over = r.is_infinite() && a.is_finite() && b.is_finite();
    let away = normal(a) && normal(b) && normal(r) && {
        let m = |x: f32| u64::from(x.to_bits() & 0x7f_ffff | 0x80_0000);
        let p = m(a) * m(b);
        // 48 bits from 2^46: 24 of them kept, the rest dropped.
        let drop = if p >> 47 != 0 { 24 } else { 23 };
        let (kept, rest, half) = (p >> drop, p & ((1 << drop) - 1), 1u64 << (drop - 1));
        rest > half || rest == half && kept & 1 == 1
    };
    if away || over { f32::from_bits(r.to_bits() - 1) } else { r }
}

/// The box test, as measured on RDNA2 (see the module's last section):
/// child pointers of the boxes the ray enters, `NONE` for the others;
/// sorted when `sort` by the distance at which it enters (0 for a box
/// around the origin), otherwise in child order.
pub fn boxes(children: &[u32; 4], boxes: &[[f32; 6]; 4], ray: &Ray, sort: bool) -> [u32; 4] {
    let mut ids = [NONE; 4];
    let mut keys = [f32::INFINITY; 4];
    for (n, b) in boxes.iter().enumerate() {
        let (mut near, mut far) = ([f32::NAN; 3], [f32::NAN; 3]);
        for a in 0..3 {
            let t = |plane: f32| mul_toward_zero(sub_toward_zero(plane, ray.origin[a]), ray.inverse[a]);
            let (low, high) = (t(b[a]), t(b[3 + a]));
            // The near plane by the sign of the inverse direction as given.
            (near[a], far[a]) = if ray.inverse[a] >= 0.0 { (low, high) } else { (high, low) };
        }
        // Each skips a NaN; three NaN are a miss.
        let enter = near[0].max(near[1]).max(near[2]);
        let leave = far[0].min(far[1]).min(far[2]);
        let key = enter.max(0.0);
        if leave >= key && enter < ray.extent {
            ids[n] = children[n];
            keys[n] = key;
        }
    }
    if sort {
        for (a, b) in [(0, 2), (1, 3), (0, 1), (2, 3), (1, 2)] {
            if keys[b] < keys[a] {
                keys.swap(a, b);
                ids.swap(a, b);
            }
        }
    }
    ids
}

/// What the instruction returns for a ray it does not test (a NaN in it,
/// an infinite origin) and for kinds 6 and 7: +infinity, 1.0, 0, 0.
pub const MISS: [u32; 4] = [0x7f80_0000, 0x3f80_0000, 0, 0];

/// The triangle test of triangle `p` (in [`TRIANGLE_VERTICES`] order) with
/// id byte `id` ([`id_byte`]), as measured on RDNA2 (see the module's last
/// section): the watertight test with the shear taken from the direction,
/// computed with it multiplied through by `|d[kz]|`, which scales the four
/// words by `k = |d[kz]|^3` and needs no division. A hit gives
/// `k * (T, det, b_i, b_j)`, a miss `(copysign(inf, k * det), k * det,
/// k * b_i, k * b_j)`; zeros are +0 and NaNs 0xffc0_0000.
pub fn triangle(p: &[[f32; 3]; 3], id: u32, ray: &Ray) -> [u32; 4] {
    let untested = ray.extent.is_nan()
        || ray.origin.iter().any(|x| !x.is_finite())
        || ray.direction.iter().chain(&ray.inverse).any(|x| x.is_nan());
    if untested {
        return MISS;
    }
    let d = ray.direction;
    let size = d.map(f32::abs);
    // The largest axis (ties: x, y, z), and the other two in an order that
    // keeps the triangle's winding.
    let kz = if size[0] >= size[1] {
        if size[0] >= size[2] { 0 } else { 2 }
    } else if size[1] >= size[2] {
        1
    } else {
        2
    };
    let (mut kx, mut ky) = ((kz + 1) % 3, (kz + 2) % 3);
    let backwards = d[kz] < 0.0;
    if backwards {
        std::mem::swap(&mut kx, &mut ky);
    }
    let sign = if backwards { -1.0f32 } else { 1.0 };
    let (dz, sx, sy) = (size[kz], sign * d[kx], sign * d[ky]);
    let sheared = |v: &[f32; 3]| {
        let r = [v[0] - ray.origin[0], v[1] - ray.origin[1], v[2] - ray.origin[2]];
        (r[kx] * dz - sx * r[kz], r[ky] * dz - sy * r[kz], r[kz])
    };
    let (ax, ay, az) = sheared(&p[0]);
    let (bx, by, bz) = sheared(&p[1]);
    let (cx, cy, cz) = sheared(&p[2]);
    let u = cx * by - cy * bx;
    let v = ax * cy - ay * cx;
    let w = bx * ay - by * ax;
    let det = u + (v + w);
    let t = sign * ((u * az + v * bz) + w * cz);
    let sd = if det > 0.0 { 1.0f32 } else { -1.0 };
    // An edge function of 0 is inside where its edge, P to Q, passes the
    // tie rule (with the swap for a backward ray undone).
    let inside = |e: f32, p: (f32, f32), q: (f32, f32)| {
        let (mut tx, mut ty) = (q.0 - p.0, q.1 - p.1);
        if backwards {
            std::mem::swap(&mut tx, &mut ty);
        }
        if e == 0.0 {
            if ty == 0.0 { sd * tx > 0.0 } else { sign * sd * ty > 0.0 }
        } else {
            sd * e > 0.0
        }
    };
    let (a2, b2, c2) = ((ax, ay), (bx, by), (cx, cy));
    let hit = !det.is_nan() && det != 0.0
        && inside(u, b2, c2)
        && inside(v, c2, a2)
        && inside(w, a2, b2)
        && sd * t >= 0.0;
    let weight = |n: u32| match n & 3 {
        1 => v,
        2 => w,
        _ => u,
    };
    let word = |x: f32| {
        if x.is_nan() {
            0xffc0_0000
        } else if x == 0.0 {
            0
        } else {
            x.to_bits()
        }
    };
    let mut out = [t, dz * det, dz * weight(id), dz * weight(id >> 2)].map(word);
    if !hit {
        out[0] = out[1] & 0x8000_0000 | 0x7f80_0000;
    }
    out
}

/// A 16-bit float as a 32-bit one (exact).
pub fn half_to_f32(h: u16) -> f32 {
    let sign = u32::from(h >> 15) << 31;
    let (exponent, mantissa) = (u32::from(h >> 10 & 0x1f), u32::from(h & 0x3ff));
    let bits = match exponent {
        0 if mantissa == 0 => sign,
        0 => {
            // Subnormal: normalise.
            let shift = mantissa.leading_zeros() - 21;
            sign | (113 - shift) << 23 | (mantissa << shift & 0x3ff) << 13
        }
        0x1f => sign | 0xff << 23 | mantissa << 13,
        e => sign | (e + 112) << 23 | mantissa << 13,
    };
    f32::from_bits(bits)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Leonida's measurements (`bvh_measured.rs`).
    #[path = "../../bvh_measured.rs"]
    mod measured;

    /// The 16-bit float holding `x` exactly.
    fn half_of(x: f32) -> u16 {
        if x.is_nan() {
            return 0x7e00;
        }
        (0..=0xffffu16)
            .find(|&h| half_to_f32(h).to_bits() == x.to_bits())
            .unwrap_or_else(|| panic!("{x} is no 16-bit float"))
    }

    /// A case: its label, the node, the pointer's kind, the ray and the words.
    pub(crate) type Measured = (&'static str, [u32; 28], u32, Ray, [u32; 4]);

    /// The measured box cases (box sorting on) and rounding cases.
    pub(crate) fn measured_box_cases() -> Vec<Measured> {
        let cases = measured::BOX_CASES.iter().map(|&(label, wide, ray, children, boxes, want)| {
            let boxes = boxes.map(|b| b.map(f32::from_bits));
            let node = if wide {
                box32(children, boxes)
            } else {
                let mut w = [0u32; 28];
                w[..4].copy_from_slice(&children);
                for (n, bx) in boxes.iter().enumerate() {
                    for (k, &x) in bx.iter().enumerate() {
                        let half = 6 * n + k;
                        w[4 + half / 2] |= u32::from(half_of(x)) << (16 * (half % 2));
                    }
                }
                w
            };
            let (o, d) = measured::BOX_RAYS[ray];
            let (origin, direction) = (o.map(f32::from_bits), d.map(f32::from_bits));
            let inverse = direction.map(|c| if c == 0.0 { f32::INFINITY } else { 1.0 / c });
            let ray = Ray { extent: 100.0, origin, direction, inverse };
            (label, node, if wide { 5 } else { 4 }, ray, want)
        });
        let rounding = measured::ROUNDING.iter().map(|&(label, o, d, inv, extent, lo, hi, hit)| {
            let far = measured::ROUNDING_FAR.map(f32::from_bits);
            let (lo, hi) = (lo.map(f32::from_bits), hi.map(f32::from_bits));
            let first = [lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]];
            let node = box32([0x40, 0x48, 0x50, 0x58], [first, far, far, far]);
            let ray = Ray {
                extent: f32::from_bits(extent),
                origin: o.map(f32::from_bits),
                direction: d.map(f32::from_bits),
                inverse: inv.map(f32::from_bits),
            };
            (label, node, 5, ray, [if hit { 0x40 } else { NONE }, NONE, NONE, NONE])
        });
        cases.chain(rounding).collect()
    }

    /// The measured triangle rows.
    pub(crate) fn measured_triangle_rows() -> Vec<Measured> {
        measured::TRI_ROWS
            .iter()
            .chain(measured::TRI_LANE_ROWS)
            .map(|&(_, label, node, w15, kind, ray, want)| {
                let words = measured::TRI_NODES.iter().find(|n| n.0 == node).expect("the node").1;
                let mut w = [0u32; 28];
                w[..15].copy_from_slice(&words);
                w[15] = w15;
                let f = |k: usize| f32::from_bits(ray[k]);
                let ray = Ray {
                    extent: f(0),
                    origin: [f(1), f(2), f(3)],
                    direction: [f(4), f(5), f(6)],
                    inverse: [f(7), f(8), f(9)],
                };
                (label, w, kind, ray, want)
            })
            .collect()
    }

    /// Every box case and rounding case Leonida measured on RDNA2 (291),
    /// and every triangle row (648), word for word.
    #[test]
    fn the_node_test_returns_the_words_measured_on_rdna2() {
        let mut wrong = Vec::new();
        let boxes = measured_box_cases();
        let triangles = measured_triangle_rows();
        assert_eq!((boxes.len(), triangles.len()), (291, 648));
        for (label, node, kind, ray, want) in boxes.iter().chain(&triangles) {
            let got = intersect(node, *kind, ray, true);
            if got != *want {
                wrong.push(format!("{label}: {got:08x?}, measured {want:08x?}"));
            }
        }
        let all = boxes.len() + triangles.len();
        assert!(wrong.is_empty(), "{} of {all}:\n{}", wrong.len(), wrong.join("\n"));
    }

    /// The smallest 16-bit float not below `x` (`up`) or not above it.
    pub(crate) fn f32_to_half(x: f32, up: bool) -> u16 {
        let mut best: Option<u16> = None;
        for h in 0..=0xffffu16 {
            let f = half_to_f32(h);
            if f.is_nan() || if up { f < x } else { f > x } {
                continue;
            }
            best = match best {
                Some(b) if (half_to_f32(b) - x).abs() <= (f - x).abs() => Some(b),
                _ => Some(h),
            };
        }
        best.expect("a half")
    }

    /// A 32-bit box node.
    pub(crate) fn box32(children: [u32; 4], boxes: [[f32; 6]; 4]) -> [u32; 28] {
        let mut w = [0u32; 28];
        w[..4].copy_from_slice(&children);
        for (b, bx) in boxes.iter().enumerate() {
            for (k, x) in bx.iter().enumerate() {
                w[4 + 6 * b + k] = x.to_bits();
            }
        }
        w
    }

    /// A 16-bit box node holding `boxes` rounded outward.
    pub(crate) fn box16(children: [u32; 4], boxes: [[f32; 6]; 4]) -> [u32; 28] {
        let mut w = [0u32; 28];
        w[..4].copy_from_slice(&children);
        for (b, bx) in boxes.iter().enumerate() {
            for (k, x) in bx.iter().enumerate() {
                let half = 6 * b + k;
                let h = if x.is_nan() {
                    0x7e00
                } else {
                    f32_to_half(*x, k >= 3)
                };
                w[4 + half / 2] |= u32::from(h) << (16 * (half % 2));
            }
        }
        w
    }

    /// A triangle node: up to five vertices, and the dword at byte 60.
    pub(crate) fn triangles(vertices: &[[f32; 3]], id: u32) -> [u32; 28] {
        let mut w = [0u32; 28];
        for (n, v) in vertices.iter().enumerate() {
            for (c, x) in v.iter().enumerate() {
                w[3 * n + c] = x.to_bits();
            }
        }
        w[15] = id;
        w
    }

    const UNIT: [f32; 6] = [-1.0, -1.0, -1.0, 1.0, 1.0, 1.0];

    fn moved(b: [f32; 6], by: [f32; 3]) -> [f32; 6] {
        std::array::from_fn(|k| b[k] + by[k % 3])
    }

    const OFF: [f32; 6] = [f32::NAN; 6];

    #[test]
    fn node_pointers_name_64_byte_nodes_past_the_descriptors_base() {
        // The 64-bit form as the title uses it: base 0, the structure's
        // address folded into the pointer.
        let structure = 0x12_3456_7800u64;
        let pointer = (structure >> 8 << 5) + (0x40 >> 3 | 5);
        assert_eq!(kind(pointer), 5);
        assert_eq!(node_address(0, BOX_SORT, pointer), structure + 0x40);
        // The 32-bit form: the base in the descriptor.
        let word0 = (structure >> 8) as u32;
        let word1 = (structure >> 40) as u32 | BOX_SORT;
        assert_eq!(
            node_address(word0, word1, 0x1000 >> 3 | 4),
            structure + 0x1000
        );
        // A base past 4 GiB of 256-byte units.
        assert_eq!(node_address(0, 0x8000_0001, 8), (1 << 40) + 64);
    }

    #[test]
    fn halves_convert_exactly() {
        assert_eq!(half_to_f32(0x3c00), 1.0);
        assert_eq!(half_to_f32(0xc000), -2.0);
        assert_eq!(half_to_f32(0x7c00), f32::INFINITY);
        assert_eq!(half_to_f32(0x0001), 2f32.powi(-24));
        assert_eq!(half_to_f32(0x03ff), 1023.0 * 2f32.powi(-24));
        assert_eq!(half_to_f32(0x7bff), 65504.0);
        assert!(half_to_f32(0x7e00).is_nan());
        assert_eq!(half_to_f32(0x8000).to_bits(), 0x8000_0000);
        // Outward rounding of the test helper.
        assert!(half_to_f32(f32_to_half(0.1, true)) >= 0.1);
        assert!(half_to_f32(f32_to_half(0.1, false)) <= 0.1);
    }

    #[test]
    fn boxes_are_returned_nearest_first_and_misses_last() {
        let children = [0x105, 0x20c, 0x304, 0x400];
        // Along +x from the origin: boxes at x = 30, 10, (off axis), 20.
        let node = box32(
            children,
            [
                moved(UNIT, [30.0, 0.0, 0.0]),
                moved(UNIT, [10.0, 0.0, 0.0]),
                moved(UNIT, [10.0, 5.0, 0.0]),
                moved(UNIT, [20.0, 0.0, 0.0]),
            ],
        );
        let ray = Ray::new([0.0; 3], [1.0, 0.0, 0.0], 1000.0);
        assert_eq!(intersect(&node, 5, &ray, true), [0x20c, 0x400, 0x105, NONE]);
        // Without sorting: child order, the miss in its place.
        assert_eq!(
            intersect(&node, 5, &ray, false),
            [0x105, 0x20c, NONE, 0x400]
        );
        // The extent cuts the far ones off (entered at 9, 19, 29).
        let short = Ray {
            extent: 19.5,
            ..ray
        };
        assert_eq!(
            intersect(&node, 5, &short, true),
            [0x20c, 0x400, NONE, NONE]
        );
        // An entry exactly at the extent is no hit.
        let exact = Ray {
            extent: 19.0,
            ..ray
        };
        assert_eq!(intersect(&node, 5, &exact, true), [0x20c, NONE, NONE, NONE]);
        // Backwards: nothing.
        let back = Ray::new([0.0; 3], [-1.0, 0.0, 0.0], 1000.0);
        assert_eq!(intersect(&node, 5, &back, true), [NONE; 4]);
    }

    #[test]
    fn a_ray_starting_inside_a_box_enters_it_at_its_origin() {
        let node = box32(
            [8, 16, NONE, NONE],
            [UNIT, moved(UNIT, [3.0, 0.0, 0.0]), OFF, OFF],
        );
        let ray = Ray::new([0.0; 3], [1.0, 0.0, 0.0], 100.0);
        // Box 0 is entered at -1 (behind the origin), box 1 at 2.
        assert_eq!(intersect(&node, 5, &ray, true), [8, 16, NONE, NONE]);
        // Even with a tiny extent the box around the origin is a hit.
        let tiny = Ray {
            extent: 1e-6,
            ..ray
        };
        assert_eq!(intersect(&node, 5, &tiny, true), [8, NONE, NONE, NONE]);
    }

    #[test]
    fn axis_aligned_rays_and_origins_on_a_face_make_no_nan() {
        let node = box32([8, 16, 24, 32], [UNIT, OFF, OFF, OFF]);
        // Direction components of 0: the inverse is infinite.
        let ray = Ray::new([-5.0, -1.0, 0.0], [1.0, 0.0, 0.0], 100.0);
        assert!(ray.inverse[1].is_infinite());
        // The origin lies in the plane of the box's -y face: (-1 - -1) x inf
        // is a NaN, and a NaN plane is open: the ray running along the face
        // is inside.
        assert_eq!(intersect(&node, 5, &ray, true), [8, NONE, NONE, NONE]);
        // So it is along the +y face (measured on RDNA2: a plane on the
        // origin along an axis the ray does not move on is open).
        let top = Ray::new([-5.0, 1.0, 0.0], [1.0, 0.0, 0.0], 100.0);
        assert_eq!(intersect(&node, 5, &top, true), [8, NONE, NONE, NONE]);
        let outside = Ray::new([-5.0, 1.5, 0.0], [1.0, 0.0, 0.0], 100.0);
        assert_eq!(intersect(&node, 5, &outside, true), [NONE; 4]);
        // -0 gives -infinity.
        let minus = Ray::new([-5.0, 0.5, 0.0], [1.0, -0.0, 0.0], 100.0);
        assert_eq!(minus.inverse[1], f32::NEG_INFINITY);
        assert_eq!(intersect(&node, 5, &minus, true), [8, NONE, NONE, NONE]);
    }

    #[test]
    fn a_box_switched_off_and_a_missing_child_return_none() {
        let node = box32(
            [8, NONE, 24, 32],
            [UNIT, UNIT, [f32::NAN, -1.0, -1.0, 1.0, 1.0, 1.0], OFF],
        );
        let ray = Ray::new([-5.0, 0.0, 0.0], [1.0, 0.0, 0.0], 100.0);
        // Child 1 is hit but is not there: its pointer is what "none" is.
        // Box 2's NaN minimum x leaves that plane open (measured on RDNA2):
        // it is entered at once and sorts first; box 3, all NaN, is missed.
        assert_eq!(intersect(&node, 5, &ray, true), [24, NONE, 8, NONE]);
    }

    #[test]
    fn equal_distances_keep_child_order() {
        let node = box32([8, 16, 24, 32], [UNIT; 4]);
        let ray = Ray::new([-5.0, 0.0, 0.0], [1.0, 0.0, 0.0], 100.0);
        assert_eq!(intersect(&node, 5, &ray, true), [8, 16, 24, 32]);
    }

    #[test]
    fn half_float_boxes_test_like_their_widened_values() {
        let boxes = [
            moved(UNIT, [30.0, 0.1, 0.0]),
            moved(UNIT, [10.0, 0.0, 0.3]),
            moved(UNIT, [10.0, 5.0, 0.0]),
            moved(UNIT, [20.7, 0.0, 0.0]),
        ];
        let children = [0x105, 0x20c, 0x304, 0x400];
        let node = box16(children, boxes);
        let wide = boxes16(&node);
        for (w, b) in wide.iter().zip(&boxes) {
            for k in 0..3 {
                assert!(w[k] <= b[k] && w[3 + k] >= b[3 + k], "rounded outward");
            }
        }
        let ray = Ray::new([0.0; 3], [1.0, 0.0, 0.0], 1000.0);
        assert_eq!(intersect(&node, 4, &ray, true), [0x20c, 0x400, 0x105, NONE]);
        assert_eq!(
            intersect(&node, 4, &ray, true),
            intersect(&box32(children, wide), 5, &ray, true)
        );
    }

    /// The hit a result describes: distance, I, J, front face.
    fn hit(r: [u32; 4]) -> Option<(f32, f32, f32, bool)> {
        let [t, det, i, j] = r.map(f32::from_bits);
        (!t.is_infinite()).then(|| (t / det, i / det, j / det, det > 0.0))
    }

    /// Clockwise seen from the origin looking down +z in a left-handed
    /// system (x right, y up): the front face.
    const TRIANGLE: [[f32; 3]; 3] = [[0.0, 2.0, 5.0], [2.0, -2.0, 5.0], [-2.0, -2.0, 5.0]];

    #[test]
    fn a_triangle_returns_distance_and_weights_over_one_denominator() {
        let node = triangles(&TRIANGLE, 9);
        let ray = Ray::new([0.0; 3], [0.0, 0.0, 1.0], 100.0);
        let (t, i, j, front) = hit(intersect(&node, 0, &ray, true)).expect("a hit");
        assert_eq!(t, 5.0);
        // (0, 0) = 0.5 v0 + 0.25 v1 + 0.25 v2.
        assert_eq!((i, j), (0.25, 0.25));
        assert!(front);
        // Near vertex 1: I near 1.
        let ray = Ray::new([1.75, -1.75, 0.0], [0.0, 0.0, 1.0], 100.0);
        let (_, i, j, _) = hit(intersect(&node, 0, &ray, true)).expect("a hit");
        assert!(i > 0.85 && j < 0.1, "{i} {j}");
        // From behind: the same weights, the back face.
        let ray = Ray::new([0.0, 0.0, 10.0], [0.0, 0.0, -1.0], 100.0);
        let (t, i, j, front) = hit(intersect(&node, 0, &ray, true)).expect("a hit");
        assert_eq!((t, i, j, front), (5.0, 0.25, 0.25, false));
        // An unnormalised direction: the distance is in its units.
        let ray = Ray::new([0.0; 3], [0.0, 0.0, 4.0], 100.0);
        assert_eq!(hit(intersect(&node, 0, &ray, true)).unwrap().0, 1.25);
    }

    #[test]
    fn a_triangle_is_missed_beside_behind_and_edge_on() {
        let node = triangles(&TRIANGLE, 9);
        // A miss keeps the plane's denominator and weights, and has an
        // infinite word 0 of the denominator's sign (measured on RDNA2).
        let missed = |r: [u32; 4]| hit(r).is_none();
        // Beside it.
        let ray = Ray::new([3.0, 0.0, 0.0], [0.0, 0.0, 1.0], 100.0);
        let r = intersect(&node, 0, &ray, true);
        assert!(missed(r));
        assert_eq!(r[0], 0x7f80_0000 | r[1] & 0x8000_0000);
        // It lies behind the origin.
        let ray = Ray::new([0.0, 0.0, 6.0], [0.0, 0.0, 1.0], 100.0);
        assert!(missed(intersect(&node, 0, &ray, true)));
        // In its plane.
        let ray = Ray::new([-5.0, 0.0, 5.0], [1.0, 0.0, 0.0], 100.0);
        assert!(missed(intersect(&node, 0, &ray, true)));
        // A triangle with no area: a denominator of +0 and word 0 +inf.
        let flat = triangles(&[[0.0, 0.0, 5.0], [1.0, 1.0, 5.0], [2.0, 2.0, 5.0]], 9);
        let ray = Ray::new([1.0, 1.0, 0.0], [0.0, 0.0, 1.0], 100.0);
        assert_eq!(intersect(&flat, 0, &ray, true)[..2], [0x7f80_0000, 0]);
        // A vertex that is not a number; a direction of zero.
        let nan = triangles(&[[f32::NAN, 2.0, 5.0], TRIANGLE[1], TRIANGLE[2]], 9);
        let ray = Ray::new([0.0; 3], [0.0, 0.0, 1.0], 100.0);
        assert!(missed(intersect(&nan, 0, &ray, true)));
        let still = Ray::new([0.0; 3], [0.0; 3], 100.0);
        assert!(missed(intersect(&node, 0, &still, true)));
        // A ray with a NaN in it is not tested: the words of no triangle.
        let mut odd = Ray::new([0.0; 3], [0.0, 0.0, 1.0], 100.0);
        odd.inverse[0] = f32::NAN;
        assert_eq!(intersect(&node, 0, &odd, true), MISS);
        // The extent is the program's to test: a far triangle is a hit.
        let short = Ray::new([0.0; 3], [0.0, 0.0, 1.0], 1.0);
        assert!(hit(intersect(&node, 0, &short, true)).is_some());
    }

    #[test]
    fn a_ray_through_a_shared_edge_misses_neither_triangle() {
        // Two triangles of a quad sharing the diagonal, wound alike.
        let quad = [
            [-1.0, -1.0, 4.0],
            [-1.0, 1.0, 4.0],
            [1.0, 1.0, 4.0],
            [1.0, -1.0, 4.0],
        ];
        let first = triangles(&[quad[0], quad[1], quad[2]], 9);
        let second = triangles(&[quad[0], quad[2], quad[3]], 9);
        // A fan of rays crossing the diagonal, some exactly on it.
        for n in -40..=40 {
            let x = n as f32 / 64.0;
            for (ox, oy) in [(x, x), (x, x + 1.0 / 1024.0), (x + 1.0 / 1024.0, x)] {
                for d in [[0.0, 0.0, 1.0], [0.125, -0.0625, 1.0], [0.25, 0.5, 2.0]] {
                    // Aim at (ox, oy, 4).
                    let s = 4.0 / d[2];
                    let ray = Ray::new([ox - d[0] * s, oy - d[1] * s, 0.0], d, 100.0);
                    let a = hit(intersect(&first, 0, &ray, true));
                    let b = hit(intersect(&second, 0, &ray, true));
                    assert!(
                        a.is_some() || b.is_some(),
                        "a hole at {ox} {oy} along {d:?}"
                    );
                    for h in [a, b].into_iter().flatten() {
                        assert!((h.0 - s).abs() < 1e-5 && h.3, "{h:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_id_dword_says_which_vertices_the_weights_belong_to() {
        // Bits 1:0 of the triangle's byte name the vertex whose weight comes
        // first, bits 3:2 the second (3 reads vertex 0's); the vertices stay
        // in the node's order (measured on RDNA2).
        let ray = Ray::new([0.5, -0.25, 0.0], [0.0, 0.0, 1.0], 100.0);
        let all = |id: u32| intersect(&triangles(&TRIANGLE, id), 0, &ray, true);
        let plain = all(9);
        // The weights of vertices 0, 1, 2 over the plain result's denominator.
        let det = f32::from_bits(plain[1]);
        let w0 = (det - f32::from_bits(plain[2]) - f32::from_bits(plain[3])).to_bits();
        let weights = [w0, plain[2], plain[3], w0];
        for i in 0..4u32 {
            for j in 0..4u32 {
                let r = all(i | j << 2);
                assert_eq!(r[..2], plain[..2], "I {i} J {j}");
                assert_eq!([r[2], r[3]], [weights[i as usize], weights[j as usize]], "I {i} J {j}");
            }
        }
        // The higher bits of the byte (opaque and the like) change nothing.
        assert_eq!(all(9 | 0xf0), plain);
    }

    #[test]
    fn triangles_one_to_three_take_their_vertices_and_their_id_byte() {
        let [a, b, c] = TRIANGLE;
        let far = [50.0, 50.0, 50.0];
        let ray = Ray::new([0.5, -0.25, 0.0], [0.0, 0.0, 1.0], 100.0);
        let plain = intersect(&triangles(&[a, b, c], 9), 0, &ray, true);
        for k in 1..4u32 {
            // Triangle k's vertices 0, 1, 2 are the node's `TRIANGLE_VERTICES[k]`.
            let mut vertices = [far; 5];
            let at = TRIANGLE_VERTICES[k as usize];
            vertices[at[0] as usize] = a;
            vertices[at[1] as usize] = b;
            vertices[at[2] as usize] = c;
            // Triangle 0's byte would be malformed here; only byte k counts.
            let node = triangles(&vertices, 9 << (8 * k));
            assert_eq!(intersect(&node, k, &ray, true), plain, "triangle {k}");
        }
        // A pair as the title's builder stores it: the second triangle's
        // own vertex at node vertex 3, named by I.
        let d = [2.0, 2.0, 5.0];
        // Input triangles (a, b, c) and (a, d, b): they share a and b.
        let node = triangles(&[a, b, c, d], 9 | (1 | 2 << 2) << 8);
        // Triangle 1 = node vertices (1, 3, 2) = (b, d, c) as vertices 0, 1, 2.
        let got = triangle_vertices(&node, 1);
        assert_eq!(got, [b, d, c]);
    }

    #[test]
    fn instances_and_procedural_nodes_return_a_triangle_miss() {
        let node = triangles(&TRIANGLE, 9);
        let ray = Ray::new([0.0; 3], [0.0, 0.0, 1.0], 100.0);
        for k in [6, 7] {
            assert_eq!(intersect(&node, k, &ray, true), MISS);
        }
    }

    #[test]
    fn the_largest_axis_and_its_sign_do_not_change_the_answer() {
        // The same triangle and ray turned so the ray's largest axis is each
        // of the three, forwards and backwards. Both turns are rotations,
        // so the facing stays.
        let turn = |v: [f32; 3], axis: usize, flip: bool| {
            let mut r = v;
            for _ in 0..axis {
                r = [r[2], r[0], r[1]];
            }
            if flip {
                // Half a turn about the axis after the largest one's next.
                let largest = (2 + axis) % 3;
                r[largest] = -r[largest];
                r[(largest + 1) % 3] = -r[(largest + 1) % 3];
            }
            r
        };
        let ray = Ray::new([0.25, -0.5, 0.0], [0.0625, 0.125, 1.0], 100.0);
        let base = hit(triangle(&TRIANGLE, 9, &ray)).expect("a hit");
        for axis in 0..3 {
            for flip in [false, true] {
                let p = TRIANGLE.map(|v| turn(v, axis, flip));
                let r = Ray::new(
                    turn(ray.origin, axis, flip),
                    turn(ray.direction, axis, flip),
                    100.0,
                );
                let h = hit(triangle(&p, 9, &r)).expect("a hit");
                assert!((h.0 - base.0).abs() < 1e-5, "{axis} {flip}: {h:?} {base:?}");
                assert!((h.1 - base.1).abs() < 1e-5 && (h.2 - base.2).abs() < 1e-5);
                assert_eq!(h.3, base.3, "facing, axis {axis} flip {flip}");
            }
        }
    }
}
